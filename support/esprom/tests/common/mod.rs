#![allow(dead_code)] // each test file uses a part

//! A fake of the ESP32-S3's ROM in download mode, answering with the bytes captured
//! from the T4-S3 (`docs/research/t4-s3.md`), and what the tests drive it with.

use esprom::{Error, Port, Region, Rom};
use md5::{Digest, Md5};
use std::{
    collections::{BTreeMap, VecDeque},
    io,
    time::{Duration, Instant},
};

pub const KIB: u32 = 1024;
pub const MIB: u32 = 1024 * KIB;
const SECTOR: u32 = 4 * KIB;
/// The T4-S3's flash chip.
const PHYSICAL: u32 = 16 * MIB;
/// What the ROM assumes until SPI_SET_PARAMS.
const DEFAULT_SIZE: u32 = 2 * MIB;

pub const SYNC: u8 = 0x08;
pub const WRITE_REG: u8 = 0x09;
pub const READ_REG: u8 = 0x0A;
pub const SPI_SET_PARAMS: u8 = 0x0B;
pub const SPI_ATTACH: u8 = 0x0D;
pub const SPI_FLASH_MD5: u8 = 0x13;
pub const GET_SECURITY_INFO: u8 = 0x14;
pub const FLASH_BEGIN: u8 = 0x02;
pub const FLASH_DATA: u8 = 0x03;

/// The watchdog registers the client may write, and the eFuse word the research read.
pub const WDTCONFIG0: u32 = 0x6000_8098;
pub const WDTWPROTECT: u32 = 0x6000_80B0;
pub const SWD_CONF: u32 = 0x6000_80B4;
pub const SWD_WPROTECT: u32 = 0x6000_80B8;
const EFUSE_MAC: u32 = 0x6000_7044;

/// The value word of a reply that carries none, as the chip sent it.
const ROM_VALUE: u32 = 0x2012_0707;

/// What the ROM printed on entering download mode.
pub const BANNER: &[u8] = b"ESP-ROM:esp32s3-20210327\r\nBuild:Mar 27 2021\r\n\
rst:0x15 (USB_UART_CHIP_RESET),boot:0x0 (DOWNLOAD(USB/UART0))\r\nSaved PC:0x420ea762\r\n\
waiting for download\r\n";

/// GET_SECURITY_INFO's data on the T4-S3.
pub const SECURITY_INFO: [u8; 20] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x0C, 9, 0, 0, 0, 0, 0, 0, 0];

/// What goes wrong at one request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// No reply.
    Silence,
    /// The first half of the reply, and nothing more.
    Cut,
    /// Random bytes instead of the reply.
    Garbage,
    /// The reply carries another opcode.
    WrongOp,
    /// The reply has status 1.
    ErrorStatus,
    /// The ROM resets as the request arrives: its banner and no reply.
    Reset,
    /// The ROM replies, then resets and prints its banner.
    ResetAfter,
    /// FLASH_DATA programs one bit wrong, and is answered as usual.
    CorruptWrite,
    /// The request arrives with one bit of its checksum wrong: the ROM refuses a block.
    BadChecksum,
    /// The whole chip resets, as a watchdog does: the USB device leaves and the tty
    /// hangs up.
    Die,
}

pub const FAULTS: [Fault; 10] = [
    Fault::Silence,
    Fault::Cut,
    Fault::Garbage,
    Fault::WrongOp,
    Fault::ErrorStatus,
    Fault::Reset,
    Fault::ResetAfter,
    Fault::CorruptWrite,
    Fault::BadChecksum,
    Fault::Die,
];

/// A request as the fake received it.
#[derive(Clone, Debug)]
pub struct Request {
    pub op: u8,
    pub checksum: u32,
    pub body: Vec<u8>,
    /// As it came over the wire, both `c0`s included.
    pub wire: Vec<u8>,
}

impl Request {
    pub fn word(&self, i: usize) -> u32 {
        word(&self.body, i)
    }
}

