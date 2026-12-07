# Companion firmware

Design for track C of the [roadmap](roadmap.md), 2026-12-02; its decisions were made
on 2026-12-03 (see the end). Milestones 1 to 4 are built; each says what it showed.
The facts come from [research/esp32-s3.md](research/esp32-s3.md), which cites its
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
  therefore be new at each start: the MCU draws it from its RNG with an entropy
  source on (see "Structure"), the SBC from the kernel's `getrandom`. The serial
  port on the SBC must be raw with no echo: the daemon opens it so, and a VM test
  checks it. No call opens a tty raw, though, and a tty just created (a USB device
  plugged in or re-enumerated, a virtio console added) is cooked with echo on, so
  what the MCU sends between the daemon's open and its switch to raw comes back to
  it. The daemon keeps that window short (raw at once, then both queues flushed),
  and the echo seen in QEMU is mangled, a zero shown as `^@`, so it never decodes.
  **A hello carrying a side's own session id is its own echo and is ignored**: no
  peer, no state dropped. A peer that drew the same id, one start in 2^32, is then
  never heard, and the link stays down until either side restarts. An echoed
  message cannot be told from the peer's. Nothing tells the two directions apart
  in a frame; whole-frame replay is not defended against, and USB does not
  duplicate.
- **Tests:** the hello's bytes are pinned literally. `just test` runs clippy on the
  crate, which is what enforces its bans on indexing, `unwrap` and `panic`. Every prefix and every
  single-byte change of valid frames (175 185 of them) yields no frame that was not
  sent. Random bytes and edited streams (20 000 each) yield none either. A model of
  two endpoints runs 2000 rounds of a channel that damages, drops and inserts bytes,
  injects boot text and resets either side (3870 resets), half of which echo the
  other side's latest hello back to it whole (1950, of which 1032 survive the
  channel and are read, each changing nothing), then turns clean: every message
  delivered was sent, in order, once, and after the hello held; both sides are up
  within two periods of a clean channel; and each side sent exactly one hello per
  start and per period. The echo case, alone and in the model, failed before the
  rule (the echo was taken for a new peer).
