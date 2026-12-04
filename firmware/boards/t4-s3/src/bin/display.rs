//! Brings up the AMOLED and blinks a square on it once a second. The log carries what
//! can be known without looking at the screen: registers read back from the panel.
//! Its TE line is no such evidence: on this board nothing drives GPIO18, which follows
//! its own pull-up or pull-down with the panel on.
#![no_std]
#![no_main]

use embassy_executor::Spawner;
use embassy_time::Timer;
use esp_hal::gpio::{Level, Output, OutputConfig};
use esp_hal::spi::master::{Config, Spi};
use esp_hal::time::Rate;
use esp_hal::timer::timg::TimerGroup;
use esp_println::println;
use t4_s3::rm690b0::{HEIGHT, Rm690b0, WIDTH};

esp_bootloader_esp_idf::esp_app_desc!();

const SQUARE: u16 = 16;
const WHITE: u16 = 0xFFFF;
const BLACK: u16 = 0x0000;

#[esp_rtos::main]
async fn main(_spawner: Spawner) -> ! {
    let p = t4_s3::init("display");
    let timg0 = TimerGroup::new(p.TIMG0);
    esp_rtos::start(timg0.timer0, p.FROM_CPU_INTR0);

    let _panel_power = Output::new(p.GPIO9, Level::High, OutputConfig::default());
    let reset = Output::new(p.GPIO13, Level::High, OutputConfig::default());
    // Reads need a clock period of 150 ns or more (data sheet §7.6.2); one slow clock
    // for everything keeps a single configuration.
    let spi = Spi::new(p.SPI2, Config::default().with_frequency(Rate::from_mhz(5)))
        .unwrap()
        .with_sck(p.GPIO15)
        .with_cs(p.GPIO11)
        .with_sio0(p.GPIO14)
        .with_sio1(p.GPIO10)
        .with_sio2(p.GPIO16)
        .with_sio3(p.GPIO12);
    let mut panel = Rm690b0::new(spi, reset);

    panel.reset().await;
    // ID1-3, power mode, signal mode.
    println!("panel before init {:02x?}", panel.status());
    let init = panel.init().await;
    println!("panel init {init:?}, after {:02x?}", panel.status());
    println!("clear {:?}", panel.fill(0, 0, WIDTH, HEIGHT, BLACK));

    // Centred, on the even coordinates the controller takes.
    let (x, y) = ((WIDTH - SQUARE) / 4 * 2, (HEIGHT - SQUARE) / 4 * 2);
    let mut lit = false;
    loop {
        Timer::after_secs(1).await;
        lit = !lit;
        let (colour, state) = if lit { (WHITE, "on") } else { (BLACK, "off") };
        let fill = panel.fill(x, y, SQUARE, SQUARE, colour);
        println!("square {state} {fill:?}");
    }
}