pub fn word(bytes: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(bytes[4 * i..4 * i + 4].try_into().unwrap())
}

/// FLASH_BEGIN's state, which the ROM keeps even when it refuses one.
struct Begin {
    offset: u32,
    block: u32,
    refused: bool,
    /// The sequence number of the next block, counting refused ones.
    next_seq: u32,
    /// Blocks written: where the next one goes.
    written: u32,
}

pub struct FakeRom {
    pub requests: Vec<Request>,
    rx: Vec<u8>,
    out: VecDeque<u8>,
    /// Every byte it has sent, and whether the client is meant to ignore it: text, the
    /// sync replies, value words, the error byte of a success, the last two bytes, and
    /// the fields of GET_SECURITY_INFO the client does not check.
    pub sent: Vec<(u8, bool)>,
    /// How long the client was willing to wait, at each read: (requests so far, wait).
    pub waits: Vec<(usize, Duration)>,
    seed: u64,
    flash: BTreeMap<u32, Vec<u8>>,
    flash_size: u32,
    begin: Option<Begin>,
    last_error: u8,
    pub regs: BTreeMap<u32, u32>,
    pub security_info: [u8; 20],
    /// Random value words, error bytes of successes and last two bytes, where the chip
    /// sends whatever its buffer held.
    pub noise: Option<Rng>,
    pub fault: Option<(usize, Fault)>,
    rng: Rng,
    /// What WRITE_REG's value word carries: the last value READ_REG read.
    last_read: u32,
    /// If armed, the RTC watchdog resets the whole chip at this many requests after the
    /// first sync, unless turned off by then.
    pub watchdog: usize,
    since_sync: Option<usize>,
    /// The chip reset itself: the transport fails from now on, first with an end of
    /// file, then with EIO, as the tty did.
    dead: Option<bool>,
}

/// WDTCONFIG0 as the chip read it in download mode, with our firmware's watchdog armed.
const WDT_ARMED: u32 = 0xC007_E214;
const WDT_ENABLE: u32 = 1 << 31;
const WDT_WKEY: u32 = 0x50D8_3AA1;
const SWD_WKEY: u32 = 0x8F1D_312A;
const EIO: i32 = 5;

impl FakeRom {
    /// A chip in download mode whose flash holds pseudo-random bytes.
    pub fn new(seed: u64) -> Self {
        Self {
            requests: vec![],
            rx: vec![],
            out: VecDeque::new(),
            sent: vec![],
            waits: vec![],
            seed,
            flash: BTreeMap::new(),
            flash_size: DEFAULT_SIZE,
            begin: None,
            last_error: 0,
            regs: BTreeMap::from([(WDTCONFIG0, 0x4007_EE00), (SWD_CONF, 0x84B0_0000), (EFUSE_MAC, 0xE664_D5B0)]),
            security_info: SECURITY_INFO,
            noise: None,
            fault: None,
            rng: Rng(seed ^ 0x5EED),
            last_read: 0,
            watchdog: usize::MAX,
            since_sync: None,
            dead: None,
        }
    }

    pub fn noisy(seed: u64) -> Self {
        Self { noise: Some(Rng(seed ^ 0xA11CE)), ..Self::new(seed) }
    }

    /// A chip whose firmware armed the RTC watchdog, which then fires `requests` after
    /// the first sync.
    pub fn armed(seed: u64, requests: usize) -> Self {
        let mut fake = Self { watchdog: requests, ..Self::new(seed) };
        fake.regs.insert(WDTCONFIG0, WDT_ARMED);
        fake
    }

    /// A write the chip takes: the watchdogs' registers only while their key is in
    /// their write-protect register.
    fn write_reg(&mut self, addr: u32, value: u32, mask: u32) {
        let unlocked = |protect, key| self.regs.get(&protect) == Some(&key);
        let locked = match addr {
            WDTCONFIG0 => !unlocked(WDTWPROTECT, WDT_WKEY),
            SWD_CONF => !unlocked(SWD_WPROTECT, SWD_WKEY),
            _ => false,
        };
        if !locked {
            let old = self.regs.get(&addr).copied().unwrap_or(0);
            self.regs.insert(addr, old & !mask | value & mask);
        }
    }

