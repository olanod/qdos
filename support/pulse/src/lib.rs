//! The microphone and the speakers of a desktop, from its sound server: PulseAudio, or PipeWire in its
//! place, which speaks the same protocol on the same socket.
//!
//! A stream that records ([`Recorder`]) or plays ([`Player`]) takes three asks: to be let in, to say
//! who asks, and to open it. What comes then, or goes, is the sound, and now and then a word on the
//! stream. Our own code writes and reads just that, in the protocol's version 22 of 2011, which newer
//! servers speak too.
//!
//! The server is the user's own, but what it sends is read as if it were not: each length is
//! checked and has a limit, and what is not as it should be ends the stream.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod player;
mod wire;

use std::{
    env,
    io::{Error, ErrorKind, IoSlice, Read, Result},
    mem::{self, MaybeUninit},
    os::{
        fd::{AsFd, BorrowedFd},
        unix::net::UnixStream,
    },
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use rustix::{
    cmsg_space,
    event::{PollFd, PollFlags, Timespec, poll},
    io::Errno,
    net::{
        AddressFamily, SendAncillaryBuffer, SendAncillaryMessage, SendFlags, SocketAddrUnix, SocketFlags, SocketType,
        UCred, connect, sendmsg, socket_with,
    },
    process::{getgid, getpid, getuid},
};

pub use player::Player;
use wire::{HEADER, Header, Values};

/// How long the server has to open a stream that records. Who shows the user that a microphone may be open
/// waits no longer than 2 s for it to close, also while it opens.
const OPENS: Duration = Duration::from_millis(1500);
/// How much sound comes or goes at a time, at most: each time wakes who reads or writes it.
const AT_ONCE: Duration = Duration::from_millis(50);
/// How much the server is asked to keep if it is not read. One that would keep more is not relied
/// on for that.
const HOLDS: Duration = Duration::from_secs(3);
/// How long sound may be on its way, also what the server kept while the socket had no room.
const COMES: Duration = Duration::from_millis(200);

/// Records from the microphone that the user chose for their desktop until it is dropped, and
/// from another one as soon as they choose that. The samples have 16 bit, in one channel.
pub struct Recorder {
    server: Server,
    rate: u32,
    /// The stream's number at the server, once it is open.
    channel: u32,
    /// How much sound the server keeps of it.
    holds: Duration,
    /// When the socket was last read empty with nothing missing.
    all_read: Instant,
    /// How many samples came since.
    since: usize,
    /// Since when they do not cover that time.
    missing: Option<Instant>,
}

/// The server, with one stream of ours.
struct Server {
    socket: UnixStream,
    /// The message that comes now, once its header is read.
    message: Option<Header>,
    /// What came so far of what is read next: a header, what the server says, or some samples.
    part: Vec<u8>,
}

/// To wait on with other files: readable once there is something to read, or the stream ended.
impl AsFd for Recorder {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.server.socket.as_fd()
    }
}

impl Recorder {
    /// Starts to record `rate` samples a second, for a program with this `name`, by which the
    /// desktop shows the user who records. The server is the user's own in `$XDG_RUNTIME_DIR`, or
    /// the one that `$PULSE_SERVER` names, which has to be a socket of this machine. It has 1.5 s
    /// to open the stream, for which this waits.
    ///
    /// Fails as [`ErrorKind::NotFound`] or [`ErrorKind::ConnectionRefused`] if there is no server,
    /// the first also if it has no microphone, as [`ErrorKind::PermissionDenied`] if it does not
    /// let this program in, and as [`ErrorKind::TimedOut`] after the 1.5 s.
    pub fn start(name: &str, rate: u32) -> Result<Self> {
        Self::start_at(&of_user()?, name, rate)
    }

    /// The same, with the server that listens at `path`.
    pub fn start_at(path: &Path, name: &str, rate: u32) -> Result<Self> {
        let until = Instant::now() + OPENS;
        let mut server = Server::connect(path, name, until)?;
        let record = wire::record(2, name, rate, bytes(AT_ONCE, rate), bytes(HOLDS, rate));
        let (channel, most) = server.ask(&record, 2, until, |answer| wire::channel(answer, rate))?;
        let mut recorder = Self::new(server, rate);
        (recorder.channel, recorder.holds) = (channel, recorder.time(most as usize / 2).min(HOLDS));
        Ok(recorder)
    }

