set shell := ["nu", "-c"]

alias b := build
alias i := installer

build:
    cargo build -p qdos-system --release --target aarch64-unknown-linux-gnu

installer: build
    cargo run -p qdboot --release target/aarch64-unknown-linux-gnu/release/qdos-system

run:
    qemu-system-aarch64 -M virt \
        -cpu cortex-a57 \
        -m 1024 \
        -kernel out/vmlinuz-virt \
        -initrd out/initrd.cpio \
        -device virtio-gpu-pci \
        -nographic \
        -append "quiet console=ttyAMA0"

# -display gtk,gl=on \
