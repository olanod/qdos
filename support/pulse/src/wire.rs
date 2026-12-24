//! The protocol's messages, as far as a stream that records needs them: a [`Header`], and
//! then either sound or values, each after a letter for its type, big end first.
//!
//! PulseAudio writes the protocol down in its sources: the numbers in `native-common.h`, the
//! letters in `tagstruct.h`, and the order of what [`record`] asks in
//! `command_create_record_stream` of `protocol-native.c`. The commands and the errors have their own names here.

use std::io::{Error, ErrorKind, Result};

/// The bytes before each message.
pub const HEADER: usize = 20;
/// The place of the secret that lets the programs of another user in. The server knows its own
/// user's by their socket, in `command_auth` of `protocol-native.c`; and PipeWire's, in
/// `do_command_auth` of its `pulse-server.c`, looks only at how long this is.
const NO_COOKIE: [u8; 256] = [0; 256];
/// The most bytes in a message.
const MOST: usize = 256 << 10;

const VERSION: u32 = 22;
/// The bits of a number that say a version; others say how memory is shared.
const VERSIONS: u32 = 0xffff;

/// The channel of what is no sound.
const WORDS: u32 = u32::MAX;

// `PA_COMMAND_…`: what a message is.
const ERROR: u32 = 0;
const REPLY: u32 = 2;
const CREATE_RECORD_STREAM: u32 = 5;
const AUTH: u32 = 8;
const SET_CLIENT_NAME: u32 = 9;
const RECORD_STREAM_KILLED: u32 = 65;

// `PA_ERR_…`: why the server says no.
const ACCESS: u32 = 1;
const NOENTITY: u32 = 5;

/// Samples of 16 bit, the little end first, in one channel.
const S16LE: u8 = 3;
const MONO: u8 = 0;

pub fn wrong(what: &str) -> Error {
    Error::new(ErrorKind::InvalidData, format!("the sound server sent {what}"))
}

/// A message that comes, with how many bytes it still has.
#[derive(Clone, Copy, Debug)]
pub struct Header {
    pub left: usize,
    /// The stream whose sound it is, or `None` for what the server says.
    pub channel: Option<u32>,
}

impl Header {
    pub fn read(bytes: &[u8]) -> Result<Self> {
        let numbers = bytes.as_chunks::<4>().0.iter().map(|number| u32::from_be_bytes(*number));
        // The two after them are where the sound belongs, and the last is how it comes: all 0 is
        // right after the sound before, and in the message itself.
        let [length, channel, 0, 0, 0] = numbers.collect::<Vec<_>>()[..] else { return Err(wrong("no header")) };
        let left = usize::try_from(length).ok().filter(|left| *left <= MOST).ok_or_else(|| wrong("too much at once"))?;
        Ok(Self { left, channel: (channel != WORDS).then_some(channel) })
    }
}

/// What this asks: it has a number, which the answer has too.
struct Ask(Vec<u8>);

impl Ask {
    fn new(what: u32, number: u32) -> Self {
        Self(vec![0; HEADER]).number(what).number(number)
    }

    fn value(mut self, kind: u8, value: &[u8]) -> Self {
        self.0.push(kind);
        self.0.extend(value);
        self
    }

    fn number(self, number: u32) -> Self {
        self.value(b'L', &number.to_be_bytes())
    }

    fn no(self, times: usize) -> Self {
        (0..times).fold(self, |ask, _| ask.value(b'0', &[]))
    }

    fn yes(self) -> Self {
        self.value(b'1', &[])
    }

    fn text(self, text: &str) -> Self {
        self.value(b't', text.as_bytes()).raw(&[0])
    }

    fn bytes(self, bytes: &[u8]) -> Self {
        let length = bytes.len() as u32;
        self.value(b'x', &length.to_be_bytes()).raw(bytes)
    }

    fn raw(mut self, bytes: &[u8]) -> Self {
        self.0.extend(bytes);
        self
    }

    /// The one property `key`, which is a text.
    fn property(self, key: &str, value: &str) -> Self {
        let value = [value.as_bytes(), &[0]].concat();
        self.value(b'P', &[]).text(key).number(value.len() as u32).bytes(&value).value(b'N', &[])
    }

    fn done(self) -> Vec<u8> {
        let Self(mut bytes) = self;
        let length = (bytes.len() - HEADER) as u32;
        let header = [length, WORDS, 0, 0, 0].map(u32::to_be_bytes);
        bytes.splice(..HEADER, header.into_iter().flatten());
        bytes
    }
}

