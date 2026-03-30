set shell := ["nu", "-c"]

alias b := build
alias i := install_x86
alias r := run_qemu_x86
alias rc := run_container

sysroot_dir := "/tmp/alpine-sysroot"

# Build the qdos-build container image
container:
    podman build -t qdos-build .

# Build the system daemon (eyra, static)
build target="x86_64-unknown-linux-gnu" features="distro-linux":
    $env.CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS = "-C target-feature=+crt-static"; cargo build -p qdos-system \
        --features {{ features }} \
        --release --target {{ target }}

# Build ui-system + planet-aipe natively in Alpine container (for x86 QEMU testing)
@build_ui_x86:
    podman run --rm \
        -v {{ source_directory() }}:/build:Z \
        -v ~/.cargo/registry:/root/.cargo/registry:Z \
        -v ~/.cargo/git:/root/.cargo/git:Z \
        -v /home/daniel/src/gh/grey:/home/daniel/src/gh/grey:ro \
        qdos-build sh -c \
        'CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS="-C target-feature=-crt-static" cargo build -p ui-system -p planet-aipe --no-default-features --features ui-system/linuxkms --release'

# Cross-compile ui-system + planet-aipe for aarch64 (no container needed)
@build_ui_aarch64:
    let sysroot = $"{{ sysroot_dir }}-aarch64"; \
    if not ($sysroot | path exists) { sh scripts/alpine-sysroot.sh aarch64 $sysroot }; \
    $env.PKG_CONFIG_SYSROOT_DIR = $sysroot; \
    $env.PKG_CONFIG_PATH = $"($sysroot)/usr/lib/pkgconfig"; \
    $env.PKG_CONFIG_ALLOW_CROSS = "1"; \
    load-env { \
        CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUSTFLAGS: $"-C link-arg=--target=aarch64-unknown-linux-musl -C link-arg=--sysroot=($sysroot) -C link-arg=-L($sysroot)/usr/lib -C link-arg=-fuse-ld=lld -C target-feature=-crt-static", \
        CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER: "clang", \
        CC_aarch64_unknown_linux_musl: "clang", \
        CFLAGS_aarch64_unknown_linux_musl: $"--target=aarch64-unknown-linux-musl --sysroot=($sysroot)", \
    }; \
    cargo build -p ui-system -p planet-aipe --no-default-features --features ui-system/linuxkms --target aarch64-unknown-linux-musl --release

# Install for QEMU x86_64 testing (full — downloads packages, builds everything)
install_x86:
    just build x86_64-unknown-linux-gnu "distro-linux,hw-qemu-x86"
    just build_ui_x86
    cargo run -p qdboot --release -- --target QemuX86 \
        --bin target/release/qdos-ui-system \
        --bin target/release/planet-aipe \
        --dir ui-planet-aipe/assets:bin/assets \
        target/x86_64-unknown-linux-gnu/release/qdos-system

# Patch existing binaries into initrd (no rebuild — run build_ui_x86 first if sources changed)
reinstall_x86:
    cargo run -p qdboot --release -- --patch out/initrd.cpio \
        --bin target/release/qdos-ui-system \
        --bin target/release/planet-aipe \
        --dir ui-planet-aipe/assets:bin/assets

# Install for QEMU aarch64 testing
install_aarch64:
    just build aarch64-unknown-linux-gnu "distro-linux,hw-qemu-aarch64"
    just build_ui_aarch64
    cargo run -p qdboot --release -- --target Qemu \
        --bin target/aarch64-unknown-linux-musl/release/qdos-ui-system \
        --bin target/aarch64-unknown-linux-musl/release/planet-aipe \
        --dir ui-planet-aipe/assets:bin/assets \
        target/aarch64-unknown-linux-gnu/release/qdos-system

# Install for RPi Zero 2 W (aarch64, real hardware)
install_rpi_zero2w:
    just build aarch64-unknown-linux-gnu "distro-linux,hw-rpi-zero2w"
    just build_ui_aarch64
    cargo run -p qdboot --release -- --target RpiZero2W \
        --bin target/aarch64-unknown-linux-musl/release/qdos-ui-system \
        target/aarch64-unknown-linux-gnu/release/qdos-system

# Install for Librem 5 (aarch64, real hardware)
install_librem5:
    just build aarch64-unknown-linux-gnu "distro-linux,hw-librem5"
    just build_ui_aarch64
    cargo run -p qdboot --release -- --target Librem5 \
        --bin target/aarch64-unknown-linux-musl/release/qdos-ui-system \
        target/aarch64-unknown-linux-gnu/release/qdos-system

# Create Alpine sysroot for cross-compilation
sysroot arch="x86_64":
    sh scripts/alpine-sysroot.sh {{ arch }} {{ sysroot_dir }}-{{ arch }}

run_qemu:
    qemu-system-aarch64 -M virt \
        -cpu cortex-a57 \
        -m 2048 \
        -kernel out/vmlinuz-virt \
        -initrd out/initrd.cpio \
        -device virtio-gpu-pci \
        -vga none \
        -drive file=out/qdos.qcow2,if=virtio,format=qcow2 \
        -netdev user,id=net0 \
        -device virtio-net-pci,netdev=net0 \
        -display gtk \
        -append "quiet console=ttyAMA0 vt.global_cursor_default=0"

run_qemu_x86:
    qemu-system-x86_64 -M q35 \
        -cpu host -enable-kvm \
        -m 2048 \
        -kernel out/vmlinuz-virt \
        -initrd out/initrd.cpio \
        -device virtio-gpu-pci \
        -vga none \
        -drive file=out/qdos.qcow2,if=virtio,format=qcow2 \
        -netdev user,id=net0 \
        -device virtio-net-pci,netdev=net0 \
        -display gtk \
        -append "quiet console=ttyS0 vt.global_cursor_default=0"

run_container:
    RUSTFLAGS="-C target-feature=+crt-static" cargo build \
        -p qdos-system --release --target x86_64-unknown-linux-gnu
    cargo run -p qdboot --release -- --target Container \
        target/x86_64-unknown-linux-gnu/release/qdos-system
    mkdir /tmp/qdos
    podman run \
        --rm -it \
        -v /tmp/qdos:/run/qdos:Z \
        --rootfs {{ source_directory() / "out" }} \
        /init

# Run the UI against a daemon running in a container (start run_container first)
run_ui:
    QDOS_SOCKET=/tmp/qdos/system.sock cargo run -p planet-aipe

# Build a container rootfs for p2p testing
_p2p_build:
    $env.CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS = "-C target-feature=+crt-static"; cargo build \
        -p qdos-system --release --target x86_64-unknown-linux-gnu
    cargo run -p qdboot --release -- --target Container \
        target/x86_64-unknown-linux-gnu/release/qdos-system

# Create the shared podman network for p2p tests (idempotent)
_p2p_network:
    try { podman network create qdos-p2p }

# Prepare per-peer rootfs copies from out/
_p2p_rootfs: _p2p_build
    rm -rf out-peer1 out-peer2
    cp -r out out-peer1
    cp -r out out-peer2
    mkdir out-peer1/qdos out-peer2/qdos

@p2p_test: _p2p_network _p2p_rootfs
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