    /// Text in the stream before anything else, as after a reset.
    pub fn print(&mut self, text: &[u8]) {
        self.out.extend(text);
        self.sent.extend(text.iter().map(|&b| (b, true)));
    }

    /// Everything sent and not yet read.
    pub fn take_output(&mut self) -> Vec<u8> {
        self.out.drain(..).collect()
    }

    pub fn read_flash(&self, offset: u32, len: usize) -> Vec<u8> {
        (offset..).take(len).map(|a| self.byte(a)).collect()
    }

    /// The first bytes of each sector written or erased.
    pub fn sectors_touched(&self) -> Vec<u32> {
        self.flash.keys().map(|s| s * SECTOR).collect()
    }

    /// What a sector held before anything was written.
    pub fn original(&self, addr: u32) -> u8 {
        Rng(self.seed ^ u64::from(addr).wrapping_mul(0x9E37_79B9)).next() as u8
    }

    fn byte(&self, addr: u32) -> u8 {
        match self.flash.get(&(addr / SECTOR)) {
            Some(sector) => sector[(addr % SECTOR) as usize],
            None => self.original(addr),
        }
    }

    fn sector(&mut self, index: u32) -> &mut Vec<u8> {
        if !self.flash.contains_key(&index) {
            let original = (0..SECTOR).map(|i| self.original(index * SECTOR + i)).collect();
            self.flash.insert(index, original);
        }
        self.flash.get_mut(&index).unwrap()
    }

    fn erase(&mut self, offset: u32, size: u32) {
        for index in offset / SECTOR..(offset + size).div_ceil(SECTOR) {
            self.sector(index).fill(0xFF);
        }
    }

    /// Flash programming can only clear bits: what is left is the AND.
    fn program(&mut self, offset: u32, data: &[u8]) {
        for (addr, &b) in (offset..PHYSICAL).zip(data) {
            self.sector(addr / SECTOR)[(addr % SECTOR) as usize] &= b;
        }
    }

    fn reset(&mut self) {
        self.flash_size = DEFAULT_SIZE;
        self.begin = None;
        self.last_error = 0;
        self.print(BANNER);
    }

    fn receive(&mut self, byte: u8) {
        if byte != 0xC0 {
            self.rx.push(byte);
            return;
        }
        if self.rx.is_empty() {
            return;
        }
        let raw = std::mem::take(&mut self.rx);
        let content = unslip(&raw);
        if content.len() < 8 || content[0] != 0 {
            return;
        }
        let request = Request {
            op: content[1],
            checksum: word(&content, 1),
            body: content[8..].to_vec(),
            wire: [&[0xC0][..], &raw, &[0xC0]].concat(),
        };
        assert_eq!(usize::from(u16::from_le_bytes([content[2], content[3]])), request.body.len());
        self.handle(request);
    }

    fn handle(&mut self, mut request: Request) {
        let index = self.requests.len();
        self.requests.push(request.clone());
        let fault = self.fault.filter(|(at, _)| *at == index).map(|(_, f)| f);
        let fires = self.since_sync.is_some_and(|n| n >= self.watchdog) && self.regs[&WDTCONFIG0] & WDT_ENABLE != 0;
        match fault {
            _ if fires => return self.dead = Some(false),
            Some(Fault::Die) => return self.dead = Some(false),
            Some(Fault::Silence) => return,
            Some(Fault::Reset) => return self.reset(),
            Some(Fault::BadChecksum) => request.checksum ^= 1,
            _ => {}
        }
        if let Some(n) = &mut self.since_sync {
            *n += 1;
        } else if request.op == SYNC {
            self.since_sync = Some(0);
        }
        let mut replies = self.answer(&request, fault == Some(Fault::CorruptWrite));
        match fault {
            Some(Fault::WrongOp) => replies.iter_mut().for_each(|r| r.content[1] ^= 0x40),
            Some(Fault::ErrorStatus) => replies.iter_mut().for_each(Reply::refuse),
            _ => {}
        }
        let wire: Vec<(u8, bool)> = replies.iter().flat_map(Reply::slip).collect();
        let wire = match fault {
            Some(Fault::Cut) => wire[..wire.len().min(replies[0].slip().len()) / 2].to_vec(),
            Some(Fault::Garbage) => {
                let n = 1 + self.rng.below(40);
                (0..n).map(|_| (self.rng.byte(), false)).collect()
            }
            _ => wire,
        };
        self.out.extend(wire.iter().map(|&(b, _)| b));
        self.sent.extend(wire);
        if fault == Some(Fault::ResetAfter) {
            self.reset();
        }
    }

