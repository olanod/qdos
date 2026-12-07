set shell := ["nu", "-c"]

alias b := build
alias t := test
alias i := install
alias r := run
alias rc := run_container

x86 := "x86_64-unknown-linux-gnu"

# ── Build ────────────────────────────────────────────────────────

# Build the system daemon, or `package` (eyra, static-linked). `profile`: release | quick.
build target=x86 features="distro-linux" profile="release" package="qdos-system":
    $env.CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS = "-C target-feature=+crt-static"; cargo build -p {{ package }} \
        --features "{{ features }}" \
        --profile {{ profile }} --target {{ target }}

# Two invocations: a workspace run would unify features and link eyra into
# crates built for the regular libc.
# Clippy on the crates that read a less-trusted device: their bans on indexing,
# unwrap and panic are clippy lints.
# The firmware's host crates last, on its toolchain (see `sim`).
# Run every test that needs no VM.
test:
    cargo test -p qdos-system --features distro-linux
    cargo test --workspace --exclude qdos-system --exclude qdos-user-test --exclude qdos-companion
    cargo clippy -p link -- -D warnings
    cargo clippy -p esprom -- -D warnings
    cargo clippy -p gpt -- -D warnings
    cargo clippy -p bundle -- -D warnings
    cargo clippy -p bootstate -- -D warnings
    cargo clippy -p companion -- -D warnings
    cargo +esp test {{ fw_manifest }} -p app -p sim
    cargo +esp clippy {{ fw_manifest }} -p app -p sim --all-targets -- -D warnings

# ── Companion firmware ───────────────────────────────────────────

fw := "firmware/target/xtensa-esp32s3-none-elf/release"

# The firmware's host crates (`app`, `sim`): `cargo +esp <command>` with this, on
# Espressif's toolchain, run from here so that firmware/.cargo/config.toml, which
# builds for Xtensa with its own core, does not apply. Cargo reads its configuration
# from the working directory, not the manifest's.
fw_manifest := "--manifest-path firmware/Cargo.toml"

# Espressif's compiler comes from espup's ~/export-esp.sh. The image is for offset 0
# of the flash: Espressif's bootloader, a partition table and the app. `-p` keeps the
# host crates' features (`std`) out of the Xtensa build.
# Build the T4-S3 firmware's binary `bin` and pack it into an image beside it.
firmware bin="t4-s3":
    cd firmware; bash -c ". ~/export-esp.sh && cargo build --release -p t4-s3 --bin {{ bin }}"
    espflash save-image -S --chip esp32s3 --merge --skip-padding --flash-size 16mb {{ fw }}/{{ bin }} {{ fw }}/{{ bin }}.merged.bin

# Run the companion's app on the host with its link on `socket`, a Unix socket it
# connects to, such as a QEMU serial port's (`-chardev socket,server=on,path=...`).
sim socket:
    cargo +esp run {{ fw_manifest }} -p sim -- {{ socket }}

# Build that image and write it into the T4-S3 on `tty`, through its ROM.
flash bin="t4-s3" tty="/dev/ttyACM0": (firmware bin)
    cargo run -p esprom -- {{ tty }} flash 16M 0x0={{ fw }}/{{ bin }}.merged.bin

# ── Install (build + pack initrd) ───────────────────────────────

# Boards: the profiles in boards/ (qemu-x86 | qemu-aarch64 | qemu-x86-mcu | rpi-zero2w | librem5 | a7z)
# The image takes bundles signed with the development key, keys/dev.key (not in git).
# Build the daemon for `board`, its user process if it names one, the companion
# process if it names an MCU and the MCU's firmware if it names one, and pack them
# into an image at out/.
install board="qemu-x86" profile="release":
    let cfg = (open boards/{{ board }}.toml); \
    just build $cfg.rust_target ($cfg.features | str join ",") {{ profile }}; \
    let user = if $cfg.user? == null { [] } else { \
        just build $cfg.rust_target "" {{ profile }} $cfg.user; \
        ["--user" $"target/($cfg.rust_target)/{{ profile }}/($cfg.user)"] \
    }; \
    let companion = if $cfg.companion? == null { [] } else { \
        just build $cfg.rust_target "" {{ profile }} qdos-companion; \
        ["--companion" $"target/($cfg.rust_target)/{{ profile }}/qdos-companion"] \
    }; \
    let firmware = if $cfg.companion_firmware? == null { [] } else { \
        let bin = $cfg.companion_firmware.bin; \
        just firmware $bin; \
        ["--companion-firmware" $"{{ fw }}/($bin).merged.bin"] \
    }; \
    cargo run -p qdboot --release -- --board boards/{{ board }}.toml ...$user ...$companion ...$firmware \
        --bundle-pub keys/dev.pub $"target/($cfg.rust_target)/{{ profile }}/qdos-system"

# Pin the packages of `board` to what the signed index offers now.
lock board:
    cargo run -p qdboot --release -- lock --board boards/{{ board }}.toml

# ── Run ──────────────────────────────────────────────────────────

