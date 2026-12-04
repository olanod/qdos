//! The ROM's commands, as the T4-S3's ROM answers them (`docs/research/t4-s3.md`).
//!
//! A request is `00`, the opcode, the body's length (2 bytes), a checksum word (only
//! FLASH_DATA's is not 0) and the body. A reply is `01`, the opcode, the body's length,
//! a value word and the body, which ends with a status byte, an error byte and two
//! more. Only a non-zero status means failure; the error byte means something only
//! then, and the value word and the last two bytes only where a command defines them.
//! All words are little-endian.

use crate::{
    Port,
    slip::{self, Got, Reader},
};
use md5::{Digest, Md5};
use std::{
    fmt, io,
    time::{Duration, Instant},
};

/// The commands this crate can send; there is no way to send another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Op {
    FlashBegin = 0x02,
    FlashData = 0x03,
    Sync = 0x08,
    WriteReg = 0x09,
    ReadReg = 0x0A,
    SpiSetParams = 0x0B,
    SpiAttach = 0x0D,
    SpiFlashMd5 = 0x13,
    GetSecurityInfo = 0x14,
}

/// The registers WRITE_REG and READ_REG can reach: the RTC watchdog's and the super
/// watchdog's (esptool v5.7.0, `targets/esp32s3.py`).
#[derive(Clone, Copy)]
#[repr(u32)]
enum Reg {
    WdtConfig0 = 0x6000_8098,
    WdtWprotect = 0x6000_80B0,
    SwdConf = 0x6000_80B4,
    SwdWprotect = 0x6000_80B8,
}

const WDT_WKEY: u32 = 0x50D8_3AA1;
const SWD_WKEY: u32 = 0x8F1D_312A;
const SWD_AUTO_FEED_EN: u32 = 1 << 31;

const CHIP_ESP32S3: u32 = 9;
const SYNC_BODY: [u8; 36] = {
    let mut body = [0x55; 36];
    (body[0], body[1], body[2], body[3]) = (0x07, 0x07, 0x12, 0x20);
    body
};

const KIB: u32 = 1024;
const MIB: u32 = 1024 * KIB;
/// FLASH_DATA's block, as esptool sends it to the ROM.
const BLOCK: usize = 1024;
/// The erase unit: FLASH_BEGIN erases whole sectors, and refuses an offset inside one.
const SECTOR: u32 = 4 * KIB;
/// The largest flash the ESP32-S3 maps.
const FLASH_MAX: u32 = 16 * MIB;

/// Measured replies take milliseconds; FLASH_BEGIN and SPI_FLASH_MD5 take longer, in
/// proportion to their size (4.8 s and 1.8 s a MiB), and get more.
const DEFAULT_WAIT: Duration = Duration::from_secs(3);
const BEGIN_SECS_PER_MIB: u64 = 30;
const MD5_SECS_PER_MIB: u64 = 8;
const SYNC_ATTEMPTS: usize = 8;
const SYNC_WAIT: Duration = Duration::from_millis(200);
/// The ROM answers one SYNC eight times, at once: quiet after a reply means the rest
/// have come.
const SYNC_QUIET: Duration = Duration::from_millis(100);
/// The longest wait for that quiet, after the first reply: a trickle of bytes cannot
/// hold the connection longer, and the watchdog writes are due.
const SYNC_DRAIN: Duration = Duration::from_millis(500);
/// Bytes outside good frames that connecting skips, over all attempts. The ROM's
/// banner is about 150.
const SYNC_NOISE_MAX: usize = 4096;
/// Frames connecting skips, over all attempts.
const SYNC_FRAMES_MAX: usize = 64;

/// What GET_SECURITY_INFO tells of the chip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SecurityInfo {
    /// Secure boot, secure download mode, JTAG and USB switches; 0 on a plain chip.
    pub flags: u32,
    /// `SPI_BOOT_CRYPT_CNT`: flash encryption is on when it is odd.
    pub flash_crypt_cnt: u8,
    pub key_purposes: [u8; 7],
    pub chip_id: u32,
    pub api_version: u32,
}