    fn answer(&mut self, request: &Request, corrupt: bool) -> Vec<Reply> {
        let op = request.op;
        let body = &request.body;
        match op {
            // Eight replies to one SYNC; the client ignores all but one of them.
            SYNC if body[..] == SYNC_BODY[..] => (0..8).map(|_| self.reply(op, None, &[], 0, 0).ignorable()).collect(),
            GET_SECURITY_INFO => {
                let info = self.security_info;
                // The key purposes and the API version are not checked.
                let data: Vec<(u8, bool)> =
                    info.iter().enumerate().map(|(i, &b)| (b, (5..12).contains(&i) || i >= 16)).collect();
                vec![self.reply_with(op, Some(0), &data, 0, 0)]
            }
            READ_REG if body.len() == 4 => {
                self.last_read = self.regs.get(&word(body, 0)).copied().unwrap_or(0);
                vec![self.reply(op, Some(self.last_read), &[], 0, 0)]
            }
            WRITE_REG if body.len() == 16 => {
                self.write_reg(word(body, 0), word(body, 1), word(body, 2));
                // A value word of no meaning, as captured; noise when noisy.
                let value = self.noise.is_none().then_some(self.last_read);
                vec![self.reply(op, value, &[], 0, 0)]
            }
            SPI_SET_PARAMS if body.len() == 24 => {
                self.flash_size = word(body, 1);
                vec![self.reply(op, None, &[], 0, 0)]
            }
            SPI_ATTACH if body.len() == 8 => vec![self.reply(op, None, &[], 0, 0)],
            FLASH_BEGIN if body.len() == 20 => {
                let (size, block, offset) = (word(body, 0), word(body, 2), word(body, 3));
                // Refused, nothing erased, but the offset kept.
                let refused = offset % SECTOR != 0 || u64::from(offset) + u64::from(size) > u64::from(self.flash_size);
                self.begin = Some(Begin { offset, block, refused, next_seq: 0, written: 0 });
                if refused {
                    return vec![self.reply(op, None, &[], 6, 0xFFFF)];
                }
                self.erase(offset, size);
                vec![self.reply(op, None, &[], 0, 0xFFFF)]
            }
            FLASH_DATA if body.len() >= 16 => {
                let (len, seq) = (word(body, 0), word(body, 1));
                let mut data = body[16..].to_vec();
                let Some(begin) = self.begin.as_mut().filter(|_| data.len() == len as usize) else {
                    return vec![self.reply(op, None, &[], 5, 0)];
                };
                if seq != begin.next_seq {
                    return vec![self.reply(op, None, &[], 5, 0x3839)];
                }
                // Counted, but not written.
                begin.next_seq += 1;
                if u32::from(data.iter().fold(0xEF, |c, b| c ^ b)) != request.checksum {
                    return vec![self.reply(op, None, &[], 7, 0xFFFF)];
                }
                let at = begin.offset + begin.written * begin.block;
                begin.written += 1;
                let refused = begin.refused;
                if corrupt {
                    data[0] ^= 0x01;
                }
                self.program(at, &data);
                vec![self.reply(op, None, &[], if refused { 8 } else { 0 }, 0xFFFF)]
            }
            SPI_FLASH_MD5 if body.len() == 16 => {
                let (offset, size) = (word(body, 0), word(body, 1));
                if u64::from(offset) + u64::from(size) > u64::from(self.flash_size) {
                    // A body of the usual length, filled with what the buffer held.
                    let stale: Vec<(u8, bool)> = (0..32).map(|_| (self.rng.byte(), false)).collect();
                    return vec![self.reply_with(op, None, &stale, 9, 0xFFFF)];
                }
                let digest = Md5::digest(self.read_flash(offset, size as usize));
                let hex: Vec<(u8, bool)> =
                    digest.iter().flat_map(|b| format!("{b:02x}").into_bytes()).map(|b| (b, false)).collect();
                vec![self.reply_with(op, None, &hex, 0, 0)]
            }
            // The ROM's "invalid message".
            _ => vec![self.reply(op, None, &[], 5, 0)],
        }
    }

