#![no_std]
#![no_main]

use embassy_executor::Spawner;
use embassy_time::Timer;
use esp_hal::rtc_cntl::{Rtc, RwdtStage};
use esp_hal::time::Duration;
use esp_hal::timer::timg::TimerGroup;
use esp_println::println;

esp_bootloader_esp_idf::esp_app_desc!();

/// The RTC watchdog resets the whole system if it is not fed for this long
/// (`docs/companion-firmware.md`, invariant 1). After forcing download mode the
/// flasher has this less the feed period to turn it off, which stays at a second or
/// more ("Updates").
const WATCHDOG_MS: u64 = 4000;
const FEED_MS: u64 = 1000;
const _: () = assert!(WATCHDOG_MS - FEED_MS >= 1000);

#[esp_rtos::main]
async fn main(_spawner: Spawner) -> ! {
    let peripherals = t4_s3::init("t4-s3");
    // The timeout first: enable() starts the count with whatever stage 0 holds, and
    // sets stage 0's action to a system reset.
    let mut rtc = Rtc::new(peripherals.RTC_TIMER);
    rtc.rwdt.set_timeout(RwdtStage::Stage0, Duration::from_millis(WATCHDOG_MS));
    rtc.rwdt.enable();

    let timg0 = TimerGroup::new(peripherals.TIMG0);
    esp_rtos::start(timg0.timer0, peripherals.FROM_CPU_INTR0);

    let mut n: u32 = 0;
    loop {
        rtc.rwdt.feed();
        println!("alive {n}");
        n = n.wrapping_add(1);
        Timer::after_millis(FEED_MS).await;
    }
}
