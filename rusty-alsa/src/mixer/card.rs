//! Mixer — audio control device.

extern crate alloc;
use alloc::vec::Vec;
use core::ffi::CStr;

use rustix::fd::{AsFd, OwnedFd};
use rustix::ioctl::{self, Updater};

use crate::error::{Error, Result};
use crate::sys::{ioctl as cmd, ctl_abi::*};
use super::element::{Element, ElemType};

/// An opened mixer for an audio card.
///
/// Provides access to control elements (volume, mute, routing, etc.).
pub struct Mixer {
    fd: OwnedFd,
}

impl core::fmt::Debug for Mixer {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Mixer").finish()
    }
}

impl Mixer {
    /// Open the mixer for a sound card.
    pub fn open(card: u32) -> Result<Self> {
        use rustix::fs::{open, OFlags, Mode};
        let mut buf = [0u8; 32];
        let path = ctl_path(&mut buf, card);
        let fd = open(path, OFlags::RDWR | OFlags::CLOEXEC, Mode::empty())
            .map_err(Error::from)?;
        Ok(Mixer { fd })
    }

    /// Get card name.
    #[cfg(feature = "alloc")]
    pub fn card_name(&self) -> Result<alloc::string::String> {
        let mut info = SndCtlCardInfo::zeroed();
        unsafe {
            ioctl::ioctl(
                &self.fd,
                Updater::<{ cmd::CTL_CARD_INFO }, SndCtlCardInfo>::new(&mut info),
            )
        }
        .map_err(Error::from)?;
        let len = info.name.iter().position(|&b| b == 0).unwrap_or(32);
        Ok(alloc::string::String::from(
            core::str::from_utf8(&info.name[..len]).unwrap_or(""),
        ))
    }

    /// List all mixer control elements.
    ///
    /// Returned elements borrow this mixer's fd and cannot outlive it.
    pub fn elements(&self) -> Result<Vec<Element<'_>>> {
        // First call: get count
        let mut list = SndCtlElemList::zeroed();
        unsafe {
            ioctl::ioctl(
                &self.fd,
                Updater::<{ cmd::CTL_ELEM_LIST }, SndCtlElemList>::new(&mut list),
            )
        }
        .map_err(Error::from)?;
        let count = list.count;
        if count == 0 {
            return Ok(Vec::new());
        }

        // Second call: fetch IDs
        let mut ids = alloc::vec![SndCtlElemId::zeroed(); count as usize];
        list.offset = 0;
        list.space = count;
        list.pids = ids.as_mut_ptr();
        unsafe {
            ioctl::ioctl(
                &self.fd,
                Updater::<{ cmd::CTL_ELEM_LIST }, SndCtlElemList>::new(&mut list),
            )
        }
        .map_err(Error::from)?;

        // Query each element's type and range
        let mut elements = Vec::with_capacity(count as usize);
        for id in &ids[..list.used as usize] {
            let mut info = SndCtlElemInfo::zeroed();
            info.id = *id;
            if unsafe {
                ioctl::ioctl(
                    &self.fd,
                    Updater::<{ cmd::CTL_ELEM_INFO }, SndCtlElemInfo>::new(&mut info),
                )
            }
            .is_err()
            {
                continue;
            }

            let elem_type = match info.elem_type {
                ELEM_TYPE_BOOLEAN => ElemType::Boolean,
                ELEM_TYPE_INTEGER => {
                    let (min, max, step) = info.integer_range();
                    ElemType::Integer { min, max, step }
                }
                ELEM_TYPE_INTEGER64 => {
                    let (min, max, step) = info.integer64_range();
                    ElemType::Integer64 { min, max, step }
                }
                ELEM_TYPE_ENUMERATED => ElemType::Enumerated {
                    items: info.enum_items(),
                },
                ELEM_TYPE_BYTES => ElemType::Bytes,
                _ => continue, // skip IEC958, unknown types
            };

            elements.push(Element {
                fd: self.fd.as_fd(),
                id: *id,
                elem_type,
                count: info.count,
                access: info.access,
            });
        }

        Ok(elements)
    }

    /// Find a control element by name.
    pub fn element_by_name(&self, name: &str) -> Result<Element<'_>> {
        self.elements()?
            .into_iter()
            .find(|e| e.name() == name)
            .ok_or(Error::DeviceNotFound)
    }

    /// Subscribe to control change events.
    pub fn subscribe_events(&self, enabled: bool) -> Result<()> {
        let mut val: i32 = if enabled { 1 } else { 0 };
        unsafe {
            ioctl::ioctl(
                &self.fd,
                Updater::<{ cmd::CTL_SUBSCRIBE_EVENTS }, i32>::new(&mut val),
            )
        }
        .map_err(Error::from)?;
        Ok(())
    }

    /// Wait for a control change event.
    pub fn wait_event(&self, timeout_ms: u32) -> Result<bool> {
        use rustix::event::{poll, PollFd, PollFlags, Timespec};
        let mut pfds = [PollFd::new(&self.fd, PollFlags::IN)];
        let ts = Timespec {
            tv_sec: (timeout_ms / 1000) as i64,
            tv_nsec: ((timeout_ms % 1000) as i64) * 1_000_000,
        };
        let n = poll(&mut pfds, Some(&ts)).map_err(Error::from)?;
        Ok(n > 0)
    }

    /// Borrow the underlying file descriptor.
    pub fn as_fd(&self) -> rustix::fd::BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

// No custom Drop — OwnedFd handles fd cleanup automatically.

/// Format `/dev/snd/controlC{card}\0` into a stack buffer.
fn ctl_path<'a>(buf: &'a mut [u8; 32], card: u32) -> &'a CStr {
    let prefix = b"/dev/snd/controlC";
    let mut i = 0;
    for &b in prefix {
        buf[i] = b;
        i += 1;
    }
    if card == 0 {
        buf[i] = b'0';
        i += 1;
    } else {
        let mut tmp = [0u8; 10];
        let mut n = card;
        let mut len = 0;
        while n > 0 {
            tmp[len] = b'0' + (n % 10) as u8;
            n /= 10;
            len += 1;
        }
        for j in 0..len {
            buf[i] = tmp[len - 1 - j];
            i += 1;
        }
    }
    buf[i] = 0;
    CStr::from_bytes_with_nul(&buf[..i + 1]).unwrap()
}