/// A range of flash to write: `data` at `offset`.
#[derive(Clone, Copy, Debug)]
pub struct Region<'a> {
    pub offset: u32,
    pub data: &'a [u8],
}

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    /// The arguments to [`Rom::flash`], refused before anything was sent.
    Invalid(&'static str),
    /// No SYNC was answered.
    NoSync,
    /// More text or bad frames while connecting than a ROM's banner explains.
    Noise,
    /// Not an ESP32-S3, or one with secure boot, secure download mode or flash
    /// encryption on: nothing more was sent.
    Chip(SecurityInfo),
    /// No reply, or not all of one, by the deadline.
    Timeout(Op),
    /// Something other than the reply: bytes outside a frame, a frame that is not a
    /// reply to `Op`, or one of the wrong length or content.
    Malformed(Op),
    /// The ROM refused the command, with this error code.
    Refused {
        op: Op,
        error: u8,
    },
    /// The ROM's MD5 of the region at this offset is not the data's.
    Mismatch {
        offset: u32,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "{e}"),
            Error::Invalid(what) => write!(f, "{what}"),
            Error::NoSync => write!(f, "no reply to SYNC"),
            Error::Noise => write!(f, "too much noise while connecting"),
            Error::Chip(info) => write!(f, "not a plain ESP32-S3: {info:?}"),
            Error::Timeout(op) => write!(f, "{op:?}: no reply in time"),
            Error::Malformed(op) => write!(f, "{op:?}: a malformed reply"),
            Error::Refused { op, error } => write!(f, "{op:?}: refused, error {error:#04x}"),
            Error::Mismatch { offset } => write!(f, "the flash at {offset:#x} does not hold the data written"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

/// A connection to the ROM in download mode, after a sync and a check of the chip.
pub struct Rom<P> {
    link: Link<P>,
    security: SecurityInfo,
}

impl<P: Port> Rom<P> {
    /// Syncs with the ROM, skipping the text it prints when it starts, and checks with
    /// GET_SECURITY_INFO that this is an ESP32-S3 with no secure boot, secure download
    /// mode or flash encryption; on any other chip nothing more is sent. Then turns the
    /// watchdogs off at once, before the one our firmware armed resets the chip.
    pub fn connect(port: P) -> Result<Self, Error> {
        let mut link = Link { port, reader: Reader::new() };
        link.sync()?;
        let (_, data) = link.command(Op::GetSecurityInfo, &[], 0, 20, DEFAULT_WAIT)?;
        let security = parse_security_info(&data).ok_or(Error::Malformed(Op::GetSecurityInfo))?;
        if security.chip_id != CHIP_ESP32S3 || security.flags != 0 || security.flash_crypt_cnt != 0 {
            return Err(Error::Chip(security));
        }
        let mut rom = Self { link, security };
        rom.disable_watchdogs()?;
        Ok(rom)
    }

    pub fn security_info(&self) -> SecurityInfo {
        self.security
    }

    /// Writes each region into a flash of `flash_size` bytes, then checks each with the
    /// ROM's MD5. `Ok` only if all match.
    ///
    /// The regions are checked first, and nothing is sent unless each is non-empty,
    /// starts on a 4 KiB sector, ends inside the flash, and shares no sector with
    /// another; `flash_size` is a multiple of 4 KiB up to 16 MiB. The ROM stays in
    /// download mode afterwards: FLASH_END would leave it.
    ///
    /// The first refused, malformed or missing reply ends the call: the ROM counts a
    /// refused block, so the next one would land in the wrong place, and keeps the
    /// offset of a refused FLASH_BEGIN, so a block after it would program flash that
    /// was not erased. After [`Error::Refused`] or [`Error::Mismatch`], calling `flash`
    /// again starts over; after any other error, what the stream holds is unknown, and
    /// the caller connects again.
    pub fn flash(&mut self, flash_size: u32, regions: &[Region<'_>]) -> Result<(), Error> {
        check(flash_size, regions)?;
        // The ROM takes the flash for 2 MiB until told otherwise.
        let params = words([0, flash_size, 64 * KIB, SECTOR, 256, 0xFFFF]);
        self.link.command(Op::SpiSetParams, &params, 0, 0, DEFAULT_WAIT)?;
        self.link.command(Op::SpiAttach, &[0; 8], 0, 0, DEFAULT_WAIT)?;
        for region in regions {
            self.write(region)?;
        }
        for region in regions {
            self.verify(region)?;
        }
        Ok(())
    }

    /// esptool's `disable_watchdogs` for an ESP32-S3 on USB-Serial-JTAG: the RTC
    /// watchdog off, the super watchdog fed by the hardware. The USB lines' reset is a
    /// core reset, which leaves the RTC watchdog running, and the ROM does not feed it.
    ///
    /// Seen on the board: with a firmware that arms it for 4 s, the whole chip reset
    /// 3.3 s into download mode; with these writes sent 0.2 s after the sync, the
    /// session lived. This is the only place that sends WRITE_REG or READ_REG.
    fn disable_watchdogs(&mut self) -> Result<(), Error> {
        self.write_reg(Reg::WdtWprotect, WDT_WKEY)?;
        self.write_reg(Reg::WdtConfig0, 0)?;
        self.write_reg(Reg::WdtWprotect, 0)?;
        self.write_reg(Reg::SwdWprotect, SWD_WKEY)?;
        let conf = self.read_reg(Reg::SwdConf)?;
        self.write_reg(Reg::SwdConf, conf | SWD_AUTO_FEED_EN)?;
        self.write_reg(Reg::SwdWprotect, 0)
    }

    fn write_reg(&mut self, reg: Reg, value: u32) -> Result<(), Error> {
        let body = words([reg as u32, value, u32::MAX, 0]);
        self.link.command(Op::WriteReg, &body, 0, 0, DEFAULT_WAIT).map(drop)
    }

    /// The register's value, which READ_REG's reply carries in its value word.
    fn read_reg(&mut self, reg: Reg) -> Result<u32, Error> {
        let (value, _) = self.link.command(Op::ReadReg, &(reg as u32).to_le_bytes(), 0, 0, DEFAULT_WAIT)?;
        Ok(value)
    }

    /// FLASH_BEGIN, which erases the region's sectors, then its blocks; the last is
    /// padded with `ff`, which leaves the erased flash as it is.
    fn write(&mut self, region: &Region<'_>) -> Result<(), Error> {
        let size = len32(region.data)?;
        let blocks = size.div_ceil(BLOCK as u32);
        // The last word: not encrypted.
        let begin = words([size, blocks, BLOCK as u32, region.offset, 0]);
        self.link.command(Op::FlashBegin, &begin, 0, 0, per_mib(BEGIN_SECS_PER_MIB, size))?;
        for (seq, chunk) in (0u32..).zip(region.data.chunks(BLOCK)) {
            let mut block = [0xFF; BLOCK];
            block.iter_mut().zip(chunk).for_each(|(b, c)| *b = *c);
            let checksum = block.iter().fold(0xEF, |sum, b| sum ^ b);
            let mut body = words([BLOCK as u32, seq, 0, 0]);
            body.extend(block);
            self.link.command(Op::FlashData, &body, checksum.into(), 0, DEFAULT_WAIT)?;
        }
        Ok(())
    }

    /// The ROM's MD5 of the region, 32 lowercase hex digits, against the data's.
    fn verify(&mut self, region: &Region<'_>) -> Result<(), Error> {
        let size = len32(region.data)?;
        let body = words([region.offset, size, 0, 0]);
        let (_, digest) = self.link.command(Op::SpiFlashMd5, &body, 0, 32, per_mib(MD5_SECS_PER_MIB, size))?;
        let ours: String = Md5::digest(region.data).iter().map(|b| format!("{b:02x}")).collect();
        if digest != ours.as_bytes() {
            return Err(Error::Mismatch { offset: region.offset });
        }
        Ok(())
    }
}

/// Requests and replies over a port.
struct Link<P> {
    port: P,
    reader: Reader,
}

impl<P: Port> Link<P> {
    fn sync(&mut self) -> Result<(), Error> {
        let (mut noise, mut frames) = (0, 0);
        for _ in 0..SYNC_ATTEMPTS {
            self.send(Op::Sync, &SYNC_BODY, 0, Instant::now() + DEFAULT_WAIT)?;
            let mut deadline = Instant::now() + SYNC_WAIT;
            let mut synced = false;
            // The first reply, then quiet, so that none of the others is left to be
            // taken for the next command's reply; but no longer than SYNC_DRAIN.
            loop {
                let until = if synced { deadline.min(Instant::now() + SYNC_QUIET) } else { deadline };
                match self.reader.next(&mut self.port, until)? {
                    None => break,
                    Some(Got::Noise) => noise += 1,
                    Some(Got::Frame(frame)) => {
                        frames += 1;
                        if !synced && reply(Op::Sync, &frame, 0).is_ok() {
                            synced = true;
                            deadline = Instant::now() + SYNC_DRAIN;
                        }
                    }
                }
                if noise > SYNC_NOISE_MAX || frames > SYNC_FRAMES_MAX {
                    return Err(Error::Noise);
                }
            }
            if synced {
                return Ok(());
            }
        }
        Err(Error::NoSync)
    }

    /// Sends a request and takes the next frame as its reply: the value word, and the
    /// `data_len` bytes before the status.
    fn command(
        &mut self,
        op: Op,
        body: &[u8],
        checksum: u32,
        data_len: usize,
        wait: Duration,
    ) -> Result<(u32, Vec<u8>), Error> {
        let deadline = Instant::now() + wait;
        self.send(op, body, checksum, deadline)?;
        match self.reader.next(&mut self.port, deadline)? {
            None => Err(Error::Timeout(op)),
            Some(Got::Noise) => Err(Error::Malformed(op)),
            Some(Got::Frame(frame)) => reply(op, &frame, data_len),
        }
    }

    fn send(&mut self, op: Op, body: &[u8], checksum: u32, deadline: Instant) -> Result<(), Error> {
        let len = u16::try_from(body.len()).map_err(|_| Error::Invalid("a request too long"))?;
        let mut request = vec![0, op as u8];
        request.extend(len.to_le_bytes());
        request.extend(checksum.to_le_bytes());
        request.extend(body);
        // Whatever came before this request cannot be its reply.
        self.reader.forget_frame();
        Ok(self.port.write_all(&slip::encode(&request), deadline)?)
    }
}

/// The reply to `op` in `frame`: its value word and the `data_len` bytes before the
/// status, or why not.
fn reply(op: Op, frame: &[u8], data_len: usize) -> Result<(u32, Vec<u8>), Error> {
    let malformed = Error::Malformed(op);
    let &[1, got, l0, l1, v0, v1, v2, v3, ref body @ ..] = frame else { return Err(malformed) };
    if got != op as u8 || usize::from(u16::from_le_bytes([l0, l1])) != body.len() {
        return Err(malformed);
    }
    let Some((data, &[status, error, _, _])) = body.split_last_chunk::<4>() else { return Err(malformed) };
    if status != 0 {
        return Err(Error::Refused { op, error });
    }
    if data.len() != data_len {
        return Err(malformed);
    }
    Ok((u32::from_le_bytes([v0, v1, v2, v3]), data.to_vec()))
}

fn parse_security_info(data: &[u8]) -> Option<SecurityInfo> {
    let (flags, rest) = data.split_first_chunk::<4>()?;
    let (&flash_crypt_cnt, rest) = rest.split_first()?;
    let (key_purposes, rest) = rest.split_first_chunk::<7>()?;
    let (chip_id, rest) = rest.split_first_chunk::<4>()?;
    let api_version: &[u8; 4] = rest.try_into().ok()?;
    Some(SecurityInfo {
        flags: u32::from_le_bytes(*flags),
        flash_crypt_cnt,
        key_purposes: *key_purposes,
        chip_id: u32::from_le_bytes(*chip_id),
        api_version: u32::from_le_bytes(*api_version),
    })
}

fn check(flash_size: u32, regions: &[Region<'_>]) -> Result<(), Error> {
    if flash_size == 0 || !flash_size.is_multiple_of(SECTOR) || flash_size > FLASH_MAX {
        return Err(Error::Invalid("the flash size is not a multiple of 4 KiB up to 16 MiB"));
    }
    if regions.is_empty() {
        return Err(Error::Invalid("no region to write"));
    }
    // Each region as the sectors it erases: [start, end).
    let mut spans = Vec::with_capacity(regions.len());
    for region in regions {
        if region.data.is_empty() {
            return Err(Error::Invalid("an empty region"));
        }
        if !region.offset.is_multiple_of(SECTOR) {
            return Err(Error::Invalid("a region not on a 4 KiB sector"));
        }
        match region.offset.checked_add(len32(region.data)?) {
            Some(end) if end <= flash_size => spans.push((region.offset, end.next_multiple_of(SECTOR))),
            _ => return Err(Error::Invalid("a region past the end of the flash")),
        }
    }
    spans.sort_unstable();
    if spans.windows(2).any(|pair| matches!(pair, [(_, end), (start, _)] if end > start)) {
        return Err(Error::Invalid("two regions in one sector"));
    }
    Ok(())
}

fn len32(data: &[u8]) -> Result<u32, Error> {
    u32::try_from(data.len()).map_err(|_| Error::Invalid("a region past the end of the flash"))
}

fn words<const N: usize>(words: [u32; N]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

/// The default wait, and `secs_per_mib` for each MiB of `size`.
fn per_mib(secs_per_mib: u64, size: u32) -> Duration {
    DEFAULT_WAIT + Duration::from_millis(secs_per_mib * 1000 * u64::from(size) / u64::from(MIB))
}
