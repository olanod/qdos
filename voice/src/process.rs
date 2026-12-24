//! The process: an app that the system starts, with the grant `microphone` and a conduit
//! to the shell. Until the shell asks it waits, with no microphone open and no model in memory.

use std::{
    io,
    os::fd::{AsFd, OwnedFd},
    path::PathBuf,
};

use qdos::{
    Event, System, Update,
    sound::{self, StreamInfo},
    system,
};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    io::Errno,
};
use speech::VoiceEnd;

use crate::{
    conversation::Conversation,
    microphone::{self, LATE, Microphone},
};

/// Runs until the system stops, over `connection`, which the system gave the app. The models
/// are in `folder`, each in one named after it.
pub fn run(connection: OwnedFd, folder: PathBuf) -> Result<(), qdos::Error> {
    let system = System::connect(connection)?;
    system.ready()?;
    let mut process = Process { folder, open: microphone::open, streams: Vec::new(), shell: None };
    loop {
        process.wait(&system)?;
        while let Some(update) = system.try_next()? {
            if matches!(update, Update::Event(Event::System(system::Event::Stopping))) {
                return Ok(());
            }
            process.update(update);
        }
        process.go_on();
    }
}

struct Process {
    folder: PathBuf,
    /// What makes a stream a microphone.
    open: Open,
    /// The microphones there are, the best first.
    streams: Vec<(StreamInfo, OwnedFd)>,
    shell: Option<Shell>,
}

type Open = fn(&OwnedFd) -> io::Result<Box<dyn Microphone>>;

/// The shell that runs now: the conversation with it, and the microphone that is open for it.
struct Shell {
    conversation: Conversation,
    /// With the id of the `Listen` it is open for.
    microphone: Option<(u32, Box<dyn Microphone>)>,
}

