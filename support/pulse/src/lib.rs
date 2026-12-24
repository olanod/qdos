//! The microphone of a desktop, from its sound server: PulseAudio, or PipeWire in its place,
//! which speaks the same protocol on the same socket.
//!
//! A stream that records takes three asks: to be let in, to say who asks, and to open it. What
//! comes then is the sound, and now and then a word on the stream. Our own code writes and
//! reads just that, in the protocol's version 22 of 2011, which newer servers speak too.
//!
//! The server is the user's own, but what it sends is read as if it were not: each length is
//! checked and has a limit, and what is not as it should be ends the stream.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod wire;

use std::{
    env, fs,
    io::{Error, ErrorKind, Read, Result, Write},
    mem,
    os::{
        fd::{AsFd, BorrowedFd},
        unix::net::UnixStream,
    },
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    io::Errno,
};

use wire::{COOKIE, HEADER, Header, Values};

/// How long the server has to open the stream.
const OPENS: Duration = Duration::from_secs(3);
/// How much sound comes at a time, at most, and how much the server keeps if it is not read.
const AT_ONCE: Duration = Duration::from_millis(20);
const HOLDS: Duration = Duration::from_secs(3);

/// Records from the microphone that the user chose for their desktop until it is dropped, and
/// from another one as soon as they choose that. The samples have 16 bit, in one channel.
#[derive(Debug)]
pub struct Recorder {
    socket: UnixStream,
    /// The stream's number at the server.
    channel: u32,
    /// The message that comes now, and what came of what is read next: a header, what the
    /// server says, or some samples.
    message: Option<Header>,
    part: Vec<u8>,
}

/// To wait on with other files: readable once there is something to read, or the stream ended.
impl AsFd for Recorder {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.socket.as_fd()
    }
}

impl Recorder {
    /// Starts to record `rate` samples a second, for a program with this `name`, by which the
    /// desktop shows the user who records.
    pub fn start(name: &str, rate: u32) -> Result<Self> {
        let var = |name| env::var_os(name).filter(|value| !value.is_empty()).map(PathBuf::from);
        let socket = match var("PULSE_SERVER") {
            // What a microphone hears is for no other machine.
            Some(server) => server.to_str().and_then(|server| server.strip_prefix("unix:")).map(PathBuf::from),
            None => var("XDG_RUNTIME_DIR").map(|folder| folder.join("pulse/native")),
        };
        let socket = socket.ok_or_else(|| Error::new(ErrorKind::NotFound, "there is no sound server of this machine"))?;
        let config = || var("XDG_CONFIG_HOME").or_else(|| Some(var("HOME")?.join(".config")));
        let cookie = var("PULSE_COOKIE").or_else(|| Some(config()?.join("pulse/cookie")));
        Self::start_at(&socket, cookie.as_deref(), name, rate)
    }

    fn start_at(socket: &Path, cookie: Option<&Path>, name: &str, rate: u32) -> Result<Self> {
        let socket = UnixStream::connect(socket)?;
        socket.set_nonblocking(true)?;
        let mut recorder = Self { socket, channel: 0, message: None, part: Vec::new() };
        let until = Instant::now() + OPENS;
        // A server can know its user without one as well.
        let cookie = cookie.and_then(|cookie| fs::read(cookie).ok()?.try_into().ok()).unwrap_or([0; COOKIE]);
        recorder.ask(&wire::let_in(0, &cookie), 0, until, wire::is_let_in)?;
        recorder.ask(&wire::name(1, name), 1, until, |_| Ok(()))?;
        let bytes = |time: Duration| (time.as_millis() * u128::from(rate) / 1000 * 2) as u32;
        let record = wire::record(2, name, rate, bytes(AT_ONCE), bytes(HOLDS));
        recorder.channel = recorder.ask(&record, 2, until, |answer| wire::channel(answer, rate))?;
        Ok(recorder)
    }

    /// Reads into `samples` what was recorded since the last call: how many they are, and none
    /// if there is nothing yet. Fails once the stream has ended.
    pub fn read(&mut self, samples: &mut [i16]) -> Result<usize> {
        let mut room = samples.iter_mut();
        let all = room.len();
        while room.len() > 0
            && let Some(message) = self.message()?
        {
            if message.channel.is_none() {
                let Some(said) = self.said()? else { break };
                if wire::ended(&said)? {
                    return Err(Error::new(ErrorKind::ConnectionAborted, "the sound server ended the stream"));
                }
                // One a call, so that no server holds the caller up with more and more of them.
                break;
            }
            if message.channel != Some(self.channel) || !message.left.is_multiple_of(2) {
                return Err(wire::wrong("sound that nobody asked for"));
            }
            let came = self.fill(message.left.min(room.len() * 2))?;
            let (some, _) = self.part.as_chunks();
            some.iter().zip(&mut room).for_each(|(bytes, sample)| *sample = i16::from_le_bytes(*bytes));
            let read = some.len() * 2;
            self.part.drain(..read);
            self.message = Some(Header { left: message.left - read, ..message }).filter(|message| message.left > 0);
            // Nor with sound that is none.
            if !came || read == 0 {
                break;
            }
        }
        Ok(all - room.len())
    }

