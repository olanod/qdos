set shell := ["nu", "-c"]

alias b := build
alias i := install_x86
alias r := run_qemu_x86
alias rc := run_container
alias ui := run_ui
alias rd := run_dev

x86 := "x86_64-unknown-linux-gnu"
aarch64 := "aarch64-unknown-linux-gnu"
aarch64_musl := "aarch64-unknown-linux-musl"
sysroot_dir := "/tmp/alpine-sysroot"

# ── Build ────────────────────────────────────────────────────────

# Build the system daemon (eyra, static-linked)
build target=x86 features="distro-linux":
    $env.CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS = "-C target-feature=+crt-static"; cargo build -p qdos-system \
        --features {{ features }} \
        --release --target {{ target }}

# Build system daemon for container deployment (no distro, no hw drivers)
build_container:
    just build {{ x86 }} "south-linux"

# Build the qdos-build podman image (Alpine + Rust nightly)
build_image:
    podman build -t qdos-build .

# Build ui-system + planet-aipe natively in Alpine container (x86)
@build_ui_x86:
    podman run --rm \
        -v {{ source_directory() }}:/build:Z \
        -v ~/.cargo/registry:/root/.cargo/registry:Z \
        -v ~/.cargo/git:/root/.cargo/git:Z \
        -v /home/daniel/src/gh/grey:/home/daniel/src/gh/grey:ro \
        qdos-build sh -c \
        'CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS="-C target-feature=-crt-static" cargo build -p ui-system -p planet-aipe --no-default-features --features ui-system/linuxkms --release'

# Cross-compile ui-system + planet-aipe for aarch64
@build_ui_aarch64:
    let sysroot = $"{{ sysroot_dir }}-aarch64"; \
    if not ($sysroot | path exists) { sh scripts/alpine-sysroot.sh aarch64 $sysroot }; \
    $env.PKG_CONFIG_SYSROOT_DIR = $sysroot; \
    $env.PKG_CONFIG_PATH = $"($sysroot)/usr/lib/pkgconfig"; \
    $env.PKG_CONFIG_ALLOW_CROSS = "1"; \
    load-env { \
        CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUSTFLAGS: $"-C link-arg=--target=aarch64-unknown-linux-musl -C link-arg=--sysroot=($sysroot) -C link-arg=-L($sysroot)/usr/lib -C link-arg=-fuse-ld=lld -C target-feature=-crt-static -C link-self-contained=yes", \
        CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER: "clang", \
        CC_aarch64_unknown_linux_musl: "clang", \
        CFLAGS_aarch64_unknown_linux_musl: $"--target=aarch64-unknown-linux-musl --sysroot=($sysroot)", \
    }; \
    cargo build -p ui-system -p planet-aipe --no-default-features --features ui-system/linuxkms --target {{ aarch64_musl }} --release

# Create Alpine sysroot for cross-compilation
sysroot arch="x86_64":
    sh scripts/alpine-sysroot.sh {{ arch }} {{ sysroot_dir }}-{{ arch }}

# ── Install (build + package initrd) ────────────────────────────

# Install for QEMU x86_64 testing (full — downloads packages, builds everything)
install_x86:
    just build {{ x86 }} "distro-linux,hw-qemu-x86"
    just build_ui_x86
    cargo run -p qdboot --release -- --target QemuX86 \
        --bin target/release/qdos-ui-system \
        --bin target/release/planet-aipe \
        --dir ui/planet-aipe/assets:bin/assets \
        target/{{ x86 }}/release/qdos-system

# Patch existing binaries into initrd (skip rebuild)
reinstall_x86:
    cargo run -p qdboot --release -- --patch out/initrd.cpio \
        --bin target/release/qdos-ui-system \
        --bin target/release/planet-aipe \
        --dir ui/planet-aipe/assets:bin/assets

# Install for QEMU aarch64 testing
install_aarch64:
    just build {{ aarch64 }} "distro-linux,hw-qemu-aarch64"
    just build_ui_aarch64
    cargo run -p qdboot --release -- --target Qemu \
        --bin target/{{ aarch64_musl }}/release/qdos-ui-system \
        --bin target/{{ aarch64_musl }}/release/planet-aipe \
        --dir ui/planet-aipe/assets:bin/assets \
        target/{{ aarch64 }}/release/qdos-system

# Install for RPi Zero 2 W (aarch64, real hardware)
install_rpi_zero2w:
    just build {{ aarch64 }} "distro-linux,hw-rpi-zero2w"
    just build_ui_aarch64
    cargo run -p qdboot --release -- --target RpiZero2W \
        --bin target/{{ aarch64_musl }}/release/qdos-ui-system \
        target/{{ aarch64 }}/release/qdos-system

# Install for Librem 5 (aarch64, real hardware)
install_librem5:
    just build {{ aarch64 }} "distro-linux,hw-librem5"
    just build_ui_aarch64
    cargo run -p qdboot --release -- --target Librem5 \
        --bin target/{{ aarch64_musl }}/release/qdos-ui-system \
        target/{{ aarch64 }}/release/qdos-system

# ── Run ──────────────────────────────────────────────────────────