impl Process {
    /// Waits until there may be something to do.
    fn wait(&mut self, system: &impl AsFd) -> io::Result<()> {
        let rests = self.shell.as_mut().and_then(|shell| shell.conversation.rest());
        let microphone = self.shell.as_ref().and_then(|shell| shell.microphone.as_ref()).map(|(_, open)| open);
        // A microphone that gives nothing wakes nobody, and is to be closed.
        let late = microphone.map(|_| LATE);
        let until = rests.into_iter().chain(late).min().and_then(|left| Timespec::try_from(left).ok());
        let mut on = vec![PollFd::new(system, PollFlags::IN)];
        on.extend(self.shell.iter().map(|shell| PollFd::new(&shell.conversation, PollFlags::IN)));
        on.extend(microphone.map(|microphone| PollFd::new(microphone, PollFlags::IN)));
        match poll(&mut on, until.as_ref()) {
            Ok(_) | Err(Errno::INTR) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    fn update(&mut self, update: Update) {
        match update {
            Update::Sound { info, fd } => {
                self.streams.retain(|(known, _)| known.id != info.id);
                self.streams.push((info, fd));
                // The glasses' first.
                self.streams.sort_by_key(|(info, _)| (info.glasses.is_none(), info.id.card, info.id.device));
            }
            Update::Event(Event::Sound(sound::Event::Removed(id))) => self.streams.retain(|(info, _)| info.id != id),
            // They all come again. One that is open stays so.
            Update::Lagged => self.streams.clear(),
            Update::Conduit { socket, .. } => {
                let shell = VoiceEnd::try_from(socket).inspect_err(|error| eprintln!("the conduit: {error}")).ok();
                let talk = |shell| Conversation::new(shell, self.folder.clone());
                self.shell = shell.map(|shell| Shell { conversation: talk(shell), microphone: None });
            }
            _ => {}
        }
    }

    /// Does all there is to do for the shell.
    fn go_on(&mut self) {
        if let Some(shell) = &mut self.shell
            && let Err(error) = shell.serve(&self.streams, self.open)
        {
            eprintln!("the shell: {error}");
            self.shell = None;
        }
    }
}

impl Shell {
    /// The `Listen` that the microphone is open for.
    fn open_for(&self) -> Option<u32> {
        self.microphone.as_ref().map(|(id, _)| *id)
    }

    /// Does what the shell asked and hears what was said since the last call, with a
    /// microphone open just while the shell wants it; and again, while it asked anew meanwhile.
    fn serve(&mut self, streams: &[(StreamInfo, OwnedFd)], open: Open) -> Result<(), conduits::Error> {
        loop {
            self.conversation.asked()?;
            let listens = self.conversation.listens();
            if self.open_for() != listens {
                // Opened anew, as what the driver still holds is of the time before. Closed first:
                // both are one open file, and the older one's end would stop the newer.
                self.microphone = None;
                self.microphone = listens.and_then(|id| Some((id, first(streams, open)?)));
            }
            match self.microphone.as_mut().map(|(_, microphone)| microphone.read()) {
                Some(Ok(sound)) => self.conversation.heard(&sound)?,
                Some(Err(error)) => {
                    eprintln!("the microphone: {error}");
                    self.microphone = None;
                    self.conversation.no_microphone()?;
                }
                None if listens.is_some() => self.conversation.no_microphone()?,
                None => {}
            }
            if self.conversation.listens().is_none() {
                self.microphone = None;
                self.conversation.closed()?;
            }
            if self.conversation.listens() == self.open_for() {
                return Ok(());
            }
        }
    }
}

/// The first of the `streams` that opens.
fn first(streams: &[(StreamInfo, OwnedFd)], open: Open) -> Option<Box<dyn Microphone>> {
    let say = |info: &StreamInfo, error: &io::Error| eprintln!("the microphone {}: {error}", info.id);
    streams.iter().find_map(|(info, file)| open(file).inspect_err(|error| say(info, error)).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AT_ONCE, engine::Engine, fake};
    use qdos::{
        FromUser, SystemEnd, ToUser, VERSION,
        apps::Name,
        sound::{StreamId, Way},
    };
    use rustix::net::{AddressFamily, RecvFlags, SendFlags, SocketFlags, SocketType, recv, send, socketpair};
    use speech::{Heard, Language, NoText, ShellEnd, ToVoice};
    use std::{fs::File, os::fd::BorrowedFd, thread};
    use tempfile::TempDir;

    fn sockets() -> (OwnedFd, OwnedFd) {
        socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None).unwrap()
    }

    fn stream(card: u32, glasses: Option<&str>) -> StreamInfo {
        StreamInfo { id: StreamId { card, device: 0, way: Way::Microphone }, glasses: glasses.map(Into::into) }
    }

    fn listen(id: u32) -> ToVoice {
        ToVoice::Listen { id, language: Language::ENGLISH }
    }

    /// A microphone whose other end a test holds: it is told `o` and `c` as this opens and closes,
    /// and sends half a second of the clip, by its number.
    struct Stand(OwnedFd);

    impl Stand {
        fn open(file: &OwnedFd) -> io::Result<Box<dyn Microphone>> {
            send(file, b"o", SendFlags::empty())?;
            Ok(Box::new(Self(file.try_clone()?)))
        }
    }

    impl Microphone for Stand {
        fn read(&mut self) -> io::Result<Vec<f32>> {
            let mut nth = [0];
            match recv(&self.0, &mut nth, RecvFlags::DONTWAIT) {
                Ok(_) => {
                    let sound = [fake::clip("en"), fake::silence(2.0)].concat();
                    Ok(sound.chunks(AT_ONCE).nth(nth[0].into()).unwrap().to_vec())
                }
                Err(Errno::AGAIN) => Ok(Vec::new()),
                Err(error) => Err(error.into()),
            }
        }
    }

    impl AsFd for Stand {
        fn as_fd(&self) -> BorrowedFd<'_> {
            self.0.as_fd()
        }
    }

    impl Drop for Stand {
        fn drop(&mut self) {
            send(&self.0, b"c", SendFlags::empty()).unwrap();
        }
    }

    /// A process with a model of the tests and one stream, and the shell's end.
    fn process(open: Open, stream_file: OwnedFd) -> (Process, ShellEnd, TempDir) {
        let (shell, voice) = ShellEnd::pair().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let engine = Engine::with(folder.path(), fake::model(folder.path(), &["▁hello"], false));
        let serves = Shell { conversation: Conversation::with(voice, engine), microphone: None };
        let streams = vec![(stream(0, None), stream_file)];
        (Process { folder: PathBuf::new(), open, streams, shell: Some(serves) }, shell, folder)
    }

