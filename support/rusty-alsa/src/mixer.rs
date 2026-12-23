//! A card's volumes and switches.

use std::fmt;

use rustix::{
    fd::OwnedFd,
    fs::{self, Mode, OFlags},
};

use crate::{
    Error, Result,
    sys::{self, ElemId, ElemInfo, ElemList, ElemValue},
};

/// The controls of a card, which reach all its streams.
#[derive(Debug)]
pub struct Mixer {
    file: OwnedFd,
}

impl Mixer {
    pub fn open(card: u32) -> Result<Mixer> {
        let file = fs::open(format!("/dev/snd/controlC{card}"), OFlags::RDWR | OFlags::CLOEXEC, Mode::empty())?;
        Ok(Mixer { file })
    }

    /// The volumes and switches. A control of another kind is none of them.
    pub fn controls(&self) -> Result<Vec<Control<'_>>> {
        self.ids()?.into_iter().filter_map(|id| self.control_of(id).transpose()).collect()
    }

    /// The volume or switch `name`, such as `Master Playback Volume`.
    pub fn control(&self, name: &str) -> Result<Control<'_>> {
        let id = self.ids()?.into_iter().find(|id| id.name() == name).ok_or(Error::NoControl)?;
        self.control_of(id)?.ok_or(Error::NoControl)
    }

    fn ids(&self) -> Result<Vec<ElemId>> {
        let mut list = ElemList { offset: 0, space: 0, used: 0, count: 0, ids: std::ptr::null_mut(), _reserved: [0; 50] };
        // SAFETY: with no space, the kernel writes no id, and only says how many there are.
        unsafe { sys::elem_list(&self.file, &mut list) }?;
        let mut ids = vec![ElemId::NONE; list.count as usize];
        (list.space, list.ids) = (list.count, ids.as_mut_ptr());
        // SAFETY: `ids` has room for `space` of them.
        unsafe { sys::elem_list(&self.file, &mut list) }?;
        ids.truncate(list.used as usize);
        ids.retain(|id| id.iface == sys::IFACE_MIXER);
        Ok(ids)
    }

    fn control_of(&self, id: ElemId) -> Result<Option<Control<'_>>> {
        let mut info = ElemInfo::of(id);
        sys::elem_info(&self.file, &mut info)?;
        let kind = match info.kind {
            sys::TYPE_BOOLEAN => Kind::Switch,
            sys::TYPE_INTEGER => Kind::Volume { min: info.min, max: info.max },
            _ => return Ok(None),
        };
        Ok(Some(Control { mixer: self, id, kind, channels: info.count }))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// 1 is on, 0 off.
    Switch,
    Volume { min: i64, max: i64 },
}

/// A volume or a switch, with a value for each channel.
pub struct Control<'a> {
    mixer: &'a Mixer,
    id: ElemId,
    kind: Kind,
    channels: u32,
}

impl fmt::Debug for Control<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?} {:?} of {} channels", self.kind, self.name(), self.channels)
    }
}

impl Control<'_> {
    pub fn name(&self) -> &str {
        self.id.name()
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    pub fn channels(&self) -> u32 {
        self.channels
    }

    pub fn value(&self, channel: u32) -> Result<i64> {
        // How many channels it has is what its device says, and may be more than fit.
        let value = self.read()?.values.get(channel as usize).copied();
        value.filter(|_| channel < self.channels).ok_or(Error::InvalidParam)
    }

    /// Sets all channels to `value`.
    pub fn set(&self, value: i64) -> Result<()> {
        let mut values = self.read()?;
        values.values.iter_mut().take(self.channels as usize).for_each(|channel| *channel = value);
        Ok(sys::elem_write(&self.mixer.file, &mut values)?)
    }

    /// How far a volume is up its range, from 0 to 100.
    pub fn percent(&self, channel: u32) -> Result<u32> {
        let (min, max) = self.range()?;
        Ok(to_percent(min, max, self.value(channel)?))
    }

    /// Sets all channels of a volume, by its range.
    pub fn set_percent(&self, percent: u32) -> Result<()> {
        let (min, max) = self.range()?;
        self.set(from_percent(min, max, percent))
    }

    fn range(&self) -> Result<(i64, i64)> {
        match self.kind {
            Kind::Volume { min, max } => Ok((min, max)),
            Kind::Switch => Err(Error::WrongType),
        }
    }

    fn read(&self) -> Result<ElemValue> {
        let mut value = ElemValue::of(self.id);
        sys::elem_read(&self.mixer.file, &mut value)?;
        Ok(value)
    }
}

// A device states its controls' ranges and values, which may be any: a range upside
// down is taken as empty, and a value outside as at its end.

/// The value at `percent` from `min` to `max`.
fn from_percent(min: i64, max: i64, percent: u32) -> i64 {
    let range = (i128::from(max) - i128::from(min)).max(0);
    let value = i128::from(min) + range * i128::from(percent.min(100)) / 100;
    value.try_into().unwrap_or(max)
}

/// How far `value` is from `min` to `max`, of 100.
fn to_percent(min: i64, max: i64, value: i64) -> u32 {
    let range = i128::from(max) - i128::from(min);
    let above = i128::from(value) - i128::from(min);
    let percent = (above * 100).checked_div(range.max(0)).unwrap_or(0);
    percent.clamp(0, 100) as u32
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
