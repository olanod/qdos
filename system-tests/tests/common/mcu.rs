//! A stand-in for the companion MCU on the VM's virtio console: a `link` endpoint on
//! the socket QEMU serves the console's other end on. A thread of its own says hello
//! every period, as the firmware will, and keeps every byte it reads.

use std::{
    io::{ErrorKind, Read, Write},
    num::NonZeroU32,
    os::unix::net::UnixStream,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle, sleep},
    time::{Duration, Instant},
};

use link::{Decoder, Frame, Hello, Session, WIRE_MAX, encode};

const PERIOD: Duration = Duration::from_secs(1);
/// What it says it is, as the firmware's image hash will.
pub const IDENTITY: [u8; 32] = [0x5a; 32];

pub struct Mcu {
    state: Arc<Mutex<State>>,
    done: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

struct State {
    session: Session,
    /// Every session id it used.
    sessions: Vec<NonZeroU32>,
    speaking: bool,
    /// Bytes to write once, between hellos.
    inject: Vec<u8>,
    /// All it read.
    read: Vec<u8>,
    decoder: Decoder,
    /// The hellos it read.
    hellos: Vec<Hello>,
}

impl Drop for Mcu {
    fn drop(&mut self) {
        self.done.store(true, Ordering::Relaxed);
        let _ = self.thread.take().map(JoinHandle::join);
    }
}

impl Mcu {
    /// Connects to the console's socket once QEMU listens on it, and starts.
    pub fn connect(socket: &Path) -> Mcu {
        let deadline = Instant::now() + Duration::from_secs(10);
        let stream = loop {
            match UnixStream::connect(socket) {
                Ok(stream) => break stream,
                Err(e) if Instant::now() > deadline => panic!("connect {}: {e}", socket.display()),
                Err(_) => sleep(Duration::from_millis(20)),
            }
        };
        stream.set_read_timeout(Some(Duration::from_millis(20))).unwrap();
        let first = NonZeroU32::new(0x3c0_0001).unwrap();
        let state = Arc::new(Mutex::new(State {
            session: Session::new(first, IDENTITY),
            sessions: vec![first],
            speaking: true,
            inject: Vec::new(),
            read: Vec::new(),
            decoder: Decoder::new(),
            hellos: Vec::new(),
        }));
        let done = Arc::new(AtomicBool::new(false));
        let thread = thread::spawn({
            let (state, done) = (state.clone(), done.clone());
            move || run(stream, &state, &done)
        });
        Mcu { state, done, thread: Some(thread) }
    }

    /// Stops or resumes its hellos.
    pub fn speak(&self, speaking: bool) {
        self.state.lock().unwrap().speaking = speaking;
    }

    /// Starts again under a new session id, as after a reset.
    pub fn restart(&self) {
        let mut state = self.state.lock().unwrap();
        let id = state.sessions.last().unwrap().checked_add(1).unwrap();
        state.sessions.push(id);
        state.session = Session::new(id, IDENTITY);
    }

    /// Writes `bytes` once, between its hellos.
    pub fn inject(&self, bytes: &[u8]) {
        self.state.lock().unwrap().inject.extend_from_slice(bytes);
    }

    /// The hellos it read.
    pub fn hellos(&self) -> Vec<Hello> {
        self.state.lock().unwrap().hellos.clone()
    }

    /// Whether the SBC's last hello heard its current session.
    pub fn heard(&self) -> bool {
        let state = self.state.lock().unwrap();
        state.hellos.last().is_some_and(|hello| hello.heard == Some(state.session.hello().session))
    }

    /// Requires that from the SBC's first frame on, all it read is whole frames,
    /// and that none of them is one of its own: the console is raw and does not
    /// echo. Before that frame the tty was not yet the companion's.
    pub fn check_clean(&self) {
        let state = self.state.lock().unwrap();
        let mut decoder = Decoder::new();
        let mut frames = Vec::new();
        for (at, &byte) in state.read.iter().enumerate() {
            if let Some(frame) = decoder.push(byte) {
                frames.push((at, encode(frame, &mut [0; WIRE_MAX]).unwrap().to_vec(), frame_session(frame)));
            }
        }
        let Some((end, first, _)) = frames.first() else { panic!("no frame from the SBC: {:02x?}", state.read) };
        let read = &state.read[end + 1 - first.len()..];
        let whole: Vec<u8> = frames.iter().flat_map(|(_, frame, _)| frame.clone()).collect();
        let at = read.iter().zip(&whole).position(|(a, b)| a != b).unwrap_or(read.len().min(whole.len()));
        assert!(
            read.starts_with(&whole) && read.len() - whole.len() < WIRE_MAX,
            "the SBC's stream is not whole frames from byte {at}: {:02x?}",
            &read[at.saturating_sub(8)..read.len().min(at + 64)],
        );
        let echoed: Vec<_> = frames.iter().filter_map(|(_, _, id)| *id).filter(|id| state.sessions.contains(id)).collect();
        assert!(echoed.is_empty(), "the MCU read its own hellos back: {echoed:?}");
    }
}

fn frame_session(frame: Frame) -> Option<NonZeroU32> {
    match frame {
        Frame::Hello(hello) => Some(hello.session),
        Frame::Message(_) => None,
    }
}

fn run(mut stream: UnixStream, state: &Mutex<State>, done: &AtomicBool) {
    let mut next_hello = Instant::now();
    let mut buf = [0; 4096];
    while !done.load(Ordering::Relaxed) {
        let out = {
            let mut state = state.lock().unwrap();
            let mut out = std::mem::take(&mut state.inject);
            if Instant::now() >= next_hello {
                next_hello += PERIOD;
                if state.speaking {
                    out.extend_from_slice(encode(Frame::Hello(state.session.hello()), &mut [0; WIRE_MAX]).unwrap());
                }
            }
            out
        };
        stream.write_all(&out).unwrap();
        let n = match stream.read(&mut buf) {
            Ok(0) => return,
            Ok(n) => n,
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => continue,
            Err(e) => panic!("read the console: {e}"),
        };
        let mut state = state.lock().unwrap();
        state.read.extend_from_slice(&buf[..n]);
        for &byte in &buf[..n] {
            if let Some(Frame::Hello(hello)) = state.decoder.push(byte) {
                state.hellos.push(hello);
                state.session.receive(Frame::Hello(hello));
            }
        }
    }
}