    fn new(server: Server, rate: u32) -> Self {
        let (channel, holds, all_read, since) = (0, Duration::ZERO, Instant::now(), 0);
        Self { server, rate, channel, holds, all_read, since, missing: None }
    }

    /// How long so many samples take.
    fn time(&self, samples: usize) -> Duration {
        Duration::from_secs_f64(samples as f64 / f64::from(self.rate))
    }

    /// Reads into `samples` what was recorded since the last call, without a wait, and gives how
    /// many they are: that can be none though the file is readable, and a server that sends no sound
    /// is not told apart, for which the caller needs a clock. Fails once the stream has ended, or
    /// the server sent what it should not, and as [`ErrorKind::Other`], and only then, if a fifth of a
    /// second of sound or more is missing; it is then only to be dropped. Some is once more came between
    /// two reads than the server keeps, which is 3 s at most. So it is to be read far more often, with
    /// sound or without: a longer silence of the server can't be told from a loss.
    pub fn read(&mut self, samples: &mut [i16]) -> Result<usize> {
        let mut room = samples.iter_mut();
        let all = room.len();
        let mut more = true;
        while room.len() > 0 {
            let Some(message) = self.server.message()? else {
                more = false;
                break;
            };
            if message.channel.is_none() {
                let Some(said) = self.server.said()? else { break };
                wire::goes_on(&said)?;
                // One a call, so that no server holds the caller up with more and more of them.
                break;
            }
            if message.channel != Some(self.channel) || !message.left.is_multiple_of(2) {
                return Err(wire::wrong("sound that nobody asked for"));
            }
            let came = self.server.fill(message.left.min(room.len() * 2))?;
            let (some, _) = self.server.part.as_chunks();
            some.iter().zip(&mut room).for_each(|(bytes, sample)| *sample = i16::from_le_bytes(*bytes));
            let read = some.len() * 2;
            self.server.part.drain(..read);
            let rest = Header { left: message.left - read, ..message };
            self.server.message = (rest.left > 0).then_some(rest);
            // Nor with sound that is none.
            if !came || read == 0 {
                more = came;
                break;
            }
        }
        let read = all - room.len();
        self.since += read;
        if !more {
            // The server drops what it has no room for, and says nothing of it. None is lost while all
            // was read less than `holds` ago. After longer, what came since has to cover that time, or
            // does so in a moment, as the server may still be sending what it kept.
            let (now, took) = (Instant::now(), self.all_read.elapsed());
            if took <= self.holds || took <= self.time(self.since) + COMES {
                (self.all_read, self.since, self.missing) = (now, 0, None);
            } else if self.missing.get_or_insert(now).elapsed() > COMES {
                return Err(Error::other("some sound is missing that the sound server did not keep, or not send"));
            }
        }
        Ok(read)
    }
}

impl Server {
    /// Lets this program in as `name` at the server that listens at `path`.
    fn connect(path: &Path, name: &str, until: Instant) -> Result<Self> {
        let flags = SocketFlags::NONBLOCK | SocketFlags::CLOEXEC;
        let socket = UnixStream::from(socket_with(AddressFamily::UNIX, SocketType::STREAM, flags, None)?);
        let address = SocketAddrUnix::new(path)?;
        // While others wait to be let in, there may be no room for one more.
        while let Err(error) = connect(&socket, &address) {
            if error != Errno::AGAIN {
                return Err(error.into());
            }
            if Instant::now() > until {
                return Err(ErrorKind::TimedOut.into());
            }
            thread::sleep(Duration::from_millis(10));
        }
        let mut server = Self::new(socket);
        server.ask(&wire::let_in(0), 0, until, wire::is_let_in)?;
        server.ask(&wire::name(1, name), 1, until, |_| Ok(()))?;
        Ok(server)
    }

    fn new(socket: UnixStream) -> Self {
        Self { socket, message: None, part: Vec::new() }
    }

