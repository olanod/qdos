//! The process: an app that a desktop's window starts, with a conduit to the shell. Until the shell has a
//! text for it, it waits, with no stream to the speakers open and no model in memory. No text goes to a log.

use std::{
    io::{self, ErrorKind},
    os::fd::{AsFd, OwnedFd},
    path::PathBuf,
    sync::mpsc::{Receiver, TryRecvError},
    time::{Duration, Instant},
};

use conduits::{Error, TrySend};
use pulse::Player;
use qdos::{Event, System, Update, system};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    io::Errno,
};
use speech::speaker::{FromSpeaker, Said, SpeakerEnd, ToSpeaker};

use crate::{
    RATE, Speaker,
    maker::{Maker, Piece},
};

/// The app that may have it speak, whoever else gets a conduit.
const SHELL: &str = "shell";

/// So long after the last text the model is let go of.
const REST: Duration = Duration::from_secs(120);

/// So long the speakers may take none of the sound, or not say that all is played.
const LATE: Duration = Duration::from_secs(3);

/// What plays the sound, of [`RATE`] samples a second. Readable once it takes more, or played all.
/// Dropped, it is silent at once.
trait Speakers: AsFd {
    /// Plays what it has room for of these, after those before: how many.
    fn write(&mut self, samples: &[i16]) -> io::Result<usize>;
    /// Whether all is played, once there is no more.
    fn is_done(&mut self) -> io::Result<bool>;
}

impl Speakers for Player {
    fn write(&mut self, samples: &[i16]) -> io::Result<usize> {
        self.write(samples)
    }

    fn is_done(&mut self) -> io::Result<bool> {
        self.is_done()
    }
}

type Open = Box<dyn Fn() -> io::Result<Box<dyn Speakers>>>;

/// Runs until the system stops, over `connection`, which a desktop's window gives the app in the system's
/// place, and speaks through the desktop's speakers. The model is in the folder `models`. Fails as the
/// connection does, or the conduit of a shell that runs.
pub fn run(connection: OwnedFd, models: PathBuf) -> Result<(), qdos::Error> {
    let system = System::connect(connection)?;
    system.ready()?;
    let maker = Maker::new(move || Speaker::load(&models), REST)?;
    let mut process = Process::new(maker, Box::new(|| Ok(Box::new(Player::start("Speech", RATE as u32)?))));
    loop {
        process.wait(&system)?;
        while let Some(update) = system.try_next()? {
            if matches!(update, Update::Event(Event::System(system::Event::Stopping))) {
                return Ok(());
            }
            process.update(update);
        }
        process.go_on()?;
    }
}

struct Process {
    maker: Maker,
    open: Open,
    /// The conduit of the shell that runs now.
    shell: Option<SpeakerEnd>,
    speech: Option<Speech>,
}

/// The text that is being said.
struct Speech {
    id: u32,
    sound: Receiver<Piece>,
    /// The piece that plays, and how much of it the speakers have.
    piece: Vec<i16>,
    played: usize,
    /// No other comes.
    last: bool,
    /// None until there is sound; and whether they took any.
    speakers: Option<Box<dyn Speakers>>,
    begun: bool,
    /// When there was last sound for them, or they took some.
    since: Instant,
}

impl Process {
    fn new(maker: Maker, open: Open) -> Self {
        Self { maker, open, shell: None, speech: None }
    }

