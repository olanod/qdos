set shell := ["nu", "-c"]

alias b := build
alias i := install
alias r := run_qemu
alias rc := run_container

rust_target := "aarch64-unknown-linux-gnu"

build target=rust_target:
    $env.CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS = "-C target-feature=+crt-static"; cargo build -p qdos-system \
        --features distro-linux \
        --release --target {{ target }}

# Build qdos-ui-system inside Alpine container (musl + skia-vulkan deps)
build_ui:
    podman run --rm \
        -v {{ source_directory() }}:/build:Z \
        -v /home/daniel/src/gh/grey:/home/daniel/src/gh/grey:ro \
        qdos-build sh -c \
        'CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS="-C target-feature=-crt-static" cargo build -p ui-system --no-default-features --features linuxkms --release'

install target="" rust_target=rust_target:
    just build {{ rust_target }}
    cargo run -p qdboot --release -- {{ if target != "" { "--target " + target } else { "" } }} target/{{ rust_target }}/release/qdos-system

install_x86:
    just build x86_64-unknown-linux-gnu
    just build_ui
    cargo run -p qdboot --release -- --target QemuX86 \
        --bin target/release/qdos-ui-system \
        target/x86_64-unknown-linux-gnu/release/qdos-system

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
        -cpu qemu64 \
        -m 1024 \
        -kernel out/vmlinuz-virt \
        -initrd out/initrd.cpio \
        -device virtio-gpu-pci \
        -drive file=out/qdos.qcow2,if=virtio,format=qcow2 \
        -netdev user,id=net0 \
        -device virtio-net-pci,netdev=net0 \
        -display gtk,gl=on \
        -append "quiet console=tty0 console=ttyS0"

run_container:
    RUSTFLAGS="-C target-feature=+crt-static" cargo build \
        -p qdos-system --release --target x86_64-unknown-linux-gnu
    cargo run -p qdboot --release -- --target Container \
        target/x86_64-unknown-linux-gnu/release/qdos-system
    podman run \
        --rm -it \
        --rootfs {{ source_directory() / "out" }} \
        /init
