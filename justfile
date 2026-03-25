set shell := ["nu", "-c"]

alias b := build
alias i := install
alias r := run_qemu
alias rc := run_container

rust_target := "aarch64-unknown-linux-gnu"

build target=rust_target features="distro-linux":
    $env.CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS = "-C target-feature=+crt-static"; cargo build -p qdos-system \
        --features {{ features }} \
        --release --target {{ target }}

# Build musl binaries inside Alpine container (skia, mesa, libinput deps)
build_musl +packages="ui-system --no-default-features --features linuxkms":
    podman run --rm \
        -v {{ source_directory() }}:/build:Z \
        -v /home/daniel/src/gh/grey:/home/daniel/src/gh/grey:ro \
        qdos-build sh -c \
        'CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS="-C target-feature=-crt-static" cargo build -p {{ packages }} --release'

install target="" rust_target=rust_target:
    just build {{ rust_target }}
    cargo run -p qdboot --release -- {{ if target != "" { "--target " + target } else { "" } }} target/{{ rust_target }}/release/qdos-system

install_x86:
    just build x86_64-unknown-linux-gnu "distro-linux,hw-qemu-x86"
    just build_musl "ui-system --no-default-features --features linuxkms"
    cargo run -p qdboot --release -- --target QemuX86 \
        --bin target/release/qdos-ui-system \
        target/x86_64-unknown-linux-gnu/release/qdos-system

install_aarch64:
    just build aarch64-unknown-linux-gnu "distro-linux,hw-qemu-aarch64"
    just build_ui_aarch64
    cargo run -p qdboot --release -- --target Qemu \
        --bin target/aarch64-unknown-linux-musl/release/qdos-ui-system \
        target/aarch64-unknown-linux-gnu/release/qdos-system

# Cross-compile ui-system for aarch64 (no container needed with femtovg)
build_ui_aarch64:
    PKG_CONFIG_SYSROOT_DIR=/tmp/alpine-sysroot-aarch64 \
    PKG_CONFIG_PATH=/tmp/alpine-sysroot-aarch64/usr/lib/pkgconfig \
    PKG_CONFIG_ALLOW_CROSS=1 \
    CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUSTFLAGS="-C link-arg=--target=aarch64-unknown-linux-musl -C link-arg=--sysroot=/tmp/alpine-sysroot-aarch64 -C link-arg=-L/tmp/alpine-sysroot-aarch64/usr/lib -C link-arg=-fuse-ld=lld -C target-feature=-crt-static" \
    CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=clang \
    CC_aarch64_unknown_linux_musl=clang \
    CFLAGS_aarch64_unknown_linux_musl="--target=aarch64-unknown-linux-musl --sysroot=/tmp/alpine-sysroot-aarch64" \
    cargo build -p ui-system --no-default-features --features linuxkms --target aarch64-unknown-linux-musl --release

run_qemu:
    qemu-system-aarch64 -M virt \
        -cpu cortex-a57 \
        -m 1024 \
        -kernel out/vmlinuz-virt \
        -initrd out/initrd.cpio \
        -device virtio-gpu-pci \
        -drive file=out/qdos.qcow2,if=virtio,format=qcow2 \
        -netdev user,id=net0 \
        -device virtio-net-pci,netdev=net0 \
        -display gtk,gl=on \
        -append "quiet console=tty0 console=ttyAMA0"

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
        -display gtk,gl=on \
        -append "quiet console=ttyS0 vt.global_cursor_default=0"

run_container:
    RUSTFLAGS="-C target-feature=+crt-static" cargo build \
        -p qdos-system --release --target x86_64-unknown-linux-gnu
    cargo run -p qdboot --release -- --target Container \
        target/x86_64-unknown-linux-gnu/release/qdos-system
    podman run \
        --rm -it \
        --rootfs {{ source_directory() / "out" }} \
        /init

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

# Run two qdos containers on a shared network and test mDNS + gossipsub.
# Both instances get separate rootfs (and therefore separate p2p keys).
# QDOS_SHARED_SPACE gives both a common space → same gossipsub topic.
# Success: both logs show mDNS discovery AND gossipsub message receipt.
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

# Stop any running p2p test containers
p2p_stop:
    try { podman stop -t 2 qdos-peer1 qdos-peer2 }
    try { podman rm -f qdos-peer1 qdos-peer2 }

# Clean up p2p test artifacts
p2p_clean: p2p_stop
    try { podman network rm qdos-p2p }
    rm -rf out-peer1 out-peer2
