# Companion firmware

Design for track C of the [roadmap](roadmap.md), 2026-12-02; its decisions were made
on 2026-12-03 (see the end). Nothing here is built. The facts come from [research/esp32-s3.md](research/esp32-s3.md), which cites its
sources and marks what is unconfirmed; section numbers below (§) refer to it.

## What the companion is

An always-on microcontroller with a small screen, next to the SBC in the same case. It

- decides when the SBC has power, and shows something useful while the SBC boots;
- is the low-power way to use the device when the SBC is off;
- becomes an input device and a status display once the SBC is up.

It holds no secrets and its radios stay off for now. First chip: ESP32-S3, on LilyGO
boards. The firmware is bare-metal Rust on embassy.

## Invariants

Everything else follows from these four.

1. **A silent MCU means a powered SBC.** The power-enable line has an external pull that
   keeps the SBC on whenever the MCU pin is not driven: in reset, in download mode,
   erased, or crashed. The MCU cannot guarantee this itself (§5: resets clear pad hold,
   and esp-hal releases a held pin when a driver takes it). Three firmware rules extend
   this from a silent MCU to a broken one:
   - "On" is the released pin. The firmware only ever drives "off".
   - A watchdog is always armed, and its timeout resets the whole system, not only the
     core: a core reset would leave a held "off" in place (§5).
   - After any reset the firmware did not ask for (power-on, watchdog, panic, brown-out)
     the pin stays released until the SBC has completed a handshake.

   So firmware that turns the SBC off and then hangs is reset by the watchdog, the SBC
   comes up, and it reflashes what it finds.
2. **The SBC can always put the MCU into the ROM's download mode, with nobody pressing a
   button.** The ROM cannot be erased, so this is the recovery floor.
3. **Trust flows from the SBC to the MCU.** MCU firmware arrives inside the signed system
   bundle; the SBC verifies the bundle and flashes. The MCU verifies nothing and stores
   nothing worth stealing.
4. **No eFuse is burned.** Each one is irreversible and most of them remove a recovery
   path (§1.4). Secure boot and flash encryption stay off until a security review says
   otherwise.

Together, 1 and 2 make the pair self-healing: a dead MCU leaves the SBC powered, the SBC
boots, finds the MCU silent or wrong, and reflashes it.

What they do not cover is firmware that is alive, feeds its watchdog and keeps the SBC
off. That needs the hardware path under "Power".

## Link

**Proposal: one USB cable**, from the MCU's native USB port to a host port on the SBC.
The ESP32-S3's built-in USB-Serial-JTAG device gives three things over that cable:

- a serial port (CDC-ACM) for the application link;
- download mode forced by hardware: a DTR/RTS sequence from the host sets a download
  flag and resets the chip, with no cooperation from the firmware (§1.2), so it works
  when the firmware has crashed;
- JTAG, so the chip can be debugged through the same cable.

This holds only while the firmware leaves the port alone. Firmware rules:

- never use GPIO19/20 for anything else, and never start the USB-OTG driver (it takes
  the USB PHY away from this device);
- no deep sleep while the SBC is on (the port disappears); light sleep only after a bench
  test shows the host survives it.

A firmware bug that breaks those rules locks the SBC out. So does a firmware that
crash-loops faster than the host can connect; whether that can happen is unconfirmed.
The second floor is therefore **two wires from SBC GPIOs to the chip's EN and GPIO0**,
which force download mode by a full chip reset whatever the firmware did (§1.5). It
needs soldering to button pads on the T4-S3, so it comes with the final assembly, not
with the first prototype.

**Protocol.** A shared `no_std` crate (`link`) defines two enums, `ToMcu` and `ToSbc`,
sent as postcard in COBS frames over any byte stream. No request/response machinery:
messages carry state ("the SBC is shutting down", "battery at 71 %", "touch at x,y") and
the latest one wins. postcard-rpc is not used until we find ourselves rebuilding it; its
released version also trails embassy-usb (§6).

Only the first message is frozen: a handshake with a magic number, the protocol version
and the firmware's identity (a hash of the image). Everything after it may change
between releases, because the SBC always carries the MCU firmware that matches it and
reflashes on a mismatch.

The stream is not clean: the ROM prints its boot text on the same port. The receiver
discards everything until a valid handshake frame, and frames have a small maximum
size. A write with no host attached times out, so a dead link never stalls the UI or the
power task.