- **Builds for the ESP32-S3** with Espressif's toolchain (`cargo +esp check -p link
  --target xtensa-esp32s3-none-elf -Zbuild-std=core`, with the development host's
  `esp` toolchain, Rust 1.97 since 2026-12-04), and for `thumbv6m-none-eabi`.
  It uses edition 2021 and inherits nothing from the workspace. It runs on the
  T4-S3, in the firmware's link task (milestone 3).

Logs are meant to travel as link frames, once the link has messages. Until then the
`t4-s3` binary logs to UART0 (the T4-S3 brings it out; on the T-Watch S3 only TX is
reachable, on a test pad), and the USB port carries link frames alone, except a
panic, which esp-backtrace prints there before the reset, and the ROM's boot text.

**On the SBC, a companion process of its own owns the link** (Daniel, 2026-12-04).
The system process, the daemon's child that PID 1 only supervises, spawns it and
gives it the MCU's serial device; it parses frames with dropped privileges, will do
the flashing over the same device (milestone 4), and hands the system process only
typed messages: of the link now, of power and shutdown later (milestone 5). Its
decoder is the shared crate: no `unsafe`, no allocation, bounded frames. Input events
are to be passed on like those of any other input device.

**As built on the SBC** (2026-12-04, milestone 3, in QEMU; with the T4-S3 since,
under PID 1 in a VM handed the board, "Under PID 1" in "Updates", and on the A7Z on
2026-12-07, [research/a7z-stock.md](research/a7z-stock.md)):

- **The board names the device:** `companion = "<tty>"` or `"<vendor>:<product>"` in
  its profile (`hvc0` on the QEMU boards; the T4-S3's would be `303a:1001`, served
  by `cdc_acm`). qdboot then packs the companion at `/companion` and the device's
  name at `/etc/qdos/companion`; a profile with one and no `--companion`, or the
  reverse, is an error. A USB device matches by the `idVendor` and `idProduct` of
  the tty's interface's parent in sysfs: a host test on a fake tree, and on the
  development host `/sys/class/tty/ttyACM0/device/../idVendor` and `idProduct` read
  `303a` and `1001` (sysfs only; the device was not opened). The QEMU kernels have no USB serial driver, so in QEMU the MCU is a
  virtio console port, the tty `hvc0`.
- **The daemon** (`system/src/hw/companion.rs`) watches the `tty` class at the scan
  and in uevents. The first matching tty is opened `O_RDWR|O_NOCTTY|O_NONBLOCK`, made
  raw (the `tty` crate, which `esprom` uses too: `TCSANOW`, then `TCIOFLUSH`, so it
  does not stay cooked while output drains, and input that came before is dropped,
  with the echo still queued in a driver that can flush: `cdc_acm` has a
  `flush_buffer`, the virtio console's `hvc` has none), and handed to `/companion` as fd 3, with one end of a `SOCK_SEQPACKET` pair as fd
  4, `/dev/null` as 0 to 2, no environment, and nothing else. It runs as uid and gid
  1001 (not root, not the user process's 1000), with no groups and no capabilities,
  `no_new_privs`, in the cgroup `/companion`: `pids.max` 1 (it can start nothing),
  `memory.max` 16 MiB, `memory.oom.group`, killed through `cgroup.kill`. The daemon
  logs the kernel's account of it: `Started the companion on hvc0 (pid N, uid 1001
  1001 1001 1001, capabilities 0000000000000000)`.
- **The companion** (`companion/`, a host-tested library and a thin eyra binary)
  takes a session id from `getrandom`, never 0, and sends a hello at the start and
  every second; a write the tty does not take in 100 ms is dropped. Its identity is
  32 zeros for now: what the SBC is to say of itself is not yet defined. It reports to
  the daemon, as one postcard message per datagram, only `Hello { version, identity }`
  (a new peer: started, restarted, or another version or identity), `Up` (the peer
  holds our hello, of our version), `Down` (heard, but no longer holding it) and
  `Silent` (no hello for 3 s, since the start or the last one). Three periods: USB
  loses nothing, so one missing hello is already trouble, three leave room for the
  clocks' drift, and the system still learns within seconds; a restart is no
  silence, its new session id says so at once. A peer that resumes after silence is
  up again even under the same session id. At most four reports a second: a peer
  that changes what it says with every frame gets the latest state reported, not a
  line per frame. Only a peer's hello is heard: one with its own session id, its
  own echoed by a tty not yet raw, neither ends silence nor puts it off (seen
  failing first: the echo put silence off). It also flashes the MCU when told,
  and reports `Flashing`, `Flashed` and `FlashFailed` ("Updates"). It ends, with
  exit code 1, when the tty hangs up.
- **The daemon reads** at most one report each 100 ms, of at most 36 bytes (larger
  datagrams are seen whole with `MSG_TRUNC`); one that does not decode, or has bytes
  after its message, kills the companion. It logs `Companion: hello version 1,
  identity 5a5a5a5a` (the first four bytes), `Companion up`, `Companion down`,
  `Companion silent`. A companion that ends, is killed or cannot be started is
  logged, and started again on the tty while one matches, after 1 s, doubled after
  each run shorter than a minute, up to 32 s. A virtio console's `hvc0` stays listed
  after its port leaves, so a start then fails until it is back. On aarch64 the
  tty's add uevent can come before its port opens: the first start fails with
  `ENODEV` and the next holds. Nothing it does
  stops the system; the stop kills it, beside the user process's stop, within 100 ms.
- **Tests.** Host: the library with a fake clock (the hello's cadence, a peer heard
  then up, up at once, silence once and its end under the same and a new session id,
  silence from the start, another version, down, noise and cut frames between
  heartbeats, a flood of peers, the report's size), the USB match, the daemon's
  decoder and its backoff. VM, x86 and aarch64 (`just smoke`), the test playing the MCU with a
  `link` endpoint on the console's socket: the link up and the hello logged; boot
  text, bytes at random and cut frames for 3 s with the link still up and nothing
  logged; the MCU silent, then back under a new session id; the stand-in user
  process sees the companion's pid in its cgroup and its `kill` is refused (`EPERM`);
  the console's port removed and added back through QEMU's monitor: the companion
  ends, its starts fail while the port is gone, and it is up again after; a console
  plugged in only once the system is up, which the daemon learns of from the uevent
  alone and starts the companion on. In every
  one, what the MCU reads is whole frames of the SBC's, but for the echo of its own
  bytes in the window of an open, which it lets pass only before the first hello
  of an SBC session (each open starts a companion under a new session id), and
  only with no zero in it (the tty shows a zero as `^@`) or as its own hellos
  whole. That echo was seen once under load, after the port came back, and in each
  run with a 1.5 s sleep put between the open and the switch to raw (four on x86,
  one on aarch64), which the check, once changed, lets pass. Host: `Tty::open` on a pseudo-terminal, cooked and echoing
  when made, leaves it raw with no echo and drops what came before (seen failing
  with the flush or the raw mode left out). Each was seen failing first: with the
  tty left cooked, the MCU read its own bytes echoed (`^C`, `^@` and its identity)
  between the SBC's frames, and still does with the echo allowed at an open; with uid
  1000 the stand-in killed the companion; with no restart, the port's return was
  never seen; with a companion that died on boot text, the link was down after the
  noise; with a hello that did not end silence, no second `Companion up`; with the
  uevent's tty ignored, no companion for the late console.
- **Not shown** in these tests, which ran before the board did: a USB tty and the
  T4-S3 itself, shown since under PID 1 in a VM and on the A7Z; a protocol fault in a VM (nothing in the VM can make the
  companion send a bad message; the decoder's faults are host tests, and the kill
  that follows one is not run); `pids.max` stopping a fork, and the companion's fd
  table, which are not looked at from inside; the companion's own memory use.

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
and recovered every broken firmware of milestone 2. It builds under eyra, in the
companion binary, and runs there over eyra's libc in the system crate's tests
(against the fake ROM) and in the VM (up to the lines, which a virtio console does
not have). "Enter download mode" sits behind one seam with three
implementations: DTR/RTS (built), GPIO, and `sim`.

What the T4-S3's ROM asks of a client, each seen on the chip:

- It takes the flash for 2 MiB until told its size, at every connection.
- A block it refuses for its checksum is still counted, so the next one lands 1 KiB
  early with no error. A refused block ends the write, which starts over.
- A refused erase keeps its offset, so a block sent after it programs flash that was
  not erased. Nothing follows a refused erase.
- Only the MD5 over the whole region says the write is good.
- 1 MiB takes about 17 s: 5 s to erase, 10 s to write, 2 s to check.

**As built** (2026-12-04, milestone 4, in QEMU and host tests; the companion's
flash also on the T4-S3, see "On the bench" below):

- **The image carries the firmware.** A board profile names it as
  `companion_firmware = { bin = "t4-s3", flash_mib = 16 }`, beside its `companion`;
  `just install` builds that binary's merged image (`just firmware <bin>`), and
  qdboot packs it at `/lib/firmware/qdos/companion.bin` with the flash's size in
  bytes, in decimal, at `/etc/qdos/companion-flash`. qdboot refuses an image the
  daemon would not flash: over 4 MiB, past the flash's end, or with no identity. An
  image without one never flashes (`No companion firmware in this image: the MCU is
  never flashed`). Only the development profile `qemu-x86-mcu` names one; the VM test appends one to
  the initrd.
- **The system process decides, the companion flashes.** At the companion's start the daemon reads
  the carried image, checks it as qdboot does, computes its identity with `esprom`
  and keeps it open read-only. What to do is one pure function,
  `decide(record, now, event)` (`system/src/hw/companion/record.rs`), of the record
  of flashes, what is true now (the carried and the last good identity, the slot
  committed, manual) and one event: the MCU's hello with an identity, no hello within
  the bound (`Quiet`), or none since an image was flashed (`Late`), and the
  companion's `Flashing`, `Flashed` and `FlashFailed`. Its answer: nothing, flash
  the carried or the last good image, count a flash, keep the carried image as the
  last good one, or leave the MCU alone and say why. A failure is recorded as a count
  that reached the budget.
- **When.** Only once the SBC's own slot has committed: at the root's mount if the
  boot state already names the running slot as current, or when the health timer
  commits it. A boot with no slot (`qd.root` alone, as the smoke tests and `just run`
  boot) counts as committed. Before that, `it is flashed only once the slot
  commits`, and the commit decides on what the MCU last said.
- **What.** A hello with the carried identity: nothing, the first time keeping the
  carried image as the last good one. Another identity, or no hello within 10 s:
  the carried image, while it has tries left. Then the last good image, if there is
  one and it differs, while it has its own tries left: if it comes up its count is
  forgotten (`The MCU runs the last good firmware … again`). Then nothing more, with
  a warning, `… used its 2 flashes without coming up, and nothing else is flashed`,
  and the system runs on. `/qdos/companion/manual`, a file of any kind, turns
  flashing off (`left alone, as /qdos/companion/manual asks`).
- **The bound, 10 s:** from the companion's start, and from a flash's outcome, to the
  MCU's hello. The hello's period is 1 s, and the T4-S3 said hello 1.63 s after a
  reset ([research/t4-s3.md](research/t4-s3.md)); 10 s leaves a slower firmware or
  board five times that, and a dead MCU is still flashed within seconds.
- **The budget: two flashes per image,** counted on `/qdos` when the companion
  reports `Flashing`, which it does before its first write. One failure can be the
  cable or the supply; a second of the same image says the image is at fault, and
  each try darkens the screen for seconds and wears the flash. The counts of 8 images
  are kept, the oldest dropped first; an image's count is forgotten once it comes up.
  The daemon hands a firmware over only right after it has written the record, so a
  disk that takes no writes stops flashing at once, and one save that fails stops it
  for the boot. A record that does not decode counts as empty: two more tries each.
- **The record and the last good image** are in `/qdos/companion/`, mode 0700, each
  file 0600, written whole beside its name, synced, renamed over it, and the
  directory synced; read with `O_NOFOLLOW`, in a directory the daemon's user owns, and
  of bounded size. The last
  good image is the carried one, copied there the first time the MCU says its
  identity; its identity is computed from the file at each boot, never stored.
- **The hand-over.** The image goes to the companion as a read-only descriptor, by
  `SCM_RIGHTS` on the socket it already holds, with one postcard command,
  `Flash { flash_size }`, at most 6 bytes: never a path. The companion takes exactly
  one descriptor, close-on-exec, and ends on a datagram or control data cut short or
  a second descriptor, to be started again. It reads at most 4 MiB, which its 16 MiB cgroup holds
  with room (the T4-S3's image is 194 KiB).
- **The companion's flash,** `companion::flash`: it reports `Flashing`, reads the
  image, checks it against the flash's size, puts the chip into download mode,
  connects (sync, the security info, the RTC watchdog off), writes, checks the MD5,
  resets the chip into its firmware, and reports `Flashed`, or `FlashFailed` with
  one of eight causes (image, lines, no ROM, chip, reply, refused, mismatch, tty),
  then starts a new link session on the same tty. A chip whose security info the
  client refuses is not written and is reset back into its firmware; a write that
  fails leaves the chip in its ROM, silent, so the next decision flashes it again.
  The system process kills a companion that reports a flash out of turn: begun with nothing
  handed over, or ended with none begun.
- **Tests.** Host: every row of `decide` (35); the record's codec, its bounded and
  per-image counts; the record's and the last good image's modes and whole
  replacement. Scenarios, through the system process's decisions, the companion's `Link` and its
  `flash` against `esprom`'s fake ROM with a fake clock: the carried firmware running
  is left alone (no line toggled, nothing written); another firmware is flashed, the
  new identity comes and the link is up; a silent MCU is flashed after the bound; a
  chip the ROM refuses is never written, `FlashFailed` twice, and the count holds
  across a reboot; a firmware that never comes up is flashed until its budget ends;
  the last good firmware when the carried one fails; nothing without a carried
  firmware, before the commit, or with `manual`; an MCU silent until a trial slot
  commits, flashed at the commit; a companion killed mid-write
  flashes again at its next start, within the budget; reports out of turn refused.
  qdboot: the profile's field, the packing and its refusals. VM, x86 and aarch64
  (`just smoke`): an image carrying a firmware, on a console with no reset lines,
  logs `Flashing the carried firmware …, try 1 of 2` and `try 2 of 2`, each followed
  by `the flash failed: the reset lines cannot be set`, then the end of the tries
  once, and the link up, and nothing more for 11 s; the next boot from the same
  disk tries none. The other smoke tests carry no firmware and are unchanged.
  Each was seen failing first, against `decide` or the daemon changed on purpose:
  with no budget, the refused chip and the stubborn firmware were flashed on and the
  VM never logged the end of the tries; with the count not saved, the reboot
  flashed again (the VM's second boot began one flash); with no commit check, the
  MCU was flashed before the commit; with no manual check, under `manual`; with the
  running identity not compared, the carried firmware was flashed over itself; with
  no fallback, the last good image never; with no bound at the start, the silent and
  the half-written MCU never; with an image's count kept once it came up, the record
  still held it; with no reset after a refused connect, the chip stayed in its
  ROM; with any `Flashing` taken, the out-of-turn report was not refused; with the
  record's or its directory's mode opened to others, written in place or not
  renamed, the file test; with the format byte or trailing bytes let through, or no
  bound on the images kept, or a count not made the newest, the record's tests; with
  the image read from the descriptor's offset or one byte over the limit taken, and
  the report limit too small, the companion's. With no carried firmware, only the
  table failed: a scenario without one cannot flash, there being no file to hand
  over. The test images' identities are a check of the fixture.
- **Run once outside the tests:** qdboot packed an x86 image from a profile naming a
  firmware (`lib/firmware/qdos/companion.bin` 0644 with its directories, and
  `etc/qdos/companion-flash`), and booted with a console that says nothing it logged
  the firmware carried, `Companion silent`, then 10 s later `The MCU says nothing:
  flashing the carried firmware`, twice, each failing at the lines, and the end of
  the tries.
- **Not shown:** a power cut mid-write; the companion killed mid-write in the VM or
  under the daemon (only on the bench); a flash driven by the A7Z, where on 2026-12-07
  the MCU already ran the carried firmware and nothing was written.
  The commit's gate on a slot boot (the boot state's current slot, or the health
  timer's commit) runs in no test with a companion: the smoke tests boot without a
  slot, and the boot chain's VMs have no console for an MCU; the host tests give
  the commit to the system process's decisions directly. The count is ordered by
  time, not acknowledged: the companion writes once it has sent `Flashing`, without
  waiting, so a system process that dies before its save lets one flash go uncounted.
- **Decided (2026-12-05):** a failed MCU update does not roll the SBC back to its
  previous slot. The SBC's health is its own (ready, root read-write for 30 s), and
  it runs on without the MCU.

Review of 2026-12-04, by Opus 5.5 in the main session, of `companion/src/flash.rs`,
the companion binary's command path, `system/src/hw/companion/{record,firmware}.rs`,
`companion.rs`, the shared `storage::{open_private, read_private, replace}` and
qdboot's packing:

- **The hand-over:** the companion takes one datagram of at most 6 bytes, refuses it
  truncated (`MSG_TRUNC`, `MSG_CTRUNC`), with no descriptor or more than one, or with
  bytes after the command, and takes the descriptor close-on-exec. The daemon opens
  the carried image read-only from the image's own files and the last good one with
  `O_NOFOLLOW` in its own 0700 directory; it never sends a path. The companion reads
  at most 4 MiB, from offset 0, whatever the descriptor's offset.
- **What the MCU can make the daemon do:** say any identity, or nothing. A false
  identity can only stop or start flashes within the budget of two per image; a
  hello with the carried identity makes the daemon copy the carried image, which
  the image itself holds, to `/qdos`. A firmware that claims the carried identity
  is never overwritten: the identity is the firmware's own word, as "Security"
  says.
- **The record and `manual`:** only root can make `/qdos/companion`, `/qdos` being
  root's. If anything else owned the directory, reads and saves fail and flashing
  stops for the boot; `manual` is looked up by path in that directory, so it can
  only turn flashing off.
- **Out of turn:** a `Flashing`, `Flashed` or `FlashFailed` the daemon did not ask
  for ends the companion; link reports during a flash are taken and ignored.
- **Found and fixed:** an MCU silent past the 10 s bound before a trial slot
  committed (30 s) was left until the next boot, since only a hello was kept for the
  commit to decide on. The silence is now kept too; the host test
  `a_silent_mcu_is_flashed_at_the_commit` failed before the fix.
- **Left as it is:** one flash may go uncounted if the system process dies between `Flashing` and
  its save, as "Not shown" says. The decisions read and write `/qdos` inside
  `block_in_place`, in the multi-threaded runtime.

**On the bench** (milestone 4 on the board, run on 2026-12-04, below). Two
images that differ only by `BUILD_TIME`: `just firmware t4-s3`, copy
`firmware/target/xtensa-esp32s3-none-elf/release/t4-s3.merged.bin` to `A.bin`, build
again a few seconds later, copy to `B.bin`; `cargo run -p esprom -- identity B.bin`
gives B's identity. `companion_bench.py` plays the system process for the companion binary and
hands it a firmware as the daemon does: `companion_bench.py <qdos-companion> <tty>
<seconds> <image> <flash-bytes> <identity> [<tries> [<kill-after>]]`. Run once on a
pseudo-terminal with the eyra binary and two tries: `Silent` at 3 s, `Flashing`,
`FlashFailed(Lines)`, the same at 6 s, then `Silent` alone at 9 s; with
`<kill-after>` 0.5, the companion killed 0.6 s after `Flashing`. The branch that
flashes on a hello with another identity ran on the board, in steps 1 and 3a.

1. `cargo run -p esprom -- /dev/ttyACM0 flash 16M 0x0=A.bin`, then the bench with
   `B.bin 16777216 <B's identity>` for 40 s: A's `Hello`, `Flashing`, `Flashed`,
   then B's `Hello` and `Up`.
