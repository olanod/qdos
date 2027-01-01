//! The process: an app that the system starts, with the grant `speaker` and a conduit to the shell, or that a
//! desktop's window starts, with the conduit alone. Until the shell has a text for it, it waits, with no sound
//! begun and no model in memory. No text goes to a log.

use std::{
    collections::VecDeque,
    fs::File,
    io::{self, ErrorKind},
    iter::repeat_n,
    os::fd::{AsFd, OwnedFd},
    path::PathBuf,
    process::ExitCode,
    sync::mpsc::{Receiver, TryRecvError, sync_channel},
    time::{Duration, Instant},
};

use conduits::{Error, TrySend};
use cores::Work;
use qdos::{
    Event, System, Update,
    apps::SOUNDS,
    sound::{self, StreamInfo, Way},
    storage, system,
};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    io::Errno,
};
use speech::speaker::{FromSpeaker, Kept, Said, Sign, SpeakerEnd, ToSpeaker, Utterance};

use crate::{
    KEEP_SOUND_MAX, RATE, SOUND_MAX, Speaker,
    kept::{self, LONGEST, Sounds},
    maker::{Maker, Piece},
    signs,
    speakers::{self, Speakers},
};

/// The app that may have it speak, whoever else gets a conduit.
const SHELL: &str = "shell";

/// So long after the last text the model is let go of.
const REST: Duration = Duration::from_secs(120);

/// So long the speakers may take none of the sound, or not say that all is played; and so long a sign waits for them.
const LATE: Duration = Duration::from_secs(3);

/// So long after its start it waits for the storage, before it goes on without.
const STORAGE: Duration = Duration::from_secs(10);

/// So many texts wait to be kept at most.
const KEEPS: usize = 8;

/// Whose speakers it speaks through.
pub enum Through {
    /// Those that the system gives it, by its grant.
    System,
    /// Those that the user chose for their desktop, which its sound server has.
    Desktop,
}

/// Runs until the system stops, over `connection`, which the system gave the app, or the window of a desktop
/// in its place. The model is in the folder `models`. Once the shell closes its conduit, as it does when it ends or
/// takes this for hanging, it asks to be started afresh ([`qdos::RESTART`]): only then is there another conduit for
/// sure. Fails as the connection does, or the conduit of a shell that runs.
pub fn run(connection: OwnedFd, models: PathBuf, through: Through) -> Result<ExitCode, qdos::Error> {
    let system = System::connect(connection)?;
    system.ready()?;
    let (open, on_a_device): (Open, bool) = match through {
        Through::System => (|streams| first(streams, speakers::open), true),
        Through::Desktop => (|_| Ok((speakers::of_desktop()?, Duration::ZERO)), false),
    };
    let load = move || {
        // On the thread that makes the sound: the one that plays it is on any.
        if on_a_device {
            cores::keep_to(Work::Speaking);
        }
        Speaker::load(&models)
    };
    let maker = Maker::new(load, REST)?;
    let mut process = Process::new(maker, open, on_a_device);
    if on_a_device {
        let brought = File::open(SOUNDS).inspect_err(|error| {
            // Most images bring none.
            if error.kind() != ErrorKind::NotFound {
                eprintln!("the sounds of the image: {error}");
            }
        });
        process.kept = Sounds::new(brought.ok().map(OwnedFd::from));
    }
    loop {
        process.wait(&system)?;
        while let Some(update) = system.try_next()? {
            if matches!(update, Update::Event(Event::System(system::Event::Stopping))) {
                return Ok(ExitCode::SUCCESS);
            }
            process.update(update);
        }
        match process.go_on() {
            Ok(()) => {}
            Err(Error::Closed) => return Ok(ExitCode::from(qdos::RESTART)),
            Err(error) => return Err(io::Error::other(format!("the shell's conduit: {error}")).into()),
        }
    }
}

