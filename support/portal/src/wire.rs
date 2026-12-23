//! D-Bus's bytes: each value begins at a multiple of its alignment, after zeros. Whatever the bytes
//! are, a read gives what is there or nothing.

use crate::Failure;

/// How deep values may be in each other: twice as deep as what portals tell of a file.
const DEEPEST: usize = 8;

/// The kinds of a message.
pub const REPLY: u8 = 2;
pub const ERROR: u8 = 3;
pub const SIGNAL: u8 = 4;

/// The bytes of a message's header that say how long it is.
pub const HEAD: usize = 16;

/// How long the message is that begins with this `head`.
pub fn len(head: &[u8]) -> Option<usize> {
    let mut head = Reader { bytes: head, at: 4, big_endian: is_big_endian(head)? };
    let (body, _serial, fields) = (head.number()?, head.number()?, head.number()?);
    HEAD.checked_add(usize::try_from(fields).ok()?)?.checked_next_multiple_of(8)?.checked_add(body.try_into().ok()?)
}

fn is_big_endian(message: &[u8]) -> Option<bool> {
    match message.first()? {
        b'l' => Some(false),
        b'B' => Some(true),
        _ => None,
    }
}

/// What came over the bus: of its header, what tells whose it is and what for.
pub struct Message<'a> {
    pub kind: u8,
    /// By the bus's word.
    pub sender: Option<&'a str>,
    pub path: Option<&'a str>,
    pub member: Option<&'a str>,
    pub error: Option<&'a str>,
    /// The number of the call that it answers.
    pub answers: Option<u32>,
    /// The types of the values in the body.
    pub types: &'a str,
    pub body: Reader<'a>,
}

impl<'a> Message<'a> {
    /// Why a call failed, by the name of the error alone.
    pub fn failed(&self) -> Failure {
        self.error.unwrap_or("no reply").into()
    }

    /// What the whole of a message is. It is none if a field of its header is not of that field's
    /// type, or is there twice: a field that isn't known is stepped over.
    pub fn of(bytes: &'a [u8]) -> Option<Message<'a>> {
        let &[_, kind, ..] = bytes else { return None };
        let mut body = Reader { bytes, at: HEAD - 4, big_endian: is_big_endian(bytes)? };
        let mut fields = body.array(8)?;
        body.align(8)?;
        let (sender, path, member, error, answers) = (None, None, None, None, None);
        let mut message = Message { kind, sender, path, member, error, answers, types: "", body };
        // The codes of those that were there.
        let mut read = Vec::new();
        while !fields.is_read() {
            fields.align(8)?;
            let &[code] = fields.take(1)? else { return None };
            let types = fields.types()?;
            match (code, types) {
                (1, "o") => message.path = Some(fields.text()?),
                (3, "s") => message.member = Some(fields.text()?),
                (4, "s") => message.error = Some(fields.text()?),
                (5, "u") => message.answers = Some(fields.number()?),
                (7, "s") => message.sender = Some(fields.text()?),
                (8, "g") => message.types = fields.types()?,
                // Its interface, whom it is for, and how many descriptors come with it.
                (2 | 6, "s") | (9, "u") => fields.skip(types)?,
                (0..=9, _) => return None,
                _ => fields.skip(types)?,
            }
            if code <= 9 && read.contains(&code) {
                return None;
            }
            read.push(code);
        }
        Some(message)
    }
}

/// The bytes up to the end of a message, or of an array in it, and how far they are read.
#[derive(Clone, Copy)]
pub struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
    big_endian: bool,
}

