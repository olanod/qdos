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

use crate::{
    conversation::Conversation,
    microphone::{LATE, Microphone},
};

/// Runs until the system stops, over `connection`, which the system gave the app. The models
/// are in `folder`, each in one named after it.
pub fn run(connection: OwnedFd, folder: PathBuf) -> Result<(), qdos::Error> {
    let system = System::connect(connection)?;
    system.ready()?;
    let mut process = Process { folder, streams: Vec::new(), conversation: None, microphone: None };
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
    /// The microphones there are, the best first.
    streams: Vec<(StreamInfo, OwnedFd)>,
    /// With the shell that runs now.
    conversation: Option<Conversation>,
    /// The one that is open, and the id of the `Listen` it is open for.
    microphone: Option<(u32, Microphone)>,
}

impl Process {
    /// Waits until there may be something to do.
    fn wait(&mut self, system: &System) -> Result<(), qdos::Error> {
        let rests = self.conversation.as_mut().and_then(Conversation::rest);
        // A microphone that gives nothing wakes nobody, and is to be closed.
        let late = self.microphone.is_some().then_some(LATE);
        let until = rests.into_iter().chain(late).min().and_then(|left| Timespec::try_from(left).ok());
        let mut on = vec![PollFd::new(system, PollFlags::IN)];
        on.extend(self.conversation.iter().map(|shell| PollFd::new(shell, PollFlags::IN)));
        on.extend(self.microphone.iter().map(|(_, microphone)| PollFd::new(microphone, PollFlags::IN)));
        match poll(&mut on, until.as_ref()) {
            Ok(_) | Err(Errno::INTR) => Ok(()),
            Err(error) => Err(io::Error::from(error).into()),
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
                // The older model's memory is free before a newer one takes its own.
                (self.microphone, self.conversation) = (None, None);
                match socket.try_into() {
                    Ok(shell) => self.conversation = Some(Conversation::new(shell, self.folder.clone())),
                    Err(error) => eprintln!("the conduit: {error}"),
                }
            }
            _ => {}
        }
    }

    /// Does all there is to do for the shell, which may ask anew meanwhile.
    fn go_on(&mut self) {
        while let Some(conversation) = &mut self.conversation {
            if let Err(error) = step(conversation, &mut self.microphone, &self.streams) {
                eprintln!("the shell: {error}");
                (self.microphone, self.conversation) = (None, None);
            } else if conversation.listens() == self.microphone.as_ref().map(|(id, _)| *id) {
                break;
            }
        }
    }
}

/// Does what the shell asked and hears what was said since the last call, with a
/// microphone open just while the shell wants it.
fn step(
    conversation: &mut Conversation,
    microphone: &mut Option<(u32, Microphone)>,
    streams: &[(StreamInfo, OwnedFd)],
) -> Result<(), conduits::Error> {
    conversation.asked()?;
    let listens = conversation.listens();
    if microphone.as_ref().map(|(id, _)| *id) != listens {
        // What it still holds is of the time before.
        *microphone = None;
        *microphone = listens.and_then(|id| Some((id, open(streams)?)));
    }
    match microphone.as_mut().map(|(_, microphone)| microphone.read()) {
        Some(Ok(sound)) => conversation.heard(&sound)?,
        Some(Err(error)) => {
            eprintln!("the microphone: {error}");
            *microphone = None;
            conversation.no_microphone()?;
        }
        None if listens.is_some() => conversation.no_microphone()?,
        None => {}
    }
    if conversation.listens().is_none() {
        *microphone = None;
    }
    conversation.written()
}

/// The first microphone that opens.
fn open(streams: &[(StreamInfo, OwnedFd)]) -> Option<Microphone> {
    streams.iter().find_map(|(info, file)| {
        Microphone::start(&file.as_fd()).inspect_err(|error| eprintln!("the microphone {}: {error}", info.id)).ok()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use qdos::{
        FromUser, SystemEnd, ToUser, VERSION,
        apps::Name,
        sound::{StreamId, Way},
    };
    use rustix::net::{AddressFamily, SocketFlags, SocketType, socketpair};
    use speech::{Heard, Language, NoText, ShellEnd, ToVoice};
    use std::{fs::File, thread};

    /// One end of a conduit, and the other as a descriptor.
    fn pair<End: TryFrom<OwnedFd, Error = io::Error>>() -> (End, OwnedFd) {
        let (end, other) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None).unwrap();
        (end.try_into().unwrap(), other)
    }

    fn microphone(card: u32) -> StreamId {
        StreamId { card, device: 0, way: Way::Microphone }
    }

    #[test]
    fn it_serves_each_shell_until_the_system_stops() {
        let (system, app) = pair::<SystemEnd>();
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().into();
        let process = thread::spawn(move || run(app, path));
        assert_eq!(system.recv().unwrap(), FromUser::Hello { version: VERSION });
        system.send(&ToUser::Hello { version: VERSION }).unwrap();
        assert_eq!(system.recv().unwrap(), FromUser::Ready);
        for id in [1, 2] {
            let (shell, socket) = pair::<ShellEnd>();
            let app = Name::try_from("shell".to_owned()).unwrap();
            system.send(&ToUser::Update(Update::Conduit { app, world: false, socket })).unwrap();
            shell.send(&ToVoice::Listen { id, language: Language::ENGLISH }).unwrap();
            let answer = shell.recv().unwrap();
            assert_eq!((answer.id, answer.heard), (id, Heard::Ended(Err(NoText::NoModel))));
        }
        system.send(&ToUser::Update(Update::Event(Event::System(system::Event::Stopping)))).unwrap();
        assert!(process.join().unwrap().is_ok());
    }

    #[test]
    fn the_glasses_microphone_is_the_first() {
        let mut process = Process { folder: PathBuf::new(), streams: Vec::new(), conversation: None, microphone: None };
        let cards = |process: &Process| process.streams.iter().map(|(info, _)| info.id.card).collect::<Vec<_>>();
        for (card, glasses) in [(2, None), (0, None), (3, Some("1-1".into())), (0, None)] {
            let info = StreamInfo { id: microphone(card), glasses };
            process.update(Update::Sound { info, fd: File::open("/dev/null").unwrap().into() });
        }
        assert_eq!(cards(&process), [3, 0, 2]);
        assert!(open(&process.streams).is_none());
        process.update(Update::Event(Event::Sound(sound::Event::Removed(microphone(3)))));
        assert_eq!(cards(&process), [0, 2]);
        process.update(Update::Lagged);
        assert_eq!(cards(&process), [0; 0]);
    }
}
