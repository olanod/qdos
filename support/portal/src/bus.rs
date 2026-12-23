//! A connection to the bus of the user's session, for as long as what it is for is wanted.

use std::{
    ffi::OsString,
    io::{ErrorKind, Read, Write},
    os::{
        linux::net::SocketAddrExt,
        unix::{
            ffi::OsStringExt,
            net::{SocketAddr, UnixStream},
        },
    },
    path::Path,
    time::Duration,
};

use percent_encoding::percent_decode_str;

use crate::{
    Result,
    wire::{self, Message, Writer},
};

/// The bus's own name, which no one else on it can have.
pub const BUS: &str = "org.freedesktop.DBus";

/// How often it is asked whether it is still wanted, while nothing comes.
const TICK: Duration = Duration::from_secs(1);
/// The most bytes in a message: one file, and a few words on how it was chosen.
pub const MOST: usize = 64 << 10;

pub struct Bus<W> {
    stream: UnixStream,
    wanted: W,
    calls: u32,
}

impl<W: Fn() -> bool> Bus<W> {
    /// Connects to the first of the `addresses` that a bus is at, and logs in there.
    pub fn connect(addresses: &str, wanted: W) -> Result<Bus<W>> {
        let mut stream = addresses.split(';').find_map(connect).ok_or("the session has no bus")?;
        stream.set_read_timeout(Some(TICK))?;
        // As whoever the kernel says that this is.
        stream.write_all(b"\0AUTH EXTERNAL\r\nDATA\r\n")?;
        let mut bus = Bus { stream, wanted, calls: 0 };
        for reply in ["DATA", "OK "] {
            let mut line = Vec::new();
            while !line.ends_with(b"\n") && line.len() < MOST {
                bus.read(1, &mut line)?;
            }
            if !line.starts_with(reply.as_bytes()) {
                return Err("the bus refuses this user".into());
            }
        }
        bus.stream.write_all(b"BEGIN\r\n")?;
        Ok(bus)
    }

    /// Calls a `method`, with values of these `types`, which `with` writes: the call's number.
    pub fn call(
        &mut self,
        [to, path, interface]: [&str; 3],
        method: &str,
        types: &str,
        with: impl FnOnce(&mut Writer),
    ) -> Result<u32> {
        self.calls += 1;
        self.stream.write_all(&wire::call(self.calls, [to, path, interface], method, types, with))?;
        Ok(self.calls)
    }

    /// Calls a `method` of the bus itself: the text it replies, if it does so with one.
    pub fn ask(&mut self, method: &str, types: &str, with: impl FnOnce(&mut Writer)) -> Result<Option<String>> {
        let call = self.call([BUS, "/org/freedesktop/DBus", BUS], method, types, with)?;
        self.wait(|mut message| match message.kind {
            _ if message.sender != Some(BUS) || message.answers != Some(call) => None,
            wire::REPLY => Some(Ok((message.types == "s").then(|| message.body.text().map(String::from)).flatten())),
            wire::ERROR => Some(Err(message.failed())),
            _ => None,
        })?
    }

    /// Waits for the message that `takes` does, and gives what it makes of it. All others are dropped,
    /// and one that is too long fails.
    pub fn wait<T>(&mut self, takes: impl Fn(Message<'_>) -> Option<T>) -> Result<T> {
        loop {
            let mut message = Vec::new();
            self.read(wire::HEAD, &mut message)?;
            let len = wire::len(&message).filter(|&len| len <= MOST).ok_or("a message on the bus is too long")?;
            self.read(len - message.len(), &mut message)?;
            if let Some(got) = Message::of(&message).and_then(&takes) {
                return Ok(got);
            }
        }
    }

    /// Reads as many bytes more as `len` into `bytes`.
    fn read(&mut self, len: usize, bytes: &mut Vec<u8>) -> Result<()> {
        let len = bytes.len() + len;
        while bytes.len() < len {
            if !(self.wanted)() {
                return Err("it is no longer wanted".into());
            }
            match (&self.stream).take((len - bytes.len()) as u64).read_to_end(bytes) {
                Ok(_) if bytes.len() < len => return Err("the bus has gone".into()),
                // What came before that is in `bytes`.
                Err(e) if e.kind() != ErrorKind::WouldBlock => return Err(e.into()),
                _ => {}
            }
        }
        Ok(())
    }
}

/// Connects to the bus at this one address, if it is a socket of this machine.
fn connect(address: &str) -> Option<UnixStream> {
    let socket = |part: &str| {
        let (key, value) = part.split_once('=')?;
        let value = percent_decode_str(value).collect::<Vec<u8>>();
        match key {
            "path" => SocketAddr::from_pathname(Path::new(&OsString::from_vec(value))).ok(),
            "abstract" => SocketAddr::from_abstract_name(value).ok(),
            _ => None,
        }
    };
    UnixStream::connect_addr(&address.strip_prefix("unix:")?.split(',').find_map(socket)?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, thread};

    /// What came of a message is kept while the rest is waited for.
    #[test]
    fn a_message_comes_in_pieces() {
        let (stream, mut other) = UnixStream::pair().unwrap();
        let tick = Duration::from_millis(5);
        stream.set_read_timeout(Some(tick)).unwrap();
        let says = wire::call(1, [BUS, "/", BUS], "Hello", "s", |body| body.text("peas"));
        thread::spawn(move || {
            for piece in says.chunks(says.len() / 5) {
                other.write_all(piece).unwrap();
                thread::sleep(4 * tick);
            }
        });
        let asked = Cell::new(0);
        let wanted = || asked.replace(asked.get() + 1) < 1000;
        let got = Bus { stream, wanted, calls: 0 }.wait(|mut message| message.body.text().map(String::from));
        assert_eq!(got.unwrap(), "peas");
        assert!(asked.get() > 2, "it came at once");
    }
}
