//! A stream that plays: the server says how much it wants next, and gets no more than that.

use std::{
    io::Result,
    os::fd::{AsFd, BorrowedFd},
    path::Path,
    time::{Duration, Instant},
};

use crate::{AT_ONCE, Server, bytes, of_user, wire};

/// How much sound waits at the server, so that the program may be that late with more.
const WAITS: Duration = Duration::from_millis(200);
/// The number of the ask to be told of the end; those before it opened the stream.
const DRAIN: u32 = 3;
/// How long the server has to open the stream.
const OPENS: Duration = Duration::from_secs(3);

/// Plays through the speakers that the user chose for their desktop, and through others as soon as
/// they choose those. The samples have 16 bit, in one channel. Dropped, it is silent at once.
pub struct Player {
    server: Server,
    /// The stream's number at the server.
    channel: u32,
    /// How many bytes the server still wants.
    room: usize,
    /// How many it gets at once at most, though it may want more: what a socket has room for.
    at_once: usize,
    /// Once it is asked to tell of the end: whether it did.
    done: Option<bool>,
}

/// To wait on with other files: readable once the server wants more, played all, or ended the stream.
impl AsFd for Player {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.server.socket.as_fd()
    }
}

impl Player {
    /// Opens a stream for `rate` samples a second, for a program with this `name`, by which the desktop
    /// shows the user who plays. Finds the server, waits and fails as
    /// [`Recorder::start`](crate::Recorder::start) does, with speakers in place of the microphone and 3 s to
    /// open the stream.
    pub fn start(name: &str, rate: u32) -> Result<Self> {
        Self::start_at(&of_user()?, name, rate)
    }

    /// The same, with the server that listens at `path`.
    pub(crate) fn start_at(path: &Path, name: &str, rate: u32) -> Result<Self> {
        let until = Instant::now() + OPENS;
        let mut server = Server::connect(path, name, until)?;
        let (waits, at_once) = (bytes(WAITS, rate), bytes(AT_ONCE, rate));
        let play = wire::play(2, name, rate, waits, waits / 2, at_once);
        let (channel, room) = server.ask(&play, 2, until, |answer| wire::plays(answer, rate))?;
        Ok(Self { server, channel, room: room as usize, at_once: waits as usize, done: None })
    }

    /// Plays as many of the `samples` as the server wants now, after those before, without a wait, and
    /// gives how many they are: once that is none, the rest is for when the file is readable. If no
    /// more come for a while, it is silent, and goes on once it has 100 ms of sound again: less than that
    /// waits for more, or for [`is_done`](Self::is_done). Fails once the stream has ended, or the server
    /// sent what it should not; it is then only to be dropped.
    pub fn write(&mut self, samples: &[i16]) -> Result<usize> {
        self.word()?;
        let some = samples.len().min(self.room.min(self.at_once) / 2);
        if let Some(samples) = samples.get(..some).filter(|samples| !samples.is_empty()) {
            self.server.send(&wire::sound(self.channel, samples))?;
            self.room -= some * 2;
        }
        Ok(some)
    }

    /// Whether all that was written is played: to be asked after the last of it, and again whenever the
    /// file is readable. Nothing is to be written after it. A server that never says so is not told
    /// apart from one that still plays, for which the caller needs a clock. Fails as
    /// [`write`](Self::write) does.
    pub fn is_done(&mut self) -> Result<bool> {
        if self.done.is_none() {
            self.server.send(&wire::drain(DRAIN, self.channel))?;
            self.done = Some(false);
        }
        self.word()?;
        Ok(self.done == Some(true))
    }