    /// Waits until there may be something to do.
    fn wait(&self, system: &impl AsFd) -> io::Result<()> {
        // What they say while the next piece is made can wait for that.
        let plays = self.speech.as_ref().filter(|speech| speech.plays());
        let until = plays.and_then(|speech| Timespec::try_from(LATE.saturating_sub(speech.since.elapsed())).ok());
        let mut on = vec![PollFd::new(system, PollFlags::IN), PollFd::new(&self.maker, PollFlags::IN)];
        on.extend(self.shell.iter().map(|shell| PollFd::new(shell, PollFlags::IN)));
        on.extend(plays.iter().flat_map(|speech| &speech.speakers).map(|to| PollFd::new(to, PollFlags::IN)));
        match poll(&mut on, until.as_ref()) {
            Ok(_) | Err(Errno::INTR) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    fn update(&mut self, update: Update) {
        if let Update::Conduit { app, socket, .. } = update
            && &*app == SHELL
        {
            self.leave();
            self.shell = SpeakerEnd::try_from(socket).inspect_err(|error| eprintln!("the conduit: {error}")).ok();
        }
    }

    /// Does all there is to do for the shell. Fails if its conduit does while the shell runs: there is
    /// another only once this process starts anew.
    fn go_on(&mut self) -> io::Result<()> {
        self.maker.seen();
        match self.asked().and_then(|()| self.speak()) {
            Ok(()) => Ok(()),
            // The next one comes with a conduit of its own.
            Err(Error::Closed) => {
                self.leave();
                Ok(())
            }
            Err(error) => Err(io::Error::other(format!("the shell's conduit: {error}"))),
        }
    }

    /// The shell has gone.
    fn leave(&mut self) {
        (self.speech, self.shell) = (None, None);
        self.maker.forget();
    }

    /// Takes what the shell asked.
    fn asked(&mut self) -> Result<(), Error> {
        while let Some(shell) = &self.shell {
            match shell.try_recv() {
                Ok(None) => break,
                Ok(Some(ask)) => {
                    self.end(Said::Cut)?;
                    match ask {
                        ToSpeaker::Say { id, voice, text } => {
                            self.speech = Some(Speech::new(id, self.maker.sound(text, voice)));
                        }
                        ToSpeaker::Stop => self.maker.forget(),
                    }
                }
                Err(error @ (Error::Closed | Error::Io(_))) => return Err(error),
                Err(error) => eprintln!("from the shell: {error}"),
            }
        }
        Ok(())
    }

    fn speak(&mut self) -> Result<(), Error> {
        let Some(speech) = &mut self.speech else { return Ok(()) };
        let (id, had_begun) = (speech.id, speech.begun);
        let went = speech.go_on(&self.open);
        let begun = speech.begun;
        if begun && !had_begun {
            self.tell(id, Said::Begun)?;
        }
        match went {
            Ok(false) => Ok(()),
            Ok(true) => self.end(Said::Spoken),
            Err(error) => {
                eprintln!("a text is not said: {error}");
                self.end(if begun { Said::Cut } else { Said::Refused })
            }
        }
    }

    /// Ends the text, if there is one: it is silent before the shell hears what came of it.
    fn end(&mut self, said: Said) -> Result<(), Error> {
        self.speech.take().map_or(Ok(()), |speech| self.tell(speech.id, said))
    }

    fn tell(&self, id: u32, said: Said) -> Result<(), Error> {
        let Some(shell) = &self.shell else { return Ok(()) };
        // The socket has room for many: with it full, the shell has long stopped reading.
        match shell.try_send(&FromSpeaker { id, said })? {
            TrySend::Sent => Ok(()),
            TrySend::Full => Err(Error::Io(ErrorKind::WouldBlock.into())),
        }
    }
}

impl Speech {
    fn new(id: u32, sound: Receiver<Piece>) -> Self {
        let (piece, since) = (Vec::new(), Instant::now());
        Self { id, sound, piece, played: 0, last: false, speakers: None, begun: false, since }
    }

    /// Whether it waits for the speakers, and not for the next piece.
    fn plays(&self) -> bool {
        self.last || self.played < self.piece.len()
    }

    /// Plays on, without a wait but for the speakers to open: whether all is played. Fails if the text can't
    /// be said, or its sound not be played.
    fn go_on(&mut self, open: &Open) -> io::Result<bool> {
        if self.plays() && self.since.elapsed() >= LATE {
            return Err(io::Error::new(ErrorKind::TimedOut, "the speakers take no more"));
        }
        loop {
            if let Some(rest) = self.piece.get(self.played..).filter(|rest| !rest.is_empty()) {
                let speakers = match &mut self.speakers {
                    Some(speakers) => speakers,
                    none => {
                        let speakers = none.insert(open()?);
                        // That may have taken long, too.
                        self.since = Instant::now();
                        speakers
                    }
                };
                match speakers.write(rest)? {
                    0 => return Ok(false),
                    some => (self.played, self.since, self.begun) = (self.played + some, Instant::now(), true),
                }
                continue;
            }
            match self.sound.try_recv() {
                Ok(piece) => (self.piece, self.played, self.since) = (piece?, 0, Instant::now()),
                Err(TryRecvError::Empty) => return Ok(false),
                Err(TryRecvError::Disconnected) => {
                    self.last = true;
                    return self.speakers.as_mut().map_or(Ok(true), |speakers| speakers.is_done());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::maker::tests::{Words, text};
    use qdos::{FromUser, SystemEnd, ToUser, VERSION, apps::Name};
    use rustix::net::{AddressFamily, RecvFlags, SendFlags, SocketFlags, SocketType, recv, send, socketpair};
    use speech::speaker::{ShellEnd, Voice};
    use std::{os::fd::BorrowedFd, thread};

    fn sockets() -> (OwnedFd, OwnedFd) {
        socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None).unwrap()
    }

    /// Speakers whose other end a test holds. They take up to ten samples for each byte that it sends, and
    /// tell it how many; and one more byte says that all is played.
    struct Stand(OwnedFd);

    impl Stand {
        fn asked(&self) -> io::Result<bool> {
            match recv(&self.0, &mut [0], RecvFlags::DONTWAIT) {
                Ok((0, _)) => Err(ErrorKind::ConnectionAborted.into()),
                Ok(_) => Ok(true),
                Err(Errno::AGAIN) => Ok(false),
                Err(error) => Err(error.into()),
            }
        }
    }

    impl Speakers for Stand {
        fn write(&mut self, samples: &[i16]) -> io::Result<usize> {
            let some = if self.asked()? { samples.len().min(10) } else { 0 };
            if some > 0 {
                send(&self.0, &[some as u8], SendFlags::empty())?;
            }
            Ok(some)
        }

        fn is_done(&mut self) -> io::Result<bool> {
            self.asked()
        }
    }

    impl AsFd for Stand {
        fn as_fd(&self) -> BorrowedFd<'_> {
            self.0.as_fd()
        }
    }

    /// The process with a shell, and the other end of its speakers.
    struct Test {
        process: Process,
        shell: ShellEnd,
        speakers: OwnedFd,
    }

    impl Test {
        fn new() -> Self {
            let (theirs, speakers) = sockets();
            let open: Open = Box::new(move || Ok(Box::new(Stand(theirs.try_clone()?))));
            let mut process = Process::new(Maker::new(|| Ok(Words), REST).unwrap(), open);
            let (shell, end) = ShellEnd::pair().unwrap();
            process.shell = Some(end);
            Self { process, shell, speakers }
        }

        fn say(&self, id: u32, words: &str) {
            self.shell.send(&ToSpeaker::Say { id, voice: Voice::Plain, text: text(words) }).unwrap();
        }

        /// Goes on until the speakers got so much, for as many asks.
        fn plays(&mut self, samples: usize) {
            for _ in 0..samples / 10 {
                send(&self.speakers, &[0], SendFlags::empty()).unwrap();
                while recv(&self.speakers, &mut [0], RecvFlags::DONTWAIT).is_err() {
                    self.go_on();
                }
            }
        }

        fn go_on(&mut self) {
            // The shell stands for the system, too, from which nothing comes.
            self.process.wait(&self.shell).unwrap();
            self.process.go_on().unwrap();
        }

        /// What came of the next text.
        fn said(&mut self) -> (u32, Said) {
            loop {
                if let Some(FromSpeaker { id, said }) = self.shell.try_recv().unwrap() {
                    return (id, said);
                }
                self.go_on();
            }
        }
    }

    #[test]
    fn a_text_is_said_to_its_end() {
        let mut test = Test::new();
        test.say(1, "one two");
        test.plays(20);
        assert_eq!(test.said(), (1, Said::Begun));
        test.process.go_on().unwrap();
        assert_eq!(test.shell.try_recv().unwrap(), None, "as it still plays");
        send(&test.speakers, &[0], SendFlags::empty()).unwrap();
        assert_eq!(test.said(), (1, Said::Spoken));
        assert!(test.process.speech.is_none());
    }

    #[test]
    fn one_is_cut_by_the_next_and_by_a_stop() {
        let mut test = Test::new();
        test.say(1, "one two three");
        test.plays(10);
        test.say(2, "four five");
        assert_eq!([test.said(), test.said()], [(1, Said::Begun), (1, Said::Cut)]);
        test.plays(10);
        test.shell.send(&ToSpeaker::Stop).unwrap();
        assert_eq!([test.said(), test.said()], [(2, Said::Begun), (2, Said::Cut)]);
        assert!(test.process.speech.is_none());
        test.shell.send(&ToSpeaker::Stop).unwrap();
        test.process.go_on().unwrap();
        assert_eq!(test.shell.try_recv().unwrap(), None, "each has one end");
        // The shell goes, and what it had said ends with it.
        test.say(3, "one two three");
        test.plays(10);
        test.shell = ShellEnd::pair().unwrap().0;
        test.process.go_on().unwrap();
        assert!(test.process.speech.is_none() && test.process.shell.is_none());
    }

    #[test]
    fn what_cannot_be_said_is_refused() {
        let mut test = Test::new();
        test.say(1, "no");
        assert_eq!(test.said(), (1, Said::Refused));
        test.process.open = Box::new(|| Err(ErrorKind::NotFound.into()));
        test.say(2, "one");
        assert_eq!(test.said(), (2, Said::Refused), "without speakers");
    }

    #[test]
    fn it_does_not_wait_for_speakers_that_fail() {
        let mut test = Test::new();
        test.say(1, "one two");
        test.plays(10);
        assert_eq!(test.said(), (1, Said::Begun));
        test.process.speech.as_mut().unwrap().since = Instant::now().checked_sub(LATE).unwrap();
        assert_eq!(test.said(), (1, Said::Cut));
    }

    /// The desktop's speakers are never opened here: there is no model.
    #[test]
    fn it_serves_each_shell_until_the_system_stops() {
        let (system, app) = sockets();
        let system = SystemEnd::try_from(system).unwrap();
        let process = thread::spawn(move || run(app, PathBuf::new()));
        assert_eq!(system.recv().unwrap(), FromUser::Hello { version: VERSION });
        system.send(&ToUser::Hello { version: VERSION }).unwrap();
        assert_eq!(system.recv().unwrap(), FromUser::Ready);
        let conduit = |app: &str| {
            let (shell, socket) = sockets();
            let app = Name::try_from(app.to_owned()).unwrap();
            system.send(&ToUser::Update(Update::Conduit { app, world: false, says: false, socket })).unwrap();
            ShellEnd::try_from(shell).unwrap()
        };
        for id in [1, 2] {
            let shell = conduit(SHELL);
            assert!(matches!(conduit("notes").recv(), Err(Error::Closed)), "another app gets nothing");
            shell.send(&ToSpeaker::Say { id, voice: Voice::Plain, text: text("a try") }).unwrap();
            assert_eq!(shell.recv().unwrap(), FromSpeaker { id, said: Said::Refused });
        }
        system.send(&ToUser::Update(Update::Event(Event::System(system::Event::Stopping)))).unwrap();
        assert!(process.join().unwrap().is_ok());
    }
}