    /// Asks the server `ask`, and gives what `takes` makes of its answer.
    fn ask<T>(
        &mut self,
        ask: &[u8],
        number: u32,
        until: Instant,
        takes: impl FnOnce(Values) -> Result<T>,
    ) -> Result<T> {
        // It is far from as much as a socket holds.
        self.socket.write_all(ask)?;
        loop {
            let left = until.checked_duration_since(Instant::now()).ok_or(ErrorKind::TimedOut)?;
            if let Some(message) = self.message()? {
                if message.channel.is_some() {
                    return Err(wire::wrong("sound that nobody asked for"));
                }
                if let Some(said) = self.said()? {
                    match wire::answer(&said, number)? {
                        Some(answer) => return takes(answer),
                        None => continue,
                    }
                }
            }
            match poll(&mut [PollFd::new(&self.socket, PollFlags::IN)], Timespec::try_from(left).ok().as_ref()) {
                Ok(_) | Err(Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }

    /// The message that comes now, once its header is there.
    fn message(&mut self) -> Result<Option<Header>> {
        if self.message.is_none() && self.fill(HEADER)? {
            self.message = Some(Header::read(&mem::take(&mut self.part))?);
        }
        Ok(self.message)
    }

    /// The whole of a message that is no sound, once it is there.
    fn said(&mut self) -> Result<Option<Vec<u8>>> {
        let Some(message) = self.message else { return Ok(None) };
        Ok(self.fill(message.left)?.then(|| {
            self.message = None;
            mem::take(&mut self.part)
        }))
    }

    /// Reads on until `part` has as many bytes as `all`: whether it does now.
    fn fill(&mut self, all: usize) -> Result<bool> {
        let left = all.saturating_sub(self.part.len()) as u64;
        match (&self.socket).take(left).read_to_end(&mut self.part) {
            Ok(_) if self.part.len() < all => Err(Error::new(ErrorKind::UnexpectedEof, "the sound server is gone")),
            Ok(_) => Ok(true),
            // What came before that is in `part`.
            Err(error) if error.kind() == ErrorKind::WouldBlock => Ok(false),
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{os::unix::net::UnixListener, thread};

    /// What a server says, or the sound it sends, with its header.
    fn message(channel: u32, bytes: &[u8]) -> Vec<u8> {
        [&[bytes.len() as u32, channel, 0, 0, 0].map(u32::to_be_bytes).concat(), bytes].concat()
    }

    fn numbers(numbers: &[u32]) -> Vec<u8> {
        numbers.iter().flat_map(|number| [&b"L"[..], &number.to_be_bytes()].concat()).collect()
    }

    fn says(says: &[u32]) -> Vec<u8> {
        message(u32::MAX, &numbers(says))
    }

    /// Says yes to all three asks, for 16 000 samples a second on channel 7.
    fn yes() -> [Vec<u8>; 3] {
        let sizes = numbers(&[2, 2, 7, 50, 96_000, 640]);
        let stream = [&sizes[..], b"a\x03\x01\0\0\x3e\x80", b"m\x01\0 and more"].concat();
        [says(&[2, 0, 0x4000_0023]), says(&[2, 1]), message(u32::MAX, &stream)]
    }

    /// Records from a stand-in that gives `answers` to the asks that come, and its end.
    fn start(answers: [Vec<u8>; 3]) -> (Result<Recorder>, UnixStream, Vec<Vec<u8>>) {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("native");
        let listener = UnixListener::bind(&path).unwrap();
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut asks = Vec::new();
            for answer in answers {
                let mut header = [0; HEADER];
                if socket.read_exact(&mut header).is_err() {
                    break;
                }
                let mut ask = vec![0; Header::read(&header).unwrap().left];
                socket.read_exact(&mut ask).unwrap();
                asks.push(ask);
                // In two pieces, the first of which ends within a header.
                socket.write_all(&answer[..9]).unwrap();
                thread::sleep(Duration::from_millis(5));
                socket.write_all(&answer[9..]).unwrap();
            }
            (socket, asks)
        });
        let cookie = folder.path().join("cookie");
        fs::write(&cookie, [1; COOKIE]).unwrap();
        let recorder = Recorder::start_at(&path, Some(&cookie), "a try", 16_000);
        let (socket, asks) = server.join().unwrap();
        (recorder, socket, asks)
    }

    /// The bytes are those of the crate `pulseaudio` 0.3.2 for the same asks.
    #[test]
    fn it_asks_for_a_stream() {
        let (recorder, _, asks) = start(yes());
        assert_eq!(recorder.unwrap().channel, 7);
        let let_in = [&numbers(&[8, 0, 22])[..], b"x\0\0\x01\0", &[1; COOKIE]].concat();
        assert_eq!(asks[0], let_in);
        assert_eq!(asks[1], b"L\0\0\0\x09L\0\0\0\x01Ptapplication.name\0L\0\0\0\x06x\0\0\0\x06a try\0N");
        let record = b"L\0\0\0\x05L\0\0\0\x02a\x03\x01\0\0\x3e\x80m\x01\0L\xff\xff\xff\xfft@DEFAULT_SOURCE@\0\
            L\0\x01\x77\x000L\0\0\x02\x80000000001Ptmedia.name\0L\0\0\0\x06x\0\0\0\x06a try\0N\
            L\xff\xff\xff\xff000B\0v\x01\0\0\0\000000";
        assert_eq!(asks[2], record);
    }

    #[test]
    fn it_reads_the_sound_as_it_comes() {
        let (recorder, mut socket, _) = start(yes());
        let mut recorder = recorder.unwrap();
        let mut room = [0; 4];
        assert_eq!(recorder.read(&mut room).unwrap(), 0, "nothing yet");
        // The stream moved to another microphone, and then five samples; the third comes in two pieces.
        let sound = [says(&[79, 0]), message(7, &[1, 0, 2, 0, 0, 0x80, 4, 0, 5, 0]), message(7, &[6, 0])].concat();
        let (first, rest) = sound.split_at(sound.len() - 2 - HEADER - 5);
        socket.write_all(first).unwrap();
        assert_eq!(recorder.read(&mut room).unwrap(), 0, "the server's word");
        assert_eq!((recorder.read(&mut room).unwrap(), &room[..2]), (2, &[1, 2][..]));
        socket.write_all(rest).unwrap();
        assert_eq!((recorder.read(&mut room).unwrap(), room), (4, [i16::MIN, 4, 5, 6]));
        assert_eq!(recorder.read(&mut room).unwrap(), 0);
        socket.write_all(&message(7, &[7, 0, 8, 0])).unwrap();
        drop(socket);
        assert_eq!((recorder.read(&mut room[..1]).unwrap(), room[0]), (1, 7));
        assert_eq!((recorder.read(&mut room[..1]).unwrap(), room[0]), (1, 8));
        assert_eq!(recorder.read(&mut room).unwrap_err().kind(), ErrorKind::UnexpectedEof);
    }

    #[test]
    fn a_server_can_say_no() {
        let [let_in, name, _] = yes();
        let fails = |answers| start(answers).0.unwrap_err().kind();
        assert_eq!(fails([says(&[0, 0, 1]), vec![0; 9], vec![0; 9]]), ErrorKind::PermissionDenied);
        assert_eq!(fails([says(&[2, 0, 21]), vec![0; 9], vec![0; 9]]), ErrorKind::Other);
        assert_eq!(fails([let_in.clone(), name.clone(), says(&[0, 2, 5])]), ErrorKind::NotFound);
        // Answers something else, and nothing more.
        assert_eq!(fails([let_in, name, says(&[2, 1])]), ErrorKind::TimedOut);
    }

    /// Whatever is not as it should be ends it, and the most that it waits to have is in memory.
    #[test]
    fn what_is_not_as_it_should_be_ends_the_stream() {
        let [_, _, stream] = yes();
        let other = [&stream[..HEADER + 32], &[2], &stream[HEADER + 33..]].concat();
        for answer in [other, message(7, &[0, 0]), says(&[2]), says(&[2, 2, 7]), says(&[]), message(u32::MAX, b"L\0")] {
            let [let_in, name, _] = yes();
            let error = start([let_in, name, answer.clone()]).0.unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidData, "{answer:?}");
        }
        let long = [&(1u32 << 20).to_be_bytes()[..], &7u32.to_be_bytes(), &[0; 12]].concat();
        let shared = [&2u32.to_be_bytes()[..], &7u32.to_be_bytes(), &[0; 8], &[0x40, 0, 0, 0, 0, 0]].concat();
        for sent in [long, shared, message(8, &[0, 0]), message(7, &[0; 3]), message(u32::MAX, b"t")] {
            let (recorder, mut socket, _) = start(yes());
            socket.write_all(&sent).unwrap();
            let error = recorder.unwrap().read(&mut [0; 4]).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidData, "{sent:?}");
        }
        let (recorder, mut socket, _) = start(yes());
        socket.write_all(&says(&[65, 1, 7])).unwrap();
        assert_eq!(recorder.unwrap().read(&mut [0; 4]).unwrap_err().kind(), ErrorKind::ConnectionAborted);
    }
}
