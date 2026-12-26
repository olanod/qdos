//! A card's volumes and switches, which reach all its streams.

use std::fmt;

use rustix::{
    fd::{AsFd, BorrowedFd, OwnedFd},
    fs::{OFlags, fcntl_getfl, fcntl_setfl},
    io::{self, Errno},
};

use crate::{
    Error, Result,
    sys::{self, ElemId, ElemInfo, ElemValue, Tlv},
};

/// The controls of a card. A poll for reading ends once one changed.
#[derive(Debug)]
pub struct Controls {
    file: OwnedFd,
}

impl Controls {
    /// Those whose node, such as `/dev/snd/controlC0`, `file` is, opened to read and write. It
    /// does not block from then on.
    pub fn new(file: impl Into<OwnedFd>) -> Result<Controls> {
        let file = file.into();
        fcntl_setfl(&file, fcntl_getfl(&file)? | OFlags::NONBLOCK)?;
        sys::subscribe(&file, &mut 1)?;
        Ok(Controls { file })
    }

    /// The kernel's name for the card, which its device may have made up.
    pub fn name(&self) -> Result<String> {
        Ok(sys::card(&self.file)?.name())
    }

    /// What the card is made of, such as `USB3318:0432`, its USB vendor and product.
    pub fn components(&self) -> Result<String> {
        Ok(sys::card(&self.file)?.components())
    }

    /// The volumes and switches that can be set.
    pub fn all(&self) -> Result<Vec<Control>> {
        let mut ids = vec![ElemId::NONE; sys::elem_list(&self.file, &mut [])?];
        let listed = sys::elem_list(&self.file, &mut ids)?;
        ids.into_iter().take(listed).filter_map(|id| self.control(id).transpose()).collect()
    }

    fn control(&self, id: ElemId) -> Result<Option<Control>> {
        let mut info = ElemInfo::of(id);
        sys::elem_info(&self.file, &mut info)?;
        if id.iface != sys::IFACE_MIXER || info.access & sys::ACCESS_READ_WRITE != sys::ACCESS_READ_WRITE {
            return Ok(None);
        }
        let kind = match info.kind {
            sys::TYPE_BOOLEAN => Kind::Switch,
            sys::TYPE_INTEGER => {
                let mut tlv = Tlv::of(id);
                // One without a scale, or with one too long to be a simple one, is a volume all the same.
                let is_read = sys::tlv_read(&self.file, &mut tlv).is_ok();
                let decibels = is_read.then(|| Decibels::parse(tlv.data, info.min, info.max)).flatten();
                Kind::Volume(Volume { min: info.min, max: info.max, decibels })
            }
            _ => return Ok(None),
        };
        Ok(Some(Control { id, kind, channels: info.count as usize }))
    }

    /// The value of its loudest channel: of a switch 1 if any is on, else 0.
    pub fn value(&self, control: &Control) -> Result<i64> {
        let value = self.read(control)?;
        value.values.iter().take(control.channels).copied().max().ok_or(Error::InvalidParam)
    }

    /// Sets all its channels.
    pub fn set(&self, control: &Control, to: i64) -> Result<()> {
        let mut value = self.read(control)?;
        value.values.iter_mut().take(control.channels).for_each(|channel| *channel = to);
        Ok(sys::elem_write(&self.file, &mut value)?)
    }

    fn read(&self, control: &Control) -> Result<ElemValue> {
        let mut value = ElemValue::of(control.id);
        sys::elem_read(&self.file, &mut value)?;
        Ok(value)
    }

    /// Whether any changed since the last call, also by this file.
    pub fn changed(&self) -> Result<bool> {
        // Which ones is not looked at.
        let (mut events, mut changed) = ([0; 16 * sys::EVENT_SIZE], false);
        loop {
            match io::read(&self.file, &mut events) {
                Ok(_) => changed = true,
                Err(Errno::AGAIN) => return Ok(changed),
                Err(e) => return Err(e.into()),
            }
        }
    }
}

impl AsFd for Controls {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.file.as_fd()
    }
}

/// A volume or a switch, with a value for each channel.
#[derive(Clone)]
pub struct Control {
    id: ElemId,
    kind: Kind,
    channels: usize,
}

