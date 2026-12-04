//! SLIP framing as the ROM uses it: each frame is `c0`, its content with `c0` and `db`
//! escaped, `c0`. The ROM prints plain text into the same stream when it starts.

use crate::Port;
use std::{io, time::Instant};

const END: u8 = 0xC0;
const ESC: u8 = 0xDB;
const ESC_END: u8 = 0xDC;
const ESC_ESC: u8 = 0xDD;

/// The longest frame content kept. The longest reply the client takes is 44 bytes
/// (SPI_FLASH_MD5's); this leaves room and still bounds what a device can make it hold.
pub const FRAME_MAX: usize = 128;

pub fn encode(content: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(content.len() + content.len() / 8 + 2);
    out.push(END);
    for &b in content {
        match b {
            END => out.extend([ESC, ESC_END]),
            ESC => out.extend([ESC, ESC_ESC]),
            b => out.push(b),
        }
    }
    out.push(END);
    out
}

/// What the stream held next.
#[derive(Debug, PartialEq, Eq)]
pub enum Got {
    /// A frame's content, at most [`FRAME_MAX`] bytes.
    Frame(Vec<u8>),
    /// One byte that is not part of a good frame: outside any frame, or inside one too
    /// long or with a bad escape. Returned byte by byte, so callers can bound them.
    Noise,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Outside,
    Inside,
    Escape,
    /// In a frame that will be dropped, until its end.
    Skip,
}

/// Reads frames from a [`Port`], keeping what it read past the last one.
pub struct Reader {
    input: [u8; 256],
    start: usize,
    end: usize,
    frame: Vec<u8>,
    state: State,
}

impl Reader {
    pub fn new() -> Self {
        Self { input: [0; 256], start: 0, end: 0, frame: Vec::with_capacity(FRAME_MAX), state: State::Outside }
    }

    /// Forgets a frame begun before now: the next byte is read as outside a frame.
    pub fn forget_frame(&mut self) {
        self.frame.clear();
        self.state = State::Outside;
    }

    /// The next frame or byte of noise, or `None` if the port had nothing more by
    /// `deadline`. Reads at most one frame's worth of bytes per call.
    pub fn next(&mut self, port: &mut impl Port, deadline: Instant) -> io::Result<Option<Got>> {
        loop {
            let Some(&byte) = self.input.get(self.start..self.end).and_then(<[u8]>::first) else {
                let n = port.read(&mut self.input, deadline)?;
                if n == 0 {
                    return Ok(None);
                }
                (self.start, self.end) = (0, n.min(self.input.len()));
                continue;
            };
            self.start += 1;
            if let Some(got) = self.take(byte) {
                return Ok(Some(got));
            }
        }
    }

    fn take(&mut self, byte: u8) -> Option<Got> {
        match (self.state, byte) {
            (State::Outside, END) => self.state = State::Inside,
            (State::Outside, _) => return Some(Got::Noise),
            // Two ENDs in a row: the second opens a frame.
            (State::Inside, END) if self.frame.is_empty() => {}
            (State::Inside, END) => {
                self.state = State::Outside;
                return Some(Got::Frame(std::mem::replace(&mut self.frame, Vec::with_capacity(FRAME_MAX))));
            }
            (State::Inside, ESC) => self.state = State::Escape,
            (State::Inside, b) => return self.push(b),
            (State::Escape, ESC_END) => return self.push(END),
            (State::Escape, ESC_ESC) => return self.push(ESC),
            (State::Escape | State::Skip, END) => {
                self.forget_frame();
                return Some(Got::Noise);
            }
            (State::Escape, _) => return self.skip(),
            (State::Skip, _) => return Some(Got::Noise),
        }
        None
    }

    fn push(&mut self, byte: u8) -> Option<Got> {
        if self.frame.len() == FRAME_MAX {
            return self.skip();
        }
        self.frame.push(byte);
        self.state = State::Inside;
        None
    }

    fn skip(&mut self) -> Option<Got> {
        self.frame.clear();
        self.state = State::Skip;
        Some(Got::Noise)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    struct Bytes(VecDeque<u8>);

    impl Port for Bytes {
        fn write_all(&mut self, _: &[u8], _: Instant) -> io::Result<()> {
            Ok(())
        }

        fn read(&mut self, buf: &mut [u8], _: Instant) -> io::Result<usize> {
            let n = buf.len().min(self.0.len()).min(3);
            for (b, x) in buf.iter_mut().zip(self.0.drain(..n)) {
                *b = x;
            }
            Ok(n)
        }
    }

    fn read_all(bytes: &[u8]) -> Vec<Got> {
        let mut port = Bytes(bytes.iter().copied().collect());
        let mut reader = Reader::new();
        std::iter::from_fn(|| reader.next(&mut port, Instant::now()).unwrap()).collect()
    }

    #[test]
    fn round_trip() {
        let content = [0x01, 0xC0, 0xDB, 0xDC, 0xDD, 0x00];
        let wire = encode(&content);
        assert_eq!(wire, [0xC0, 0x01, 0xDB, 0xDC, 0xDB, 0xDD, 0xDC, 0xDD, 0x00, 0xC0]);
        assert_eq!(read_all(&wire), [Got::Frame(content.to_vec())]);
    }

    #[test]
    fn text_frames_and_bad_frames() {
        let mut stream = b"ok\r\n".to_vec();
        stream.extend(encode(&[1, 2]));
        stream.extend([0xC0, 0xC0, 3, 0xC0]);
        stream.extend([0xC0, 4, 0xDB, 0x00, 5, 0xC0]); // a bad escape
        stream.extend(encode(&[7; FRAME_MAX]));
        stream.extend(encode(&[8; FRAME_MAX + 1]));
        stream.extend([0xC0, 9]); // cut
        let got = read_all(&stream);
        let frames: Vec<_> = got.iter().filter(|g| **g != Got::Noise).collect();
        assert_eq!(frames, [&Got::Frame(vec![1, 2]), &Got::Frame(vec![3]), &Got::Frame(vec![7; FRAME_MAX])],);
        // "ok\r\n"; the bad escape, 5 and the END; the long frame's last byte and END.
        assert_eq!(got.iter().filter(|g| **g == Got::Noise).count(), 4 + 3 + 2);
    }
}
