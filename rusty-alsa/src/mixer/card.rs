//! Mixer — audio control device.

extern crate alloc;
use alloc::vec::Vec;

use crate::error::{Error, Result};
use crate::sys::{ioctl as cmd, ctl_abi::*, syscall};
use super::element::{Element, ElemType};

/// An opened mixer for an audio card.
///
/// Provides access to control elements (volume, mute, routing, etc.).
pub struct Mixer {
    fd: i32,
}

impl Mixer {
    /// Open the mixer for a sound card.
    pub fn open(card: u32) -> Result<Self> {
        let mut path = [0u8; 24];
        let n = fmt_ctl_path(&mut path, card);
        let fd = syscall::open_rdwr(&path[..n + 1]).map_err(Error::from_errno)?;
        Ok(Mixer { fd })
    }

    /// Get card name.
    #[cfg(feature = "alloc")]
    pub fn card_name(&self) -> Result<alloc::string::String> {
        let mut info = SndCtlCardInfo::zeroed();
        Error::from_raw(unsafe { syscall::ioctl_ref(self.fd, cmd::CTL_CARD_INFO, &mut info) })?;
        let len = info.name.iter().position(|&b| b == 0).unwrap_or(32);
        Ok(alloc::string::String::from(
            core::str::from_utf8(&info.name[..len]).unwrap_or(""),
        ))
    }

    /// List all mixer control elements.
    pub fn elements(&self) -> Result<Vec<Element>> {
        // First call: get count
        let mut list = SndCtlElemList::zeroed();
        Error::from_raw(unsafe { syscall::ioctl_ref(self.fd, cmd::CTL_ELEM_LIST, &mut list) })?;
        let count = list.count;
        if count == 0 {
            return Ok(Vec::new());
        }

        // Second call: fetch IDs
        let mut ids = alloc::vec![SndCtlElemId::zeroed(); count as usize];
        list.offset = 0;
        list.space = count;
        list.pids = ids.as_mut_ptr();
        Error::from_raw(unsafe { syscall::ioctl_ref(self.fd, cmd::CTL_ELEM_LIST, &mut list) })?;

        // Query each element's type and range
        let mut elements = Vec::with_capacity(count as usize);
        for id in &ids[..list.used as usize] {
            let mut info = SndCtlElemInfo::zeroed();
            info.id = *id;
            if Error::from_raw(unsafe { syscall::ioctl_ref(self.fd, cmd::CTL_ELEM_INFO, &mut info) }).is_err() {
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
                ELEM_TYPE_ENUMERATED => {
                    ElemType::Enumerated { items: info.enum_items() }
                }
                ELEM_TYPE_BYTES => ElemType::Bytes,
                _ => continue, // skip IEC958, unknown types
            };

            elements.push(Element {
                fd: self.fd,
                id: *id,
                elem_type,
                count: info.count,
                access: info.access,
            });
        }

        Ok(elements)
    }

    /// Find a control element by name.
    pub fn element_by_name(&self, name: &str) -> Result<Element> {
        self.elements()?
            .into_iter()
            .find(|e| e.name() == name)
            .ok_or(Error::DeviceNotFound)
    }

    /// Subscribe to control change events.
    pub fn subscribe_events(&self, enabled: bool) -> Result<()> {
        let mut val: i32 = if enabled { 1 } else { 0 };
        Error::from_raw(unsafe { syscall::ioctl_ref(self.fd, cmd::CTL_SUBSCRIBE_EVENTS, &mut val) })?;
        Ok(())
    }

    /// Wait for a control change event.
    pub fn wait_event(&self, timeout_ms: u32) -> Result<bool> {
        let mut pfd = syscall::PollFd {
            fd: self.fd,
            events: syscall::POLLIN,
            revents: 0,
        };
        let n = syscall::ppoll(&mut [pfd], Some(timeout_ms)).map_err(Error::from_errno)?;
        Ok(n > 0)
    }

    /// Raw file descriptor for external event loop integration.
    pub fn as_raw_fd(&self) -> i32 {
        self.fd
    }
}

impl Drop for Mixer {
    fn drop(&mut self) {
        let _ = syscall::close(self.fd);
    }
}

fn fmt_ctl_path(buf: &mut [u8; 24], card: u32) -> usize {
    let prefix = b"/dev/snd/controlC";
    let mut i = 0;
    for &b in prefix { buf[i] = b; i += 1; }
    if card == 0 {
        buf[i] = b'0';
        i += 1;
    } else {
        let mut tmp = [0u8; 10];
        let mut n = card;
        let mut len = 0;
        while n > 0 { tmp[len] = b'0' + (n % 10) as u8; n /= 10; len += 1; }
        for j in 0..len { buf[i] = tmp[len - 1 - j]; i += 1; }
    }
    buf[i] = 0;
    i
}
