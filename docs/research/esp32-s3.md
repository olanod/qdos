# ESP32-S3 companion MCU — research notes (2026-12-02)

Scope: bare-metal Rust (esp-hal + embassy) firmware on an ESP32-S3 that sits next to an aarch64 Linux SBC.
The SBC must update the MCU and recover it with no button press. The first boards are the LilyGO T4-S3 and the T-Watch S3.

Primary documents used (downloaded and read locally):
- ESP32-S3 Technical Reference Manual **v1.8** — https://www.espressif.com/sites/default/files/documentation/esp32-s3_technical_reference_manual_en.pdf (below: "TRM")
- ESP32-S3 Series Datasheet **v2.2** — https://www.espressif.com/sites/default/files/documentation/esp32-s3_datasheet_en.pdf (below: "DS")

"Unconfirmed" means I could not find a primary source. Inferences are labelled as inferences.

### Source roots for the bare paths cited below
| Cited as | URL |
|---|---|
| esp-hal v1.2.3 `esp-hal/src/...` | https://github.com/esp-rs/esp-hal/tree/esp-hal-v1.2.3/esp-hal/src |
| `esp-bootloader-esp-idf` 0.6.0 | https://github.com/esp-rs/esp-hal/tree/esp-bootloader-esp-idf-v0.6.0/esp-bootloader-esp-idf |
| `esp-storage` 0.10.0 | https://github.com/esp-rs/esp-hal/tree/esp-storage-v0.10.0/esp-storage |
| `esp-rtos` 0.4.0 | https://github.com/esp-rs/esp-hal/tree/esp-rtos-v0.4.0/esp-rtos |
| esp-hal OTA example (main) | https://github.com/esp-rs/esp-hal/tree/main/examples/ota/update |
| espflash v4.7.0 | https://github.com/esp-rs/espflash/tree/v4.7.0/espflash (bundled bootloaders: `resources/README.md`, `resources/bootloaders/manifest.yaml`) |
| ESP-IDF release/v6.1 commit `9a97f6c5` | https://github.com/espressif/esp-idf/tree/9a97f6c54ec638111ce55cd36581b3c192f15207 |
| ESP-IDF master | https://github.com/espressif/esp-idf |
| postcard-rpc | https://github.com/jamesmunns/postcard-rpc (crate source `source/postcard-rpc`, examples `example/`) |
| crate versions/dates/features | `https://crates.io/api/v1/crates/<name>` and `https://crates.io/api/v1/crates/<name>/<version>/dependencies` (queried 2026-12-02) |

---

## TL;DR — the facts that constrain the design