struct Process {
    maker: Maker,
    /// What opens the speakers, of the `streams` if they are the system's.
    open: Open,
    /// The speakers that the system gave, the best first.
    streams: Vec<Stream>,
    /// The conduit of the shell that runs now.
    shell: Option<SpeakerEnd>,
    speech: Option<Speech>,
    /// Whether it says only what is kept: the sound is made too slowly here to say it meanwhile.
    only_kept: bool,
    kept: Sounds,
    /// Until when the texts to keep wait for the storage, where the models are, too, and what was kept before. None
    /// once it is there, or that time is over.
    waits: Option<Instant>,
    /// The texts to keep, in their order, and the one whose sound is being made.
    keeps: VecDeque<Keep>,
    making: Option<Making>,
}

struct Keep {
    id: u32,
    what: Utterance,
}

struct Making {
    keep: Keep,
    since: Instant,
    sound: Receiver<Piece>,
    /// What came of it so far.
    made: Vec<i16>,
}

struct Stream {
    info: StreamInfo,
    file: OwnedFd,
    /// From when on what plays there is heard.
    heard: Instant,
}

/// With how long it still is until what plays there is heard.
type Opened = (Box<dyn Speakers>, Duration);
type Open = fn(&[Stream]) -> io::Result<Opened>;

/// The text that is being said, or the sign.
struct Speech {
    id: u32,
    sound: Receiver<Piece>,
    /// The piece that plays, and how much of it the speakers have.
    piece: Vec<i16>,
    played: usize,
    /// No other comes.
    last: bool,
    /// Whether it waits for the first speakers, for [`LATE`].
    waits: bool,
    /// None until there is sound; and whether they took any.
    speakers: Option<Box<dyn Speakers>>,
    begun: bool,
    /// When there was last sound for them, or they took some.
    since: Instant,
}

impl Process {
    fn new(maker: Maker, open: Open, on_a_device: bool) -> Self {
        Self {
            maker,
            open,
            streams: Vec::new(),
            shell: None,
            speech: None,
            only_kept: on_a_device,
            kept: Sounds::default(),
            waits: on_a_device.then(|| Instant::now() + STORAGE),
            keeps: VecDeque::new(),
            making: None,
        }
    }