/// To be let in: with no shared memory, so that all sound comes in the messages.
pub fn let_in(ask: u32) -> Vec<u8> {
    Ask::new(AUTH, ask).number(VERSION).bytes(&NO_COOKIE).done()
}

/// To be known as `name`.
pub fn name(ask: u32, name: &str) -> Vec<u8> {
    Ask::new(SET_CLIENT_NAME, ask).property("application.name", name).done()
}

/// To record from the microphone that the user chose, `rate` samples a second, `at_once` bytes
/// at a time, of which the server keeps up to `most`.
pub fn record(ask: u32, name: &str, rate: u32, at_once: u32, most: u32) -> Vec<u8> {
    let ask = Ask::new(CREATE_RECORD_STREAM, ask).value(b'a', &sample_spec(rate)).value(b'm', &[1, MONO]);
    // No number, but a name.
    let ask = ask.number(u32::MAX).text("@DEFAULT_SOURCE@");
    // Not `corked`: it begins at once. `no_remap`, `no_remix`, `fix_format`, `fix_rate`,
    // `fix_channels`, `no_move`, `variable_rate`, `peak_detect`: the server may change what comes
    // from the microphone into what is asked for here, and take another microphone.
    let ask = ask.number(most).no(1).number(at_once).no(8);
    // `adjust_latency`: the microphone's own pieces are to be no longer than ours.
    let ask = ask.yes().property("media.name", name);
    // Not what one other program plays; no `early_requests`, `dont_inhibit_auto_suspend`,
    // `fail_on_suspend`; and no other formats.
    let ask = ask.number(u32::MAX).no(3).value(b'B', &[0]);
    // Nor a volume, so that it is as loud as the server has it: no `muted`, `volume_set`,
    // `muted_set`, `relative_volume`, and no `passthrough`.
    ask.value(b'v', &[1, 0, 0, 0, 0]).no(5).done()
}

fn sample_spec(rate: u32) -> [u8; 6] {
    let [a, b, c, d] = rate.to_be_bytes();
    [S16LE, 1, a, b, c, d]
}

/// The values in what the server says.
pub struct Values<'a>(&'a [u8]);

impl Values<'_> {
    fn next<const N: usize>(&mut self, kind: u8) -> Result<[u8; N]> {
        let value = self.0.split_first().filter(|(first, _)| **first == kind);
        let (value, rest) = value.and_then(|(_, rest)| rest.split_first_chunk()).ok_or_else(|| wrong("other values"))?;
        self.0 = rest;
        Ok(*value)
    }

    fn number(&mut self) -> Result<u32> {
        self.next(b'L').map(u32::from_be_bytes)
    }
}

/// What the server `said`, if it answers the ask with this number. Fails if it says no.
pub fn answer(said: &[u8], ask: u32) -> Result<Option<Values<'_>>> {
    let mut values = Values(said);
    let what = values.number()?;
    if !matches!(what, ERROR | REPLY) || values.number()? != ask {
        return Ok(None);
    }
    if what == REPLY {
        return Ok(Some(values));
    }
    Err(match values.number()? {
        ACCESS => Error::new(ErrorKind::PermissionDenied, "the sound server refuses this program, without a cookie"),
        NOENTITY => Error::new(ErrorKind::NotFound, "the sound server has no microphone"),
        code => Error::other(format!("the sound server says no, with its error {code}")),
    })
}

/// Whether the server that let this in speaks our version, too.
pub fn is_let_in(mut answer: Values) -> Result<()> {
    let version = answer.number()? & VERSIONS;
    if version < VERSION {
        return Err(Error::other(format!("the sound server speaks only version {version} of its protocol")));
    }
    Ok(())
}

/// The channel of the stream that records `rate` samples a second, and how many bytes the server
/// keeps of it, which may be others than it was asked for.
pub fn channel(mut answer: Values, rate: u32) -> Result<(u32, u32)> {
    // After the channel comes its other number, and last how much comes at once.
    let (channel, _, most, _) = (answer.number()?, answer.number()?, answer.number()?, answer.number()?);
    if channel == WORDS || answer.next(b'a')? != sample_spec(rate) {
        return Err(wrong("a stream that is not the one asked for"));
    }
    Ok((channel, most))
}

/// Whether the server says that the stream has ended.
pub fn ended(said: &[u8]) -> Result<bool> {
    Ok(Values(said).number()? == RECORD_STREAM_KILLED)
}