impl fmt::Debug for Control {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?} of {} channels, {:?}", self.name(), self.channels, self.kind)
    }
}

impl Control {
    /// Such as `PCM Playback Volume`. The device may have made it up; empty if it is no text.
    pub fn name(&self) -> &str {
        self.id.name()
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    /// 1 is on, 0 off.
    Switch,
    Volume(Volume),
}

/// The values that a volume can have.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Volume {
    pub min: i64,
    pub max: i64,
    /// What they stand for, if the device says so.
    pub decibels: Option<Decibels>,
}

/// The scale of a volume whose values are the same number of dB apart.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Decibels {
    /// At the least value, in hundredths of a dB.
    pub min: i32,
    /// At the greatest.
    pub max: i32,
    /// The least value is silence, whatever `min` says.
    pub mutes: bool,
}

/// On a scale no longer than this, in hundredths of a dB, a percent is as many dB everywhere.
const SHORT: f64 = 2400.0;
/// On a longer one, a tenth as loud is so much less.
const TENTH: f64 = 6000.0;

impl Volume {
    /// The value that is heard as `percent` of the greatest, as `alsamixer` has it: 50 is
    /// some 18 dB less than 100. Without a scale it is that much of the values. The least value, if it is
    /// silence, is only for 0: on a short scale others would come to it too. But of a few values the next one
    /// is loud.
    pub fn at(&self, percent: u8) -> i64 {
        let part = f64::from(percent.min(100)) / 100.0;
        let part = match self.curve() {
            // Of 0 the logarithm is infinitely little, and so the least value.
            Some((length, floor)) => 1.0 + (floor + part * (1.0 - floor)).log10() * TENTH / length,
            None => part,
        };
        let above = (part.clamp(0.0, 1.0) * self.length()).round();
        let least = i64::from(percent > 0 && self.length() >= 9.0 && self.decibels.is_some_and(|decibels| decibels.mutes));
        // The float may be past the greatest, or past all.
        self.min.saturating_add((above as i64).max(least)).min(self.max.max(self.min))
    }

    /// How loud `value` is heard, as [`at`](Self::at) has it.
    pub fn percent(&self, value: i64) -> u8 {
        let part = ((value as f64 - self.min as f64) / self.length().max(1.0)).clamp(0.0, 1.0);
        let part = match self.curve() {
            Some((length, floor)) if part > 0.0 => {
                (10f64.powf((part - 1.0) * length / TENTH) - floor) / (1.0 - floor)
            }
            _ => part,
        };
        (part * 100.0).round() as u8
    }

    fn length(&self) -> f64 {
        (self.max as f64 - self.min as f64).max(0.0)
    }

    /// Of a long scale: its length, and how loud its least value is, of 1.
    fn curve(&self) -> Option<(f64, f64)> {
        let Decibels { min, max, mutes } = self.decibels?;
        let length = f64::from(max) - f64::from(min);
        let floor = if mutes { 0.0 } else { 10f64.powf(-length / TENTH) };
        (length > SHORT).then_some((length, floor))
    }
}

