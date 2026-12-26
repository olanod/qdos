//! The process: an app that the system starts, with the grant `microphone` and a conduit
//! to the shell, or that a desktop's window starts, with the conduit alone. Until the shell
//! asks it waits, with no microphone open and no model in memory.

use std::{
    io,
    os::fd::{AsFd, OwnedFd},
    path::PathBuf,
};

use cores::Work;
use qdos::{
    Event, System, Update,
    sound::{self, StreamInfo, Way},
    system,
};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    io::Errno,
};
use speech::VoiceEnd;

use crate::{
    conversation::{Conversation, LATE},
    microphone::{self, Microphone},
};

/// The app that may hear what the microphone does, whoever else a distro gives a conduit.
const SHELL: &str = "shell";

/// Whose microphones it hears with.
pub enum Microphones {
    /// Those that the system gives it, by its grant.
    System,
    /// The one that the user chose for their desktop, which its sound server has.
    Desktop,
}

/// Runs until the system stops, over `connection`, which the system gave the app, or the window of
/// a desktop in its place. The models are in `folder`, each in one named after it. Fails as the
/// connection does, or the conduit of a shell that runs.
pub fn run(connection: OwnedFd, folder: PathBuf, microphones: Microphones) -> Result<(), qdos::Error> {
    let system = System::connect(connection)?;
    system.ready()?;
    let open: Open = match microphones {
        Microphones::System => {
            cores::keep_to(Work::Hearing);
            |streams| first(streams, microphone::open)
        }
        Microphones::Desktop => |_| {
            microphone::of_desktop().inspect_err(|error| eprintln!("the desktop's microphone: {error}")).ok()
        },
    };
    let mut process = Process { folder, open, streams: Vec::new(), conversation: None };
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
    folder: PathBuf,
    /// What opens a microphone, of the `streams` if it is one of the system's.
    open: Open,
    /// The microphones that the system gave, the best first.
    streams: Vec<Stream>,
    /// With the shell that runs now.
    conversation: Option<Conversation>,
}

type Stream = (StreamInfo, OwnedFd);
type Open = fn(&[Stream]) -> Option<Box<dyn Microphone>>;