2. The same again: B's `Hello` and `Up`, and no `Flashing`.
3. Flash A from the laptop, then the bench with `<kill-after>` 1.5: it kills the
   companion 1.5 s after `Flashing`, in the erase or the write (B, 194 KiB, takes
   about 3.5 s at 17 s per MiB). The next bench run, as in 1, sees `Silent` (the
   chip in its ROM), flashes B, and gets B's `Hello` and `Up`.

Run on the T4-S3 on 2026-12-04, the eyra companion built for the laptop
(`x86_64-unknown-linux-gnu`, `quick`), A and B 198,480 bytes each, all three as
expected:

| Step | Seen, seconds from the bench's start |
|---|---|
| 1. A on the chip, B handed | A's `Hello` 0.00 (another identity), `Flashing` 0.00, `Flashed` 4.16, B's `Hello` and `Up` 5.58 |
| 2. B on the chip, B handed | B's `Hello` and `Up` 0.85, nothing else in 15 s |
| 3a. A on the chip, killed | A's `Hello` 0.00, `Flashing` 0.00, the companion killed at 1.60 |
| 3b. the next run | `Silent` 3.00 (the chip still in its ROM), `Flashing` 3.00, `Flashed` 7.13, B's `Hello` and `Up` 8.56 |

So `esprom` runs under eyra and drives the T4-S3's reset lines through `Tty`; a
flash takes 4.1 s, and the new firmware's hello comes 1.4 s after `Flashed`, within
the 10 s bound. The kill at 1.6 s falls inside those 4.1 s; whether it cut the erase
or the write, or what the flash held after it, was not read.