    /// A reply with no data; see [`Self::reply_with`].
    fn reply(&mut self, op: u8, value: Option<u32>, data: &[u8], error: u8, last_two: u16) -> Reply {
        let data: Vec<(u8, bool)> = data.iter().map(|&b| (b, false)).collect();
        self.reply_with(op, value, &data, error, last_two)
    }

    /// `value` for a command that defines it; an `error` of 0 is a success, which
    /// carries the last error code, stale.
    fn reply_with(&mut self, op: u8, value: Option<u32>, data: &[(u8, bool)], error: u8, last_two: u16) -> Reply {
        let (value, last_two, stale) = match (&mut self.noise, value) {
            (Some(rng), v) => (v.unwrap_or(rng.next() as u32), rng.next() as u16, rng.byte()),
            (None, v) => (v.unwrap_or(ROM_VALUE), last_two, self.last_error),
        };
        let (status, error) = if error == 0 { (0, stale) } else { (1, error) };
        if status == 1 {
            self.last_error = error;
        }
        let len = (data.len() + 4) as u16;
        let mut reply = Reply::default();
        reply.push(&[1, op], false);
        reply.push(&len.to_le_bytes(), false);
        reply.push(&value.to_le_bytes(), true);
        data.iter().for_each(|&(b, ignorable)| reply.push(&[b], ignorable));
        reply.push(&[status], false);
        reply.push(&[error], status == 0);
        reply.push(&last_two.to_be_bytes(), true);
        reply
    }
}

impl Port for FakeRom {
    fn write_all(&mut self, bytes: &[u8], _: Instant) -> io::Result<()> {
        if self.dead.is_some() {
            return Err(io::Error::from_raw_os_error(EIO));
        }
        bytes.iter().for_each(|&b| self.receive(b));
        Ok(())
    }

    /// Whatever is waiting; when nothing is, the deadline has passed.
    fn read(&mut self, buf: &mut [u8], deadline: Instant) -> io::Result<usize> {
        match self.dead.replace(true) {
            None => self.dead = None,
            Some(false) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Some(true) => return Err(io::Error::from_raw_os_error(EIO)),
        }
        self.waits.push((self.requests.len(), deadline.saturating_duration_since(Instant::now())));
        let n = buf.len().min(self.out.len());
        buf.iter_mut().zip(self.out.drain(..n)).for_each(|(b, x)| *b = x);
        Ok(n)
    }
}

/// A reply's content, with whether the client is meant to ignore each byte.
#[derive(Default)]
struct Reply {
    content: Vec<u8>,
    ignorable: Vec<bool>,
    /// The whole frame, delimiters too.
    all_ignorable: bool,
}

impl Reply {
    fn push(&mut self, bytes: &[u8], ignorable: bool) {
        self.content.extend(bytes);
        self.ignorable.extend(bytes.iter().map(|_| ignorable));
    }

    fn ignorable(self) -> Self {
        Self { all_ignorable: true, ..self }
    }

    /// Status 1, error 7, where the status is.
    fn refuse(&mut self) {
        let at = self.content.len() - 4;
        self.content[at] = 1;
        self.content[at + 1] = 7;
    }