    /// Waits until there may be something to do.
    fn wait(&self, system: &impl AsFd) -> io::Result<()> {
        // What they say while the next piece is made can wait for that.
        let plays = self.speech.as_ref().filter(|speech| speech.plays());
        let late = plays.map(|speech| LATE.saturating_sub(speech.since.elapsed()));
        let waits = self.waits.map(|until| until.saturating_duration_since(Instant::now()));
        let until = late.into_iter().chain(waits).min().and_then(|left| Timespec::try_from(left).ok());
        let mut on = vec![PollFd::new(system, PollFlags::IN), PollFd::new(&self.maker, PollFlags::IN)];
        on.extend(self.shell.iter().map(|shell| PollFd::new(shell, PollFlags::IN)));
        on.extend(plays.iter().flat_map(|speech| &speech.speakers).map(|speakers| speakers.waits()));
        match poll(&mut on, until.as_ref()) {
            Ok(_) | Err(Errno::INTR) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    fn update(&mut self, update: Update) {
        match update {
            Update::Sound { info, fd: file } if info.id.way == Way::Speaker => {
                self.streams.retain(|known| known.info.id != info.id);
                let mut heard = Instant::now();
                if info.glasses.is_some() {
                    // It doesn't say of which model they are.
                    heard += glasses::MODELS.iter().map(|model| model.silent).max().unwrap_or_default();
                }
                self.streams.push(Stream { info, file, heard });
                // The glasses' first.
                self.streams.sort_by_key(|Stream { info, .. }| (info.glasses.is_none(), info.id.card, info.id.device));
            }
            Update::Event(Event::Sound(sound::Event::Removed(id))) => self.streams.retain(|known| known.info.id != id),
            Update::Folder { folder, .. } => {
                if let Err(error) = self.kept.open(folder) {
                    eprintln!("what is made is kept only until this process ends: {error}");
                }
                self.waits = None;
            }
            // Without a folder.
            Update::Event(Event::Storage(storage::Event::Root(_))) => self.waits = None,
            // They all come again. One that plays goes on.
            Update::Lagged => self.streams.clear(),
            Update::Conduit { app, socket, .. } if &*app == SHELL => {
                // What the one before wanted goes with it.
                (self.speech, self.making) = (None, None);
                self.keeps.clear();
                self.maker.forget();
                self.shell = SpeakerEnd::try_from(socket).inspect_err(|error| eprintln!("the conduit: {error}")).ok();
            }
            _ => {}
        }
    }

    /// Does all there is to do for the shell. Fails as its conduit does.
    fn go_on(&mut self) -> Result<(), Error> {
        self.maker.seen();
        self.asked()?;
        self.speak()?;
        self.keep()
    }

    /// Takes what the shell asked.
    fn asked(&mut self) -> Result<(), Error> {
        while let Some(shell) = &self.shell {
            match shell.try_recv() {
                Ok(None) => break,
                Ok(Some(ToSpeaker::Say { id, what })) => {
                    self.end(Said::Cut)?;
                    let sound = match self.kept.sound(&kept::name(&what)) {
                        Some(sound) => whole(sound),
                        None if self.only_kept => {
                            self.tell(FromSpeaker::Said { id, said: Said::NotKept })?;
                            continue;
                        }
                        None => self.maker.sound(what.text, what.voice, SOUND_MAX),
                    };
                    self.speech = Some(Speech::new(id, sound));
                }
                Ok(Some(ToSpeaker::Sign { id, sign })) => {
                    self.end(Said::Cut)?;
                    let speech = Speech::new(id, whole(signs::sound(sign)));
                    self.speech = Some(Speech { waits: sign == Sign::On, ..speech });
                }
                Ok(Some(ToSpeaker::Stop)) => {
                    self.end(Said::Cut)?;
                    self.maker.forget();
                }
                // One that an app no longer waits for is here still.
                Ok(Some(ToSpeaker::Keep { id, .. })) if self.keeps.len() >= KEEPS => {
                    self.tell(FromSpeaker::Kept { id, kept: Kept::No })?;
                }
                Ok(Some(ToSpeaker::Keep { id, what })) => self.keeps.push_back(Keep { id, what }),
                Err(error @ (Error::Closed | Error::Io(_))) => return Err(error),
                Err(error) => eprintln!("from the shell: {error}"),
            }
        }
        Ok(())
    }

    fn speak(&mut self) -> Result<(), Error> {
        let Some(speech) = &mut self.speech else { return Ok(()) };
        let (id, had_begun) = (speech.id, speech.begun);
        let went = speech.go_on(|| (self.open)(&self.streams));
        let begun = speech.begun;
        if begun && !had_begun {
            self.tell(FromSpeaker::Said { id, said: Said::Begun })?;
        }
        match went {
            Ok(false) => Ok(()),
            Ok(true) => self.end(Said::Spoken),
            Err(error) => {
                eprintln!("a sound is not played: {error}");
                self.end(if begun { Said::Cut } else { Said::Refused })
            }
        }
    }

    /// Goes on with the texts to keep, one after the other. None begins while one is said, which may need the maker.
    fn keep(&mut self) -> Result<(), Error> {
        self.waits.take_if(|until| Instant::now() >= *until);
        while self.waits.is_none() {
            let Some(making) = &mut self.making else {
                if self.speech.is_some() {
                    break;
                }
                let Some(keep) = self.keeps.pop_front() else { break };
                if self.kept.sound(&kept::name(&keep.what)).is_some() {
                    self.tell(FromSpeaker::Kept { id: keep.id, kept: Kept::Yes })?;
                    continue;
                }
                let sound = self.maker.sound(keep.what.text.clone(), keep.what.voice, KEEP_SOUND_MAX);
                self.making = Some(Making { keep, since: Instant::now(), sound, made: Vec::new() });
                continue;
            };
            let refused = match making.sound.try_recv() {
                Ok(Ok(piece)) => {
                    making.made.extend(piece);
                    if making.made.len() <= LONGEST {
                        continue;
                    }
                    ErrorKind::FileTooLarge.into()
                }
                // One to be said took its place.
                Ok(Err(error)) if error.kind() == ErrorKind::Interrupted => {
                    let Some(making) = self.making.take() else { break };
                    self.keeps.push_front(making.keep);
                    continue;
                }
                Ok(Err(error)) => error,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) if making.made.is_empty() => {
                    io::Error::new(ErrorKind::InvalidInput, "there is nothing to hear in it")
                }
                Err(TryRecvError::Disconnected) => {
                    let Some(Making { keep, since, made, .. }) = self.making.take() else { break };
                    let (long, took) = (made.len() as f32 / RATE as f32, since.elapsed().as_secs_f32());
                    eprintln!("a sound is made: {long:.1} s, in {took:.1} s");
                    self.kept.add(kept::name(&keep.what), made);
                    self.tell(FromSpeaker::Kept { id: keep.id, kept: Kept::Yes })?;
                    continue;
                }
            };
            let id = making.keep.id;
            eprintln!("a text is not kept: {refused}");
            self.making = None;
            let kept = if refused.kind() == ErrorKind::FileTooLarge { Kept::TooLong } else { Kept::No };
            self.tell(FromSpeaker::Kept { id, kept })?;
        }
        Ok(())
    }

    /// Ends the text, if there is one: it is silent before the shell hears what came of it.
    fn end(&mut self, said: Said) -> Result<(), Error> {
        self.speech.take().map_or(Ok(()), |speech| self.tell(FromSpeaker::Said { id: speech.id, said }))
    }

    fn tell(&self, what: FromSpeaker) -> Result<(), Error> {
        let Some(shell) = &self.shell else { return Ok(()) };
        // The socket has room for many: with it full, the shell has long stopped reading.
        match shell.try_send(&what)? {
            TrySend::Sent => Ok(()),
            TrySend::Full => Err(Error::Io(ErrorKind::WouldBlock.into())),
        }
    }
}

impl Speech {
    fn new(id: u32, sound: Receiver<Piece>) -> Self {
        let (piece, since) = (Vec::new(), Instant::now());
        Self { id, sound, piece, played: 0, last: false, waits: false, speakers: None, begun: false, since }
    }