impl Process {
    /// Waits until there may be something to do.
    fn wait(&mut self, system: &impl AsFd) -> io::Result<()> {
        let rests = self.conversation.as_mut().and_then(Conversation::rest);
        let microphone = self.conversation.as_ref().and_then(Conversation::microphone);
        // A microphone that gives nothing wakes nobody, and is to be closed.
        let late = microphone.map(|_| LATE);
        let until = rests.into_iter().chain(late).min().and_then(|left| Timespec::try_from(left).ok());
        let mut on = vec![PollFd::new(system, PollFlags::IN)];
        on.extend(self.conversation.iter().map(|conversation| PollFd::new(conversation, PollFlags::IN)));
        on.extend(microphone.iter().map(|microphone| PollFd::new(microphone, PollFlags::IN)));
        match poll(&mut on, until.as_ref()) {
            Ok(_) | Err(Errno::INTR) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    fn update(&mut self, update: Update) {
        match update {
            Update::Sound { info, fd } if info.id.way == Way::Microphone => {
                self.streams.retain(|(known, _)| known.id != info.id);
                self.streams.push((info, fd));
                // The glasses' first.
                self.streams.sort_by_key(|(info, _)| (info.glasses.is_none(), info.id.card, info.id.device));
            }
            Update::Event(Event::Sound(sound::Event::Removed(id))) => self.streams.retain(|(info, _)| info.id != id),
            // They all come again. One that is open stays so.
            Update::Lagged => self.streams.clear(),
            Update::Conduit { app, socket, .. } if &*app == SHELL => {
                let shell = VoiceEnd::try_from(socket).inspect_err(|error| eprintln!("the conduit: {error}")).ok();
                self.conversation = shell.map(|shell| Conversation::new(shell, self.folder.clone()));
            }
            _ => {}
        }
    }

    /// Does all there is to do for the shell. Fails if its conduit does while the shell runs:
    /// there is another only once this process starts anew.
    fn go_on(&mut self) -> io::Result<()> {
        let Some(conversation) = &mut self.conversation else { return Ok(()) };
        match conversation.go_on(|| (self.open)(&self.streams)) {
            Ok(()) => Ok(()),
            // The next one comes with a conduit of its own.
            Err(conduits::Error::Closed) => {
                self.conversation = None;
                Ok(())
            }
            Err(error) => Err(io::Error::other(format!("the shell's conduit: {error}"))),
        }
    }
}

/// The first of the `streams` that opens.
fn first(streams: &[Stream], open: fn(&OwnedFd) -> io::Result<Box<dyn Microphone>>) -> Option<Box<dyn Microphone>> {
    let say = |info: &StreamInfo, error: &io::Error| eprintln!("the microphone {}: {error}", info.id);
    streams.iter().find_map(|(info, file)| open(file).inspect_err(|error| say(info, error)).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AT_ONCE, RATE, engine::Engine, fake, microphone::Desktop};
    use qdos::{
        FromUser, SystemEnd, ToUser, VERSION,
        apps::Name,
        sound::StreamId,
    };
    use rustix::net::{AddressFamily, RecvFlags, SendFlags, SocketFlags, SocketType, recv, send, socketpair};
    use speech::{Heard, Language, Stopped, ShellEnd, ToVoice};
    use std::{
        fs::File,
        io::{Read, Write},
        os::{
            fd::BorrowedFd,
            unix::net::{UnixListener, UnixStream},
        },
        thread,
        time::Duration,
    };
    use tempfile::TempDir;

    fn sockets() -> (OwnedFd, OwnedFd) {
        socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None).unwrap()
    }

    fn sound(card: u32, glasses: Option<&str>, fd: OwnedFd) -> Update {
        let id = StreamId { card, device: 0, way: Way::Microphone };
        Update::Sound { info: StreamInfo { id, glasses: glasses.map(Into::into) }, fd }
    }

    fn no_stream() -> OwnedFd {
        File::open("/dev/null").unwrap().into()
    }

    fn conduit(app: &str) -> (Update, ShellEnd) {
        let (shell, socket) = sockets();
        let app = Name::try_from(app.to_owned()).unwrap();
        (Update::Conduit { app, world: false, says: false, socket }, ShellEnd::try_from(shell).unwrap())
    }

    /// What comes to it, or `None` if nothing does for long.
    fn hears(shell: &ShellEnd) -> Result<Option<Heard>, conduits::Error> {
        poll(&mut [PollFd::new(shell, PollFlags::IN)], Some(&Timespec { tv_sec: 10, tv_nsec: 0 })).unwrap();
        Ok(shell.try_recv()?.map(|answer| answer.heard))
    }

    /// The last that came to it.
    fn last(shell: &ShellEnd) -> Option<Heard> {
        std::iter::from_fn(|| shell.try_recv().unwrap()).last().map(|answer| answer.heard)
    }

    /// Whether a sentence has come, up to now.
    fn has_sentence(shell: &ShellEnd) -> bool {
        std::iter::from_fn(|| shell.try_recv().unwrap()).any(|answer| matches!(answer.heard, Heard::Sentence(Some(_))))
    }

    fn listen(id: u32) -> ToVoice {
        ToVoice::Listen { id, language: Language::ENGLISH }
    }

    /// A microphone on a socket, whose other end a test holds. That gets a byte as this opens, and
    /// sends another for each half second there is.
    struct Stand(OwnedFd, Vec<f32>);

    impl Stand {
        fn open(file: &OwnedFd) -> io::Result<Box<dyn Microphone>> {
            send(file, &[0], SendFlags::empty())?;
            Ok(Box::new(Self(file.try_clone()?, [fake::clip("en"), fake::silence(4.0)].concat())))
        }
    }

    impl Microphone for Stand {
        fn read(&mut self) -> Result<Vec<f32>, Stopped> {
            match recv(&self.0, &mut [0], RecvFlags::DONTWAIT) {
                Ok(_) => Ok(self.1.drain(..AT_ONCE).collect()),
                Err(Errno::AGAIN) => Ok(Vec::new()),
                Err(_) => Err(Stopped::NoMicrophone),
            }
        }
    }

    impl AsFd for Stand {
        fn as_fd(&self) -> BorrowedFd<'_> {
            self.0.as_fd()
        }
    }