    fn slip(&self) -> Vec<(u8, bool)> {
        let edge = (0xC0, self.all_ignorable);
        let mut out = vec![edge];
        for (&b, &ignorable) in self.content.iter().zip(&self.ignorable) {
            let ignorable = ignorable || self.all_ignorable;
            match b {
                0xC0 => out.extend([(0xDB, ignorable), (0xDC, ignorable)]),
                0xDB => out.extend([(0xDB, ignorable), (0xDD, ignorable)]),
                b => out.push((b, ignorable)),
            }
        }
        out.push(edge);
        out
    }
}

pub const SYNC_BODY: [u8; 36] = {
    let mut body = [0x55; 36];
    (body[0], body[1], body[2], body[3]) = (0x07, 0x07, 0x12, 0x20);
    body
};

pub fn unslip(raw: &[u8]) -> Vec<u8> {
    let mut out = vec![];
    let mut bytes = raw.iter();
    while let Some(&b) = bytes.next() {
        out.push(match (b, bytes.as_slice().first()) {
            (0xDB, Some(0xDC)) => {
                bytes.next();
                0xC0
            }
            (0xDB, Some(0xDD)) => {
                bytes.next();
                0xDB
            }
            _ => b,
        });
    }
    out
}

/// A request on the wire, as the research file writes it.
pub fn request(op: u8, body: &[u8], checksum: u32) -> Vec<u8> {
    let mut content = vec![0, op];
    content.extend((body.len() as u16).to_le_bytes());
    content.extend(checksum.to_le_bytes());
    content.extend(body);
    let mut out = vec![0xC0];
    for b in content {
        match b {
            0xC0 => out.extend([0xDB, 0xDC]),
            0xDB => out.extend([0xDB, 0xDD]),
            b => out.push(b),
        }
    }
    out.push(0xC0);
    out
}

pub fn words(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

/// Bytes from the research file's notation: hex, spaces ignored.
pub fn hex(s: &str) -> Vec<u8> {
    let digits: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    digits.chunks(2).map(|d| u8::from_str_radix(std::str::from_utf8(d).unwrap(), 16).unwrap()).collect()
}

/// Data written at an offset, owned.
#[derive(Clone, Debug)]
pub struct Image {
    pub offset: u32,
    pub data: Vec<u8>,
}

pub fn regions(images: &[Image]) -> Vec<Region<'_>> {
    images.iter().map(|i| Region { offset: i.offset, data: &i.data }).collect()
}

/// Connect, then flash.
pub fn session(port: impl Port, flash_size: u32, images: &[Image]) -> Result<(), Error> {
    Rom::connect(port)?.flash(flash_size, &regions(images))
}

impl FakeRom {
    /// The flash holds each image, the rest of each sector it erased is erased, and
    /// every other sector is as it was.
    pub fn holds(&self, images: &[Image]) -> bool {
        let mut sectors = vec![];
        for image in images {
            if self.read_flash(image.offset, image.data.len()) != image.data {
                return false;
            }
            let end = image.offset + image.data.len() as u32;
            let tail = self.read_flash(end, (end.next_multiple_of(SECTOR) - end) as usize);
            if tail.iter().any(|&b| b != 0xFF) {
                return false;
            }
            sectors.extend((image.offset..end).step_by(SECTOR as usize));
        }
        sectors.sort_unstable();
        self.sectors_touched() == sectors
    }
}

/// The bytes `flashwrite.py`'s `pattern` makes.
pub fn pattern(seed: u32, size: usize) -> Vec<u8> {
    let mut x = seed;
    let mut out = vec![];
    while out.len() < size {
        x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
        out.extend(x.to_le_bytes());
    }
    out.truncate(size);
    out
}

/// splitmix64.
#[derive(Clone)]
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    pub fn byte(&mut self) -> u8 {
        self.next() as u8
    }

    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    pub fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.byte()).collect()
    }
}
