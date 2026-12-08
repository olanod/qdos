//! A firmware that panics a fixed time after start, and so restarts forever: the
//! period is how long the host has to catch it between resets.
#![no_std]
#![no_main]

use esp_hal::delay::Delay;

esp_bootloader_esp_idf::esp_app_desc!();

const PERIOD_MS: u32 = t4_s3::env_ms(option_env!("PANIC_PERIOD_MS"), 3000);

#[esp_hal::main]
fn main() -> ! {
    t4_s3::init("panic-loop");
    Delay::new().delay_millis(PERIOD_MS);
    panic!("{PERIOD_MS} ms after start");
}