    fn process() -> Process {
        let open: Open = |streams| first(streams, Stand::open);
        Process { folder: PathBuf::new(), open, streams: Vec::new(), conversation: None }
    }

    /// One with a model of the tests, and the shell's end.
    fn with_a_shell() -> (Process, ShellEnd, TempDir) {
        let (shell, voice) = ShellEnd::pair().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let engine = Engine::with(folder.path(), fake::model(folder.path(), &["▁hello"], false));
        (Process { conversation: Some(Conversation::with(voice, engine)), ..process() }, shell, folder)
    }

    #[test]
    fn it_serves_each_shell_until_the_system_stops() {
        let (system, app) = sockets();
        let system = SystemEnd::try_from(system).unwrap();
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().into();
        let process = thread::spawn(move || run(app, path, Microphones::System));
        assert_eq!(system.recv().unwrap(), FromUser::Hello { version: VERSION });
        system.send(&ToUser::Hello { version: VERSION }).unwrap();
        assert_eq!(system.recv().unwrap(), FromUser::Ready);
        for id in [1, 2] {
            let (update, shell) = conduit("shell");
            system.send(&ToUser::Update(update)).unwrap();
            // Another app gets nothing, and takes nothing from the shell.
            let (update, notes) = conduit("notes");
            system.send(&ToUser::Update(update)).unwrap();
            assert!(matches!(hears(&notes), Err(conduits::Error::Closed)));
            shell.send(&listen(id)).unwrap();
            assert_eq!(hears(&shell).unwrap(), Some(Heard::Ended(Err(Stopped::NotSetUp))));
        }
        system.send(&ToUser::Update(Update::Event(Event::System(system::Event::Stopping)))).unwrap();
        assert!(process.join().unwrap().is_ok());
    }

    #[test]
    fn it_hears_with_the_first_stream_that_opens() {
        let (mut process, shell, _folder) = with_a_shell();
        let (theirs, ours) = sockets();
        process.update(sound(0, None, theirs));
        process.update(sound(1, Some("1-1"), no_stream()));
        let opened = || recv(&ours, &mut [0], RecvFlags::DONTWAIT).is_ok();
        process.go_on().unwrap();
        assert!(!opened(), "before any ask");
        shell.send(&listen(1)).unwrap();
        process.go_on().unwrap();
        assert!(opened() && !opened());
        // The clip and the pause.
        while !has_sentence(&shell) {
            send(&ours, &[0], SendFlags::empty()).unwrap();
            process.wait(&ours).unwrap();
            process.go_on().unwrap();
        }
        shell.send(&ToVoice::Finish { id: 1 }).unwrap();
        process.go_on().unwrap();
        assert_eq!(last(&shell), Some(Heard::Ended(Ok(()))));
        // Without it only the other is left.
        process.streams.pop();
        shell.send(&listen(2)).unwrap();
        process.go_on().unwrap();
        assert_eq!(shell.recv().unwrap().heard, Heard::Ended(Err(Stopped::NoMicrophone)));
    }

    /// What a desktop's sound server sends: words, or the sound of a stream.
    fn message(channel: u32, bytes: &[u8]) -> Vec<u8> {
        [&[bytes.len() as u32, channel, 0, 0, 0].map(u32::to_be_bytes).concat(), bytes].concat()
    }

    /// Lets the next program in at `server`, and opens its stream, the number 7, once `asked` is done.
    fn opens(server: &UnixListener, asked: impl FnOnce()) -> UnixStream {
        let (mut stream, _) = server.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let numbers = |numbers: &[u32]| -> Vec<u8> {
            numbers.iter().flat_map(|number| [&b"L"[..], &number.to_be_bytes()].concat()).collect()
        };
        let ask = |stream: &mut UnixStream| {
            let mut header = [0; 20];
            stream.read_exact(&mut header).unwrap();
            let length = u32::from_be_bytes(*header.first_chunk().unwrap());
            stream.read_exact(&mut vec![0; length as usize]).unwrap();
        };
        for answer in [numbers(&[2, 0, 35]), numbers(&[2, 1])] {
            ask(&mut stream);
            stream.write_all(&message(u32::MAX, &answer)).unwrap();
        }
        ask(&mut stream);
        asked();
        // It keeps 2 s, of 16 000 samples a second.
        let format = b"a\x03\x01\0\0\x3e\x80";
        let answer = [&numbers(&[2, 2, 7, 1, 64_000, 640]), &format[..]].concat();
        stream.write_all(&message(u32::MAX, &answer)).unwrap();
        stream
    }

