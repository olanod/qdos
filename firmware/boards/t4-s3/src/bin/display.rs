//! Brings up the AMOLED and blinks a square on it once a second. The log carries what
//! can be known without looking at the screen: registers read back from the panel.
//! Its TE line is no such evidence: on this board nothing drives GPIO18, which follows
//! its own pull-up or pull-down with the panel on.
#![no_std]
#![no_main]

use embassy_executor::Spawner;
use embassy_time::Timer;
use esp_hal::timer::timg::TimerGroup;
use esp_println::println;
use t4_s3::rm690b0::{BLACK, HEIGHT, WHITE, WIDTH};

esp_bootloader_esp_idf::esp_app_desc!();

#[esp_rtos::main]
async fn main(_spawner: Spawner) -> ! {
    let p = t4_s3::init("display");
    let timg0 = TimerGroup::new(p.TIMG0);
    esp_rtos::start(timg0.timer0, p.FROM_CPU_INTR0);

    let sio = (p.GPIO14, p.GPIO10, p.GPIO16, p.GPIO12);
    let mut panel = t4_s3::panel(p.SPI2, p.GPIO9, p.GPIO13, p.GPIO15, p.GPIO11, sio).await;
    // ID1-3, power mode, signal mode.
    println!("panel before init {:02x?}", panel.status());
    let init = panel.init().await;
    println!("panel init {init:?}, after {:02x?}", panel.status());
    println!("clear {:?}", panel.fill(0, 0, WIDTH, HEIGHT, BLACK));

    let mut lit = false;
    loop {
        Timer::after_secs(1).await;
        lit = !lit;
        let (colour, state) = if lit { (WHITE, "on") } else { (BLACK, "off") };
        let fill = panel.square(colour);
        println!("square {state} {fill:?}");
    }
}
