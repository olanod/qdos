//! A connection to the bus of the user's session, for as long as what it is for is wanted.

use std::{
    ffi::OsString,
    io::{ErrorKind, Read, Write},
    os::unix::{
        ffi::OsStringExt,
        net::{SocketAddr, UnixStream},
    },
    path::Path,
    time::Duration,
};

#[cfg(target_os = "android")]
use std::os::android::net::SocketAddrExt;
#[cfg(target_os = "linux")]
use std::os::linux::net::SocketAddrExt;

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

const FAILED: &str = "the connection to the bus has failed";

pub struct Bus<W> {
    /// None once anything failed on it, or was too long: what comes next may be the rest of a
    /// message, as another program wrote it. Each use takes it, and gives it back if all went well.
    stream: Option<UnixStream>,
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
        for reply in ["DATA", "OK "] {
            let mut line = Vec::new();
            while !line.ends_with(b"\n") && line.len() < MOST {
                read(&stream, &wanted, 1, &mut line)?;
            }
            if !line.starts_with(reply.as_bytes()) {
                return Err("the bus refuses this user".into());
            }
        }
        stream.write_all(b"BEGIN\r\n")?;
        Ok(Bus { stream: Some(stream), wanted, calls: 0 })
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
        let mut stream = self.stream.take().ok_or(FAILED)?;
        stream.write_all(&wire::call(self.calls, [to, path, interface], method, types, with))?;
        self.stream = Some(stream);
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
        let stream = self.stream.take().ok_or(FAILED)?;
        loop {
            let mut message = Vec::new();
            read(&stream, &self.wanted, wire::HEAD, &mut message)?;
            let len = wire::len(&message).filter(|&len| len <= MOST).ok_or("a message on the bus is too long")?;
            read(&stream, &self.wanted, len - message.len(), &mut message)?;
            if let Some(got) = Message::of(&message).and_then(&takes) {
                self.stream = Some(stream);
                return Ok(got);
            }
        }
    }
}

/// Reads as many bytes more as `len` into `bytes`, while they are `wanted`.
fn read(stream: &UnixStream, wanted: impl Fn() -> bool, len: usize, bytes: &mut Vec<u8>) -> Result<()> {
    let len = bytes.len() + len;
    while bytes.len() < len {
        if !wanted() {
            return Err("it is no longer wanted".into());
        }
        match stream.take((len - bytes.len()) as u64).read_to_end(bytes) {
            Ok(_) if bytes.len() < len => return Err("the bus has gone".into()),
            // What came before that is in `bytes`.
            Err(e) if e.kind() != ErrorKind::WouldBlock => return Err(e.into()),
            _ => {}
        }
    }
    Ok(())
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

    use crate::tests::reply;

    /// Once a message was too long nothing more is read, whatever the caller makes of that: what
    /// is in it is no reply of the bus's, though it looks like one.
    #[test]
    fn nothing_is_read_on_in_a_message_that_is_too_long() {
        let (stream, mut other) = UnixStream::pair().unwrap();
        let mut long = Writer(vec![b'l', wire::SIGNAL, 0, 1]);
        [MOST as u32, 9, 0].into_iter().for_each(|number| long.number(number));
        other.write_all(&long.0).unwrap();
        for call in 1..3 {
            other.write_all(&reply(call, BUS, None, Some(":1.9"))).unwrap();
        }
        let mut bus = Bus { stream: Some(stream), wanted: || true, calls: 0 };
        let mut fails = || bus.ask("GetNameOwner", "", |_| {}).unwrap_err().to_string();
        assert_eq!([fails(), fails()], ["a message on the bus is too long", FAILED]);
    }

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
        let mut bus = Bus { stream: Some(stream), wanted, calls: 0 };
        let got = bus.wait(|mut message| message.body.text().map(String::from));
        assert_eq!(got.unwrap(), "peas");
        assert!(asked.get() > 2, "it came at once");
    }
}
