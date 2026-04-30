set shell := ["nu", "-c"]

alias b := build
alias i := install
alias ri := reinstall
alias r := run_qemu_x86
alias rc := run_container
alias d := dev
alias ds := dev_stop

x86 := "x86_64-unknown-linux-gnu"
aarch64 := "aarch64-unknown-linux-gnu"
aarch64_musl := "aarch64-unknown-linux-musl"
sysroot_dir := "/tmp/alpine-sysroot"

# Optional bind-mount made available inside the build container. Set
# QDOS_GREY_DIR to point at a local checkout of the grey-pvm fork; if
# empty or non-existent, it's skipped.
grey_dir := env_var_or_default("QDOS_GREY_DIR", "")

# ── Build ────────────────────────────────────────────────────────

# Build the system daemon (eyra, static-linked).
build target=x86 features="distro-linux":
    $env.CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS = "-C target-feature=+crt-static"; cargo build -p qdos-system \
        --features {{ features }} \
        --release --target {{ target }}

# Build the system daemon for container deployment (no distro, no hw drivers).
_build_container:
    just build {{ x86 }} "south-linux"

# Build the qdos-build podman image (Alpine + Rust nightly).
_build_image:
    podman build -t qdos-build .

# Build ui-system + planet-aipe natively in Alpine container (x86).
@_build_ui_x86:
    let extra_mounts = if "{{ grey_dir }}" != "" and ("{{ grey_dir }}" | path exists) { \
        ["-v" $"{{ grey_dir }}:{{ grey_dir }}:ro"] \
    } else { [] }; \
    podman run --rm \
        -v {{ source_directory() }}:/build:Z \
        -v ~/.cargo/registry:/root/.cargo/registry:Z \
        -v ~/.cargo/git:/root/.cargo/git:Z \
        ...$extra_mounts \
        qdos-build sh -c \
        'CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS="-C target-feature=-crt-static" cargo build -p ui-system -p planet-aipe --no-default-features --features ui-system/linuxkms --release'

# Cross-compile ui-system + planet-aipe for aarch64.
@_build_ui_aarch64:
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

# Create Alpine sysroot for cross-compilation.
sysroot arch="x86_64":
    sh scripts/alpine-sysroot.sh {{ arch }} {{ sysroot_dir }}-{{ arch }}

# ── Install (build + pack initrd) ───────────────────────────────

# Build everything for `target` and pack into an initrd at out/.
# Targets: qemu-x86 | qemu-aarch64 | rpi-zero2w | librem5
install target="qemu-x86":
    let cfg = (just _install_config "{{ target }}" | from nuon); \
    just build $cfg.rust $cfg.features; \
    just $"_build_ui_($cfg.arch)"; \
    cargo run -p qdboot --release -- --target $cfg.qd \
        --bin $"target/($cfg.ui_dir)/qdos-ui-system" \
        --bin $"target/($cfg.ui_dir)/planet-aipe" \
        --dir ui/planet-aipe/assets:bin/assets \
        $"target/($cfg.rust)/release/qdos-system"

# Patch already-built binaries into out/initrd.cpio (skip the rebuild).
reinstall target="qemu-x86":
    let cfg = (just _install_config "{{ target }}" | from nuon); \
    cargo run -p qdboot --release -- --patch out/initrd.cpio \
        --bin $"target/($cfg.ui_dir)/qdos-ui-system" \
        --bin $"target/($cfg.ui_dir)/planet-aipe" \
        --dir ui/planet-aipe/assets:bin/assets

# Print the install config matrix for `target` as a nu record (nuon).
# Errors with the standard "column not found" message if `target` is unknown.
@_install_config target:
    let table = { \
        "qemu-x86":     { rust: "{{ x86 }}",     features: "distro-linux,hw-qemu-x86",     qd: "QemuX86",   arch: "x86",     ui_dir: "release" }, \
        "qemu-aarch64": { rust: "{{ aarch64 }}", features: "distro-linux,hw-qemu-aarch64", qd: "Qemu",      arch: "aarch64", ui_dir: $"{{ aarch64_musl }}/release" }, \
        "rpi-zero2w":   { rust: "{{ aarch64 }}", features: "distro-linux,hw-rpi-zero2w",   qd: "RpiZero2W", arch: "aarch64", ui_dir: $"{{ aarch64_musl }}/release" }, \
        "librem5":      { rust: "{{ aarch64 }}", features: "distro-linux,hw-librem5",      qd: "Librem5",   arch: "aarch64", ui_dir: $"{{ aarch64_musl }}/release" }, \
    }; \
    $table | get "{{ target }}" | to nuon

# ── Run ──────────────────────────────────────────────────────────

# Run the aarch64 initrd in qemu (no kvm, software emulated).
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

# Run the x86_64 initrd in qemu with kvm acceleration.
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

# Build daemon for container, pack into out-container/.
_pack_container:
    just _build_container
    cargo run -p qdboot --release -- --target Container --out out-container \
        target/{{ x86 }}/release/qdos-system

# Run the system daemon foregrounded in a podman container — useful
# when you want the daemon's stdout in your terminal. For everyday
# dev use `just dev` instead, which runs it detached.
run_container: _pack_container
    rm -rf /tmp/qdos; mkdir /tmp/qdos
    podman run \
        --rm -it \
        -v /tmp/qdos:/run/qdos:Z \
        --rootfs {{ source_directory() / "out-container" }} \
        /init

# Dev: rebuilds + ensures daemon container is running detached, then
# runs the full UI stack (system-ui Slint shell + embedded smithay
# compositor + planet-aipe as its Wayland client) in the foreground.
# Re-run anytime; idempotent.
#
# Note: input from the Slint window doesn't yet route into the
# embedded compositor's seat — planet-aipe renders but doesn't
# receive kbd/mouse from inside the Slint window.
dev: _pack_container
    cargo build -p planet-aipe --release
    if (try { podman inspect qdos-dev | from json | length } catch { 0 }) == 0 { \
        rm -rf /tmp/qdos; mkdir /tmp/qdos; \
        podman run -d --rm --name qdos-dev \
            -v /tmp/qdos:/run/qdos:Z \
            --rootfs {{ source_directory() / "out-container" }} \
            /init | ignore \
    }
    let uid = (^id -u | str trim); \
    let comp_dir = $"/tmp/qdos-dev-($uid)"; \
    rm -rf $comp_dir; mkdir $comp_dir; \
    let bin = $"(pwd)/target/release/planet-aipe"; \
    let aipe_cwd = $"(pwd)/ui/planet-aipe"; \
    load-env { \
        QDOS_SOCKET: "/tmp/qdos/system.sock", \
        QDOS_COMPOSITOR_SOCKET_DIR: $comp_dir, \
        QDOS_PLANET_AIPE_BIN: $bin, \
        QDOS_PLANET_AIPE_CWD: $aipe_cwd, \
        BEVY_ASSET_ROOT: $aipe_cwd, \
    }; \
    cargo run -p ui-system --release --no-default-features --features winit-compositor

# Stop the detached dev daemon and clean its socket dir.
dev_stop:
    try { podman stop -t 2 qdos-dev } catch { }
    rm -rf /tmp/qdos /tmp/qdos-dev-*

# ── P2P testing ──────────────────────────────────────────────────

_p2p_rootfs: _pack_container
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

# ── Cleanup ──────────────────────────────────────────────────────

# Remove build outputs and stop running dev containers.
clean:
    just dev_stop
    try { podman stop -t 2 qdos-perf } catch { }
    try { podman rm -f qdos-perf } catch { }
    rm -rf out out-container out-peer1 out-peer2
