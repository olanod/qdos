//! The T4-S3's firmware: the link to the SBC on the USB port, and a square that blinks
//! on the panel, white while the link is down and green while it is up. The USB port
//! carries link frames alone; the log goes to UART0, on the board's P2 connector, at
//! 115200 baud. A panic is the exception: esp-backtrace prints it on the USB port
//! before the reset, as the ROM prints its boot text there after it.

#![no_std]
#![no_main]

use app::{Clock, Link};
use core::fmt::Write;
use core::num::NonZeroU32;
use embassy_executor::Spawner;
use embassy_futures::select::{Either, select};
use embassy_time::{Instant, Timer};
use esp_bootloader_esp_idf::partitions::{self, PARTITION_TABLE_MAX_LEN};
use esp_hal::Blocking;
use esp_hal::gpio::{Level, Output, OutputConfig};
use esp_hal::peripherals::{ADC1, FLASH, RNG};
use esp_hal::rng::{Rng, TrngSource};
use esp_hal::rtc_cntl::{Rtc, RwdtStage};
use esp_hal::spi::master::{Config, Spi};
use esp_hal::time::{Duration, Rate};
use esp_hal::timer::timg::TimerGroup;
use esp_hal::uart::{self, UartTx};
use esp_hal::usb::usb_serial_jtag::UsbSerialJtag;
use esp_storage::FlashStorage;
use t4_s3::rm690b0::{HEIGHT, Rm690b0, WIDTH};

esp_bootloader_esp_idf::esp_app_desc!();

/// The RTC watchdog resets the whole system if it is not fed for this long
/// (`docs/companion-firmware.md`, invariant 1). After forcing download mode the
/// flasher has this less the feed period to turn it off, which stays at a second or
/// more ("Updates").
const WATCHDOG_MS: u64 = 4000;
const FEED_MS: u64 = 1000;
const _: () = assert!(WATCHDOG_MS - FEED_MS >= 1000);

const SQUARE: u16 = 16;
const BLACK: u16 = 0x0000;
const WHITE: u16 = 0xFFFF;
const GREEN: u16 = 0x07E0;

#[esp_rtos::main]
async fn main(_spawner: Spawner) -> ! {
    let p = esp_hal::init(esp_hal::Config::default());
    // At once: init turned off the watchdog the bootloader left running. The timeout
    // first: enable() starts the count with whatever stage 0 holds, and sets stage 0's
    // action to a system reset.
    let mut rtc = Rtc::new(p.RTC_TIMER);
    rtc.rwdt.set_timeout(RwdtStage::Stage0, Duration::from_millis(WATCHDOG_MS));
    rtc.rwdt.enable();

    // The default configuration is valid.
    let mut log = UartTx::new(p.UART0, uart::Config::default()).unwrap().with_tx(p.GPIO43);
    let _ = writeln!(log, "{}", t4_s3::boot_line("t4-s3"));

    let identity = identity(p.FLASH).unwrap_or_else(|e| {
        let _ = writeln!(log, "no identity, sending zeros: {e}");
        [0; 32]
    });
    let id = session_id(p.RNG, p.ADC1);
    let _ = write!(log, "session {id:#010x}, identity ");
    for b in identity {
        let _ = write!(log, "{b:02x}");
    }
    let _ = writeln!(log);
    // The panel's reset and init wait about a second before `blink` first feeds it.
    rtc.rwdt.feed();

    let timg0 = TimerGroup::new(p.TIMG0);
    esp_rtos::start(timg0.timer0, p.FROM_CPU_INTR0);

    let _panel_power = Output::new(p.GPIO9, Level::High, OutputConfig::default());
    let reset = Output::new(p.GPIO13, Level::High, OutputConfig::default());
    // The display binary's bus: one slow clock, which reads need (data sheet §7.6.2).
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
    let init = panel.init().await.and_then(|()| panel.fill(0, 0, WIDTH, HEIGHT, BLACK));
    let _ = writeln!(log, "panel {init:?}");

    let link = Link::new(id, identity);
    let (rx, tx) = UsbSerialJtag::new(p.USB_DEVICE).into_async().split();
    match select(link.run(rx, tx, &Embassy), blink(&link, panel, rtc, log)).await {
        // The port's reader never ends, so this is a bug: reset rather than feed the
        // watchdog with the link gone.
        Either::First(ended) => panic!("the link ended: {ended:?}"),
        Either::Second(never) => never,
    }
}

/// Feeds the watchdog, and blinks the square in the link's colour. Once the start is
/// over the watchdog is fed here and only here. The link shares this task, and lets it run whatever the port
/// does: it gives up on a hello that cannot be written after a timeout, and yields
/// after each chunk it reads, however fast the bytes come.
async fn blink(link: &Link, mut panel: Rm690b0<'_>, mut rtc: Rtc<'_>, mut log: UartTx<'_, Blocking>) -> ! {
    let (x, y) = ((WIDTH - SQUARE) / 4 * 2, (HEIGHT - SQUARE) / 4 * 2);
    let (mut lit, mut up) = (false, false);
    loop {
        rtc.rwdt.feed();
        Timer::after_millis(FEED_MS).await;
        if link.is_up(Embassy.now()) != up {
            up = !up;
            let _ = writeln!(log, "link {}", if up { "up" } else { "down" });
        }
        lit = !lit;
        let colour = match (lit, up) {
            (false, _) => BLACK,
            (true, false) => WHITE,
            (true, true) => GREEN,
        };
        if let Err(e) = panel.fill(x, y, SQUARE, SQUARE, colour) {
            let _ = writeln!(log, "square {e:?}");
        }
    }
}

/// The SHA-256 that the image's builder appended to the running app, once the bootloader
/// has picked it: read from the flash and checked against the app's bytes there. The
/// SBC computes the same from the image file (`esprom identity`).
fn identity(flash: FLASH<'_>) -> Result<[u8; 32], partitions::Error> {
    let mut flash = FlashStorage::new(flash);
    let mut table = [0; PARTITION_TABLE_MAX_LEN];
    let table = partitions::read_partition_table(&mut flash, &mut table)?;
    table.booted_partition()?.ok_or(partitions::Error::Invalid)?.sha256(&mut flash)
}

/// New at each start: the hardware RNG with the SAR ADC on as its entropy source gives
/// true random numbers with the radios off (Espressif's "Random Number Generation").
fn session_id(rng: RNG<'_>, adc: ADC1<'_>) -> NonZeroU32 {
    let _entropy = TrngSource::new(rng, adc);
    let rng = Rng::new();
    app::session_id(|| rng.random())
}

/// embassy's time, from the chip's start.
struct Embassy;

impl Clock for Embassy {
    fn now(&self) -> core::time::Duration {
        core::time::Duration::from_micros(Instant::now().as_micros())
    }

    async fn sleep_until(&self, at: core::time::Duration) {
        Timer::at(Instant::from_micros(u64::try_from(at.as_micros()).unwrap_or(u64::MAX))).await
    }
}