    /// A server of its own, never the one of who runs this.
    #[test]
    fn it_hears_with_the_desktops_microphone() {
        let (process, shell, folder) = with_a_shell();
        let path = folder.path().join("native");
        let server = UnixListener::bind(&path).unwrap();
        let open = || -> Option<Box<dyn Microphone>> {
            Some(Box::new(Desktop(pulse::Recorder::start_at(&path, "a try", RATE as u32).unwrap())))
        };
        let sound: Vec<u8> = [fake::clip("en"), fake::silence(4.0)]
            .concat()
            .iter()
            .flat_map(|sample| ((sample * 32768.0) as i16).to_le_bytes())
            .collect();
        thread::scope(|scope| {
            // Should this fail, it closes the stream that the server's thread writes to.
            let mut conversation = process.conversation.unwrap();
            let stream = scope.spawn(|| {
                let mut stream = opens(&server, || {});
                // It may be closed before the end of the quiet.
                sound.chunks(640).take_while(|some| stream.write_all(&message(7, some)).is_ok()).count();
                stream
            });
            shell.send(&listen(1)).unwrap();
            conversation.go_on(open).unwrap();
            while !has_sentence(&shell) {
                conversation.go_on(open).unwrap();
            }
            shell.send(&ToVoice::Finish { id: 1 }).unwrap();
            conversation.go_on(open).unwrap();
            assert_eq!(last(&shell), Some(Heard::Ended(Ok(()))));
            stream.join().unwrap();
            // The user cancels while the server takes its time to open the next one.
            let stream = scope.spawn(|| opens(&server, || shell.send(&ToVoice::Cancel { id: 2 }).unwrap()));
            shell.send(&listen(2)).unwrap();
            conversation.go_on(open).unwrap();
            let mut stream = stream.join().unwrap();
            conversation.go_on(open).unwrap();
            assert_eq!(shell.recv().unwrap().heard, Heard::Ended(Err(Stopped::Cancelled)));
            // It is closed already.
            stream.set_nonblocking(true).unwrap();
            assert_eq!(stream.read(&mut [0]).unwrap(), 0);
        });
    }

    /// The system makes a new conduit once one of its two ends starts anew.
    #[test]
    fn it_outlives_the_shell_but_not_its_conduit() {
        let (mut process, shell, _folder) = with_a_shell();
        drop(shell);
        process.go_on().unwrap();
        assert!(process.conversation.is_none());
        let (mut process, shell, _folder) = with_a_shell();
        // It reads no answer.
        let fails = (0..100_000).any(|id| {
            shell.send(&listen(id)).unwrap();
            process.go_on().is_err()
        });
        assert!(fails);
    }

    #[test]
    fn the_glasses_microphone_is_the_first() {
        let mut process = process();
        let cards = |process: &Process| process.streams.iter().map(|(info, _)| info.id.card).collect::<Vec<_>>();
        for (card, glasses) in [(2, None), (0, None), (3, Some("1-1")), (0, None)] {
            process.update(sound(card, glasses, no_stream()));
        }
        let speaker = StreamId { card: 4, device: 0, way: Way::Speaker };
        process.update(Update::Sound { info: StreamInfo { id: speaker, glasses: None }, fd: no_stream() });
        assert_eq!(cards(&process), [3, 0, 2]);
        let id = StreamId { card: 3, device: 0, way: Way::Microphone };
        process.update(Update::Event(Event::Sound(sound::Event::Removed(id))));
        assert_eq!(cards(&process), [0, 2]);
        process.update(Update::Lagged);
        assert_eq!(cards(&process), [0; 0]);
    }
}
