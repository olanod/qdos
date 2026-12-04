//! Arms the RTC watchdog to reset the whole system, then feeds it forever. The host's
//! way into download mode is a core reset, which leaves the RTC domain and this
//! watchdog running: this firmware shows what that does to the ROM's download mode.
//! RWDT_TIMEOUT_MS (4000 by default) and RWDT_FEED_MS (1000) set how long the ROM has.
#![no_std]
#![no_main]

use esp_hal::delay::Delay;
use esp_hal::rtc_cntl::{Rtc, RwdtStage};
use esp_hal::time::Duration;
use esp_println::println;

esp_bootloader_esp_idf::esp_app_desc!();

const TIMEOUT_MS: u32 = t4_s3::env_ms(option_env!("RWDT_TIMEOUT_MS"), 4000);
const FEED_MS: u32 = t4_s3::env_ms(option_env!("RWDT_FEED_MS"), 1000);

#[esp_hal::main]
fn main() -> ! {
    let peripherals = t4_s3::init("rwdt");
    println!("timeout {TIMEOUT_MS} ms, fed each {FEED_MS} ms");
    let mut rtc = Rtc::new(peripherals.RTC_TIMER);
    // The timeout first: enable() starts the count with whatever stage 0 holds, and sets
    // stage 0's action to a system reset.
    rtc.rwdt
        .set_timeout(RwdtStage::Stage0, Duration::from_millis(TIMEOUT_MS.into()));
    rtc.rwdt.enable();

    let delay = Delay::new();
    let mut n: u32 = 0;
    loop {
        delay.delay_millis(FEED_MS);
        rtc.rwdt.feed();
        n = n.wrapping_add(1);
        // About a line a second, whatever the period.
        if n.wrapping_mul(FEED_MS) % 1000 < FEED_MS {
            println!("fed {n}");
        }
    }
}