run_qemu:
    qemu-system-aarch64 -M virt \
        -cpu cortex-a57 \
        -m 4096 \
        -kernel out/vmlinuz-virt \
        -initrd out/initrd.cpio \
        -device virtio-gpu-pci \
        -vga none \
        -device virtio-keyboard-pci \
        -device virtio-mouse-pci \
        -drive file=out/qdos-qemu.img,if=virtio,format=raw \
        -netdev user,id=net0 \
        -device virtio-net-pci,netdev=net0 \
        -display gtk \
        -append "quiet console=ttyAMA0 vt.global_cursor_default=0"

run_qemu_x86:
    qemu-system-x86_64 -M q35 \
        -cpu host -enable-kvm \
        -m 4096 \
        -kernel out/vmlinuz-virt \
        -initrd out/initrd.cpio \
        -device virtio-gpu-pci,xres=1280,yres=720 \
        -vga none \
        -device virtio-keyboard-pci \
        -device virtio-mouse-pci \
        -drive file=out/qdos-qemux86.img,if=virtio,format=raw \
        -netdev user,id=net0 \
        -device virtio-net-pci,netdev=net0 \
        -display gtk \
        -serial mon:stdio \
        -append "console=ttyS0 vt.global_cursor_default=0"

# Build and run the system daemon in a container, socket at /tmp/qdos/
run_container:
    just build_container
    cargo run -p qdboot --release -- --target Container --out out-container \
        target/{{ x86 }}/release/qdos-system
    rm -rf /tmp/qdos; mkdir /tmp/qdos
    podman run \
        --rm -it \
        -v /tmp/qdos:/run/qdos:Z \
        --rootfs {{ source_directory() / "out-container" }} \
        /init

# Run the UI against a container daemon (start run_container first)
run_ui:
    QDOS_SOCKET=/tmp/qdos/system.sock cargo run -p planet-aipe

# Dev: run the full stack (system-ui Slint shell + embedded smithay
# compositor + planet-aipe as its Wayland client) on the host desktop.
# Requires `just rc` already running in another terminal so the daemon
# socket exists at /tmp/qdos/system.sock.
#
# Note: input from the Slint window doesn't yet route into the embedded
# compositor's seat — planet-aipe will render but won't see kbd/mouse
# from inside the Slint window. Production hardware path is unaffected.
run_dev:
    cargo build -p planet-aipe --release
    let uid = (^id -u | str trim); \
    let comp_dir = $"/tmp/qdos-dev-($uid)"; \
    rm -rf $comp_dir; mkdir $comp_dir; \
    let bin = $"(pwd)/target/release/planet-aipe"; \
    load-env { \
        QDOS_SOCKET: "/tmp/qdos/system.sock", \
        QDOS_COMPOSITOR_SOCKET_DIR: $comp_dir, \
        QDOS_PLANET_AIPE_BIN: $bin, \
    }; \
    cargo run -p ui-system --release --no-default-features --features winit-compositor

# ── P2P testing ──────────────────────────────────────────────────

_p2p_rootfs:
    just build_container
    cargo run -p qdboot --release -- --target Container --out out-container \
        target/{{ x86 }}/release/qdos-system
    rm -rf out-peer1 out-peer2
    cp -r out-container out-peer1
    cp -r out-container out-peer2
    mkdir out-peer1/qdos out-peer2/qdos

@p2p_test: _p2p_rootfs
    try { podman network create qdos-p2p }; \
    print "Starting two qdos peers on shared network..."; \
    podman run -d --rm --name qdos-peer1 --network qdos-p2p -e QDOS_SHARED_SPACE=8a2a1072b59ffff --rootfs {{ source_directory() / "out-peer1" }} /init | ignore; \
    podman run -d --rm --name qdos-peer2 --network qdos-p2p -e QDOS_SHARED_SPACE=8a2a1072b59ffff --rootfs {{ source_directory() / "out-peer2" }} /init | ignore; \
    print "Waiting 10s for mDNS + gossipsub..."; \
    sleep 10sec; \
    print "--- peer1 logs ---"; \
    try { podman logs qdos-peer1 | lines | where { |l| $l =~ "P2P|mDNS|peer|gossipsub|announce" } | each { |l| print $l } }; \
    print "--- peer2 logs ---"; \
    try { podman logs qdos-peer2 | lines | where { |l| $l =~ "P2P|mDNS|peer|gossipsub|announce" } | each { |l| print $l } }; \
    let mdns1 = (try { podman logs qdos-peer1 | str contains "mDNS discovered peer" } catch { false }); \
    let mdns2 = (try { podman logs qdos-peer2 | str contains "mDNS discovered peer" } catch { false }); \
    let gs1 = (try { podman logs qdos-peer1 | str contains "gossipsub: received" } catch { false }); \
    let gs2 = (try { podman logs qdos-peer2 | str contains "gossipsub: received" } catch { false }); \
    podman stop -t 2 qdos-peer1 qdos-peer2 | ignore; \
    if $mdns1 and $mdns2 { print "PASS: mDNS discovery" } else { print "FAIL: mDNS discovery"; exit 1 }; \
    if $gs1 and $gs2 { print "PASS: gossipsub message exchange" } else { print "FAIL: gossipsub message exchange"; exit 1 }

p2p_stop:
    try { podman stop -t 2 qdos-peer1 qdos-peer2 }
    try { podman rm -f qdos-peer1 qdos-peer2 }

p2p_clean: p2p_stop
    try { podman network rm qdos-p2p }
    rm -rf out-peer1 out-peer2
