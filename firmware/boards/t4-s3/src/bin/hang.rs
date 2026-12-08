//! A firmware that hangs: what recovery must get past when nothing resets the chip.
#![no_std]
#![no_main]

esp_bootloader_esp_idf::esp_app_desc!();

#[esp_hal::main]
fn main() -> ! {
    // esp_hal::init has turned every watchdog off; the super watchdog is fed by hardware.
    t4_s3::init("hang");
    loop {
        core::hint::spin_loop();
    }
}