**As built** (`support/link`, 2026-12-03): the frames, the hello and the session's
rules, with no message types yet. The crate is `no_std`, has no `unsafe`, allocates
nothing and depends on nothing.

- **A frame** on the wire is a zero byte, the COBS encoding of `kind | body | CRC-32`,
  and a zero byte. The zero in front cuts off whatever came before, boot text
  included. The CRC is there because boot text glued to a frame must not decode as a
  real one. A decoded frame is at most 254 bytes, which leaves 249 for a message's
  body. Kind 1 is a hello and kind 2 a message, whose body the crate does not read;
  other kinds are skipped, for later.
- **A bad frame is skipped, never fatal:** too long, cut, a failed CRC, an unknown
  kind. Only a hello starts a session.
- **The hello is the frozen part, and with it the frame around it** (the zeros, COBS,
  the kind byte, the CRC): a hello must be readable whatever the rest becomes. It is
  a fixed layout and not postcard: `QDLK`, the protocol version, the sender's session
  id (random at each start, never 0), the session id it last heard from the peer, and
  32 bytes of identity (the MCU's is the hash of its firmware image). A hello of another version is still read, so the SBC
  can see what firmware it faces; messages pass only between equal versions.
- **Both sides send it, when they start and then every period** (about a second),
  forever. There are no replies and no acknowledgements; the "heard" field is the only
  feedback. The hello rate is therefore fixed whatever the channel does, and the
  hello doubles as a heartbeat. Silence is not an event: noticing a silent peer is a
  timer of the caller's.
- **A side is up** when it holds a hello of its own version that has heard its session
  id: the peer then takes its messages, and it sends its state. A hello with another
  session id, version or identity is another peer: what was known of it is dropped.
  Messages are delivered only while a hello of our version is held.
- **Limits.** A peer that restarts under the same session id, and whose first hello
  is lost, looks like a heartbeat: this side never resends its state. The id must
  therefore be new at each start. Where the MCU gets it is open: as I recall
  Espressif's documentation, the ESP32-S3's random numbers are only pseudo-random
  while the radios are off unless an entropy source is enabled, but that is not
  checked (it is not in the research file). A counter kept across resets would do
  too. The serial port on the SBC must be
  raw with no echo, or a side would take its own hellos for the peer's. Nothing tells
  the two directions apart in a frame; whole-frame replay is not defended against,
  and USB does not duplicate.
- **Tests:** the hello's bytes are pinned literally. `just test` runs clippy on the
  crate, which is what enforces its bans on indexing, `unwrap` and `panic`. Every prefix and every
  single-byte change of valid frames (175 185 of them) yields no frame that was not
  sent. Random bytes and edited streams (20 000 each) yield none either. A model of
  two endpoints runs 2000 rounds of a channel that damages, drops and inserts bytes,
  injects boot text and resets either side (3971 resets), then turns clean: every
  message delivered was sent, in order, once, and after the hello held; both sides
  are up within two periods of a clean channel; and each side sent exactly one hello
  per start and per period.
- **Builds for the ESP32-S3** with Espressif's toolchain (`cargo +esp check -p link
  --target xtensa-esp32s3-none-elf -Zbuild-std=core`, with the development host's
  `esp` toolchain, Rust 1.97 since 2026-12-04), and for `thumbv6m-none-eabi`.
  It uses edition 2021 and inherits nothing from the workspace. Not run on a chip.

Logs travel as link frames. Early-boot and panic output goes to UART0 where the board
exposes it: the T4-S3 does; on the T-Watch S3 only TX is reachable, on a test pad.

**On the SBC, a companion process of its own owns the link** (Daniel, 2026-12-04).
PID 1 spawns it and gives it the MCU's serial device; it parses frames with dropped
privileges, does the flashing over the same device, and hands PID 1 only typed power
and shutdown messages. Its decoder is the shared crate: no `unsafe`, no allocation,
bounded frames. Input events are passed on like those of any other input device.

## Updates

The decision that shapes the firmware most. Two models:

| | A. The SBC is the bootloader | B. A/B slots in the MCU |
|---|---|---|
| Normal update | SBC forces download mode, writes the one app partition, verifies it, resets | Running firmware receives the image, writes the other slot, flips, resets |
| Update code in the firmware | none | flash writer, slot switching, a second, frozen protocol |
| Protocol on the wire | the ROM's, which is already frozen and already has a Rust host implementation (`espflash`) | ours |
| Screen during the update | dark for some seconds | alive |
| Power lost mid-update | MCU has no valid firmware; invariant 1 keeps the SBC on, it reflashes | old slot still boots |
| Rollback | SBC keeps the last good image and reflashes it if the handshake does not arrive | needs a bootloader built with rollback, or trial counting in the app (§2.2) |
| Recovery path | the same path as every update, so it is exercised constantly | separate, rarely run |

**Decided: A.** The firmware contains no update code at all, and the path that
has to work when everything else has failed is the path used every time. B can be added
later without undoing anything, if the dark screen or the dependence on the SBC becomes a
problem.

Flow, on the SBC, after its own system slot has committed:

1. Handshake says the MCU runs something other than the bundled firmware (or says
   nothing).
2. Force download mode, turn the RTC watchdog off, write, verify by the ROM's MD5,
   reset.
3. Wait for the handshake with the expected identity. On timeout, reflash the last good
   image kept on the SBC. If that also fails, leave the MCU in download mode and report:
   the SBC still works without it.
4. Remember the failure for this bundle, so a firmware that never comes up is not
   reflashed at every boot. A setting on the SBC turns step 1 off, so firmware flashed
   from the laptop during development is left alone.

The chip still boots through Espressif's second-stage bootloader, a prebuilt C binary
that `espflash` ships; nothing maintained replaces it in Rust (§2.2).

**The watchdog of invariant 1 and the flasher.** The reset that forces download mode
over the USB lines is a core reset. The RTC watchdog, the one that can reset the whole
system, is outside the core and keeps counting in download mode, where nothing feeds
it: seen on the T4-S3, it reset the chip in the middle of a session and took the USB
device with it ([research/t4-s3.md](research/t4-s3.md), "Watchdogs in download
mode"). So the flasher turns it off first, with three register writes, and what it
has for that is the watchdog's timeout less the time since the firmware last fed it.
Our client is done about 50 ms after the reset, and beat a 100 ms watchdog fed
every 25 ms each time it was tried. The rule for the firmware (Daniel, 2026-12-04): **the watchdog's
timeout less its feed period stays at a second or more.** A firmware that armed it
shorter than the client is fast could not be reflashed over the USB lines at all;
the reset lines from the SBC's GPIOs reset the whole chip and are the way past that
(not tried).

**Flashing client: our own, `support/esprom`.** `espflash` works without libudev
(§2.3), but it probes the chip and uploads a stub into its RAM, which is heavy to
fake and more than a client of a less-trusted device should be able to do. Ours
sends eight of the ROM's commands and can send no other: sync, the chip's security
info, the three watchdog writes, the flash's size, attach, erase, write, MD5. It
cannot read or write another register, so it cannot burn an eFuse, and it loads
nothing into the chip's RAM. Its tests run against a fake ROM made from bytes
captured on the T4-S3, with a fault at every step. On the board it wrote whole images
and recovered every broken firmware of milestone 2. Not checked: that it builds and
runs under eyra. "Enter download mode" sits behind one seam with three
implementations: DTR/RTS (built), GPIO, and `sim`.

What the T4-S3's ROM asks of a client, each seen on the chip:

- It takes the flash for 2 MiB until told its size, at every connection.
- A block it refuses for its checksum is still counted, so the next one lands 1 KiB
  early with no error. A refused block ends the write, which starts over.
- A refused erase keeps its offset, so a block sent after it programs flash that was
  not erased. Nothing follows a refused erase.
- Only the MD5 over the whole region says the write is good.
- 1 MiB takes about 17 s: 5 s to erase, 10 s to write, 2 s to check.

## Power

Hardware, to be settled on the bench; the firmware only assumes invariant 1.

- **Requirement:** the MCU switches the SBC's supply; the default with the pin undriven
  is on.
- **Requirement:** one way to turn the SBC on and off that does not run through MCU
  firmware, such as a button on the supply. Without it a dead MCU leaves the SBC on
  until the battery is flat, and a wrong one can keep it off for good. The PiSugar has
  such a button.
- **Pin:** one the ROM and power-up glitches leave alone. On the T4-S3 that is GPIO21,
  47 or 48; not GPIO38–40, which the ROM drives in download mode (§1.1).
- **MCU sleep:** with the SBC off, light sleep with the display off, woken by touch or a
  button (about 240 µA for the chip, §5). Deep sleep is possible then too, since the USB
  link has no peer.
- **Decided:** one battery. The MCU runs from the PiSugar, like the SBC.
- **Unknown:** what switches the SBC (a load switch after the PiSugar, the PiSugar's own
  I2C control, or a power pin on the A7Z). The PiSugar 3's register map was not found
  online.

## Structure

The ESP32-S3 is an Xtensa chip, and Xtensa still needs Espressif's fork of the Rust
compiler, installed with `espup`. So the firmware is its own workspace with its own
toolchain file, outside the main one.

```
support/link/            frames, hello and session (built); the messages later. no_std;
                         a path dependency of both workspaces
firmware/
  app/                   board-independent: link task, power policy, UI state; no_std
  boards/t4-s3/          pins and drivers for one board; the binary
  boards/t-watch-s3/     later, to prove the split
  sim/                   host binary: the app with a fake board
```

- `app` sees a board through a few traits (draw target, touch, SBC power pin, battery,
  link stream). It builds for the host, so its logic is tested with `cargo test`.
- **`sim` is the development loop without hardware:** it runs the real `app` on the
  laptop with its link on a Unix socket, connected to a serial port of the QEMU machine
  that runs the real daemon. Protocol, handshake and the daemon's side of the update
  flow are developed there. Flashing itself needs the board.

**As built** (2026-12-04, milestone 3, the MCU's side; not yet run on the board):

- **`app`** holds the link task, `Link`: a `link` session over any byte stream
  (embedded-io-async's `Read` and `Write`), given a `Clock` (now, sleep until) and a
  session id. It sends a hello at the start and every second on the clock's deadlines,
  takes the peer's frames as they come, the two independently, and says whether the
  link is up. A write not done in 100 ms is dropped and that hello is lost: the next
  one goes out on time, and its leading zero cuts off what the dropped one left. A
  hello whose time has passed is skipped, never sent late. `run` returns only when
  the stream ends. No message types yet. `no_std`, no `unsafe`.
- **`boards/t4-s3`, binary `t4-s3`**, in this order at start: logs to UART0 (GPIO43,
  the P2 connector, 115200 baud) through esp-hal's own driver; reads its identity;
  draws its session id; arms the RTC watchdog (system reset after 4 s, fed each
  second: 3 s for the flasher); brings up the panel; then runs the link on the USB
  port beside a loop that feeds the watchdog and blinks the display binary's square,
  white while the link is down and green while it is up. The USB port carries link
  frames alone, except a panic's text, which esp-backtrace prints there before the
  reset. The watchdog is fed only by that loop, which the link cannot hold up; if the
  link task ever returned, the firmware panics and resets rather than run on without
  it. The test binaries keep their log on the USB port (esp-println's backend is one
  per package).
- **Session id:** the hardware RNG with the SAR ADC turned on as its entropy source
  (esp-hal's `TrngSource`, its counterpart of ESP-IDF's `bootloader_random_enable`),
  then off again.
  Never 0: a 0 is drawn again. No counter in RTC memory: one alone repeats after a
  power-on, and the RNG with its source on needs none.
- **Identity:** the SHA-256 that espflash appends to the app image, of all the app's
  bytes before it (ESP-IDF's "App Image Format"). The firmware takes the partition it was
  booted from (MMU entry 0, esp-bootloader-esp-idf's `booted_partition`), reads the
  hash after the app's segments and checks it against the app's bytes in flash. It
  covers the app, not the bootloader or the partition table. If it cannot be read the
  firmware sends zeros, which no image has, and runs on. `esprom identity <image>`
  computes the same from the image `just firmware` writes; `esprom <tty> watch` runs
  the SBC's side of the link on the board's tty and prints the companion's session
  id, identity and whether it is up.
- **`sim`** runs `app` on tokio: `just sim <socket>` connects to a Unix socket (QEMU's
  `-chardev socket,server=on,path=...` is the intended other end), sends the identity
  `qdos companion sim, not an image` in ASCII, logs to stderr and exits when the
  socket closes.
- **Building host code from the firmware's workspace:** `firmware/.cargo/config.toml`
  builds for Xtensa with its own `core` (`build-std`), which breaks a host build, and
  cargo reads its configuration from the working directory, not from the manifest's.
  So `just test` and `just sim` run `cargo +esp <command> --manifest-path
  firmware/Cargo.toml` from the repository's root: Espressif's toolchain, which carries the host's `std`,
  without the firmware's configuration. A `--config 'unstable.build-std=[]'` does
  not undo the setting (cargo merges arrays). `just firmware` builds with `-p t4-s3`,
  so that `sim`'s features (embedded-io's `std`) stay out of the Xtensa build.
- **Tests** (`just test`): `app` against a fake stream and clock stepped by the
  millisecond (the hello's cadence, up after a peer's hello that heard us, a write
  that never ends stalls neither the reads nor the next hellos, the end of the
  stream, a session id of 0 drawn again); `sim` against a `link` endpoint on its
  socket (both up within four periods, and the sim exits when the socket closes);
  `esprom`'s identity against built images, changed and cut.
- Also built: a display test and the test binaries that milestone 2 recovers from
  (`hang`, `panic-loop`, `rwdt`, `swd`). `just firmware <binary>` builds one and packs
  its image; `just flash <binary>` also writes it into the board through the ROM.
- Stack: esp-hal 1.2 with esp-rtos for embassy (§3). The display and sleep drivers are
  in esp-hal's unstable part, so esp-hal is pinned exactly. esp-hal 1.2.3 and its
  companion crates need Rust 1.95; the development host's `esp` toolchain is 1.97
  (updated in place on 2026-12-04, which is what `espup` 0.16 installs; Espressif's
  newest is 1.100).

A BL808 board would slot in as another board crate. Its recovery floor is the ROM's UART
download mode, which needs two pins that the M1s dock does not bring out.

## Security

- Anyone who can reach the MCU's USB port can reflash it, and a reflashed MCU can cut
  the SBC's power and inject input. Accepted for now: the port is inside the case, and
  the alternative is eFuses (invariant 4).
- The SBC treats everything from the MCU as untrusted input except in one respect: it is
  an input device. Link frames are parsed by the companion process, not by PID 1.
- The flasher is the same companion process, with access to one serial device.
- Over the USB lines the flasher trusts that what answers is the ROM. Firmware that
  means harm can keep the USB port as a device of its own, ignore the lines and
  answer as the ROM would, checksum included: the SBC would take a refused update
  for a good one. The ROM cannot be imitated after a reset the firmware does not
  see, which is what the GPIO lines to EN and GPIO0 give. Accepted for now with the
  bullet above; not tried.
- Radios stay off: nothing in this design needs them, and they are the MCU's only
  remote attack surface.

## Milestones

Updates first, as on the SBC side.

1. **Bring-up** (T4-S3): toolchain, a blinking pixel, logs. Read the eFuses. Done:
   the firmware builds and runs, logs over the USB port, and the square blinks on
   the panel (seen 2026-12-04). Its tearing signal
   does not reach GPIO18. Bench checks:
   - what opening and closing the serial port on Linux does to DTR/RTS, since a
     line-state change can reset the chip (§1.2). Done, with the eFuses
     ([research/t4-s3.md](research/t4-s3.md)): neither resets it, nothing that
     matters is burned, and the host forces download mode and leaves it again
     with the factory firmware in flash;
   - whether the SBC's USB power charges the T4-S3's battery through its charger, which
     would drain one battery into the other;
   - what a link write does with no host attached. Seen with the cable in and the
     port closed: a log write does not stall the firmware. Not with the cable out.
2. **Recovery from the laptop:** a small Rust tool forces download mode and flashes.
   Prove it against firmware that hangs, panics in a loop, and is half-written. Decide
   the flashing client here. Done ([research/t4-s3.md](research/t4-s3.md)):
   `esprom` recovered each of those, and firmware with the RTC watchdog armed or the
   super watchdog unfed, every time. The client is our own.
3. **Link:** the `link` crate, the handshake, `sim`, and the daemon's side in QEMU.
4. **SBC-driven update** with rollback to the last good image, the faults injected in
   `sim` first and then on the board.
5. **Power:** the MCU switches the SBC, covers its boot, and the two agree on shutdown.
6. **UI:** display and touch, then what the screen is for.

## Decisions

Made by Daniel, 2026-12-03:

1. **Update model A:** the SBC is the MCU's bootloader, through the chip's ROM. The
   firmware holds no update code.
2. **The T4-S3 is the first board,** the T-Watch S3 the second.
3. **One battery** (the PiSugar) feeds both sides, so the MCU's sleep current counts
   against the SBC's battery. Milestone 1 checks whether the SBC's USB power charges a
   cell on the T4-S3; with one battery there is none to charge.

Still to settle on the bench:

- What switches the SBC: a load switch after the PiSugar, the PiSugar's own I2C
  control, or a power pin on the A7Z.
- Which SBC USB port the MCU gets, given that the glasses need the DisplayPort one.