    #[test]
    fn it_serves_each_shell_until_the_system_stops() {
        let (system, app) = sockets();
        let system = SystemEnd::try_from(system).unwrap();
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().into();
        let process = thread::spawn(move || run(app, path));
        assert_eq!(system.recv().unwrap(), FromUser::Hello { version: VERSION });
        system.send(&ToUser::Hello { version: VERSION }).unwrap();
        assert_eq!(system.recv().unwrap(), FromUser::Ready);
        for id in [1, 2] {
            let (shell, socket) = sockets();
            let shell = ShellEnd::try_from(shell).unwrap();
            let app = Name::try_from("shell".to_owned()).unwrap();
            system.send(&ToUser::Update(Update::Conduit { app, world: false, socket })).unwrap();
            shell.send(&listen(id)).unwrap();
            let answer = shell.recv().unwrap();
            assert_eq!((answer.id, answer.heard), (id, Heard::Ended(Err(NoText::NoModel))));
        }
        system.send(&ToUser::Update(Update::Event(Event::System(system::Event::Stopping)))).unwrap();
        assert!(process.join().unwrap().is_ok());
    }

    /// The microphone is open just while the shell wants it: opened anew for each `Listen`, and
    /// closed before the shell is told that it is, or as the shell goes.
    #[test]
    fn the_microphone_is_open_no_longer_than_the_shell_wants() {
        let (theirs, ours) = sockets();
        let (mut process, shell, _folder) = process(Stand::open, theirs);
        let told = || {
            let mut byte = [0];
            recv(&ours, &mut byte, RecvFlags::DONTWAIT).map(|_| byte[0] as char)
        };
        process.go_on();
        assert_eq!(told(), Err(Errno::AGAIN), "before any ask");
        shell.send(&listen(1)).unwrap();
        process.go_on();
        assert_eq!((told(), told()), (Ok('o'), Err(Errno::AGAIN)));
        shell.send(&listen(2)).unwrap();
        process.go_on();
        assert_eq!((told(), told(), told()), (Ok('c'), Ok('o'), Err(Errno::AGAIN)));
        thread::scope(|scope| {
            let hears = scope.spawn(|| {
                while shell.recv().unwrap().heard != Heard::Closed {}
                assert_eq!((told(), told()), (Ok('c'), Err(Errno::AGAIN)));
                assert!(matches!(shell.recv().unwrap().heard, Heard::Ended(Ok(_))));
            });
            // The clip and the pause.
            for nth in 0..8 {
                send(&ours, &[nth], SendFlags::empty()).unwrap();
                process.wait(&ours).unwrap();
                process.go_on();
            }
            hears.join().unwrap();
        });
        shell.send(&listen(3)).unwrap();
        process.go_on();
        drop(shell);
        process.go_on();
        assert!(process.shell.is_none());
        assert_eq!((told(), told()), (Ok('o'), Ok('c')));
    }

    #[test]
    fn a_stream_that_does_not_open_is_no_microphone() {
        let (mut process, shell, _folder) = process(microphone::open, File::open("/dev/null").unwrap().into());
        shell.send(&listen(1)).unwrap();
        process.go_on();
        assert_eq!(shell.recv().unwrap().heard, Heard::Ended(Err(NoText::NoMicrophone)));
        assert!(process.shell.is_some_and(|shell| shell.microphone.is_none()));
    }

    #[test]
    fn the_glasses_microphone_is_the_first() {
        let file = || File::open("/dev/null").unwrap().into();
        let (mut process, _shell, _folder) = process(microphone::open, file());
        let cards = |process: &Process| process.streams.iter().map(|(info, _)| info.id.card).collect::<Vec<_>>();
        for (card, glasses) in [(2, None), (0, None), (3, Some("1-1"))] {
            process.update(Update::Sound { info: stream(card, glasses), fd: file() });
        }
        assert_eq!(cards(&process), [3, 0, 2]);
        process.update(Update::Event(Event::Sound(sound::Event::Removed(stream(3, None).id))));
        assert_eq!(cards(&process), [0, 2]);
        process.update(Update::Lagged);
        assert_eq!(cards(&process), [0; 0]);
    }
}
