//! Mixer control elements with typed access.

use rustix::fd::BorrowedFd;
use rustix::ioctl::{self, Updater};

use crate::error::{Error, Result};
use crate::sys::{ioctl as cmd, ctl_abi::*};

/// Type of a mixer control element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElemType {
    Boolean,
    Integer { min: i64, max: i64, step: i64 },
    Enumerated { items: u32 },
    Bytes,
    Integer64 { min: i64, max: i64, step: i64 },
}

/// A mixer control element (volume knob, mute switch, input selector, etc.).
///
/// Borrows the mixer's file descriptor — cannot outlive the [`super::Mixer`].
pub struct Element<'a> {
    pub(super) fd: BorrowedFd<'a>,
    pub(super) id: SndCtlElemId,
    pub(super) elem_type: ElemType,
    pub(super) count: u32,
    pub(super) access: u32,
}

impl core::fmt::Debug for Element<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Element")
            .field("name", &self.name())
            .field("type", &self.elem_type)
            .field("count", &self.count)
            .finish()
    }
}

impl<'a> Element<'a> {
    /// Control name (e.g. "Master Playback Volume").
    pub fn name(&self) -> &str {
        self.id.name_str()
    }

    /// Number of channels/values in this control.
    pub fn count(&self) -> u32 {
        self.count
    }

    /// Whether this control can be written.
    pub fn is_writable(&self) -> bool {
        self.access & ELEM_ACCESS_WRITE != 0
    }

    /// The element type.
    pub fn elem_type(&self) -> ElemType {
        self.elem_type
    }

    fn check_channel(&self, channel: u32) -> Result<()> {
        if channel >= self.count {
            return Err(Error::InvalidParam);
        }
        Ok(())
    }

    // -- Boolean --

    pub fn get_bool(&self, channel: u32) -> Result<bool> {
        self.check_channel(channel)?;
        let val = self.read_value()?;
        Ok(val.get_integer(channel) != 0)
    }

    pub fn set_bool(&self, channel: u32, on: bool) -> Result<()> {
        self.check_channel(channel)?;
        self.write_single(channel, if on { 1 } else { 0 })
    }

    // -- Integer --

    pub fn get_int(&self, channel: u32) -> Result<i64> {
        self.check_channel(channel)?;
        let val = self.read_value()?;
        Ok(val.get_integer(channel))
    }

    pub fn set_int(&self, channel: u32, val: i64) -> Result<()> {
        self.check_channel(channel)?;
        self.write_single(channel, val)
    }

    /// Set all channels to the same integer value.
    pub fn set_all_int(&self, val: i64) -> Result<()> {
        let mut ev = self.read_value()?;
        for ch in 0..self.count {
            ev.set_integer(ch, val);
        }
        self.write_value(&mut ev)
    }

    // -- Percent (convenience for integer controls) --

    /// Get value as percentage (0–100). Only valid for integer types.
    pub fn get_percent(&self, channel: u32) -> Result<u32> {
        self.check_channel(channel)?;
        let ElemType::Integer { min, max, .. } = self.elem_type else {
            return Err(Error::WrongType);
        };
        let val = self.get_int(channel)?;
        if max == min {
            return Ok(0);
        }
        Ok(((val - min) * 100 / (max - min)) as u32)
    }

    /// Set value as percentage (0–100). Only valid for integer types.
    pub fn set_percent(&self, channel: u32, pct: u32) -> Result<()> {
        self.check_channel(channel)?;
        let ElemType::Integer { min, max, .. } = self.elem_type else {
            return Err(Error::WrongType);
        };
        let pct = pct.min(100);
        let val = min + (max - min) * pct as i64 / 100;
        self.set_int(channel, val)
    }

    /// Set all channels to the same percentage.
    pub fn set_all_percent(&self, pct: u32) -> Result<()> {
        let ElemType::Integer { min, max, .. } = self.elem_type else {
            return Err(Error::WrongType);
        };
        let pct = pct.min(100);
        let val = min + (max - min) * pct as i64 / 100;
        self.set_all_int(val)
    }

    // -- Enumerated --

    /// Get current enum item index at channel.
    pub fn get_enum(&self, channel: u32) -> Result<u32> {
        self.check_channel(channel)?;
        let val = self.read_value()?;
        Ok(val.get_enum(channel))
    }

    /// Set enum item index at channel.
    pub fn set_enum(&self, channel: u32, item: u32) -> Result<()> {
        self.check_channel(channel)?;
        let mut ev = self.read_value()?;
        ev.set_enum(channel, item);
        self.write_value(&mut ev)
    }

    /// Get the name of an enum item.
    #[cfg(feature = "alloc")]
    pub fn enum_item_name(&self, item: u32) -> Result<alloc::string::String> {
        let mut info = SndCtlElemInfo::zeroed();
        info.id = self.id;
        info.set_enum_item(item);
        unsafe {
            ioctl::ioctl(
                &self.fd,
                Updater::<{ cmd::CTL_ELEM_INFO }, SndCtlElemInfo>::new(&mut info),
            )
        }
        .map_err(Error::from)?;
        Ok(alloc::string::String::from(info.enum_item_name()))
    }

    // -- Internal --

    fn read_value(&self) -> Result<SndCtlElemValue> {
        let mut val = SndCtlElemValue::zeroed();
        val.id = self.id;
        unsafe {
            ioctl::ioctl(
                &self.fd,
                Updater::<{ cmd::CTL_ELEM_READ }, SndCtlElemValue>::new(&mut val),
            )
        }
        .map_err(Error::from)?;
        Ok(val)
    }

    fn write_value(&self, val: &mut SndCtlElemValue) -> Result<()> {
        val.id = self.id;
        unsafe {
            ioctl::ioctl(
                &self.fd,
                Updater::<{ cmd::CTL_ELEM_WRITE }, SndCtlElemValue>::new(val),
            )
        }
        .map_err(Error::from)?;
        Ok(())
    }

    fn write_single(&self, channel: u32, val: i64) -> Result<()> {
        let mut ev = self.read_value()?;
        ev.set_integer(channel, val);
        self.write_value(&mut ev)
    }
}