impl<'a> Reader<'a> {
    pub fn is_read(&self) -> bool {
        self.at >= self.bytes.len()
    }

    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let to = self.at.checked_add(len)?;
        let taken = self.bytes.get(self.at..to)?;
        self.at = to;
        Some(taken)
    }

    pub fn align(&mut self, to: usize) -> Option<()> {
        let zeros = self.at.checked_next_multiple_of(to)? - self.at;
        self.take(zeros)?.iter().all(|&byte| byte == 0).then_some(())
    }

    pub fn number(&mut self) -> Option<u32> {
        self.align(4)?;
        let bytes = self.take(4)?.try_into().ok()?;
        Some(if self.big_endian { u32::from_be_bytes(bytes) } else { u32::from_le_bytes(bytes) })
    }

    pub fn text(&mut self) -> Option<&'a str> {
        let len = self.number()?;
        self.ended(len as usize)
    }

    /// The types of the value that follows, as one that may be of any type has them before it.
    pub fn types(&mut self) -> Option<&'a str> {
        let &[len] = self.take(1)? else { return None };
        self.ended(len.into())
    }

    /// Text of `len` bytes, and the zero after it.
    fn ended(&mut self, len: usize) -> Option<&'a str> {
        let text = str::from_utf8(self.take(len)?).ok()?;
        (self.take(1)? == [0] && !text.contains('\0')).then_some(text)
    }

    /// An array, to be read by itself, whose items are aligned `to` this.
    pub fn array(&mut self, to: usize) -> Option<Reader<'a>> {
        let len = self.number()? as usize;
        self.align(to)?;
        let at = self.at;
        self.take(len)?;
        Some(Reader { bytes: self.bytes.get(..self.at)?, at, ..*self })
    }

    /// Steps over a value of the one type in `types`, unless it has values deeper in each other
    /// than `DEEPEST`.
    pub fn skip(&mut self, types: &str) -> Option<()> {
        self.skip_one(types, DEEPEST)
    }

    fn skip_one(&mut self, types: &str, deepest: usize) -> Option<()> {
        after(types)?.is_empty().then(|| self.skip_first(types, deepest))?
    }

    /// Steps over a value of the first type in `types`. What is in an array is not looked at.
    fn skip_first(&mut self, types: &str, deepest: usize) -> Option<()> {
        let deeper = deepest.checked_sub(1)?;
        match types.as_bytes() {
            [b's' | b'o', ..] => self.text().map(drop),
            [b'g', ..] => self.types().map(drop),
            [b'v', ..] => {
                let types = self.types()?;
                self.skip_one(types, deeper)
            }
            &[b'a', item, ..] => self.array(alignment(item)).map(drop),
            [b'(', ..] => {
                self.align(8)?;
                let mut types = types.get(1..)?;
                while !types.starts_with(')') {
                    self.skip_first(types, deeper)?;
                    types = after(types)?;
                }
                Some(())
            }
            // A number, as long as what it is aligned to.
            &[number, ..] => {
                self.align(alignment(number))?;
                self.take(alignment(number)).map(drop)
            }
            [] => None,
        }
    }
}

/// To what a value is aligned whose types begin with this.
fn alignment(kind: u8) -> usize {
    match kind {
        b'y' | b'g' | b'v' => 1,
        b'n' | b'q' => 2,
        b'x' | b't' | b'd' | b'(' | b'{' => 8,
        _ => 4,
    }
}

/// The types after the first one in `types`.
fn after(types: &str) -> Option<&str> {
    let (first, rest) = types.split_at_checked(1)?;
    match first {
        // An entry, which is only in an array, is a name and one value.
        "a" if rest.starts_with('{') => after(after(rest.get(1..)?)?)?.strip_prefix('}'),
        "a" => after(rest),
        "(" => {
            let mut rest = after(rest)?;
            while !rest.starts_with(')') {
                rest = after(rest)?;
            }
            rest.get(1..)
        }
        _ => "ybnqiuxtdhsogv".contains(first).then_some(rest),
    }
}

/// The bytes of a call, number `serial`, of a `method` with values of these `types`, which `with`
/// writes.
pub fn call(
    serial: u32,
    [to, path, interface]: [&str; 3],
    method: &str,
    types: &str,
    with: impl FnOnce(&mut Writer),
) -> Vec<u8> {
    let mut body = Writer::default();
    with(&mut body);
    // Its numbers begin with their lowest byte; it is a call, with no flags, by D-Bus's version 1.
    let mut call = Writer(vec![b'l', 1, 0, 1]);
    call.number(body.0.len() as u32);
    call.number(serial);
    call.array(|fields| {
        for (code, kind, value) in [(1, "o", path), (2, "s", interface), (3, "s", method), (6, "s", to)] {
            fields.field(code, kind);
            fields.text(value);
        }
        fields.field(8, "g");
        fields.types(types);
    });
    call.align(8);
    call.0.extend(body.0);
    call.0
}

/// Writes what a `Reader` reads.
#[derive(Default)]
pub struct Writer(pub Vec<u8>);

impl Writer {
    pub fn align(&mut self, to: usize) {
        self.0.resize(self.0.len().next_multiple_of(to), 0);
    }

    pub fn number(&mut self, number: u32) {
        self.align(4);
        self.0.extend(number.to_le_bytes());
    }

    pub fn text(&mut self, text: &str) {
        self.number(text.len() as u32);
        self.0.extend(text.as_bytes());
        self.0.push(0);
    }

