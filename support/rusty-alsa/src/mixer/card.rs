//! Mixer — audio control device.

extern crate alloc;
use alloc::vec::Vec;
use core::ffi::CStr;

use rustix::fd::{AsFd, OwnedFd};

use super::element::{ElemType, Element};
use crate::error::{Error, Result};
use crate::sys::{self, ctl_abi::*, ioctl as cmd, ioctl_update};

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
        use rustix::fs::{Mode, OFlags, open};
        let mut buf = [0u8; 32];
        let path = ctl_path(&mut buf, card);
        let fd = open(path, OFlags::RDWR | OFlags::CLOEXEC, Mode::empty()).map_err(Error::from)?;
        Ok(Mixer { fd })
    }

    /// Get card name.
    #[cfg(feature = "alloc")]
    pub fn card_name(&self) -> Result<alloc::string::String> {
        let mut info = SndCtlCardInfo::zeroed();
        unsafe { ioctl_update::<{ cmd::CTL_CARD_INFO }, _>(&self.fd, &mut info) }?;
        let len = info.name.iter().position(|&b| b == 0).unwrap_or(32);
        Ok(alloc::string::String::from(
            core::str::from_utf8(&info.name[..len]).unwrap_or(""),
        ))
    }

    /// List all mixer control elements.
    ///
    /// Returned elements borrow this mixer's fd and cannot outlive it.
    pub fn elements(&self) -> Result<Vec<Element<'_>>> {
        let ids = self.fetch_ids()?;
        let mut elements = Vec::with_capacity(ids.len());
        for id in &ids {
            if let Some(elem) = self.query_element(*id)? {
                elements.push(elem);
            }
        }
        Ok(elements)
    }

    /// Find a control element by name.
    ///
    /// More efficient than `elements()` — only queries info for the matching element.
    pub fn element_by_name(&self, name: &str) -> Result<Element<'_>> {
        let ids = self.fetch_ids()?;
        let id = ids
            .iter()
            .find(|id| id.name_str() == name)
            .ok_or(Error::DeviceNotFound)?;
        self.query_element(*id)?.ok_or(Error::DeviceNotFound)
    }

    /// Subscribe to control change events.
    pub fn subscribe_events(&self, enabled: bool) -> Result<()> {
        let mut val: i32 = i32::from(enabled);
        unsafe { ioctl_update::<{ cmd::CTL_SUBSCRIBE_EVENTS }, _>(&self.fd, &mut val) }
    }

    /// Wait for a control change event.
    pub fn wait_event(&self, timeout_ms: u32) -> Result<bool> {
        use rustix::event::{PollFd, PollFlags, poll};
        let mut pfds = [PollFd::new(&self.fd, PollFlags::IN)];
        let ts = sys::ms_to_timespec(timeout_ms);
        let n = poll(&mut pfds, Some(&ts)).map_err(Error::from)?;
        Ok(n > 0)
    }

    /// Borrow the underlying file descriptor.
    pub fn as_fd(&self) -> rustix::fd::BorrowedFd<'_> {
        self.fd.as_fd()
    }

    // -- Internal --

    /// Fetch all element IDs from the kernel in two ioctl calls.
    fn fetch_ids(&self) -> Result<Vec<SndCtlElemId>> {
        let mut list = SndCtlElemList::zeroed();
        unsafe { ioctl_update::<{ cmd::CTL_ELEM_LIST }, _>(&self.fd, &mut list) }?;
        let count = list.count;
        if count == 0 {
            return Ok(Vec::new());
        }

        let mut ids = alloc::vec![SndCtlElemId::zeroed(); count as usize];
        list.offset = 0;
        list.space = count;
        list.pids = ids.as_mut_ptr();
        unsafe { ioctl_update::<{ cmd::CTL_ELEM_LIST }, _>(&self.fd, &mut list) }?;
        ids.truncate(list.used as usize);
        Ok(ids)
    }

    /// Query a single element's type and range by its ID.
    fn query_element(&self, id: SndCtlElemId) -> Result<Option<Element<'_>>> {
        let mut info = SndCtlElemInfo::zeroed();
        info.id = id;
        unsafe { ioctl_update::<{ cmd::CTL_ELEM_INFO }, _>(&self.fd, &mut info) }?;

        let elem_type = match resolve_elem_type(&info) {
            Some(t) => t,
            None => return Ok(None),
        };

        Ok(Some(Element {
            fd: self.fd.as_fd(),
            id,
            elem_type,
            count: info.count,
            access: info.access,
        }))
    }
}

/// Map kernel element type to our `ElemType` enum.
fn resolve_elem_type(info: &SndCtlElemInfo) -> Option<ElemType> {
    match info.elem_type {
        ELEM_TYPE_BOOLEAN => Some(ElemType::Boolean),
        ELEM_TYPE_INTEGER => {
            let (min, max, step) = info.integer_range();
            Some(ElemType::Integer { min, max, step })
        }
        ELEM_TYPE_INTEGER64 => {
            let (min, max, step) = info.integer64_range();
            Some(ElemType::Integer64 { min, max, step })
        }
        ELEM_TYPE_ENUMERATED => Some(ElemType::Enumerated {
            items: info.enum_items(),
        }),
        ELEM_TYPE_BYTES => Some(ElemType::Bytes),
        _ => None, // IEC958, unknown types
    }
}

/// Format `/dev/snd/controlC{card}\0` into a stack buffer.
fn ctl_path(buf: &mut [u8; 32], card: u32) -> &CStr {
    let mut i = 0;
    for &b in b"/dev/snd/controlC" {
        buf[i] = b;
        i += 1;
    }
    i += sys::fmt_u32(&mut buf[i..], card);
    buf[i] = 0;
    CStr::from_bytes_with_nul(&buf[..i + 1]).unwrap()
}
