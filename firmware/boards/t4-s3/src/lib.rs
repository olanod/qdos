//! The T4-S3's start, shared by its binaries.
#![no_std]

pub mod rm690b0;

use core::fmt;
use esp_backtrace as _;
use esp_hal::peripherals::Peripherals;
use esp_println::println;

/// Initialises the chip and logs its [`boot_line`] on the USB port.
pub fn init(name: &str) -> Peripherals {
    let peripherals = esp_hal::init(esp_hal::Config::default());
    println!("{}", boot_line(name));
    peripherals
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
