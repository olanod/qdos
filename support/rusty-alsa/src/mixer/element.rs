//! Mixer control elements with typed access.

use rustix::fd::BorrowedFd;

use crate::error::{Error, Result};
use crate::sys::{ctl_abi::*, ioctl as cmd, ioctl_update};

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
            .field("channels", &self.count)
            .finish()
    }
}

impl<'a> Element<'a> {
    /// Control name (e.g. "Master Playback Volume").
    pub fn name(&self) -> &str {
        self.id.name_str()
    }

    /// Number of channels/values in this control.
    pub fn channel_count(&self) -> u32 {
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
        Ok(self.read_value()?.get_integer(channel)? != 0)
    }

    pub fn set_bool(&self, channel: u32, on: bool) -> Result<()> {
        self.check_channel(channel)?;
        self.write_single(channel, i64::from(on))
    }

    // -- Integer --

    pub fn get_int(&self, channel: u32) -> Result<i64> {
        self.check_channel(channel)?;
        self.read_value()?.get_integer(channel)
    }

    pub fn set_int(&self, channel: u32, val: i64) -> Result<()> {
        self.check_channel(channel)?;
        self.write_single(channel, val)
    }

    /// Set all channels to the same integer value.
    pub fn set_all_int(&self, val: i64) -> Result<()> {
        let mut ev = self.read_value()?;
        for ch in 0..self.count {
            ev.set_integer(ch, val)?;
        }
        self.write_value(&mut ev)
    }

    // -- Percent (convenience for integer controls) --

    fn int_range(&self) -> Result<(i64, i64)> {
        let ElemType::Integer { min, max, .. } = self.elem_type else {
            return Err(Error::WrongType);
        };
        Ok((min, max))
    }

    fn pct_to_val(&self, pct: u32) -> Result<i64> {
        let (min, max) = self.int_range()?;
        Ok(from_percent(min, max, pct))
    }

    /// Get value as percentage (0–100). Only valid for integer types.
    pub fn get_percent(&self, channel: u32) -> Result<u32> {
        self.check_channel(channel)?;
        let (min, max) = self.int_range()?;
        let val = self.read_value()?.get_integer(channel)?;
        Ok(to_percent(min, max, val))
    }

    /// Set value as percentage (0–100). Only valid for integer types.
    pub fn set_percent(&self, channel: u32, pct: u32) -> Result<()> {
        self.check_channel(channel)?;
        self.set_int(channel, self.pct_to_val(pct)?)
    }

    /// Set all channels to the same percentage.
    pub fn set_all_percent(&self, pct: u32) -> Result<()> {
        self.set_all_int(self.pct_to_val(pct)?)
    }

    // -- Enumerated --

    /// Get current enum item index at channel.
    pub fn get_enum(&self, channel: u32) -> Result<u32> {
        self.check_channel(channel)?;
        self.read_value()?.get_enum(channel)
    }

    /// Set enum item index at channel.
    pub fn set_enum(&self, channel: u32, item: u32) -> Result<()> {
        self.check_channel(channel)?;
        let mut ev = self.read_value()?;
        ev.set_enum(channel, item)?;
        self.write_value(&mut ev)
    }

    /// Get the name of an enum item.
    #[cfg(feature = "alloc")]
    pub fn enum_item_name(&self, item: u32) -> Result<alloc::string::String> {
        let mut info = SndCtlElemInfo::zeroed();
        info.id = self.id;
        info.set_enum_item(item);
        unsafe { ioctl_update::<{ cmd::CTL_ELEM_INFO }, _>(&self.fd, &mut info) }?;
        Ok(alloc::string::String::from(info.enum_item_name()))
    }

    // -- Internal --

    fn read_value(&self) -> Result<SndCtlElemValue> {
        let mut val = SndCtlElemValue::zeroed();
        val.id = self.id;
        unsafe { ioctl_update::<{ cmd::CTL_ELEM_READ }, _>(&self.fd, &mut val) }?;
        Ok(val)
    }

    fn write_value(&self, val: &mut SndCtlElemValue) -> Result<()> {
        val.id = self.id;
        unsafe { ioctl_update::<{ cmd::CTL_ELEM_WRITE }, _>(&self.fd, val) }
    }

    fn write_single(&self, channel: u32, val: i64) -> Result<()> {
        let mut ev = self.read_value()?;
        ev.set_integer(channel, val)?;
        self.write_value(&mut ev)
    }
}

// A device states its elements' ranges and values, which may be any: a range upside
// down is taken as empty, and a value outside as at its end.

/// The value at `pct` of 100 from `min` to `max`.
fn from_percent(min: i64, max: i64, pct: u32) -> i64 {
    let range = (i128::from(max) - i128::from(min)).max(0);
    let val = i128::from(min) + range * i128::from(pct.min(100)) / 100;
    val.try_into().unwrap_or(max)
}

/// How far `val` is from `min` to `max`, of 100.
fn to_percent(min: i64, max: i64, val: i64) -> u32 {
    let range = i128::from(max) - i128::from(min);
    let above = i128::from(val) - i128::from(min);
    let pct = (above * 100).checked_div(range.max(0)).unwrap_or(0);
    pct.clamp(0, 100) as u32
}

#[cfg(test)]
mod tests {
    use super::{from_percent, to_percent};

    #[test]
    fn percent_of_any_range() {
        assert_eq!(from_percent(0, 100, 75), 75);
        assert_eq!(from_percent(-10, 10, 200), 10);
        assert_eq!(from_percent(i64::MIN, i64::MAX, 100), i64::MAX);
        assert_eq!(from_percent(5, -5, 50), 5);

        assert_eq!(to_percent(0, 40, 10), 25);
        assert_eq!(to_percent(i64::MIN, i64::MAX, i64::MAX), 100);
        assert_eq!(to_percent(0, 10, -3), 0);
        assert_eq!(to_percent(0, 10, 30), 100);
        assert_eq!(to_percent(5, 5, 5), 0);
        assert_eq!(to_percent(5, -5, 0), 0);
    }
}
