//! A message's body, read value by value from its raw bytes, as D-Bus lays them out: each value
//! begins at a multiple of its alignment, after zeros. Whatever the bytes are, a read gives what
//! is there or nothing.

use rustbus::{
    ByteOrder, Signature,
    message_builder::MarshalledMessage,
    signature::{Base, Container, Type},
    wire::{
        marshal::traits::SignatureBuffer,
        unmarshal::{UnmarshalContext, UnmarshalResult, traits::Unmarshal},
    },
};

/// The bytes up to the end of the body, or of an array in it, and how far they are read.
pub struct Body<'a> {
    bytes: &'a [u8],
    at: usize,
    big_endian: bool,
}

/// How `rustbus` gives the raw bytes and their order: to a type of one's own. It reads none.
impl<'a> Unmarshal<'a, '_> for Body<'a> {
    fn unmarshal(raw: &mut UnmarshalContext<'_, 'a>) -> UnmarshalResult<Self> {
        Ok((0, Body { bytes: raw.buf, at: 0, big_endian: matches!(raw.byteorder, ByteOrder::BigEndian) }))
    }
}

/// Of whatever type the body begins with.
impl Signature for Body<'_> {
    fn signature() -> Type {
        u32::signature()
    }
    fn alignment() -> usize {
        1
    }
    fn sig_str(types: &mut SignatureBuffer) {
        u32::sig_str(types);
    }
    fn has_sig(_: &str) -> bool {
        true
    }
}

impl<'a> Body<'a> {
    /// The body of `message`, if its values are of these `types`.
    pub fn of(message: &'a MarshalledMessage, types: &str) -> Option<Body<'a>> {
        (message.get_sig() == types).then(|| message.body.parser().get().ok())?
    }

    pub fn is_read(&self) -> bool {
        self.at >= self.bytes.len()
    }

    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let from = self.at;
        self.at = from.checked_add(len)?;
        self.bytes.get(from..self.at)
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
    pub fn array(&mut self, to: usize) -> Option<Body<'a>> {
        let len = self.number()? as usize;
        self.align(to)?;
        let at = self.at;
        self.take(len)?;
        Some(Body { bytes: self.bytes.get(..self.at)?, at, ..*self })
    }

    /// Steps over a value of the one type in `types`, unless it has values deeper in each other
    /// than `deepest`.
    pub fn skip(&mut self, types: &str, deepest: usize) -> Option<()> {
        // It takes up to 255 bytes, and structs up to 32 deep.
        let Ok([kind]) = <[Type; 1]>::try_from(Type::parse_description(types).ok()?) else { return None };
        self.skip_type(&kind, deepest)
    }

    /// Steps over a value of this `kind`. What is in an array is not looked at.
    fn skip_type(&mut self, kind: &Type, deepest: usize) -> Option<()> {
        let deeper = deepest.checked_sub(1)?;
        match kind {
            Type::Base(Base::String | Base::ObjectPath) => self.text().map(drop),
            Type::Base(Base::Signature) => self.types().map(drop),
            Type::Base(number) => {
                let size = number.get_alignment();
                self.align(size)?;
                self.take(size).map(drop)
            }
            Type::Container(Container::Array(item)) => self.array(item.get_alignment()).map(drop),
            Type::Container(Container::Dict(..)) => self.array(8).map(drop),
            Type::Container(Container::Struct(kinds)) => {
                self.align(8)?;
                kinds.as_ref().iter().try_for_each(|kind| self.skip_type(kind, deeper))
            }
            Type::Container(Container::Variant) => {
                let types = self.types()?;
                self.skip(types, deeper)
            }
        }
    }
}
