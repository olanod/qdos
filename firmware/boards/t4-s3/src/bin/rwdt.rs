//! Arms the RTC watchdog to reset the whole system, then feeds it forever. The host's
//! way into download mode is a core reset, which leaves the RTC domain and this
//! watchdog running: this firmware shows what that does to the ROM's download mode.
#![no_std]
#![no_main]

use esp_hal::delay::Delay;
use esp_hal::rtc_cntl::{Rtc, RwdtStage};
use esp_hal::time::Duration;
use esp_println::println;

esp_bootloader_esp_idf::esp_app_desc!();

const TIMEOUT: Duration = Duration::from_secs(4);

#[esp_hal::main]
fn main() -> ! {
    let peripherals = t4_s3::init("rwdt");
    let mut rtc = Rtc::new(peripherals.RTC_TIMER);
    // The timeout first: enable() starts the count with whatever stage 0 holds, and sets
    // stage 0's action to a system reset.
    rtc.rwdt.set_timeout(RwdtStage::Stage0, TIMEOUT);
    rtc.rwdt.enable();

    let delay = Delay::new();
    let mut n: u32 = 0;
    loop {
        delay.delay_millis(1000);
        rtc.rwdt.feed();
        println!("fed {n}");
        n = n.wrapping_add(1);
    }
}