    /// Asks the server `ask`, and gives what `takes` makes of its answer.
    fn ask<T>(
        &mut self,
        ask: &[u8],
        number: u32,
        until: Instant,
        takes: impl FnOnce(Values) -> Result<T>,
    ) -> Result<T> {
        self.send(ask)?;
        loop {
            let left = until.checked_duration_since(Instant::now()).ok_or(ErrorKind::TimedOut)?;
            if let Some(said) = self.word()? {
                match wire::answer(&said, number)? {
                    Some(answer) => return takes(answer),
                    None => continue,
                }
            }
            match poll(&mut [PollFd::new(&self.socket, PollFlags::IN)], Timespec::try_from(left).ok().as_ref()) {
                Ok(_) | Err(Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }

    /// Sends a whole message, without a wait.
    fn send(&self, message: &[u8]) -> Result<()> {
        // The server knows its user by the credentials. The kernel would add them by itself, but not
        // for a moment after the server accepts the connection.
        let who = UCred { pid: getpid(), uid: getuid(), gid: getgid() };
        let mut space = [MaybeUninit::uninit(); cmsg_space!(ScmCredentials(1))];
        let mut with = SendAncillaryBuffer::new(&mut space);
        with.push(SendAncillaryMessage::ScmCredentials(who));
        // An ask, or the sound that the server wants at once, is far from as much as a socket holds.
        if sendmsg(&self.socket, &[IoSlice::new(message)], &mut with, SendFlags::NOSIGNAL)? < message.len() {
            return Err(ErrorKind::WriteZero.into());
        }
        Ok(())
    }

    /// The next that the server says, once it is there, on a stream that brings no sound.
    fn word(&mut self) -> Result<Option<Vec<u8>>> {
        match self.message()? {
            Some(message) if message.channel.is_some() => Err(wire::wrong("sound that nobody asked for")),
            Some(_) => self.said(),
            None => Ok(None),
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

/// How many bytes so much sound has.
fn bytes(time: Duration, rate: u32) -> u32 {
    (time.as_millis() * u128::from(rate) / 1000 * 2) as u32
}

/// Where the user's own server listens.
fn of_user() -> Result<PathBuf> {
    let var = |key: &str| env::var_os(key).filter(|value| !value.is_empty()).map(PathBuf::from);
    socket(var).ok_or_else(|| Error::new(ErrorKind::NotFound, "there is no sound server of this machine"))
}

/// Where the server listens, by the variables of the environment. What a microphone hears is for
/// no other machine, nor is what is played.
fn socket(var: impl Fn(&str) -> Option<PathBuf>) -> Option<PathBuf> {
    let Some(server) = var("PULSE_SERVER") else { return Some(var("XDG_RUNTIME_DIR")?.join("pulse/native")) };
    let server = server.to_str()?;
    Some(server.strip_prefix("unix:").unwrap_or(server)).filter(|path| path.starts_with('/')).map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::net::{RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, recvmsg, sockopt::set_socket_passcred};
    use std::{io::{IoSliceMut, Write}, os::unix::net::UnixListener};

    /// What a server says, or the sound it sends, with its header.
    pub fn message(channel: u32, bytes: &[u8]) -> Vec<u8> {
        [&[bytes.len() as u32, channel, 0, 0, 0].map(u32::to_be_bytes).concat(), bytes].concat()
    }

    pub fn numbers(numbers: &[u32]) -> Vec<u8> {
        numbers.iter().flat_map(|number| [&b"L"[..], &number.to_be_bytes()].concat()).collect()
    }

    pub fn says(says: &[u32]) -> Vec<u8> {
        message(u32::MAX, &numbers(says))
    }

    /// Says yes to all three asks, for 16 000 samples a second on channel 7.
    pub fn yes() -> [Vec<u8>; 3] {
        let sizes = numbers(&[2, 2, 7, 50, 96_000, 640]);
        let stream = [&sizes[..], b"a\x03\x01\0\0\x3e\x80", b"m\x01\0 and more"].concat();
        // It speaks version 35, and could share memory.
        [says(&[2, 0, 0x4000_0023]), says(&[2, 1]), message(u32::MAX, &stream)]
    }

    fn start(answers: impl IntoIterator<Item = Vec<u8>>) -> (Result<Recorder>, UnixStream, Vec<Vec<u8>>) {
        serve(answers, |path| Recorder::start_at(path, "a try", 16_000))
    }

    /// What `start` makes of a stand-in that gives `answers` to the asks that come, its end, and the asks.
    pub fn serve<T>(
        answers: impl IntoIterator<Item = Vec<u8>>,
        start: impl FnOnce(&Path) -> T,
    ) -> (T, UnixStream, Vec<Vec<u8>>) {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("native");
        let listener = UnixListener::bind(&path).unwrap();
        let answers: Vec<_> = answers.into_iter().collect();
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
        let started = start(&path);
        let (socket, asks) = server.join().unwrap();
        (started, socket, asks)
    }

    #[test]
    fn a_server_of_another_machine_is_not_asked() {
        let at = |server: Option<&str>| {
            socket(|key| if key == "PULSE_SERVER" { server.map(PathBuf::from) } else { Some("/run/user/7".into()) })
        };
        assert_eq!(at(None), Some("/run/user/7/pulse/native".into()));
        for this in ["/a/native", "unix:/a/native"] {
            assert_eq!(at(Some(this)), Some("/a/native".into()));
        }
        for other in ["tcp:mine.example", "mine.example", "tcp4:127.0.0.1:4713", "{id}unix:/a/native"] {
            assert_eq!(at(Some(other)), None, "{other}");
        }
    }

    /// The bytes are those of the crate `pulseaudio` 0.3.2 for the same asks.
    #[test]
    fn it_asks_for_a_stream() {
        let (recorder, _, asks) = start(yes());
        let recorder = recorder.unwrap();
        assert_eq!((recorder.channel, recorder.holds), (7, HOLDS));
        let let_in = [&numbers(&[8, 0, 22])[..], b"x\0\0\x01\0", &[0; 256]].concat();
        assert_eq!(asks[0], let_in);
        assert_eq!(asks[1], b"L\0\0\0\x09L\0\0\0\x01Ptapplication.name\0L\0\0\0\x06x\0\0\0\x06a try\0N");
        let record = b"L\0\0\0\x05L\0\0\0\x02a\x03\x01\0\0\x3e\x80m\x01\0L\xff\xff\xff\xfft@DEFAULT_SOURCE@\0\
            L\0\x01\x77\x000L\0\0\x06\x40000000001Ptmedia.name\0L\0\0\0\x06x\0\0\0\x06a try\0N\
            L\xff\xff\xff\xff000B\0v\x01\0\0\0\x0000000";
        assert_eq!(asks[2], record);
    }

    #[test]
    fn it_reads_the_sound_as_it_comes() {
        let (recorder, mut socket, _) = start(yes());
        let mut recorder = recorder.unwrap();
        let mut room = [0; 4];
        assert_eq!(recorder.read(&mut room).unwrap(), 0, "nothing yet");
        // The stream moved to another microphone, and then six samples, of which the third comes in
        // two pieces.
        let sound = [says(&[79, 0]), message(7, &[1, 0, 2, 0, 0, 0x80, 4, 0, 5, 0]), message(7, &[6, 0])].concat();
        let (first, rest) = sound.split_at(sound.len() - (5 + HEADER + 2));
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

    /// A stream of which the server keeps `most` bytes.
    fn keeps(most: u32) -> (Recorder, UnixStream) {
        let [let_in, name, _] = yes();
        let sizes = numbers(&[2, 2, 7, 50, most, 640]);
        let answer = message(u32::MAX, &[&sizes[..], b"a\x03\x01\0\0\x3e\x80"].concat());
        let (recorder, socket, _) = start([let_in, name, answer]);
        (recorder.unwrap(), socket)
    }

    #[test]
    fn sound_that_is_lost_ends_the_stream() {
        assert_eq!(keeps(u32::MAX).0.holds, HOLDS);
        let (mut recorder, mut socket) = keeps(32_000);
        let holds = recorder.holds;
        assert_eq!(holds, Duration::from_secs(1));
        // It was late, but all of the 2 s came, which the socket held; and with no time for a loss
        // there may be none at all.
        for (late, samples) in [(2 * holds, 32_000), (holds / 2, 0)] {
            socket.write_all(&message(7, &vec![0; 2 * samples])).unwrap();
            recorder.all_read -= late;
            let read = [0; 5].map(|_| recorder.read(&mut [0; 8000]).unwrap());
            assert_eq!(read.iter().sum::<usize>(), samples);
        }
        // Here the second half comes a moment later, and then not at all.
        let sound = message(7, &[0; 64_000]);
        let (half, rest) = sound.split_at(sound.len() - 32_000);
        for comes in [true, false] {
            socket.write_all(half).unwrap();
            recorder.all_read -= 2 * holds;
            assert_eq!(recorder.read(&mut [0; 17_000]).unwrap(), 16_000);
            if comes {
                socket.write_all(rest).unwrap();
                assert_eq!(recorder.read(&mut [0; 17_000]).unwrap(), 16_000);
            }
            thread::sleep(COMES);
            let fails = recorder.read(&mut [0; 4]).err().map(|error| error.kind());
            assert_eq!(fails, (!comes).then_some(ErrorKind::Other));
        }
    }

    #[test]
    fn a_server_can_say_no() {
        let [let_in, name, _] = yes();
        let fails = |answers| start(answers).0.err().unwrap().kind();
        assert_eq!(fails(vec![says(&[0, 0, 1])]), ErrorKind::PermissionDenied);
        assert_eq!(fails(vec![says(&[2, 0, 21])]), ErrorKind::Other);
        assert_eq!(fails(vec![let_in.clone(), name.clone(), says(&[0, 2, 5])]), ErrorKind::NotFound);
        // Answers something else, and nothing more.
        assert_eq!(fails(vec![let_in, name, says(&[2, 1])]), ErrorKind::TimedOut);
        // Ends the stream.
        let (recorder, mut socket, _) = start(yes());
        socket.write_all(&says(&[65, 1, 7])).unwrap();
        assert_eq!(recorder.unwrap().read(&mut [0; 4]).unwrap_err().kind(), ErrorKind::ConnectionAborted);
    }

    /// The server wants to know who asks only once the ask is there.
    #[test]
    fn an_ask_tells_whose_it_is() {
        let (socket, server) = UnixStream::pair().unwrap();
        socket.set_nonblocking(true).unwrap();
        let mut stream = Server::new(socket);
        let answer = stream.ask(&wire::let_in(0), 0, Instant::now(), wire::is_let_in);
        assert_eq!(answer.unwrap_err().kind(), ErrorKind::TimedOut);
        set_socket_passcred(&server, true).unwrap();
        let mut space = [MaybeUninit::uninit(); cmsg_space!(ScmCredentials(1))];
        let mut with = RecvAncillaryBuffer::new(&mut space);
        recvmsg(&server, &mut [IoSliceMut::new(&mut [0; 512])], &mut with, RecvFlags::empty()).unwrap();
        let who = with.drain().next();
        assert!(matches!(who, Some(RecvAncillaryMessage::ScmCredentials(who)) if who.uid == getuid()));
    }

    #[test]
    fn a_server_with_no_room_for_one_more_has_the_same_time() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("native");
        let listener = UnixListener::bind(&path).unwrap();
        rustix::net::listen(&listener, 0).unwrap();
        let _first = UnixStream::connect(&path).unwrap();
        let from = Instant::now();
        assert_eq!(Recorder::start_at(&path, "a try", 16_000).err().unwrap().kind(), ErrorKind::TimedOut);
        assert!(from.elapsed() < OPENS + Duration::from_secs(1));
    }

    #[test]
    fn what_is_not_as_it_should_be_ends_the_stream() {
        let [_, _, stream] = yes();
        let other = [&stream[..HEADER + 32], &[2], &stream[HEADER + 33..]].concat();
        let answers = [
            ("another format", other),
            ("sound before the answer", message(7, &[0, 0])),
            ("an answer to nothing", says(&[2])),
            ("a stream without its sizes", says(&[2, 2, 7])),
            ("no word at all", says(&[])),
            ("half a number", message(u32::MAX, b"L\0")),
        ];
        for (what, answer) in answers {
            let [let_in, name, _] = yes();
            let error = start([let_in, name, answer]).0.err().unwrap();
            assert_eq!(error.kind(), ErrorKind::InvalidData, "{what}");
        }
        let long = [&(1u32 << 20).to_be_bytes()[..], &7u32.to_be_bytes(), &[0; 12]].concat();
        let shared = [&2u32.to_be_bytes()[..], &7u32.to_be_bytes(), &[0; 8], &[0x40, 0, 0, 0, 0, 0]].concat();
        let later = [
            ("more than the most at once", long),
            ("sound in shared memory", shared),
            ("another stream's sound", message(8, &[0, 0])),
            ("half a sample", message(7, &[0; 3])),
            ("a word without a number", message(u32::MAX, b"t")),
        ];
        for (what, sent) in later {
            let (recorder, mut socket, _) = start(yes());
            socket.write_all(&sent).unwrap();
            let error = recorder.unwrap().read(&mut [0; 4]).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidData, "{what}");
        }
    }
}