# Serial on stdio (ctrl-a x quits), gdb stub on localhost:1234. Arguments go on
# the kernel command line, e.g. `just run QDOS_LOG=debug`.
# Build, pack and boot the x86 image headless with KVM.
run *cmdline: (install "qemu-x86" "quick")
    let direct = (open --raw out/direct.cmdline | str trim); \
    qemu-system-x86_64 -M q35 -cpu host -enable-kvm -m 1024 -smp 2 \
        -kernel out/vmlinuz-virt -initrd out/initrd.cpio \
        -device virtio-gpu-pci -vga none -device i6300esb \
        -drive file=out/qdos-qemux86.img,if=virtio,format=raw \
        -netdev user,id=net0 -device virtio-net-pci,netdev=net0 \
        -display none -serial mon:stdio -gdb tcp:127.0.0.1:1234 -no-reboot \
        -append ("console=ttyS0 panic=-1 " + $direct + " {{ cmdline }}")

# Same as `run` with the T4-S3 handed over from the host's USB (303a:1001), on a
# fresh copy of the disk unless `disk` names one: the daemon finds the MCU, runs the
# companion and flashes the firmware the image carries. The host needs write access
# to the device's USB node (a udev rule), and loses its /dev/ttyACM0 meanwhile.
run_mcu disk="" *cmdline: (install "qemu-x86-mcu" "quick")
    let disk = if "{{ disk }}" == "" { cp out/qdos-qemux86-mcu.img out/mcu-disk.img; "out/mcu-disk.img" } else { "{{ disk }}" }; \
    let direct = (open --raw out/direct.cmdline | str trim); \
    qemu-system-x86_64 -M q35 -cpu host -enable-kvm -m 1024 -smp 2 \
        -kernel out/vmlinuz-lts -initrd out/initrd.cpio \
        -device virtio-gpu-pci -vga none -device i6300esb \
        -drive $"file=($disk),if=virtio,format=raw" \
        -device qemu-xhci -device usb-host,vendorid=0x303a,productid=0x1001 \
        -display none -serial mon:stdio -no-reboot \
        -append ("console=ttyS0 panic=-1 " + $direct + " {{ cmdline }}")

# Same as `run` for the aarch64 image (software emulated, slow).
run_aarch64 *cmdline: (install "qemu-aarch64" "quick")
    let direct = (open --raw out/direct.cmdline | str trim); \
    qemu-system-aarch64 -M virt -cpu max -m 1024 -smp 2 \
        -kernel out/vmlinuz-virt -initrd out/initrd.cpio \
        -device virtio-gpu-pci -device virtio-keyboard-pci \
        -drive file=out/qdos-qemu.img,if=virtio,format=raw \
        -netdev user,id=net0 -device virtio-net-pci,netdev=net0 \
        -display none -serial mon:stdio -gdb tcp:127.0.0.1:1234 -no-reboot \
        -append ("console=ttyAMA0 panic=-1 " + $direct + " {{ cmdline }}")

# Hardware gets `release`: run `just smoke release` when boot behaviour changes.
# Boards: qemu-x86 | qemu-aarch64 (emulated, a few times slower).
# Boot the image of `board` seventeen times, seven with an MCU on a virtio console, end each in its own way and check the serial logs.
smoke profile="quick" board="qemu-x86": (_vm_tests profile board "--skip a_late_failure_reboots --skip a_dead_kernel_is_reset")

# Check that a failure after 30 s reboots and that the watchdog resets a dead kernel; too slow for `smoke`.
smoke_slow profile="quick" board="qemu-x86": (_vm_tests profile board "a_late_failure_reboots a_dead_kernel_is_reset")

_vm_tests profile board filter: (install board profile)
    let boot = (open boards/{{ board }}.toml).boot; \
    $env.QDOS_BOARD = "{{ board }}"; \
    $env.QDOS_IMAGE = $boot.image; \
    $env.QDOS_KERNEL = $boot.kernel; \
    $env.QDOS_CMDLINE = (open --raw out/direct.cmdline | str trim); \
    cargo test -p qdos-system-tests --test boot -- --ignored {{ filter }}

# aarch64 only: the one architecture Alpine packages a U-Boot for QEMU for.
# Boot the aarch64 image through U-Boot, as a board does: a normal boot, trials and a rollback.
bootchain profile="quick": (_bootchain profile "--skip an_armed_slot_is_committed --skip lost_state_is_written_again --skip a_bundle_on_a_drive_is_installed_once")

# The boot-chain cases that wait for a commit, 30 s into a boot, and an update that does; too slow for `bootchain`.
bootchain_slow profile="quick": (_bootchain profile "an_armed_slot_is_committed lost_state_is_written_again a_bundle_on_a_drive_is_installed_once")

_bootchain profile filter: (install "qemu-aarch64" profile)
    let boot = (open boards/qemu-aarch64.toml).boot; \
    $env.QDOS_IMAGE = $boot.image; \
    $env.QDOS_BIOS = ($boot.bootloader.file | path basename); \
    cargo test -p qdos-system-tests --test bootchain -- --ignored {{ filter }}

# Build the daemon without hw drivers and pack it into out-container/.
_pack_container:
    let cfg = (open boards/container.toml); \
    just build $cfg.rust_target ($cfg.features | str join ","); \
    cargo run -p qdboot --release -- --board boards/container.toml --out out-container \
        $"target/($cfg.rust_target)/release/qdos-system"

# Run the system daemon foregrounded in a podman container.
run_container: _pack_container
    podman run \
        --rm -it \
        --rootfs {{ source_directory() / "out-container" }} \
        /init

# ── Cleanup ──────────────────────────────────────────────────────

# Remove build outputs.
clean:
    rm -rf out out-container
