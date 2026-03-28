//! Audio sample formats and the `Sample` trait.

use crate::sys::pcm_abi;

/// PCM sample format matching kernel SNDRV_PCM_FORMAT_* constants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum Format {
    S8 = pcm_abi::FORMAT_S8,
    U8 = pcm_abi::FORMAT_U8,
    S16Le = pcm_abi::FORMAT_S16_LE,
    S16Be = pcm_abi::FORMAT_S16_BE,
    S24Le = pcm_abi::FORMAT_S24_LE,
    S24Be = pcm_abi::FORMAT_S24_BE,
    S24_3Le = pcm_abi::FORMAT_S24_3LE,
    S24_3Be = pcm_abi::FORMAT_S24_3BE,
    S32Le = pcm_abi::FORMAT_S32_LE,
    S32Be = pcm_abi::FORMAT_S32_BE,
    FloatLe = pcm_abi::FORMAT_FLOAT_LE,
    FloatBe = pcm_abi::FORMAT_FLOAT_BE,
}

impl Format {
    /// Bytes per sample for this format.
    pub const fn bytes_per_sample(self) -> usize {
        match self {
            Format::S8 | Format::U8 => 1,
            Format::S16Le | Format::S16Be => 2,
            Format::S24_3Le | Format::S24_3Be => 3,
            Format::S24Le
            | Format::S24Be
            | Format::S32Le
            | Format::S32Be
            | Format::FloatLe
            | Format::FloatBe => 4,
        }
    }
}

/// Trait binding a Rust sample type to its kernel format constant.
///
/// Enables typed read/write: `pcm.write(&[i16])` automatically uses S16 native.
pub trait Sample: Copy + Send + Sync + 'static {
    const FORMAT: Format;
}

#[cfg(target_endian = "little")]
mod native {
    use super::*;
    impl Sample for i16 {
        const FORMAT: Format = Format::S16Le;
    }
    impl Sample for i32 {
        const FORMAT: Format = Format::S32Le;
    }
    impl Sample for f32 {
        const FORMAT: Format = Format::FloatLe;
    }
}

#[cfg(target_endian = "big")]
mod native {
    use super::*;
    impl Sample for i16 {
        const FORMAT: Format = Format::S16Be;
    }
    impl Sample for i32 {
        const FORMAT: Format = Format::S32Be;
    }
    impl Sample for f32 {
        const FORMAT: Format = Format::FloatBe;
    }
}

impl Sample for u8 {
    const FORMAT: Format = Format::U8;
}
impl Sample for i8 {
    const FORMAT: Format = Format::S8;
}