    pub fn types(&mut self, types: &str) {
        self.0.push(types.len() as u8);
        self.0.extend(types.as_bytes());
        self.0.push(0);
    }

    /// Begins the field `code` of a header: its value follows, of these `types`.
    pub fn field(&mut self, code: u8, types: &str) {
        self.align(8);
        self.0.push(code);
        self.types(types);
    }

    /// Begins what an array tells by a `name`: its value follows, of these `types`.
    pub fn entry(&mut self, name: &str, types: &str) {
        self.align(8);
        self.text(name);
        self.types(types);
    }

    /// An array of what `with` writes, each item aligned to 8.
    pub fn array(&mut self, with: impl FnOnce(&mut Writer)) {
        let mut items = Writer::default();
        with(&mut items);
        self.number(items.0.len() as u32);
        self.align(8);
        self.0.extend(items.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As D-Bus's specification has it.
    #[test]
    fn a_call_is_laid_out_as_the_bus_reads_it() {
        const BUS: &str = "org.freedesktop.DBus";
        let hello = call(1, [BUS, "/org/freedesktop/DBus", BUS], "Hello", "", |_| {});
        let bytes = b"l\x01\0\x01\0\0\0\0\x01\0\0\0\x76\0\0\0\
            \x01\x01o\0\x15\0\0\0/org/freedesktop/DBus\0\0\0\
            \x02\x01s\0\x14\0\0\0org.freedesktop.DBus\0\0\0\0\
            \x03\x01s\0\x05\0\0\0Hello\0\0\0\
            \x06\x01s\0\x14\0\0\0org.freedesktop.DBus\0\0\0\0\
            \x08\x01g\0\0\0\0\0";
        assert_eq!(hello, bytes);
    }

    /// A message says itself in which order the bytes of its numbers are.
    #[test]
    fn a_message_is_read_in_its_own_order() {
        let mut bytes = b"B\x02\0\x01\0\0\0\x09\0\0\0\x07\0\0\0\x1c\
            \x08\x01g\0\x01s\0\0\
            \x05\x01u\0\0\0\x01\x02\
            \x07\x01s\0\0\0\0\x03a.b\0\0\0\0\0\
            \0\0\0\x04:1.7\0"
            .to_vec();
        assert_eq!(len(&bytes), Some(bytes.len()));
        let mut message = Message::of(&bytes).unwrap();
        assert_eq!((message.kind, message.answers, message.sender), (REPLY, Some(258), Some("a.b")));
        assert_eq!((message.types, message.body.text()), ("s", Some(":1.7")));
        bytes[0] = b'm';
        assert_eq!(len(&bytes), None);
    }

    /// A header is read whole or not at all, whatever is in it.
    #[test]
    fn a_header_that_is_wrong_is_none() {
        let read = |fields: &[(u8, &str, &[u8])]| {
            let mut message = Writer(vec![b'l', SIGNAL, 0, 1]);
            message.number(0);
            message.number(1);
            message.array(|all| {
                for (code, types, value) in fields {
                    all.field(*code, types);
                    all.0.extend(*value);
                }
            });
            message.align(8);
            assert_eq!(len(&message.0), Some(message.0.len()));
            for at in 0..message.0.len() {
                for byte in 0..=u8::MAX {
                    let mut changed = message.0.clone();
                    changed[at] = byte;
                    let _ = (len(&changed), Message::of(&changed));
                }
            }
            Message::of(&message.0).map(|message| message.sender.map(String::from))
        };
        let sender = (7, "s", &b"\x04\0\0\0:1.3\0"[..]);
        let known = Some(Some(":1.3".to_string()));
        assert_eq!(read(&[]), Some(None));
        assert_eq!(read(&[sender]), known);
        assert_eq!(read(&[(10, "ay", b"\0\0\0\x01\0\0\0\x07"), sender, (255, "y", b"\x07")]), known);
        for wrong in [
            sender,
            (6, "o", b"\x04\0\0\0:1.3\0"),
            (0, "y", b"\x07"),
            (5, "i", b"\0\0\0\0"),
            (8, "s", b"\x01\0\0\0s\0"),
            (3, "s", b"\x05\0\0\0:1.3\0"),
            (10, "s", b"\x05\0\0\0:1.3\0"),
            (10, "yy", b"\x07\0"),
            // Nine in each other.
            (10, "v", b"\x01v\0\x01v\0\x01v\0\x01v\0\x01v\0\x01v\0\x01v\0\x01y\0\x07"),
        ] {
            assert_eq!(read(&[wrong, sender]), None, "{wrong:?}");
        }
    }
}