**Under PID 1** (2026-12-05). `just run_mcu` boots the x86 VM of the development
profile `boards/qemu-x86-mcu.toml`, Alpine's `linux-lts` (it has `cdc_acm`, which
`linux-virt` lacks) with the profile naming `303a:1001` and the `t4-s3` firmware,
and hands it the T4-S3 from the host's USB (QEMU's `usb-host`; the host needs a
udev rule giving its group write access to the device's USB node). Each run on a
fresh copy of the disk unless said, the daemon as PID 1, the companion as uid 1001
with no capabilities in its cgroup. B is the carried `t4-s3` build, A an older one,
D the `display` test binary, which speaks no link:

| Run | Seen in the serial log |
|---|---|
| 1. B on the chip, B carried | `ttyACM0` found by vendor:product 0.53 s after the carried firmware is read; hello 0.45 s after the companion's start; B kept as the last good one; nothing written |
| 2. A on the chip, B carried | A's hello, `flashing the carried firmware`, `try 1 of 2`, `flashed` 4.0 s later, B's hello 1.4 s after that, B kept |
| 3. run 2's disk again | B's hello and up, nothing else |
| 4. run 2's disk, D carried | D flashed, `Companion silent`, 10 s after `flashed` D again (`try 2 of 2`), 10 s after that the last good B (`try 1 of 2`), B's hello: `runs the last good firmware … again` |
| 5. run 4's disk, D carried | B's hello, and once: `the carried firmware … used its 2 flashes without coming up, and nothing else is flashed` |

