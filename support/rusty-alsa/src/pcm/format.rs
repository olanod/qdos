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

mod sealed {
    pub trait Sealed {}
}

/// Trait binding a Rust sample type to its kernel format constant.
///
/// `write` and `read` refuse a sample type that is not the format the stream was
/// configured with. Sealed, as the kernel takes the size of a sample from the format.
pub trait Sample: sealed::Sealed + Copy + Send + Sync + 'static {
    const FORMAT: Format;
}

#[cfg(target_endian = "little")]
mod native {
    use super::*;
    impl sealed::Sealed for i16 {}
    impl Sample for i16 {
        const FORMAT: Format = Format::S16Le;
    }
    impl sealed::Sealed for i32 {}
    impl Sample for i32 {
        const FORMAT: Format = Format::S32Le;
    }
    impl sealed::Sealed for f32 {}
    impl Sample for f32 {
        const FORMAT: Format = Format::FloatLe;
    }
}

#[cfg(target_endian = "big")]
mod native {
    use super::*;
    impl sealed::Sealed for i16 {}
    impl Sample for i16 {
        const FORMAT: Format = Format::S16Be;
    }
    impl sealed::Sealed for i32 {}
    impl Sample for i32 {
        const FORMAT: Format = Format::S32Be;
    }
    impl sealed::Sealed for f32 {}
    impl Sample for f32 {
        const FORMAT: Format = Format::FloatBe;
    }
}

impl sealed::Sealed for u8 {}
impl Sample for u8 {
    const FORMAT: Format = Format::U8;
}
impl sealed::Sealed for i8 {}
impl Sample for i8 {
    const FORMAT: Format = Format::S8;
}
/// 24 bits in three bytes, the lowest first.
impl sealed::Sealed for [u8; 3] {}
impl Sample for [u8; 3] {
    const FORMAT: Format = Format::S24_3Le;
}
