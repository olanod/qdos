//! The T4-S3's RM690B0 AMOLED controller, over QSPI.
//!
//! Protocol from Raydium's RM690B0 data sheet V0.2 §5.4 (in LilyGo-AMOLED-Series,
//! `datasheet/`): commands and reads go on one line as an instruction byte and the
//! address `00 cmd 00`; pixels go on four lines.

use embassy_time::Timer;
use esp_hal::Blocking;
use esp_hal::gpio::Output;
use esp_hal::spi::Error;
use esp_hal::spi::master::{Address, Command, DataMode, Spi};

/// Visible columns and rows, in the controller's own orientation (MADCTL 0).
pub const WIDTH: u16 = 450;
pub const HEIGHT: u16 = 600;
/// The glass starts at RAM column 16 (LilyGO's `setRotation(1)`).
const COLUMN_OFFSET: u16 = 16;

const WRITE: u16 = 0x02;
const READ: u16 = 0x03;
const WRITE_PIXELS: u16 = 0x32;

const CASET: u8 = 0x2A;
const RASET: u8 = 0x2B;
const RAMWR: u8 = 0x2C;

/// LilyGO's `rm690b0_cmd` (src/initSequence.cpp at 1f2f3fb, read 2026-12-04): command,
/// parameters, then the pause after it in milliseconds.
const INIT: [(u8, &[u8], u64); 13] = [
    (0xFE, &[0x20], 0), // manufacturer command page
    (0x26, &[0x0A], 0), // MIPI off
    (0x24, &[0x80], 0), // RAM written over SPI
    (0x5A, &[0x51], 0), // SWIRE for the BV6804 supply
    (0x5B, &[0x2E], 0),
    (0xFE, &[0x00], 0), // user command page
    (0x3A, &[0x55], 0), // 16 bits a pixel
    (0xC2, &[0x00], 10),
    (0x35, &[0x00], 0), // TE on, at vertical blanking only (not seen on GPIO18)
    (0x51, &[0x00], 0), // brightness
    (0x11, &[], 120),   // sleep out
    (0x29, &[], 10),    // display on
    (0x51, &[0xFF], 0),
];

/// Registers read back as evidence that the link works: ID1-3 (DA-DC, 00 80 00 by
/// default), power mode (0A: 08 in sleep, 9C once on) and signal mode (0E: bit 7 is TE).
const STATUS: [u8; 5] = [0xDA, 0xDB, 0xDC, 0x0A, 0x0E];

/// The side of the square [`Rm690b0::square`] fills.
const SQUARE: u16 = 16;

/// RGB565 colours.
pub const BLACK: u16 = 0x0000;
pub const WHITE: u16 = 0xFFFF;
pub const GREEN: u16 = 0x07E0;

pub struct Rm690b0<'d> {
    spi: Spi<'d, Blocking>,
    reset: Output<'d>,
    /// The panel's supply, on while this is held.
    _power: Output<'d>,
}

impl<'d> Rm690b0<'d> {
    /// Takes the bus with SIO0 on the panel's SDA: reads come back on that one line.
    pub fn new(spi: Spi<'d, Blocking>, reset: Output<'d>, power: Output<'d>) -> Self {
        Self { spi, reset, _power: power }
    }

    /// LilyGO's reset pulse and timings (LilyGo_AMOLED.cpp, `initBUS`).
    pub async fn reset(&mut self) {
        self.reset.set_high();
        Timer::after_millis(200).await;
        self.reset.set_low();
        Timer::after_millis(300).await;
        self.reset.set_high();
        Timer::after_millis(200).await;
    }

    pub async fn init(&mut self) -> Result<(), Error> {
        // LilyGO sends the sequence twice, "to prevent initialization failure".
        for _ in 0..2 {
            for (cmd, params, pause) in INIT {
                self.write(cmd, params)?;
                Timer::after_millis(pause).await;
            }
        }
        Ok(())
    }

    pub fn status(&mut self) -> Result<[u8; STATUS.len()], Error> {
        let mut values = [0; STATUS.len()];
        for (value, cmd) in values.iter_mut().zip(STATUS) {
            *value = self.read(cmd)?;
        }
        Ok(values)
    }

    /// Fills a rectangle of visible pixels with one RGB565 colour. A window's start and
    /// size must be even (data sheet, CASET and RASET), and one window's pixels must go
    /// in one transfer, so this sends two rows at a time.
    pub fn fill(
        &mut self,
        x: u16,
        y: u16,
        width: u16,
        height: u16,
        rgb565: u16,
    ) -> Result<(), Error> {
        let mut rows = [0; 2 * 2 * WIDTH as usize];
        let rows = &mut rows[..4 * usize::from(width)];
        for pixel in rows.chunks_exact_mut(2) {
            pixel.copy_from_slice(&rgb565.to_be_bytes());
        }
        let x = x + COLUMN_OFFSET;
        for y in (y..y + height).step_by(2) {
            self.write(CASET, &span(x, width))?;
            self.write(RASET, &span(y, 2))?;
            self.spi.half_duplex_write(
                DataMode::Quad,
                Command::_8Bit(WRITE_PIXELS, DataMode::Single),
                address(RAMWR),
                0,
                rows,
            )?;
        }
        Ok(())
    }

    /// Fills a small square at the centre of the glass, on the even coordinates the
    /// controller takes.
    pub fn square(&mut self, rgb565: u16) -> Result<(), Error> {
        self.fill((WIDTH - SQUARE) / 4 * 2, (HEIGHT - SQUARE) / 4 * 2, SQUARE, SQUARE, rgb565)
    }

    fn write(&mut self, cmd: u8, params: &[u8]) -> Result<(), Error> {
        self.spi.half_duplex_write(
            DataMode::Single,
            Command::_8Bit(WRITE, DataMode::Single),
            address(cmd),
            0,
            params,
        )
    }

    fn read(&mut self, cmd: u8) -> Result<u8, Error> {
        let mut value = [0];
        self.spi.half_duplex_read(
            DataMode::Single,
            Command::_8Bit(READ, DataMode::Single),
            address(cmd),
            0,
            &mut value,
        )?;
        Ok(value[0])
    }
}

fn address(cmd: u8) -> Address {
    Address::_24Bit(u32::from(cmd) << 8, DataMode::Single)
}

/// First and last of `len` units from `start`, as CASET and RASET take them.
fn span(start: u16, len: u16) -> [u8; 4] {
    let [s1, s0] = start.to_be_bytes();
    let [e1, e0] = (start + len - 1).to_be_bytes();
    [s1, s0, e1, e0]
}