    /// Reads the next that the server says, if it is there. One a call, so that no server holds the caller
    /// up with more and more of them.
    fn word(&mut self) -> Result<()> {
        let Some(said) = self.server.word()? else { return Ok(()) };
        wire::goes_on(&said)?;
        if let Some(more) = wire::wants(&said, self.channel)? {
            self.room = self.room.saturating_add(more as usize);
        }
        if self.done == Some(false) && wire::answer(&said, DRAIN)?.is_some() {
            self.done = Some(true);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{message, numbers, says, serve, yes};
    use std::{io::{ErrorKind, Read, Write}, os::unix::net::UnixStream};

    /// A stream on channel 7, for which the server wants `room` bytes, and what it was asked.
    fn start(room: u32) -> (Result<Player>, UnixStream, Vec<Vec<u8>>) {
        let [let_in, name, _] = yes();
        let sizes = numbers(&[2, 2, 7, 50, room, 96_000, 9600, 4800, 2400]);
        let stream = message(u32::MAX, &[&sizes[..], b"a\x03\x01\0\0\x5d\xc0", b"m\x01\0 and more"].concat());
        serve([let_in, name, stream], |path| Player::start_at(path, "a try", 24_000))
    }

    /// The bytes that came at the server.
    fn came(socket: &mut UnixStream, length: usize) -> Vec<u8> {
        let mut bytes = vec![0; length];
        socket.read_exact(&mut bytes).unwrap();
        bytes
    }

    /// The bytes are those of the crate `pulseaudio` 0.3.2 for the same asks.
    #[test]
    fn it_asks_for_a_stream() {
        let (player, _, asks) = start(9600);
        let player = player.unwrap();
        assert_eq!((player.channel, player.room), (7, 9600));
        let play = b"L\0\0\0\x03L\0\0\0\x02a\x03\x01\0\0\x5d\xc0m\x01\0L\xff\xff\xff\xfft@DEFAULT_SINK@\0\
            L\xff\xff\xff\xff0L\0\0\x25\x80L\0\0\x12\xc0L\0\0\x09\x60L\0\0\0\0v\x01\0\0\0\x00000000001\
            Ptmedia.name\0L\0\0\0\x06x\0\0\0\x06a try\0N0000000B\0";
        assert_eq!(asks[2], play);
    }

    #[test]
    fn it_gives_what_the_server_wants() {
        let (player, mut socket, _) = start(5);
        let mut player = player.unwrap();
        assert_eq!(player.write(&[]).unwrap(), 0);
        assert_eq!(player.write(&[1, -2, 3]).unwrap(), 2, "and no half a sample");
        assert_eq!(came(&mut socket, 24), message(7, &[1, 0, 0xfe, 0xff]));
        assert_eq!(player.write(&[3]).unwrap(), 0);
        // The stream moved to other speakers, and it wants more.
        socket.write_all(&[says(&[76, 0]), says(&[61, u32::MAX, 7, 3])].concat()).unwrap();
        assert_eq!(player.write(&[3]).unwrap(), 0);
        assert_eq!(player.write(&[3, 4, 5]).unwrap(), 2);
        assert_eq!(came(&mut socket, 24), message(7, &[3, 0, 4, 0]));
    }

    #[test]
    fn it_tells_when_all_is_played() {
        let (player, mut socket, _) = start(9600);
        let mut player = player.unwrap();
        assert!(!player.is_done().unwrap());
        socket.write_all(&[says(&[61, u32::MAX, 7, 2400]), says(&[2, 3])].concat()).unwrap();
        assert!(!player.is_done().unwrap());
        assert!(player.is_done().unwrap());
        assert!(player.is_done().unwrap(), "and it stays so");
        socket.shutdown(std::net::Shutdown::Write).unwrap();
        let mut asked = Vec::new();
        drop(player);
        socket.read_to_end(&mut asked).unwrap();
        assert_eq!(asked, says(&[12, 3, 7]), "asked once");
    }

    #[test]
    fn what_is_not_as_it_should_be_ends_the_stream() {
        let later = [
            ("the end", says(&[64, u32::MAX, 7]), ErrorKind::ConnectionAborted),
            ("an ask for another stream", says(&[61, u32::MAX, 8, 100]), ErrorKind::InvalidData),
            ("an ask for no number", says(&[61, u32::MAX, 7]), ErrorKind::InvalidData),
            ("sound", message(7, &[0, 0]), ErrorKind::InvalidData),
        ];
        for (what, sent, kind) in later {
            let (player, mut socket, _) = start(100);
            socket.write_all(&sent).unwrap();
            assert_eq!(player.unwrap().write(&[1]).unwrap_err().kind(), kind, "{what}");
        }
        let (player, mut socket, _) = start(100);
        let mut player = player.unwrap();
        socket.write_all(&says(&[0, 3, 5])).unwrap();
        assert_eq!(player.is_done().unwrap_err().kind(), ErrorKind::NotFound, "it says no");
    }

    /// It wants more and more, and reads none of it.
    #[test]
    fn a_server_that_does_not_read_holds_nobody_up() {
        let (player, _socket, _) = start(u32::MAX);
        let mut player = player.unwrap();
        let samples = vec![0; 1 << 20];
        assert_eq!(player.write(&samples).unwrap(), 4800, "no more than waits there");
        let fails = (0..100).find_map(|_| player.write(&samples).err());
        assert!(matches!(fails.unwrap().kind(), ErrorKind::WriteZero | ErrorKind::WouldBlock));
    }
}
