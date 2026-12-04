//! Takes the super watchdog's feeding away from the hardware and never feeds it: what
//! that watchdog then does to this firmware, and to the ROM's download mode after it.
#![no_std]
#![no_main]

use esp_hal::delay::Delay;
use esp_hal::rtc_cntl::Rtc;
use esp_println::println;

esp_bootloader_esp_idf::esp_app_desc!();

#[esp_hal::main]
fn main() -> ! {
    let peripherals = t4_s3::init("swd");
    let mut rtc = Rtc::new(peripherals.RTC_TIMER);
    rtc.swd.enable();

    let delay = Delay::new();
    let mut n: u32 = 0;
    loop {
        println!("unfed for {n}00 ms");
        n = n.wrapping_add(1);
        delay.delay_millis(100);
    }
}
