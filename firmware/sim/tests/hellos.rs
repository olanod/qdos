//! The sim against a `link` endpoint on the other end of its socket, as the daemon's
//! side will be.

use link::{Decoder, Frame, Hello, Session, VERSION, WIRE_MAX, encode};
use std::{
    io::{BufRead, BufReader, ErrorKind, Read, Write},
    num::NonZeroU32,
    os::unix::net::{UnixListener, UnixStream},
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const PERIOD: Duration = Duration::from_secs(1);

/// Kills the sim however the test ends.
struct Sim(Child);

impl Drop for Sim {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn the_sim_and_a_peer_come_up_and_the_sim_exits_when_the_socket_closes() {
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("sim-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path).unwrap();
    let mut sim = Sim(Command::new(env!("CARGO_BIN_EXE_sim")).arg(&path).stderr(Stdio::piped()).spawn().unwrap());
    let log = lines(sim.0.stderr.take().unwrap());
    let mut stream = accept(&listener);
    std::fs::remove_file(&path).unwrap();
    stream.set_read_timeout(Some(Duration::from_millis(10))).unwrap();

    let me = NonZeroU32::new(0xC0FF_EE00).unwrap();
    let mut session = Session::new(me, [0xAB; 32]);
    let mut decoder = Decoder::new();
    let (mut sim_hello, mut sim_up) = (None::<Hello>, false);
    let (start, mut next) = (Instant::now(), Instant::now());
    while !(session.is_up() && sim_up) {
        assert!(start.elapsed() < 4 * PERIOD, "not up within four periods");
        // The rules of the link: a hello at the start and every period, and no other.
        if Instant::now() >= next {
            stream.write_all(encode(Frame::Hello(session.hello()), &mut [0; WIRE_MAX]).unwrap()).unwrap();
            next += PERIOD;
        }
        let mut buf = [0; 256];
        match stream.read(&mut buf) {
            Ok(n) => {
                for &b in &buf[..n] {
                    if let Some(frame) = decoder.push(b) {
                        if let Frame::Hello(h) = frame {
                            sim_hello = Some(h);
                        }
                        session.receive(frame);
                    }
                }
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(e) => panic!("{e}"),
        }
        sim_up |= log.try_iter().any(|line| line == "sim: link up");
    }
    let hello = sim_hello.unwrap();
    assert_eq!((hello.version, hello.heard, &hello.identity), (VERSION, Some(me), b"qdos companion sim, not an image"));

    drop(stream);
    let deadline = Instant::now() + PERIOD;
    while sim.0.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "the sim runs on with its socket closed");
        thread::sleep(Duration::from_millis(10));
    }
    assert!(sim.0.wait().unwrap().success());
}

/// The sim's connection, within a period.
fn accept(listener: &UnixListener) -> UnixStream {
    listener.set_nonblocking(true).unwrap();
    let deadline = Instant::now() + PERIOD;
    loop {
        match listener.accept() {
            Ok((stream, _)) => break stream.set_nonblocking(false).map(|()| stream).unwrap(),
            Err(e) if e.kind() == ErrorKind::WouldBlock && Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            Err(e) => panic!("the sim did not connect: {e}"),
        }
    }
}

/// The lines of `from`, as they come.
fn lines(from: impl Read + Send + 'static) -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || BufReader::new(from).lines().map_while(Result::ok).try_for_each(|l| tx.send(l)));
    rx
}
