set shell := ["nu", "-c"]

alias b := build
alias t := test
alias i := install
alias r := run
alias rc := run_container

x86 := "x86_64-unknown-linux-gnu"
aarch64 := "aarch64-unknown-linux-gnu"

# ── Build ────────────────────────────────────────────────────────

# Build the system daemon (eyra, static-linked). `profile`: release | quick.
build target=x86 features="distro-linux" profile="release":
    $env.CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS = "-C target-feature=+crt-static"; cargo build -p qdos-system \
        --features "{{ features }}" \
        --profile {{ profile }} --target {{ target }}

# Two invocations: a workspace run would unify features and link eyra into
# crates built for the regular libc.
# Run every test that needs no VM.
test:
    cargo test -p qdos-system --features distro-linux,hw-qemu-x86
    cargo test --workspace --exclude qdos-system

# ── Install (build + pack initrd) ───────────────────────────────

# Targets: qemu-x86 | qemu-aarch64 | rpi-zero2w | librem5
# Build the daemon for `target` and pack it into an image at out/.
install target="qemu-x86" profile="release":
    let cfg = (just _install_config "{{ target }}" | from nuon); \
    just build $cfg.rust $cfg.features {{ profile }}; \
    cargo run -p qdboot --release -- --target $cfg.qd \
        $"target/($cfg.rust)/{{ profile }}/qdos-system"

# Print the install config matrix for `target` as a nu record (nuon).
# Errors with the standard "column not found" message if `target` is unknown.
@_install_config target:
    let table = { \
        "qemu-x86":     { rust: "{{ x86 }}",     features: "distro-linux,hw-qemu-x86",     qd: "QemuX86" }, \
        "qemu-aarch64": { rust: "{{ aarch64 }}", features: "distro-linux,hw-qemu-aarch64", qd: "Qemu" }, \
        "rpi-zero2w":   { rust: "{{ aarch64 }}", features: "distro-linux,hw-rpi-zero2w",   qd: "RpiZero2W" }, \
        "librem5":      { rust: "{{ aarch64 }}", features: "distro-linux,hw-librem5",      qd: "Librem5" }, \
    }; \
    $table | get "{{ target }}" | to nuon

# ── Run ──────────────────────────────────────────────────────────

# Serial on stdio (ctrl-a x quits), gdb stub on localhost:1234. Arguments go on
# the kernel command line, e.g. `just run QDOS_LOG=debug`.
# Build, pack and boot the x86 image headless with KVM.
run *cmdline: (install "qemu-x86" "quick")
    qemu-system-x86_64 -M q35 -cpu host -enable-kvm -m 1024 -smp 2 \
        -kernel out/vmlinuz-virt -initrd out/initrd.cpio \
        -device virtio-gpu-pci -vga none \
        -drive file=out/qdos-qemux86.img,if=virtio,format=raw \
        -netdev user,id=net0 -device virtio-net-pci,netdev=net0 \
        -display none -serial mon:stdio -gdb tcp:127.0.0.1:1234 -no-reboot \
        -append "console=ttyS0 panic=-1 {{ cmdline }}"

# Same as `run` for the aarch64 image (software emulated, slow).
run_aarch64 *cmdline: (install "qemu-aarch64" "quick")
    qemu-system-aarch64 -M virt -cpu max -m 1024 -smp 2 \
        -kernel out/vmlinuz-virt -initrd out/initrd.cpio \
        -device virtio-gpu-pci -device virtio-keyboard-pci \
        -drive file=out/qdos-qemu.img,if=virtio,format=raw \
        -netdev user,id=net0 -device virtio-net-pci,netdev=net0 \
        -display none -serial mon:stdio -gdb tcp:127.0.0.1:1234 -no-reboot \
        -append "console=ttyAMA0 panic=-1 {{ cmdline }}"

# Hardware gets `release`: run `just smoke release` when boot behaviour changes.
# Boot the x86 image, stop it with ctrl-alt-del and check the serial log.
smoke profile="quick": (install "qemu-x86" profile)
    cargo test -p qdos-system-tests --test boot -- --ignored

# Build the daemon without hw drivers and pack it into out-container/.
_pack_container:
    just build {{ x86 }} ""
    cargo run -p qdboot --release -- --target Container --out out-container \
        target/{{ x86 }}/release/qdos-system

# Run the system daemon foregrounded in a podman container.
run_container: _pack_container
    rm -rf /tmp/qdos; mkdir /tmp/qdos
    podman run \
        --rm -it \
        -v /tmp/qdos:/run/qdos:Z \
        --rootfs {{ source_directory() / "out-container" }} \
        /init

# ── Cleanup ──────────────────────────────────────────────────────

# Remove build outputs.
clean:
    rm -rf out out-container
