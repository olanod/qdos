set shell := ["nu", "-c"]

alias b := build
alias i := install
alias r := run_qemu
alias rc := run_container

build:
    cargo build -p qdos-system \
        --features distro-linux \
        --release --target aarch64-unknown-linux-gnu

install target="": build
    cargo run -p qdboot --release -- {{ if target != "" { "--target " + target } else { "" } }} target/aarch64-unknown-linux-gnu/release/qdos-system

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
        -nographic \
        -append "quiet console=ttyAMA0"

# -display gtk,gl=on \

run_container:
    RUSTFLAGS="-C target-feature=+crt-static" cargo build \
        -p qdos-system --release --target x86_64-unknown-linux-gnu
    cargo run -p qdboot --release -- --target Container \
        target/x86_64-unknown-linux-gnu/release/qdos-system
    podman run \
        --rm -it \
        --rootfs {{ source_directory() / "out" }} \
        /init
