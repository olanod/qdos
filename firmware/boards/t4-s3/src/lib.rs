//! The T4-S3's start, shared by its binaries.
#![no_std]

pub mod rm690b0;

use core::fmt;
use esp_backtrace as _;
use esp_hal::gpio::{Level, Output, OutputConfig};
use esp_hal::peripherals::{GPIO9, GPIO10, GPIO11, GPIO12, GPIO13, GPIO14, GPIO15, GPIO16, Peripherals, SPI2};
use esp_hal::spi::master::{Config, Spi};
use esp_hal::time::Rate;
use esp_println::println;
use rm690b0::Rm690b0;

/// Initialises the chip and logs its [`boot_line`] on the USB port.
pub fn init(name: &str) -> Peripherals {
    let peripherals = esp_hal::init(esp_hal::Config::default());
    println!("{}", boot_line(name));
    peripherals
}

/// Powers the AMOLED and resets it, ready for [`Rm690b0::init`]. Needs the embassy
/// timer running.
pub async fn panel<'d>(
    spi: SPI2<'d>,
    power: GPIO9<'d>,
    reset: GPIO13<'d>,
    sck: GPIO15<'d>,
    cs: GPIO11<'d>,
    sio: (GPIO14<'d>, GPIO10<'d>, GPIO16<'d>, GPIO12<'d>),
) -> Rm690b0<'d> {
    let power = Output::new(power, Level::High, OutputConfig::default());
    let reset = Output::new(reset, Level::High, OutputConfig::default());
    // Reads need a clock period of 150 ns or more (data sheet §7.6.2); one slow clock
    // for everything keeps a single configuration, which is valid.
    let spi = Spi::new(spi, Config::default().with_frequency(Rate::from_mhz(5)))
        .unwrap()
        .with_sck(sck)
        .with_cs(cs)
        .with_sio0(sio.0)
        .with_sio1(sio.1)
        .with_sio2(sio.2)
        .with_sio3(sio.3);
    let mut panel = Rm690b0::new(spi, reset, power);
    panel.reset().await;
    panel
}

/// The line a binary logs first: its name, its build and why the chip last reset.
pub fn boot_line(name: &str) -> impl fmt::Display + '_ {
    fmt::from_fn(move |f| {
        write!(f, "{name} built {} reset {:?}", env!("BUILD_TIME"), esp_hal::system::reset_reason())
    })
}

/// A number of milliseconds from the build's environment, for the test binaries whose
/// timing a test sets.
pub const fn env_ms(value: Option<&str>, default: u32) -> u32 {
    match value {
        Some(ms) => match u32::from_str_radix(ms, 10) {
            Ok(ms) => ms,
            Err(_) => panic!("not a number of milliseconds"),
        },
        None => default,
    }
}

// esp-backtrace calls this after printing a panic. Resetting, rather than spinning with
// interrupts off, gives a panicking firmware back to the bootloader.
#[unsafe(no_mangle)]
fn custom_halt() -> ! {
    esp_hal::system::software_reset()
}