So the daemon finds the MCU by its USB ids, starts the companion on it, and keeps
the record and the budget across boots, with the fallback to the last good image,
on the board. The USB device stays attached through each line reset and flash.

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
compiler, installed with `espup`. So the boards are a workspace of their own,
`firmware/`, with its own toolchain file; `app` and `sim`, which build for the host,
are in the main workspace, as `link` is.

```
support/link/            frames, hello and session (built); the messages later. no_std;
                         built by both workspaces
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

**As built** (2026-12-04, milestone 3, the MCU's side; run on the board the same day,
[research/t4-s3.md](research/t4-s3.md), "The link on the board". Changed on
2026-12-07 after a review, and not yet run on the board since: the link yields
after each read and counts the SBC's silence, and the watchdog is armed first):

- **`app`** holds the link task, `Link`: a `link` session over any byte stream
  (embedded-io-async's `Read` and `Write`), given a `Clock` (now, sleep until) and a
  session id. It sends a hello at the start and every second on the clock's deadlines,
  takes the peer's frames as they come, the two independently, and says whether the
  link is up: the peer holds our hello and has said hello in the last 3 s, three
  periods, as the SBC's side counts silence. A hello with our own session id, our
  own echoed, does not count. A write not done in 100 ms is given up on, and the next
  hello goes out on time; its leading zero cuts off whatever the one given up on
  left on the wire. That one is not necessarily lost: on the T4-S3, esp-hal's write
  puts the packet's bytes in the port's buffer before it waits for the host, so a
  hello given up on may still reach the host late, with a stale "heard". What a
  write into a buffer the host has not drained does was not seen. A
  hello whose time has passed is skipped, never sent late. `run` returns only when
  the stream ends. No message types yet. `no_std`, no `unsafe`.
- **`boards/t4-s3`, binary `t4-s3`**, in this order at start: arms the RTC watchdog
  (system reset after 4 s, fed each second: 3 s for the flasher) as soon as esp-hal's
  init has turned off the one the bootloader left running; logs to UART0 (GPIO43,
  the P2 connector, 115200 baud) through esp-hal's own driver; reads its identity;
  draws its session id; feeds the watchdog; brings up the panel, whose reset and
  init wait about a second; then runs the link on the USB port beside a loop that
  feeds the watchdog and blinks the display binary's square, white while the link
  is down and green while it is up. Neither wait of the start, from arming to the
  first feed or from there to the loop's, was timed on the chip; the T4-S3 said
  hello 1.63 s after a reset, bootloader included, which bounds both and leaves the
  flasher over 2 s. The
  USB port carries link frames alone, except a panic's text, which esp-backtrace
  prints there before the reset. Once the start is over the watchdog is fed only by
  that loop, which shares a task with the link: the
  link yields after each chunk it reads, since the port's read returns at once while
  it holds bytes and a fast writer would otherwise keep the loop from running. If the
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
- **Two workspaces:** `firmware/Cargo.toml` lists the boards and excludes `app` and
  `sim`, which the main workspace lists, so `just test` and `just sim` build them
  with the main toolchain, and the boards' build pulls in `app` as a path
  dependency. `firmware/.cargo/config.toml` builds for Xtensa with its own `core`
  (`build-std`), and cargo reads its configuration from the working directory: run
  cargo for `app` and `sim` from the repository's root, not from inside
  `firmware/`.
- **Tests** (`just test`): `app` against a fake stream and clock stepped by the
  millisecond (the hello's cadence, up after a peer's hello that heard us, down 3 s
  after the peer's last hello whatever our echo says and up again when its hellos
  resume, a write
  that never ends stalls neither the reads nor the next hellos, a stream always
  ready with more bytes stalls no hello, the end of the stream, a session id of 0
  drawn again); `sim` against a `link` endpoint on its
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
  an input device. Link frames are parsed by the companion process, not by the
  system process. It runs as a user of its own, neither root nor the user process's,
  with no capabilities, in a cgroup of its own that lets it start nothing, and holds
  the MCU's tty and a socket to the system process and nothing else. The user process can neither
  signal nor trace it, and cannot see it in `/proc`; it can read its pid from the
  cgroup tree. The companion can still read what any user may read in the image, and
  write to its tty and socket.
- The system process reads from the companion only fixed messages of at most 36
  bytes, at most ten a second, and kills it on any other: a companion taken over
  through the link can make it log those lines and restart it, no more. A peer alone cannot make the
  companion send more than four a second.
- The flasher is the same companion process. It gets each firmware from the system
  process as a read-only descriptor, never a path, and opens nothing itself; the
  system process counts every
  flash it begins and hands over two per image at most.
- Once the slot has committed, any MCU on the board's device that does not say the
  carried identity is overwritten with it: on a board that names `303a:1001`, any
  silent ESP32-S3 plugged in at that USB vendor:product, a development board
  included. `/qdos/companion/manual` turns that off.
- The last good image, and the record of flashes, are only as sound as `/qdos`.
  Whoever can write there (root, or the disk taken out) chooses what the MCU is
  flashed with when the carried firmware fails, or spends its tries. The daemon
  checks that the file is an image with an identity and the ROM's MD5 of the write,
  no signature.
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
   the firmware builds and runs, logs (over the USB port then, on UART0 since
   milestone 3), and the square blinks on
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
   Done 2026-12-04: the firmware runs the link on the T4-S3's USB port, the system
   process starts the companion process on the board's device, and the VM tests play the MCU on a
   virtio console. On the bench the companion binary, run from the laptop, holds the
   link with the board, reports its silence while the chip sits in its ROM, and holds
   it again once the watchdog brings the firmware back
   ([research/t4-s3.md](research/t4-s3.md)). On 2026-12-07 the companion ran under
   PID 1 on the A7Z with the T4-S3 on its USB-C port, and came up
   ([research/a7z-stock.md](research/a7z-stock.md)).
4. **SBC-driven update** with rollback to the last good image, the faults injected in
   `sim` first and then on the board. Done in QEMU and host tests, 2026-12-04 (see
   "As built" in "Updates"): the image carries the firmware, the system process
   decides and counts, the companion flashes through `esprom`, with the faults injected into
   `esprom`'s fake ROM rather than `sim`. On the T4-S3 the same day, the companion
   run from the laptop flashed B over A, left B alone, and recovered from a kill
   mid-flash ("On the bench"); on 2026-12-05 the daemon itself, as PID 1 in a VM
   handed the board over USB, flashed it, kept its record across boots, and fell
   back to the last good image ("Under PID 1"). Not run: a power cut mid-write.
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