impl Decibels {
    /// Of a volume from `min` to `max`, as the kernel tells it (`include/uapi/sound/tlv.h`): a kind, the
    /// length of the rest, and the rest. None if it is of another kind, or makes no sense. That is so too if
    /// it begins at 0 dB or more: cheap devices count from 0 up and mean no dB, and are much louder low on
    /// their scale than one in dB would be.
    fn parse([kind, _, first, second]: [u32; 4], min: i64, max: i64) -> Option<Decibels> {
        let least = first as i32;
        let (greatest, mutes) = match kind {
            sys::TLV_DB_SCALE => {
                let step = i64::from(second & 0xffff);
                let length = max.checked_sub(min)?.checked_mul(step)?;
                (i64::from(least).checked_add(length)?.try_into().ok()?, second & sys::TLV_DB_SCALE_MUTE != 0)
            }
            sys::TLV_DB_MINMAX => (second as i32, false),
            sys::TLV_DB_MINMAX_MUTE => (second as i32, true),
            _ => return None,
        };
        (least < 0 && least < greatest).then_some(Decibels { min: least, max: greatest, mutes })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn volume(min: i64, max: i64, decibels: Option<(i32, i32, bool)>) -> Volume {
        Volume { min, max, decibels: decibels.map(|(min, max, mutes)| Decibels { min, max, mutes }) }
    }

    #[test]
    fn a_scale_is_what_the_kernel_tells() {
        let parse = |kind, first: i32, second: i32| {
            let decibels = Decibels::parse([kind, 8, first as u32, second as u32], 0, 100);
            decibels.map(|Decibels { min, max, mutes }| (min, max, mutes))
        };
        assert_eq!(parse(4, -5000, 0), Some((-5000, 0, false)));
        assert_eq!(parse(5, -5000, 600), Some((-5000, 600, true)));
        // Half a dB a step, without and with silence.
        assert_eq!(parse(1, -4500, 50), Some((-4500, 500, false)));
        assert_eq!(parse(1, -4500, 0x1_0032), Some((-4500, 500, true)));
        // Another kind, none, and upside down.
        assert_eq!([parse(2, -5000, 0), parse(0, 0, 0), parse(4, 0, 0), parse(4, 0, -1)], [None; 4]);
        for (min, max) in [(i64::MIN, i64::MAX), (0, i64::MAX), (0, u32::MAX.into()), (5, -5)] {
            assert_eq!(Decibels::parse([1, 8, -50i32 as u32, 50], min, max), None);
        }
        // From 0 up, of a device that counts in no dB.
        assert_eq!([parse(4, 0, 10_000), parse(4, 100, 10_000), parse(1, 0, 100)], [None; 3]);
    }

    #[test]
    fn a_volume_is_set_as_it_is_heard() {
        // Half a dB a step, 100 dB in all: a tenth is 60 dB less, a half 18.
        let silent = volume(0, 200, Some((-10_000, 0, true)));
        assert_eq!([0, 1, 10, 50, 100, 255].map(|percent| silent.at(percent)), [0, 1, 80, 164, 200, 200]);
        // 28 dB, on which a third as loud is less than the least value.
        let short = volume(0, 151, Some((-2800, 0, true)));
        assert_eq!([0, 1, 30, 33, 100].map(|percent| short.at(percent)), [0, 1, 1, 1, 151]);
        // Silent or loud, and nothing between.
        let two = volume(0, 1, Some((-2800, 0, true)));
        assert_eq!([0, 1, 30, 100].map(|percent| two.at(percent)), [0, 0, 0, 1]);
        // The least value is heard, and is 0: the rest lies above it.
        let heard = volume(-10, 90, Some((-5000, 0, false)));
        assert_eq!([0, 30, 100].map(|percent| heard.at(percent)), [-10, 43, 90]);
        // A short scale, and none.
        let even = [Some((-2000, 0, false)), None].map(|scale| volume(0, 40, scale));
        assert!(even.iter().all(|volume| volume.at(25) == 10 && volume.percent(10) == 25));
        for volume in [silent, heard, even[0], even[1]] {
            assert!((0..=100).map(|percent| volume.at(percent)).is_sorted());
            assert_eq!([volume.min, volume.max].map(|value| volume.percent(value)), [0, 100]);
            assert!((20..=100).all(|percent| volume.percent(volume.at(percent)).abs_diff(percent) <= 2), "{volume:?}");
        }
    }

    /// A device says what values there are, and what they stand for.
    #[test]
    fn a_volume_makes_do_with_any_values() {
        let scales = [None, Some((-5000, 0, false)), Some((i32::MIN, i32::MAX, true))];
        for (min, max) in [(i64::MIN, i64::MAX), (5, 5), (5, -5), (0, i64::MAX), (i64::MAX, i64::MIN)] {
            for volume in scales.map(|scale| volume(min, max, scale)) {
                assert_eq!(volume.at(0), min);
                assert!((0..=100).all(|percent| (min..=max.max(min)).contains(&volume.at(percent))), "{volume:?}");
                assert!([i64::MIN, 0, i64::MAX].iter().all(|value| volume.percent(*value) <= 100));
            }
        }
    }
}