    /// Whether it waits for the speakers, and not for the next piece.
    fn plays(&self) -> bool {
        self.last || self.played < self.piece.len()
    }

    /// Plays on, without a wait but for the speakers to open: whether all is played. As long as nothing is heard there,
    /// it plays silence. Fails if the text can't be said, or its sound not be played.
    fn go_on(&mut self, open: impl Fn() -> io::Result<Opened>) -> io::Result<bool> {
        let is_late = self.since.elapsed() >= LATE;
        if is_late && self.plays() && self.speakers.is_some() {
            return Err(io::Error::new(ErrorKind::TimedOut, "the speakers take no more"));
        }
        loop {
            if let Some(rest) = self.piece.get(self.played..).filter(|rest| !rest.is_empty()) {
                let Some(speakers) = &mut self.speakers else {
                    let (speakers, silent) = match open() {
                        Err(_) if self.waits && !is_late => return Ok(false),
                        opened => opened?,
                    };
                    self.piece.splice(..0, repeat_n(0, silent.as_millis() as usize * RATE / 1000));
                    // That may have taken long, too.
                    (self.speakers, self.since) = (Some(speakers), Instant::now());
                    continue;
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

/// A sound that is all there.
fn whole(sound: Vec<i16>) -> Receiver<Piece> {
    let (gives, whole) = sync_channel(1);
    // It fails only if nobody receives.
    let _ = gives.send(Ok(sound));
    whole
}

/// The first of the `streams` that opens.
fn first(streams: &[Stream], open: fn(&OwnedFd) -> io::Result<Box<dyn Speakers>>) -> io::Result<Opened> {
    let opened = streams.iter().find_map(|Stream { info, file, heard }| {
        let speakers = open(file).inspect_err(|error| eprintln!("the speakers {}: {error}", info.id)).ok()?;
        Some((speakers, heard.saturating_duration_since(Instant::now())))
    });
    opened.ok_or_else(|| io::Error::new(ErrorKind::NotFound, "there are no speakers"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::maker::tests::{Words, text};
    use qdos::{FromUser, SystemEnd, ToUser, VERSION, apps::Name, sound::StreamId};
    use rustix::net::{AddressFamily, RecvFlags, SendFlags, SocketFlags, SocketType, recv, send, socketpair};
    use speech::speaker::{ShellEnd, Voice};
    use std::thread;

    fn what(words: &str) -> Utterance {
        Utterance { app: "notes".into(), voice: Voice::Plain, text: text(words) }
    }

    fn sockets() -> (OwnedFd, OwnedFd) {
        socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None).unwrap()
    }

    fn sound(card: u32, glasses: Option<&str>, fd: OwnedFd) -> Update {
        let id = StreamId { card, device: 0, way: Way::Speaker };
        Update::Sound { info: StreamInfo { id, glasses: glasses.map(Into::into) }, fd }
    }

    /// Speakers whose other end a test holds. They take up to ten samples for each byte that it sends, and
    /// tell it how many; and one more byte says that all is played.
    struct Stand(OwnedFd);

    impl Stand {
        /// Of a stream that is a socket.
        fn open(file: &OwnedFd) -> io::Result<Box<dyn Speakers>> {
            rustix::net::sockopt::socket_type(file)?;
            Ok(Box::new(Self(file.try_clone()?)))
        }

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
        fn waits(&self) -> PollFd<'_> {
            PollFd::new(&self.0, PollFlags::IN)
        }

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

    /// The process with a shell, and the other end of its speakers.
    struct Test {
        process: Process,
        shell: ShellEnd,
        speakers: OwnedFd,
    }

    impl Test {
        fn new() -> Self {
            let (theirs, speakers) = sockets();
            let mut process =
                Process::new(Maker::new(|| Ok(Words), REST).unwrap(), |streams| first(streams, Stand::open), false);
            process.update(sound(1, None, theirs));
            let (shell, end) = ShellEnd::pair().unwrap();
            process.shell = Some(end);
            Self { process, shell, speakers }
        }

        fn say(&self, id: u32, words: &str) {
            self.shell.send(&ToSpeaker::Say { id, what: what(words) }).unwrap();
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
                match self.shell.try_recv().unwrap() {
                    Some(FromSpeaker::Said { id, said }) => return (id, said),
                    Some(kept) => panic!("{kept:?}"),
                    None => self.go_on(),
                }
            }
        }

        fn keep(&self, id: u32, words: &str) {
            self.shell.send(&ToSpeaker::Keep { id, what: what(words) }).unwrap();
        }

        /// What came of the next text to keep.
        fn kept(&mut self) -> (u32, Kept) {
            loop {
                match self.shell.try_recv().unwrap() {
                    Some(FromSpeaker::Kept { id, kept }) => return (id, kept),
                    Some(said) => panic!("{said:?}"),
                    None => self.go_on(),
                }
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
    }

    /// Another shell has none of what the one before wanted.
    #[test]
    fn what_a_shell_wanted_goes_with_it() {
        let mut test = Test::new();
        test.say(1, "one two three");
        test.keep(2, "six");
        test.keep(3, "seven");
        test.plays(10);
        let (shell, socket) = sockets();
        let app = Name::try_from(SHELL.to_owned()).unwrap();
        test.process.update(Update::Conduit { app, world: false, says: false, socket });
        test.shell = shell.try_into().unwrap();
        test.process.go_on().unwrap();
        assert!(test.process.speech.is_none() && test.process.making.is_none() && test.process.keeps.is_empty());
        assert_eq!(test.shell.try_recv().unwrap(), None);
    }

    /// On a device only what is kept is said, there after a restart, too. None is known before the storage is.
    #[test]
    fn a_device_says_what_is_kept() {
        let folder = tempfile::tempdir().unwrap();
        let part = storage::PartInfo { name: String::new(), dev_path: String::new(), size_bytes: 0 };
        let (label, fs_uuid, mount_point) = (String::new(), String::new(), String::new());
        let root = storage::MountInfo { part, label, fs_uuid, mount_point };
        let given = || Update::Folder { root: root.clone(), folder: File::open(folder.path()).unwrap().into() };
        for start in 0..2 {
            let mut test = Test::new();
            if start == 1 {
                // Nothing can be made any more.
                test.process.maker = Maker::new(|| Err::<Words, _>(ErrorKind::NotFound.into()), REST).unwrap();
            }
            (test.process.only_kept, test.process.waits) = (true, Some(Instant::now() + STORAGE));
            test.keep(1, "one two");
            test.say(1, "one two");
            assert_eq!(test.said(), (1, Said::NotKept));
            assert_eq!((test.process.keeps.len(), test.process.making.is_none()), (1, true), "it waits");
            test.process.update(given());
            test.process.go_on().unwrap();
            assert_eq!(test.kept(), (1, Kept::Yes));
            // The same in another voice, or another text, is not.
            test.say(2, "one");
            assert_eq!(test.said(), (2, Said::NotKept));
            test.say(3, "one two");
            test.plays(20);
            send(&test.speakers, &[0], SendFlags::empty()).unwrap();
            assert_eq!([test.said(), test.said()], [(3, Said::Begun), (3, Said::Spoken)]);
        }
        // Without a folder it keeps, too.
        let mut test = Test::new();
        (test.process.only_kept, test.process.waits) = (true, Some(Instant::now() + STORAGE));
        test.keep(1, "one");
        test.process.update(Update::Event(Event::Storage(storage::Event::Root(root))));
        assert_eq!(test.kept(), (1, Kept::Yes));
    }

    /// Without storage a text to keep is answered all the same, after a while.
    #[test]
    fn a_text_to_keep_does_not_wait_for_ever() {
        let mut test = Test::new();
        test.process.waits = Some(Instant::now() + Duration::from_millis(500));
        test.keep(1, "no");
        test.process.go_on().unwrap();
        assert_eq!((test.process.keeps.len(), test.kept()), (1, (1, Kept::No)));
    }

    /// One after the other, and what is said goes first: none is lost by that, nor by a stop.
    #[test]
    fn texts_are_kept_beside_what_is_said() {
        let mut test = Test::new();
        test.keep(1, "no");
        test.keep(2, "one two three four");
        test.keep(3, "five");
        test.say(1, "six seven");
        test.shell.send(&ToSpeaker::Stop).unwrap();
        test.say(2, "eight");
        test.plays(10);
        send(&test.speakers, &[0], SendFlags::empty()).unwrap();
        assert_eq!([test.said(), test.said(), test.said()], [(1, Said::Cut), (2, Said::Begun), (2, Said::Spoken)]);
        assert_eq!([test.kept(), test.kept(), test.kept()], [(1, Kept::No), (2, Kept::Yes), (3, Kept::Yes)]);
        test.keep(4, "one two three four");
        test.process.go_on().unwrap();
        assert_eq!(test.kept(), (4, Kept::Yes));
        // Nothing is heard of this one, and more than a few do not wait.
        test.keep(5, "-");
        assert_eq!(test.kept(), (5, Kept::No));
        test.keep(5, &"a ".repeat(KEEP_SOUND_MAX));
        assert_eq!(test.kept(), (5, Kept::TooLong));
        test.process.waits = Some(Instant::now() + STORAGE);
        (0..=KEEPS as u32).for_each(|id| test.keep(id, "one"));
        assert_eq!(test.kept(), (KEEPS as u32, Kept::No));
        test.process.waits = None;
        test.process.go_on().unwrap();
        (0..KEEPS as u32).for_each(|id| assert_eq!(test.kept(), (id, Kept::Yes)));
    }

    #[test]
    fn what_cannot_be_said_is_refused() {
        let mut test = Test::new();
        test.say(1, "no");
        assert_eq!(test.said(), (1, Said::Refused));
        test.process.streams.clear();
        test.say(2, "one");
        assert_eq!(test.said(), (2, Said::Refused), "without speakers");
        test.process.update(sound(0, None, File::open("/dev/null").unwrap().into()));
        test.say(3, "one");
        assert_eq!(test.said(), (3, Said::Refused), "with none that opens");
    }

    #[test]
    fn speakers_that_go_cut_the_text_and_it_speaks_again_once_they_are_back() {
        let mut test = Test::new();
        for (id, words, played) in [(1, "one two three", 10), (2, "one", 10)] {
            test.say(id, words);
            test.plays(played);
            assert_eq!(test.said(), (id, Said::Begun));
            // They go in the middle of the first text, and as the end of the second still plays.
            let (theirs, speakers) = sockets();
            test.speakers = speakers;
            assert_eq!(test.said(), (id, Said::Cut));
            let gone = StreamId { card: 1, device: 0, way: Way::Speaker };
            test.process.update(Update::Event(Event::Sound(sound::Event::Removed(gone))));
            test.say(10 + id, "one");
            assert_eq!(test.said(), (10 + id, Said::Refused));
            test.process.update(sound(1, None, theirs));
        }
        test.say(3, "one");
        test.plays(10);
        send(&test.speakers, &[0], SendFlags::empty()).unwrap();
        assert_eq!([test.said(), test.said()], [(3, Said::Begun), (3, Said::Spoken)]);
    }

    #[test]
    fn the_glasses_speakers_go_first() {
        let mut test = Test::new();
        let (theirs, glasses) = sockets();
        test.process.update(sound(2, Some("1-1"), theirs));
        test.speakers = glasses;
        // It only plays, and so is none of its own.
        let microphone = StreamId { card: 0, device: 0, way: Way::Microphone };
        let info = StreamInfo { id: microphone, glasses: Some("1-1".into()) };
        test.process.update(Update::Sound { info, fd: File::open("/dev/null").unwrap().into() });
        assert_eq!(test.process.streams.len(), 2);
        test.say(1, "one");
        test.plays(10);
        assert_eq!(test.said(), (1, Said::Begun));
    }

    /// Whatever plays first in glasses that have just come, it is led by silence until they are heard.
    #[test]
    fn nothing_is_lost_in_glasses_that_have_just_come() {
        let (none, some, full) = (Duration::ZERO, Duration::from_secs(1), glasses::MODELS[0].silent);
        let its = Some("1-1");
        let cases = [(None, none, none), (its, none, full), (its, some, full - some), (its, full, none)];
        for (glasses, ago, left) in cases {
            for (wants, plays) in [
                (ToSpeaker::Say { id: 1, what: what("one") }, vec![3; 10]),
                (ToSpeaker::Sign { id: 1, sign: Sign::On }, signs::sound(Sign::On)),
            ] {
                let mut test = Test::new();
                test.process.streams.clear();
                let (theirs, _speakers) = sockets();
                let came = Instant::now();
                test.process.update(sound(1, glasses, theirs));
                test.process.streams[0].heard -= ago;
                test.shell.send(&wants).unwrap();
                while test.process.speech.as_ref().is_none_or(|speech| speech.speakers.is_none()) {
                    test.go_on();
                }
                let silence = test.process.speech.unwrap().piece.strip_suffix(&plays[..]).unwrap().to_vec();
                assert!(silence.iter().all(|sample| *sample == 0));
                // To the millisecond, and less what this took.
                let least = left.saturating_sub(came.elapsed() + Duration::from_millis(1));
                let silence = Duration::from_secs_f64(silence.len() as f64 / RATE as f64);
                assert!((least..=left).contains(&silence), "{silence:?} of {left:?}");
            }
        }
    }

    /// It cuts what is said, and needs neither a model nor a sound that is kept.
    #[test]
    fn a_sign_is_played_in_place_of_a_text() {
        let mut test = Test::new();
        test.say(1, "one two three");
        test.plays(10);
        test.process.only_kept = true;
        for (id, sign) in [(2, Sign::Off), (3, Sign::On)] {
            test.shell.send(&ToSpeaker::Sign { id, sign }).unwrap();
            test.plays(signs::sound(sign).len());
            if id == 2 {
                assert_eq!([test.said(), test.said()], [(1, Said::Begun), (1, Said::Cut)]);
            }
            send(&test.speakers, &[0], SendFlags::empty()).unwrap();
            assert_eq!([test.said(), test.said()], [(id, Said::Begun), (id, Said::Spoken)]);
        }
    }

    /// Glasses that come late aren't greeted any more, and as the device ends nobody waits for some.
    #[test]
    fn only_the_sign_that_it_begins_waits_for_speakers() {
        let mut test = Test::new();
        test.process.streams.clear();
        test.shell.send(&ToSpeaker::Sign { id: 1, sign: Sign::Off }).unwrap();
        assert_eq!(test.said(), (1, Said::Refused));
        for (id, comes) in [(2, true), (3, false)] {
            test.shell.send(&ToSpeaker::Sign { id, sign: Sign::On }).unwrap();
            test.process.go_on().unwrap();
            assert_eq!(test.shell.try_recv().unwrap(), None, "it waits");
            let (theirs, speakers) = sockets();
            if comes {
                test.process.update(sound(1, None, theirs));
                test.speakers = speakers;
                test.process.go_on().unwrap();
                test.plays(10);
                assert_eq!(test.said(), (id, Said::Begun));
                test.shell.send(&ToSpeaker::Stop).unwrap();
                assert_eq!(test.said(), (id, Said::Cut));
                test.process.streams.clear();
            } else {
                test.process.speech.as_mut().unwrap().since = Instant::now().checked_sub(LATE).unwrap();
                assert_eq!(test.said(), (id, Said::Refused));
            }
        }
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

    #[test]
    fn that_there_are_no_speakers_is_told_from_some_that_take_no_more() {
        let none = || first(&[], speakers::open);
        let why = |speech: &mut Speech| {
            speech.since = Instant::now().checked_sub(LATE).unwrap();
            speech.go_on(none).err().unwrap().to_string()
        };
        let mut waits = Speech { waits: true, ..Speech::new(1, whole(vec![1])) };
        assert!(!waits.go_on(none).unwrap());
        assert_eq!(why(&mut waits), "there are no speakers");

        let (theirs, _speakers) = sockets();
        let mut takes_none = Speech::new(1, whole(vec![1]));
        assert!(!takes_none.go_on(|| Ok((Stand::open(&theirs)?, Duration::ZERO))).unwrap());
        assert_eq!(why(&mut takes_none), "the speakers take no more");
    }

    #[test]
    fn it_serves_a_shell_until_that_goes_or_the_system_stops() {
        for stops in [true, false] {
            let (system, app) = sockets();
            let system = SystemEnd::try_from(system).unwrap();
            let process = thread::spawn(move || run(app, PathBuf::new(), Through::System));
            assert_eq!(system.recv().unwrap(), FromUser::Hello { version: VERSION });
            system.send(&ToUser::Hello { version: VERSION }).unwrap();
            assert_eq!(system.recv().unwrap(), FromUser::Ready);
            let conduit = |app: &str| {
                let (shell, socket) = sockets();
                let app = Name::try_from(app.to_owned()).unwrap();
                system.send(&ToUser::Update(Update::Conduit { app, world: false, says: false, socket })).unwrap();
                ShellEnd::try_from(shell).unwrap()
            };
            let shell = conduit(SHELL);
            assert!(matches!(conduit("notes").recv(), Err(Error::Closed)), "another app gets nothing");
            shell.send(&ToSpeaker::Say { id: 1, what: what("a try") }).unwrap();
            assert_eq!(shell.recv().unwrap(), FromSpeaker::Said { id: 1, said: Said::NotKept });
            let ends = if stops {
                system.send(&ToUser::Update(Update::Event(Event::System(system::Event::Stopping)))).unwrap();
                ExitCode::SUCCESS
            } else {
                drop(shell);
                ExitCode::from(qdos::RESTART)
            };
            assert_eq!(process.join().unwrap().unwrap(), ends);
        }
    }
}