1. **Two independent, button-free ways into ROM download mode:**
   - **Native USB (USB-Serial-JTAG).** Host DTR/RTS sequence over CDC-ACM. It is hardware-implemented and needs no firmware cooperation. It breaks if the firmware moves the internal PHY to USB-OTG (esp-hal's OTG driver does this), repurposes GPIO19/20, sleeps, or if eFuses are burned.
   - **UART0 + EN + GPIO0 wired to the SBC.** Classic strap-and-reset. Always works unless download mode is eFuse-disabled. On the S3, ROM UART download is **UART0 only (GPIO43/44)**.
   - A third, firmware-cooperative way also exists: write `RTC_CNTL_FORCE_DOWNLOAD_BOOT`, then reset. esp-hal has no wrapper, but the esp32s3 PAC exposes the field.
2. **A/B + rollback in a Rust-only stack:**
   - esp-hal apps boot via the **ESP-IDF 2nd-stage bootloader** (a C binary blob). `esp-bootloader-esp-idf` 0.6.0 provides the app descriptor, partition-table parsing, and otadata/OTA-state helpers.
   - The bootloader **espflash bundles (built from IDF release/v6.1) has app rollback disabled** (`CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE` default `n`). To get rollback, either flash a custom-built IDF bootloader once, or implement trial-boot counting in the app.
   - Without rollback, the IDF bootloader still **falls back to another slot if the selected image fails verification**. It does not fall back if the image verifies and then crashes.
   - No maintained pure-Rust 2nd-stage bootloader is mainstream. `iobewi/rust-ota` (MIT, Nov 2026, 0 stars) claims an S3-qualified Rust second stage. embassy-boot has no ESP support.
3. **Host-side flashing library:**
   - `espflash` **4.7.0** (2026-10-29) is a library as well as a CLI. Use `default-features = false, features = ["serialport"]`.
   - That configuration depends on `serialport` 4.x with `default-features = false` (so **no libudev**), plus `nix`/`libc`. Pure Rust plus libc FFI, no external binaries.
   - Its reset strategies only toggle DTR/RTS on a `serialport::TTYPort`. For UART + GPIO wiring the SBC drives EN/GPIO0 itself (gpio-cdev) and connects with `ResetBeforeOperation::NoReset`.
4. **Boards:**
   - **T4-S3:** ESP32-S3R8, 16 MB flash, 8 MB OPI PSRAM, native USB-C (no bridge chip), RM690B0 QSPI AMOLED, CST226SE touch, SY6970 charger.
     - UART0 is on a 4-pin 1.0 mm connector and on a 2×15 header, along with spare GPIO21/38–42/47/48/18.
     - **EN and GPIO0 are only on the RST/BOOT buttons.** You must solder to the button pads.
   - **T-Watch S3:** ESP32-S3R8, 16 MB flash, 8 MB OPI PSRAM, native micro-USB (no bridge), ST7789V3 SPI LCD, FT6336U touch, AXP2101 PMU (the MCU's 3V3 comes from the AXP2101 DC1 rail).
     - A 13-pin 0.3 mm FPC (U20) carries **EN, GPIO0, GPIO41, GPIO42, GPIO2, I2C (GPIO10/11)**.
     - **U0RXD (GPIO44) is the PDM mic clock** and U0TXD is only a test pad. ROM UART download is impractical, so recovery there is USB (or EN/GPIO0 via the FPC plus USB).
     - **"Always on" conflict:** the MCU's 3V3 is AXP2101 DC1, and a 6 s crown press makes the PMU shut it down.
5. **The SBC power-enable GPIO cannot be guaranteed by the MCU across reset or reflash:**
   - An EN pulse (chip reset) and system resets clear pad hold.
   - esp-hal itself **releases the hold when a driver takes the pin**.
   - In download mode, ROM drives GPIO38/39/40.
   - **Use an external pull resistor (or a latch on the SBC side) that defines the safe default.** Put the signal on a pin that the ROM and power-up glitches don't touch (T4-S3: GPIO21/47/48).

---

## 1. ROM download mode

### 1.1 Strapping pins and timing
- **Boot mode** (TRM §8.2, Table 8.2-1):

  | Mode | GPIO0 | GPIO46 | Other |
  |---|---|---|---|
  | SPI Boot | 1 | ignored | — |
  | Joint Download Boot | 0 | 0 | — |
  | SPI Download Boot | 0 | 1 | GPIO1=1, GPIO2=0 |

  - Joint Download Boot supports **USB-Serial-JTAG download, USB-OTG download and UART download** (TRM §8.2 footnote).
  - "In Joint Download Boot mode, users can download binary files into flash using **UART0** or USB interface" (TRM §8.2).
- **Default strap pulls** (DS Table 3-1):

  | Pin | Default | Strap function |
  |---|---|---|
  | GPIO0 | weak pull-up (1) | boot mode |
  | GPIO3 | floating | JTAG source |
  | GPIO45 | weak pull-down (0) | VDD_SPI voltage |
  | GPIO46 | weak pull-down (0) | boot mode / ROM print |
- **Strap latching:**
  - Straps are latched at **Chip Reset** and held "until the chip is powered down or shut down" (DS §3).
  - Timing: tSU ≥ 0 ms before CHIP_PU goes high; **tH ≥ 3 ms** after CHIP_PU goes high (DS Table 3-2).
- **Re-sampling:** a USB-Serial-JTAG RTS reset is a *core* reset and **does not re-sample straps** (esptool docs: https://docs.espressif.com/projects/esptool/en/latest/esp32s3/esptool/advanced-options.html). Download entry over USB uses an internal "download flag" instead (§1.2).
- **Boot log:** the ROM prints `boot:0xNN (DOWNLOAD(USB/UART0))` when it enters download mode (https://docs.espressif.com/projects/esptool/en/latest/esp32s3/advanced-topics/boot-mode-selection.html).
- **Interfaces in download mode:**
  - UART0 (GPIO43 TX / GPIO44 RX).
  - USB-Serial-JTAG (CDC-ACM on GPIO19/20; the default PHY owner).
  - USB-OTG (a ROM CDC stack and DFU).
    - DFU over the internal PHY requires burning `USB_PHY_SEL`, which permanently gives the internal PHY to OTG. Otherwise OTG runs only on an external PHY (https://docs.espressif.com/projects/esp-idf/en/latest/esp32s3/api-guides/dfu.html).
    - Secure Boot or flash encryption disables the ROM USB-OTG stack (same page).
- **Side effect of ROM USB-OTG download:** when it is enabled (default, eFuse not burned), the **ROM initialises the external-PHY pads in download mode** (TRM Table 33.4-2):

  | Pad | ROM state in download mode |
  |---|---|
  | MTMS (GPIO42) | input |
  | MTDI (GPIO41) | input |
  | GPIO21 | input |
  | **MTDO (GPIO40)** | **output HIGH** |
  | **MTCK (GPIO39)** | **output LOW** |
  | **GPIO38** | **output LOW** |

  - TRM: "If the USB-OTG Download mode is not needed, it is suggested to disable … by setting `EFUSE_DIS_USB_OTG_DOWNLOAD_MODE` to avoid IO pad state change."
  - Design consequence: do not put SBC-critical signals on GPIO38/39/40.

### 1.2 Native USB only: how the host forces download mode
- **Hardware behaviour.** The CDC-ACM part of USB-Serial-JTAG is hardware and "supports host controllable chip reset and entry into download mode" (TRM §33.2). TRM Table 33.3-2 maps `SET_CONTROL_LINE_STATE`:

  | RTS | DTR | Action |
  |---|---|---|
  | 0 | 0 | clear download flag |
  | 0 | 1 | set download flag |
  | 1 | 0 | **reset chip** |
  | 1 | 1 | no action |

  "If the download mode flag is set when the ESP32-S3 is reset, the ESP32-S3 will reboot into download mode."
- **Recommended sequences** (TRM Tables 33.4-3 and 33.4-4):
  - Into download mode: clear DTR → clear RTS → set DTR → clear RTS → set RTS → clear DTR (reset) → set RTS → clear RTS.
  - Back to flash boot: clear DTR → clear RTS → set RTS (reset) → clear RTS.
  - The sequences account for OSes and drivers that propagate DTR only on an RTS write.
- **espflash's implementation** (`UsbJtagSerialReset`, espflash v4.7.0 `src/connection/reset.rs`, https://github.com/esp-rs/espflash/blob/v4.7.0/espflash/src/connection/reset.rs):
  - RTS=0, DTR=0, wait 100 ms; DTR=1, RTS=0, wait 100 ms; RTS=1, DTR=0, RTS=1, wait 100 ms; DTR=0, RTS=0.
  - It is selected automatically when the USB PID equals the USB-Serial-JTAG PID, or with `ResetBeforeOperation::UsbReset`.
- **Reset type.** The resulting reset is reset source 0x15 "USB (UART) reset", type **Core Reset** (TRM Table 7.1-1). Core reset "resets the whole digital system except RTC".
- **When this stops working:**
  - **Firmware moved the PHY to USB-OTG.**
    - The internal PHY is shared. `RTC_CNTL_SW_HW_USB_PHY_SEL` + `RTC_CNTL_SW_USB_PHY_SEL` let software override `EFUSE_USB_PHY_SEL` at runtime (TRM §33.4.1).
    - **esp-hal's OTG init does exactly this** (`esp-hal/src/usb/otg/ll/esp32s3.rs`, v1.2.3: `sw_hw_usb_phy_sel().set_bit(); sw_usb_phy_sel().set_bit()`). Once the app runs embassy-usb over OTG, the USB-Serial-JTAG CDC is gone and the host can no longer DTR/RTS-reset.
    - *Inference:* these are RTC-domain bits, so they probably persist across a core reset. Unconfirmed.
    - ESP-IDF's OTG CDC console works around this. On a host request it writes `RTC_CNTL_FORCE_DOWNLOAD_BOOT` and restarts, i.e. the firmware cooperates (https://github.com/espressif/esp-idf/blob/master/components/esp_usb_cdc_rom_console/usb_console.c).
  - **GPIO19/20 reconfigured, or USB-Serial-JTAG disabled by the app.**
    - The device vanishes, and recovery is "manually put the ESP32-S3 into download mode by pulling low GPIO0 and resetting the chip" (https://docs.espressif.com/projects/esp-idf/en/latest/esp32s3/api-guides/usb-serial-jtag-console.html).
    - Note: esp-hal's `init_gpio` calls `disable_usb_pads()` when a driver takes a pin (esp-hal v1.2.3 `gpio/mod.rs`). Taking GPIO19/20 as GPIO kills USB.
  - **Deep sleep:** the controller and PHY are powered off and the device disappears from the bus (same IDF page; TRM §33.4.2).
  - **Light sleep:** clocks are gated, and the host may not re-enumerate after wake; the user may have to replug (same IDF page). TRM §33.4.2 also requires APB_CLK ≥ 40 MHz for compliant USB.
  - **Firmware crashed early or boot-looping:**
    - The CDC reset path is hardware and needs no firmware cooperation. It keeps working as long as the PHY is still routed to USB-Serial-JTAG and the pads are untouched.
    - An app that crashes *after* switching to OTG or repurposing the pads, or before the host can connect in a tight reset loop, can lock the host out. *Inference.*
    - The T-Watch-S3 README describes exactly this boot-loop case and requires the internal BOOT button (https://github.com/Xinyuan-LilyGO/TTGO_TWatch_Library/tree/t-watch-s3).
  - **eFuses:** `DIS_USB_SERIAL_JTAG`, `DIS_USB_SERIAL_JTAG_DOWNLOAD_MODE`, `DIS_DOWNLOAD_MODE`, `USB_PHY_SEL` (see §1.4). TRM §33.3.2: "All these functions can also be disabled by programming various eFuses."
  - **Pitfall:** a chip left in download mode may stay there after an RTS reset, because a core reset does not re-sample straps. esptool's workaround is `--after watchdog-reset`, an RWDT *system* reset (esptool advanced-options page above). espflash offers `ResetAfterOperation::WatchdogReset`.

### 1.3 Firmware-requested reboot into download mode
- TRM §8.2: with `EFUSE_DIS_FORCE_DOWNLOAD` = 0 (default), "software can force switch the chip from SPI Boot mode to Joint Download Boot mode by setting register `RTC_CNTL_FORCE_DOWNLOAD_BOOT` and triggering a CPU reset". Hardware then overwrites GPIO_STRAPPING. The bit is ignored if `DIS_FORCE_DOWNLOAD` or `DIS_DOWNLOAD_MODE` is burned.
- The register field is `RTC_CNTL_OPTION1_REG.FORCE_DOWNLOAD_BOOT` (TRM register description).
- **ESP-IDF** uses it: `REG_WRITE(RTC_CNTL_OPTION1_REG, RTC_CNTL_FORCE_DOWNLOAD_BOOT)` before restart in `components/esp_usb_cdc_rom_console/usb_console.c` (link above).
- **esp-hal 1.2.3: no public API.**
  - A code search of esp-rs/esp-hal for `force_download` finds only eFuse field definitions.
  - The **esp32s3 PAC (0.37.0, 2026-09-15) exposes `RTC_CNTL.option1().force_download_boot()`** (https://docs.rs/crate/esp32s3/0.37.0/source/src/rtc_cntl/option1.rs).
  - Recipe: set the bit via the PAC, then call `esp_hal::system::software_reset()`.
    - That function is stable in esp-hal 1.2.3 (`esp-hal/src/system.rs`, no `unstable` attribute). It calls the ROM `software_reset()`.
    - *Inference:* the ROM triggers `RTC_CNTL_SW_SYS_RST`, which is reset source 0x03, a core reset (TRM Table 7.1-1). esp-hal's `rtc_cntl/rtc/esp32s3.rs` documents a separate "software reset of the digital core by RTC_CNTL_SW_SYS_RST".
  - The TRM wording says "CPU reset". Whether a core reset is equally honoured is unconfirmed, but forum reports say it works on S3 and C3 (esp32.com thread p=112621/112660 per search snippets; esp32.com blocked direct fetch, so unconfirmed).
- **Known issue:** S3 users with TinyUSB/OTG active reported a crash or hang on this path. This comes from search snippets only (esp32.com p=119602; arduino-esp32 #10204). Unconfirmed.

### 1.4 eFuses affecting download mode / USB (defaults: all 0 = not burned)
Sources: IDF eFuse table https://docs.espressif.com/projects/esp-idf/en/latest/esp32s3/api-reference/system/efuse.html; TRM ch. 5, §8.2, §33.4.1.

| eFuse | Effect when burned |
|---|---|
| `DIS_DOWNLOAD_MODE` | disables all download modes (Joint Download Boot) |
| `ENABLE_SECURITY_DOWNLOAD` | Secure Download Mode: limited command set; flash write/erase allowed, no read, no RAM code execution |
| `DIS_FORCE_DOWNLOAD` | software `FORCE_DOWNLOAD_BOOT` ignored |
| `DIS_USB_SERIAL_JTAG` | USB-Serial-JTAG device disabled |
| `DIS_USB_SERIAL_JTAG_DOWNLOAD_MODE` | no download via USB-Serial-JTAG |
| `DIS_USB_OTG` / `DIS_USB_OTG_DOWNLOAD_MODE` | OTG disabled / no download via OTG (and no ROM pad changes on GPIO38–42/21) |
| `USB_PHY_SEL` | internal PHY to OTG (permanent; software can still override at runtime) |
| `DIS_USB_JTAG`, `DIS_PAD_JTAG`, `STRAP_JTAG_SEL` | JTAG routing/disable |
| `UART_PRINT_CONTROL`, `DIS_USB_SERIAL_JTAG_ROM_PRINT` | ROM log output |
| `SECURE_VERSION` | anti-rollback counter (16 bits) |

- DS §3: "The default values of all the above eFuse parameters are 0."
- **The shipped LilyGO module eFuse state is unconfirmed.** No LilyGO doc says they burn anything. Read it with espflash or esptool on arrival.
- Secure Boot v2 on S3 defaults the UART ROM download to "Permanently switch to Secure mode" and disables JTAG and the ROM USB-OTG stack (https://docs.espressif.com/projects/esp-idf/en/latest/esp32s3/security/secure-boot-v2.html).

### 1.5 SBC wired via UART + EN + GPIO0
- **Standard circuit:** DTR → GPIO0 and RTS → EN, both active-low, through a two-transistor circuit so that both lines asserted means "no reset". It needs a 1–10 µF cap on EN (boot-mode-selection page above). With discrete SBC GPIOs you drive EN and GPIO0 directly; open-drain is advisable because the boards already have 10 k pull-ups.
- **espflash `ClassicReset`**, transcribed exactly from v4.7.0 `reset.rs`:
  1. `set_dtr(false)` (IO0 high).
  2. `set_rts(true)` (EN low, chip in reset).
  3. `set_dtr(false)` (workaround).
  4. Sleep 100 ms.
  5. `set_dtr(true)` (IO0 low).
  6. `set_rts(false)` (EN high, out of reset).
  7. `set_dtr(true)` (workaround).
  8. Sleep `delay`: 50 ms default, 500 ms with `extra_delay`.
  9. `set_dtr(false)` (IO0 high).

  So GPIO0 goes low only while EN is being released, which avoids the "both asserted = no reset" state of the transistor circuit. The DS minimum is tH ≥ 3 ms of GPIO0 held low after EN rises.
- **Mapped to SBC GPIOs** (my derivation: driving EN and GPIO0 directly, the transistor constraint does not apply, so GPIO0 can be low throughout):
  1. GPIO0 := low, EN := low.
  2. Wait ≥ 100 ms. The board's 10 k / 1 µF RC on EN means release takes ~10 ms or more to cross the threshold.
  3. EN := released (high).
  4. Wait ≥ 50 ms.
  5. GPIO0 := released.
  6. Open UART0 at 115200 and SYNC (`ResetBeforeOperation::NoReset`).

  To return to normal boot: pulse EN with GPIO0 released.
- **Reset type:** an EN reset is a full **Chip Reset**. It re-samples straps and resets the RTC domain, clearing pad holds.

---

## 2. Second-stage bootloader and A/B updates

### 2.1 ESP-IDF bootloader features
Source: https://docs.espressif.com/projects/esp-idf/en/latest/esp32s3/api-reference/system/ota.html

- **otadata layout:**
  - otadata (`data/ota`) is two flash sectors (0x2000), each written independently. A sequence counter picks the newest valid sector; `ota_seq` selects the slot.
  - The entries also carry `ota_state` and a CRC. This is visible in `esp-bootloader-esp-idf`'s `ota.rs` and the IDF headers.
  - Erased otadata → boot factory, or `ota_0` if there is no factory partition.
- **Rollback states:** NEW → (first boot) PENDING_VERIFY → app marks VALID or INVALID. If it reboots while PENDING_VERIFY → ABORTED → the bootloader picks the previous valid slot. Only OTA slots roll back; the factory slot does not.
- **Which IDF version enables rollback by default:**
  - **≤ v6.1:** the option is `CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE`, **default `n`**. Verified in `components/bootloader/Kconfig.app_rollback` at commit `9a97f6c5` (release/v6.1).
  - **v6.2+:** renamed `CONFIG_BOOTLOADER_APP_ROLLBACK`, **enabled by default** with auto-confirm on startup. See `docs/en/migration-guides/release-6.x/6.2/system.rst` and the latest Kconfig reference https://docs.espressif.com/projects/esp-idf/en/latest/esp32s3/api-reference/kconfig-reference.html.
- **Image-verification fallback (rollback off):**
  - `bootloader_utility_load_boot_image()` tries the selected slot. If it fails to load or verify, it walks backwards to factory, then forwards through the OTA slots (`components/bootloader_support/src/bootloader_utility.c` @ 9a97f6c5).
  - So a corrupt or partially written image falls back. A valid image that crashes does not.
- **Anti-rollback:** `CONFIG_BOOTLOADER_APP_ANTI_ROLLBACK` compares the app descriptor's `secure_version` to the 16-bit `SECURE_VERSION` eFuse. It needs app-confirm mode and no factory/test partitions.
- **Secure Boot v2 (S3):** RSA-3072 PSS, up to 3 key digests in eFuse with revocation. The ROM verifies the bootloader, which verifies the app. Side effects: JTAG off and ROM OTG off (link in §1.4).
- **Flash encryption:** XTS-AES (TRM §4 notes hardware XTS_AES). It needs an IDF-built bootloader. `esp-storage` 0.10.0 added `read_encrypted`/`write_encrypted` and a `flash_encryption()` query (esp-storage CHANGELOG).

### 2.2 What esp-hal applications use
- **`esp-bootloader-esp-idf` 0.6.0** (2026-08-26; repo esp-rs/esp-hal; MSRV 1.95; source read at tag `esp-bootloader-esp-idf-v0.6.0`):
  - `esp_app_desc!()` populates the IDF app descriptor. It includes `secure_version` and the min/max eFuse block revision.
  - `partitions` module: read and parse the partition table; `FlashRegion` gives partition-scoped read/write.
  - `ota` module: `Ota::{current_app_partition, set_current_app_partition, current_ota_state, set_current_ota_state}` and `OtaImageState {New, PendingVerify, Valid, Invalid, Aborted, Undefined}`.
  - `ota_updater::OtaUpdater::{new, selected_partition, current_ota_state, set_current_ota_state, next_partition, activate_next_partition, reset_data}`.
  - Module doc: "The prebuilt bootloaders provided by `espflash` _might not_ include OTA support. In that case you need to build the bootloader yourself."
  - The esp-hal `examples/ota/update` (main) says explicitly: rollback "requires a second-stage bootloader built with `CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE`. ESP-IDF leaves that option disabled, and the bootloader `espflash` writes follows that default … an image that crashes stays selected and starts again."
  - esp-hal issue #6936 (opened 2026-11-25, now closed) reports the same behaviour on an S3. It suggests app-side trial-boot counting in RTC memory as the alternative (https://github.com/esp-rs/esp-hal/issues/6936).
  - docs.rs build of 0.6.0 failed; canonical docs are at https://docs.espressif.com/projects/rust/esp-bootloader-esp-idf/latest/.
- **`esp-storage` 0.10.0** (2026-08-26):
  - Provides raw flash access via ROM functions, with `embedded-storage` traits behind a feature. Inherent read/write/erase methods were added in 0.10.0.
  - On esp-hal `main` the OTA example already uses `esp_hal::flash::Flash`. A move of the flash driver into esp-hal appears to be in progress but is **unreleased** in esp-hal 1.2.3.
- **espflash-bundled bootloader:**
  - espflash v4.7.0 ships `esp32s3-bootloader.bin` (+ `-qio`), built from **ESP-IDF release/v6.1 @ 9a97f6c54ec** with no rollback option in the manifest (`espflash/resources/README.md` and `bootloaders/manifest.yaml` at tag v4.7.0).
  - ⇒ **rollback disabled**; slot selection via otadata works.
- **Options to get rollback:**
  - **(a)** Build an IDF bootloader once (v6.1 with `CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE=y`, or v6.2+ default). Ship it as a blob and flash it at 0x0 with espflash's `--bootloader <FILE>` option (verified: `IdfFormatArgs.bootloader` in `espflash/src/cli/mod.rs` @ v4.7.0). As a library, pass the bootloader bytes to the IDF image format instead (exact API not checked).
    - The 2nd-stage bootloader itself is not A/B on S3. Bootloader updates are a risky write at 0x0; recovery is ROM download.
    - `Kconfig.bootloader_rollback` / the "recovery bootloader" feature exists in IDF, but its chip support for S3 is **unconfirmed**.
  - **(b)** Keep the stock bootloader and implement rollback in the app. Set slot + `New`. On boot, count attempts in RTC fast memory (`#[ram(persistent)]`) or in otadata. Mark `Valid` after a health check. Otherwise switch back after N attempts.
    - Weakness: a crash before your code runs (e.g. bad init) still loops. The SBC-side ROM recovery covers that.
- **Pure-Rust second-stage bootloaders:**
  - `iobewi/rust-ota` — https://github.com/iobewi/rust-ota. MIT; created 2026-11-02, pushed 2026-11-12, 0 stars. It claims an S3 "software verified boot profile … qualified on hardware" covering rollback, and a Rust second stage (`examples/bootloader`). Very young, single-vendor, and depends on git-pinned `rust-mcu-libs`. Treat as a reference, not a dependency.
  - `therustybits/re-boot` — a video companion demo (May 2026), not maintained.
  - **embassy-boot 0.7.0** (2026-03-20) has no ESP flash or boot support in embassy or esp-hal (code search found none).

### 2.3 Rust host-side flashing library (for the SBC)
- **`espflash` 4.7.0** (2026-10-29; releases: 4.6.0 2026-09-10, 4.5.0 2026-07-09; MSRV 1.95) — https://github.com/esp-rs/espflash.
  - Crate docs (lib.rs): "can also be used as a library … `default-features = false`". The `cli` module has no SemVer guarantee.
- **Features:**
  - `default = ["cli", "update-check"]`.
  - `serialport = [reed-solomon, regex, serialport, slip-codec, toml]`.
  - Library use: `espflash = { version = "4.7", default-features = false, features = ["serialport"] }`.
- **Dependencies in that configuration:**
  - Always pulled in: base64, bitflags, bytemuck, esp-idf-part, esp-metadata-generated, flate2, gimli, object, log, md-5, sha2, miette, serde, strum, thiserror, `libc` (unix), `nix` 0.31 (linux: signal, time).
  - Plus `serialport ^4.7` with **default-features = false**. serialport's only default feature is `libudev`, so libudev is not linked.
  - Without libudev, port enumeration falls back to sysfs. *Inference from serialport docs; unconfirmed in detail.*
  - All crates; no external binaries. The bootloaders and flasher stubs (`esp-flasher-stub` v1.4.1) are embedded as resources.
- **API:**
  - `Connection::new(serial: TTYPort, port_info: UsbPortInfo, after: ResetAfterOperation, before: ResetBeforeOperation, baud)`.
  - `Flasher::connect(connection, use_stub, verify, skip, chip, baud)`.
  - Flasher methods: `write_bins_to_flash`, `write_bin_to_flash`, `erase_region`, `read_flash`, `load_elf_to_ram`, …
  - `ResetBeforeOperation::{DefaultReset, NoReset, NoResetNoSync, UsbReset}`; `ResetAfterOperation::{HardReset, NoReset, NoResetNoStub, WatchdogReset}`.
  - The reset strategy is chosen from `UsbPortInfo.pid`: if it equals the USB-Serial-JTAG PID, `UsbJtagSerialReset` is used. A plain UART with no DTR/RTS should use `NoReset` after the SBC drives EN/GPIO0 itself.
- **Alternatives:**
  - Espressif's `esptool` (Python) and `esptool-js` (TypeScript) are not Rust.
  - I found no other maintained Rust implementation of the ROM/stub protocol.

---

## 3. Rust ecosystem for ESP32-S3 (as of 2026-12-02)

### Core crates (versions from crates.io API, 2026-12-02)

| Crate | Version (date) | Notes |
|---|---|---|
| `esp-hal` | **1.2.3 (2026-11-26)**; 1.0.0 was 2025-10-30 | Stable API = items not gated by the `unstable` feature. The README says unstable parts "may undergo breaking changes". In 1.2.3 the stable modules are gpio, i2c, spi, uart, rng, system, time, clock, efuse, interrupt, peripherals. Unstable: `rtc_cntl` (sleep), `timer`, `dma`, `psram`, `usb`, `lcd_cam`, `ledc`, `rmt`, etc. GPIO `set_pad_hold` is `#[instability::unstable]`. |
| `esp-rtos` | 0.4.0 (2026-08-26) | **Current embassy integration.** Feature `embassy` provides the time driver + executors. Its CHANGELOG says "The `esp-hal-embassy` crate has been merged into `esp-rtos` (#4172)". `esp-hal-embassy` last release was 0.9.1 (2025-10-14). |
| `esp-bootloader-esp-idf` | 0.6.0 (2026-08-26) | see §2.2 |
| `esp-storage` | 0.10.0 (2026-08-26) | see §2.2 |
| `esp-println` | 0.18.0 (2026-08-26) | features incl. `jtag-serial`, `uart`, `defmt-espflash`, `log-04` |
| `esp-backtrace` | 0.20.0 (2026-08-26) | |
| `esp-alloc` | 0.11.0 (2026-08-26) | |
| `esp-radio` | 0.18.0 stable / 1.0.0-beta.1 (2026-09-16) | Wi-Fi/BLE (not needed for this design) |
| `esp32s3` (PAC) | 0.37.0 (2026-09-15) | |
| `embassy-executor` | 0.10.0 (2026-03-20) | |
| `embassy-usb` | 0.6.0 (2026-03-20) | |

### USB device support
- **USB-OTG device:**
  - esp-hal 1.2.3 has an in-tree `usb/otg/embassy_usb_device.rs` ("USB OTG device driver for embassy-usb (Synopsys DWC)") and `embassy_usb_host.rs`.
  - It depends on `embassy-usb-driver` 0.2 and `embassy-usb-synopsys-otg` 0.4. It is unstable-gated.
  - Remember: using OTG takes the internal PHY away from USB-Serial-JTAG (§1.2).
- **USB-Serial-JTAG from firmware:** the `usb_serial_jtag` driver offers blocking and async read/write, implementing embedded-io / embedded-io-async (driver doc in esp-hal v1.2.3 `usb/usb_serial_jtag.rs`). The fixed CDC-ACM uses 64-byte packets and full speed only (TRM §33.2).
- **Choosing a host-link transport:**
  - **Staying on USB-Serial-JTAG keeps hardware-forced download available.** Pair it with postcard-rpc's embedded-io-async server and the host's `cobs-serial` client.
  - Using OTG + embassy-usb gives raw bulk endpoints but loses the button-free hardware escape hatch. It then requires the firmware-cooperative `FORCE_DOWNLOAD_BOOT` path, or EN/GPIO0 wiring.

### Sleep
- **Driver:** `esp_hal::rtc_cntl::sleep::LowPower` (unstable) provides `sleep_light`, `sleep_deep`, `sleep_deep_with_rejection`, `set_wakeup_deadline` (timer) (esp-hal v1.2.3 `rtc_cntl/sleep/mod.rs`).
- **Wake sources** listed in the module doc: GPIO (light), timer, SDIO (light), MAC (light), UART0/UART1 (light), touch, ULP, BT (light).
- **GPIO wake (`gpio/wakeup`):**
  - Pins "listen" via their interrupt trigger.
  - The low-power paths `ext0`/`ext1` work in deep sleep for RTC-capable pads (GPIO0–21 on S3) and are selected via `WakeupConfig`.
  - A deep-sleep wake is a reset (reset reason 0x05, core reset); keep state in `#[esp_hal::ram(persistent)]`.

### probe-rs / defmt / RTT
- **probe-rs 0.32.0** (2026-07-22) has an `espusbjtag` probe driver.
  - The esp-rs book: "Espressif devices equipped with the USB-JTAG-SERIAL peripheral can use probe-rs without any external hardware", listing ESP32-S3 (https://github.com/esp-rs/book/blob/main/src/getting-started/tooling/probe-rs.md).
  - The **Xtensa tracking issue #2001 is still open** (https://github.com/probe-rs/probe-rs/issues/2001). Open S3 issues include #3308 "last defmt message before CPU halt is sometimes not printed" and #2760 "Flashing ESP32-S3 with external flash fails".
  - Implication: RTT and defmt over probe-rs work on S3 in practice, but with rough edges. A formal support statement is **unconfirmed**.
- **Logging recommendation:** the esp-rs book recommends "pairing `defmt` with `probe-rs` for the best results" (logging.md in the same repo).
- **defmt without a probe:** `esp-println` feature `defmt-espflash` sends defmt frames over UART or USB-Serial-JTAG; espflash decodes them.
- **Versions:** `defmt` 1.2.0 (2026-10-15); `rtt-target` 0.6.2.
- **Conflict:** JTAG and the CDC share the same USB-Serial-JTAG device. probe-rs and a serial link on the same port at once is untested here (unconfirmed).

---

## 4. The boards

### 4.1 LilyGO T4-S3 (2.41" AMOLED)
Sources:
- README/pinout: https://github.com/Xinyuan-LilyGO/LilyGo-AMOLED-Series (pushed 2026-11-12)
- Schematic `schematic/T4-S3-240719.pdf` (read in full, 3 pages): https://github.com/Xinyuan-LilyGO/LilyGo-AMOLED-Series/blob/master/schematic/T4-S3-240719.pdf

**Hardware**
- **SoC and memory:** ESP32-S3R8 (chip-on-board, not a module); 16 MB flash (W25Q128); 8 MB OPI PSRAM (in-package).
- **Display:** 450×600, 2.41", **RM690B0** over **QSPI**.

  | Signal | GPIO |
  |---|---|
  | D0 | 14 |
  | D1 | 10 |
  | D2 | 16 |
  | D3 | 12 |
  | SCLK | 15 |
  | CS | 11 |
  | RST | 13 |
  | TE | 18 (via 0 Ω) |
  | **panel power enable** | **9** (active high; drives a BV6804 AMOLED supply) |

- **Touch:** **CST226SE** on I2C SDA 6 / SCL 7; IRQ 8, RST 17. The touch FPC is P6.
- **Charger/PMU:**
  - **SY6970** (switch-mode charger with power-path; I2C, shared bus; IRQ GPIO5). It powers VSYS.
  - 3V3 comes from an **SY8089** buck with EN tied to VSYS through 10 k, so it is always on when VSYS is present.
  - So the ESP32-S3 is powered whenever USB or the battery is present; the SY6970 does not gate it.
- **Battery:** P3 4-pin connector with a slide switch (MSK12C02) and an AO3401 P-FET on the BAT path. Connector part/pitch is unconfirmed.
- **USB:** USB-C **direct to GPIO19/20 (native USB)**. No USB-UART bridge.
- **Buttons:** BOOT (GPIO0, 10 k pull-up) and RST (CHIP_PU: 10 k pull-up + 1 µF to GND). Neither is on a connector.
- **Other:** microSD (CS 1, MOSI 2, SCLK 3, MISO 4). LoRa/IMU/haptics/mic/speaker: **none** on the base board.
- **Measured current (LilyGO's table):** WiFi-on 90–230+ mA; sleep "about 230 µA" (gpio0 wake).

**Broken out**
- **P2**, 4-pin 1.0 mm SMD: 3V3, **U0TXD (GPIO43)**, **U0RXD (GPIO44)**, GND.
- **P4**, 4-pin 1.0 mm: 3V3, I2C SDA (6), SCL (7), GND.
- **P5**, 2×15 header:

  | Pins | Signal |
  |---|---|
  | 1–2 | VBUS |
  | 3, 13–15, 20, 30 | GND |
  | 4–12 | GPIO18, 21, 47, 48, 38, 39, 40, 41, 42 |
  | 16–17 | BAT |
  | 18–19, 29 | 3V3 |
  | 28 | U0TXD |
  | 27 | U0RXD |
  | 26 | SDA |
  | 25 | SCL |
  | 21–24 | GPIO1, 2, 3, 4 (shared with microSD) |

**Wiring to the SBC**
- UART0 is available on P2/P5, and spare GPIOs exist.
- **EN and GPIO0 are not on any connector.** Solder to the RST and BOOT switch pads.
- Use open-drain drive. Keep the on-board 1 µF on EN in mind for timing.
- Avoid GPIO38/39/40 for anything that matters in download mode (§1.1). GPIO18 is display TE.

### 4.2 LilyGO T-Watch S3
Sources:
- Hardware page: https://github.com/Xinyuan-LilyGO/LilyGoLib/blob/master/docs/hardware/lilygo-t-watch-s3.md (LilyGoLib pushed 2026-11-30)
- Pin defs: https://github.com/Xinyuan-LilyGO/TTGO_TWatch_Library/blob/t-watch-s3/src/utilities.h
- Schematic V1.4, 6 pages (pages 1–2 read): https://github.com/Xinyuan-LilyGO/TTGO_TWatch_Library/blob/t-watch-s3/schematic/T_WATCH_S3.pdf

**Hardware**
- **SoC and memory:** ESP32-S3R8; 16 MB QSPI flash; 8 MB OPI PSRAM.
  - The schematic labels the flash **W25Q128JWPIQ**. By Winbond naming "JW" is a 1.8 V part, which conflicts with S3R8's 3.3 V VDD_SPI. **Fitted part unconfirmed.**
- **Display:** 1.54" 240×240 IPS **ST7789V3** over SPI.

  | Signal | GPIO |
  |---|---|
  | MOSI | 13 |
  | SCLK | 18 |
  | CS | 12 |
  | DC | 38 |
  | Backlight | **45** (a VDD_SPI strapping pin) |
  | RST | not connected |

- **Touch:** **FT6336U**, own I2C SDA 39 / SCL 40, INT 16; RST not connected.
- **PMU:** **AXP2101** on I2C SDA 10 / SCL 11, IRQ 21.
  - Power domains (README): DC1 = ESP32 3V3, ALDO1 = RTC backup, ALDO2 = backlight, ALDO3 = touch + LCD, ALDO4 = LoRa, BLDO2 = DRV2605 enable.
  - **The MCU's own supply is a PMU rail.** The PWR button (crown) goes to AXP2101 PWRON: a 2 s press turns on, a 6 s press shuts down.
  - AXP2101 PWROK→EN is via an NC resistor (R50 NC).
- **Battery:** 502530-size LiPo (README). Connector type is unconfirmed; the schematic shows a BAT/VBAT switch block (MSK12C02).
- **USB:** **micro-USB direct to GPIO19/20 (native USB)** via 10 Ω series resistors. No bridge. "Used for charging and programming; cannot supply power to external devices."
- **Buttons:** crown PWR (to the PMU, software-readable) and an internal BOOT button S1 on IO0 (back cover off; README FAQ). There is no reset button. EN has a 10 k pull-up + 1 µF.
- **Other peripherals:**

  | Part | Function | Connection |
  |---|---|---|
  | SX1262 (or SX1280) | LoRa | SCK 3, MISO 4, MOSI 1, CS 5, RST 8, BUSY 7, DIO1 9 |
  | BMA423 / BMA456 | IMU | INT 14 |
  | PCF8563 | RTC | INT 17 |
  | DRV2605 | haptics | I2C |
  | SPM1423HM4H | PDM mic | **CLK 44 = U0RXD**, DATA 47 |
  | MAX98357A | I2S amp | BCLK 48, WS 15, DOUT **46** (strapping pin) |
  | IR12-21C | IR transmitter | GPIO2 |

**Broken out**
- **U20**, a 13-pin 0.3 mm FPC (internal):

  | Pin | Signal |
  |---|---|
  | 1 | GPIO41 |
  | 2 | **IO0** |
  | 3 | GPS_LDO |
  | 5 | IO2 |
  | 6 | **RST/EN** |
  | 7 | IO10 (SDA) |
  | 8 | GPIO42 |
  | 9 | IO11 (SCL) |
  | 13–15 | GND |

- Test pads: TP1 = U0TXD, TP64 = VBUS, TP58 = +3V3, among others.

**Wiring to the SBC**
- EN, GPIO0 and two free GPIOs (41/42, usable as a UART1 via the GPIO matrix for the *application* link) are reachable on U20.
- **ROM UART download needs UART0 = GPIO43/44.** GPIO44 is the mic clock and GPIO43 is only on TP1, so ROM UART recovery would need rework.
- Practical recovery path: the native USB CDC reset. As a backstop, EN + IO0 via U20 to force download mode while USB is connected.
- Note: in ROM download mode GPIO41/42 are inputs (§1.1), and GPIO38 (LCD DC) and GPIO39/40 (touch I2C) are driven.

### 4.3 Rust drivers and examples

| Part | Crate | Version (date) | Status / notes |
|---|---|---|---|
| RM690B0 | `rm690b0-rs` | 0.1.3 (2026-05-09) | https://github.com/theembeddedrustacean/rm690b0-rs — embedded-graphics driver with a **LilyGO T4-S3 example** (QSPI + DMA, PSRAM framebuffer). Last push 2026-05-09; esp-hal version used is unverified. |
| CST226 | `cst226-rs` | 0.1.2 (2026-04-02) | same author (https://github.com/theembeddedrustacean/cst226-rs) |
| SY6970 | — | — | No crate found. SY6970 is commonly treated as BQ25895/6-compatible (LilyGO lists "SY6970 or BQ25896" for another board); `bq25895` 0.0.5 (2026-06-21, https://github.com/DanNixon/bq25895). Register compatibility **unconfirmed**. |
| ST7789V3 | `mipidsi` | 0.10.0 (2026-02-17) | widely used (~690k downloads); `lilygo-t-display-s3` 0.1.0 (2026-09-29) is a board crate for a sibling board |
| FT6336U | `ft6336u-dd` 0.2.0 (2026-09-23), `ft6336u-driver` 1.0.0 (2026-01-19), `ft6x36` 0.6.2 (2025-03-10) | | |
| AXP2101 | `axp2101-dd` 0.3.1 (2026-09-23, okhsunrog), `axp2101-embedded` 0.3.0 (2026-01-19) | | M5Stack board crates (`core-s3` 0.5.6, 2026-10-15) use AXP2101 too |
| PCF8563 | `pcf8563` 0.2.1 (2026-01-15), `pcf8563-dd` 0.4.0 (2026-09-23) | | |
| BMA423 | `bma423` 0.0.4 (2024-10-19) | | stale |
| DRV2605 | `drv2605` 0.1.0 (2018), `embassy-drv2605l` 0.1.0 (2025-07-10) | | stale-ish |
| SX1262 | `lora-phy` 3.0.1 (2024-07-11), `sx126x` 0.3.0 (2024-10-31) | | |

- No complete Rust BSP for either board was found (GitHub search: "t4-s3 rust", "twatch s3 rust" → nothing relevant).
- LilyGO's own support is Arduino/C++ (LilyGoLib, SensorLib, XPowersLib).

---

## 5. Power

### Current consumption (DS v2.2 §5.6, 3.3 V, 25 °C; chip only)

| Mode | Condition | Current |
|---|---|---|
| Active (RF) | Wi-Fi TX peaks | 283–340 mA |
| Active (RF) | Wi-Fi RX | ~88–91 mA |
| Active (RF) | BLE TX | 116–335 mA |
| Active (RF) | BLE RX | 93 mA |
| Modem-sleep (Table 5-9) | 40 MHz, dual-core idle (WAITI) | 13.2 mA (peripheral clocks off) / 18.8 mA (all on) |
| Modem-sleep | 80 MHz WAITI | 22.0 / 36.1 mA |
| Modem-sleep | 160 MHz WAITI | 27.6 / 42.3 mA |
| Modem-sleep | 240 MHz WAITI | 32.9 / 47.6 mA |
| Modem-sleep | 240 MHz, dual-core busy | up to 91.7 / 107.9 mA |
| Light sleep | measured with VDD_SPI and Wi-Fi off, GPIOs hi-Z | 240 µA |
| Deep sleep | ULP-FSM on | 170 µA |
| Deep sleep | ULP-RISC-V on | 190 µA |
| Deep sleep | ULP sensor-monitored pattern | 18 µA |
| Deep sleep | RTC memory + RTC peripherals on | 8 µA |
| Deep sleep | RTC memory only | 7 µA |
| Power off | CHIP_PU low | 1 µA |

- Light sleep: "all GPIOs are high-impedance" is the **measurement condition**, not a guarantee about pin behaviour. Add PSRAM: e.g. 140 µA for 8 MB octal at 3.3 V.
- Board-level: T4-S3 "about 230 µA" sleep (LilyGO table). Display, charger and regulator quiescent currents dominate in practice.

### GPIO behaviour
- **During reset / after reset** (DS Table 2-1 "At Reset / After Reset"):
  - GPIO0: WPU + IE.
  - GPIO1–3: IE only.
  - GPIO4–8: nothing (floating).
  - GPIO9–14, 17, 18, 33–42: IE after reset. MTCK (GPIO39) also gets WPU unless `DIS_PAD_JTAG` is burned (footnote 7).
  - GPIO21: blank in both columns (no IE, no pull).
  - GPIO19/20: USB pull-up (USB_PU).
  - U0TXD/U0RXD (43/44): WPU + IE.
  - GPIO45/46: WPD + IE.
  - Outputs are **disabled**, i.e. effectively hi-Z, except the noted weak pulls.
- **Power-up glitches** (DS Table 2-2, ~60 µs each):
  - Low-level glitch on GPIO1–14, XTAL_32K_P/N (GPIO15/16), and GPIO17–18 (GPIO18 also has a high-level glitch).
  - GPIO19 low- and high-level glitches; GPIO20 pull-down and high-level glitches.
  - **GPIO21 and GPIO33–48 are not listed.**
- **During download mode:** pins are as after reset, except that ROM USB-OTG download drives **GPIO40 high and GPIO39/GPIO38 low**; GPIO41/42/21 are inputs (TRM Table 33.4-2). The ROM uses UART0 (43/44) and USB (19/20).
- **During deep sleep:**
  - The IO MUX does not work; only RTC pads (GPIO0–21) remain controllable (DS §2.3).
  - esp-hal isolates digital pads before deep sleep (esp-hal `gpio/wakeup/mod.rs`).
  - Pad hold keeps the level (see below).
- **Pad hold** (TRM §6.9):
  - "Users can use the hold function … to retain the pin state through a **core reset** triggered by watchdog time-out or Deep-sleep events."
  - Control registers: `RTC_CNTL_RTC_PAD_HOLD_REG` (GPIO0–21), `RTC_CNTL_DIG_PAD_HOLD_REG` (GPIO26–48), global `DG_PAD_FORCE_HOLD`.
  - Exposed in esp-hal 1.2.3 as unstable `Output::set_pad_hold(bool)` / `is_pad_held()`.

### Can "SBC power enable" stay asserted across MCU reset or reflash?
**Not from the MCU alone.**

- **What survives:**
  - Pad hold survives core resets (SW reset, MWDT/RWDT core reset, deep sleep, and the USB-Serial-JTAG RTS reset, which is also a core reset per TRM Table 7.1-1).
- **What clears it:**
  - **Chip Reset** (power-on, EN pulse, some brown-outs, super watchdog) and **System Reset** (RWDT system reset, which is what `--after watchdog-reset` uses, brown-out, glitch detector) reset the RTC domain. Pads return to reset defaults: output disabled.
  - The UART + EN recovery path is a chip reset by definition.
- **esp-hal releases holds itself:**
  - `init_gpio()` calls `set_pad_hold(false)` when any driver takes the pin. Comment: "only a power-on reset releases the hold by itself …" (esp-hal v1.2.3 `gpio/mod.rs`).
  - `init_gpio()` first disables the output enable. The new firmware therefore has a short window where the pin is undriven before `Output::new` drives it again. *Inference from code order.*
- **Unconfirmed:**
  - Whether ROM download mode or the IDF 2nd-stage bootloader touch held pads.
  - ROM download over USB-OTG does drive GPIO38–40 regardless (Table 33.4-2).
- **Recommendation:**
  - Make the safe or desired default a property of the hardware: an external pull resistor on the SBC-enable line that keeps the SBC powered when the MCU pin is hi-Z, or a latch or PMIC "keep-on" input on the SBC side that the MCU only pulses to turn off.
  - Put it on a pin with no power-up glitch and no ROM activity. On T4-S3: GPIO21, GPIO47 or GPIO48 from P5.
  - Use pad hold only as an extra measure for core resets and deep sleep.

---

## 6. Link: postcard-rpc

- **Release:** `postcard-rpc` **0.12.1** (2025-12-04) is the latest on crates.io. https://github.com/jamesmunns/postcard-rpc is active (last push 2026-10-26).
- **Feature flags in 0.12.1:**
  - Servers: `embassy-usb-0_5-server`, `embedded-io-async-0_6-server` (COBS framing over any async byte stream), `usb-gadget` (Linux gadget server).
  - Hosts: `cobs-serial` (tokio-serial + COBS), `raw-nusb` (nusb 0.2, raw USB bulk endpoints, pure Rust), `webusb`.
- **On git `main` (unreleased):** adds `embassy-usb-0_6-server` and `embedded-io-async-0_7-server`, and relaxes `embassy-usb-driver` to `0.2` (PR #172, 2026-10-26). With embassy-usb 0.6.0 you need main or a new release.
- **esp-hal + embassy:**
  - The repo has `example/esp32c6-serial`: esp-hal ~1.2 (unstable), esp-rtos 0.4 (`embassy`), embassy-executor 0.10, esp-bootloader-esp-idf 0.6, postcard-rpc `embedded-io-async-0_6-server`.
  - That is an ESP32-C6 example. An S3 example was not found, but the same stack applies.
  - esp-hal 1.2.3 implements both embedded-io-async 0.6 and 0.7 (optional deps).
- **Host over a plain serial port:**
  - Feature `cobs-serial` uses `tokio-serial` → `mio-serial` → `serialport`. tokio-serial 5.5.0 and mio-serial 5.0.7 both depend on serialport with `default-features = false`, so **no libudev** unless the `libudev` feature is enabled.
  - Works with `/dev/ttyACM*` (USB-Serial-JTAG CDC) or a real UART (`/dev/ttyS*`/`ttyAMA*`).
- **Host over raw USB bulk endpoints:**
  - Feature `raw-nusb` (nusb: pure-Rust usbfs).
  - It requires the MCU to present a vendor interface, i.e. **USB-OTG + embassy-usb**. That conflicts with keeping USB-Serial-JTAG for hardware-forced download (§1.2).

---

## Unconfirmed / open items
- eFuse state of shipped LilyGO T-Watch S3 units. The T4-S3's was read on 2026-12-04
  ([t4-s3.md](t4-s3.md)): nothing burned that affects download mode, USB, JTAG or
  secure boot.
- Whether a core reset (esp-hal `software_reset`) honours `RTC_CNTL_FORCE_DOWNLOAD_BOOT` as reliably as the "CPU reset" the TRM describes. Only forum snippets were available; esp32.com blocked fetches.
- Whether `RTC_CNTL_SW_USB_PHY_SEL` (OTG selected by firmware) persists across core reset and blocks the ROM's USB-Serial-JTAG download.
- Whether ROM download mode or the IDF bootloader alter held pads.
- IDF "recovery bootloader" support on ESP32-S3.
- Formal probe-rs RTT/defmt support level on ESP32-S3 (Xtensa tracking issue still open).
- Answered for `rm690b0-rs` 0.1.3 with its `lilygo_t4_s3` feature: it asks for
  esp-backtrace 0.19, esp-println 0.17 and esp-bootloader-esp-idf 0.5, where the set
  beside esp-hal 1.2.3 is 0.20, 0.18 and 0.6, so it would bring a second panic handler
  and second copies of those crates. `firmware/` has a small driver of its own
  instead. Not tried without the feature.
- SY6970 ↔ BQ25895/6 register compatibility; there is no SY6970 Rust crate.
- Battery connector types/pitch on both boards.
- T-Watch S3 fitted flash part (schematic says W25Q128JW, a 1.8 V family).
- serialport sysfs-only enumeration behaviour without libudev.
- What the `serialport` and `tokio-serial` crates do to DTR/RTS on open and close of the USB-Serial-JTAG CDC port. A plain `open` and `close` on Linux were checked on the T4-S3 (2026-12-04, [t4-s3.md](t4-s3.md)): the kernel raises both lines at once and drops both at once, and neither resets the chip. A library that sets the lines one at a time was not tried.
- Answered (same file): esptool's `usb_jtag_bootloader_reset` is in `esp_pylib/serial_reset.py` (github.com/espressif/esp-pylib), with pauses of 100 ms; the sequence was run on the T4-S3.
