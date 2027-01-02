set shell := ["nu", "-c"]

alias b := build
alias t := test
alias i := install
alias r := run
alias rc := run_container

x86 := "x86_64-unknown-linux-gnu"

# ── Build ────────────────────────────────────────────────────────

# The daemon's clock is never earlier than the commit's date.
# Build the system daemon, or `package` (eyra, static-linked). `profile`: release | quick.
build target=x86 features="distro-linux" profile="release" package="qdos-system":
    $env.CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS = "-C target-feature=+crt-static"; $env.QDOS_DATE = (git log -1 --format=%ct); cargo build -p {{ package }} \
        --features "{{ features }}" \
        --profile {{ profile }} --target {{ target }}

# The board's libraries are unpacked into target/sysroot/<board> first. The
# program's start files are the Rust toolchain's, as a static musl program's are; it
# is linked by the toolchain's lld against that musl and its libgcc_s, and nothing
# else, whatever the crates ask for. A RUSTFLAGS would replace the target's flags.
# Build `package` for `board`'s architecture, linked dynamically against the musl of the board's Alpine libraries.
build_musl board profile package:
    if $env.RUSTFLAGS? != null or $env.CARGO_ENCODED_RUSTFLAGS? != null { error make { msg: "unset RUSTFLAGS: it replaces the musl target's flags" } }
    let arch = (open boards/{{ board }}.toml).arch; \
    let target = $"($arch)-unknown-linux-musl"; \
    let sysroot = (cargo run -q -p qdboot --release -- sysroot --board boards/{{ board }}.toml | str trim | path expand); \
    let loader = $"ld-musl-($arch).so.1"; \
    let flags = [-Zunstable-options -Ctarget-feature=-crt-static -Clinker-flavor=gnu-lld -Clink-self-contained=yes \
        -Zlink-native-libraries=no $"-Clink-arg=--dynamic-linker=/lib/($loader)" \
        $"-Clink-arg=($sysroot)/lib/($loader)" $"-Clink-arg=($sysroot)/usr/lib/libgcc_s.so.1"]; \
    load-env {$"CARGO_TARGET_($target | str uppercase | str replace -a '-' '_')_RUSTFLAGS": ($flags | str join " ")}; \
    cargo build -p {{ package }} --profile {{ profile }} --target $target

# It checks too that the world is behind them, that a box hides one just within it, and that a window
# goes on as it changes its size.
# Draw the shell's views as pictures, to look at, with this machine's GPU through its Vulkan `driver`.
pictures driver="/usr/lib/libvulkan_intel.so":
    $env.QDOS_VULKAN_DRIVER = "{{ driver }}"; cargo test -p qdos-shell -- --ignored drawn_as_pictures the_world_is_behind_all a_box_hides_one_just_within_it gpu::tests::sent
    cargo test -p qdos-shell a_window_changes_its_size -- --ignored

# `just hears` and `just says` fetch the models. What hears and speaks is built as for a device, as a debug
# build reads them slowly.
# Show the view of `app`, an app of the workspace, in a window of this desktop, with dictation and speech.
window app="qdos-demo":
    cargo build -p {{ app }}
    let built = $env.CARGO_TARGET_DIR? | default target; \
    let speech = if ("target/models" | path exists) { \
        cargo build --release -p qdos-voice; \
        cargo build --release -p qdos-speaker; \
        [--voice $"($built)/release/qdos-voice" target/models --speaker $"($built)/release/qdos-speaker" target/models] \
    } else { [] }; \
    cargo run -p qdos-window -- ...$speech $"($built)/debug/{{ app }}"

# Two invocations: a workspace run would unify features and link eyra into
# crates built for the regular libc. qdos and conduits are tested apart, with their
# feature tokio.
# Clippy on the crates that read a less-trusted device or app: their bans on indexing,
# unwrap and panic are clippy lints; and on the shell, which draws what apps send,
# with its tests; on `panels` also with the features of taffy that a crate beside it in a
# program may turn on. Then on the firmware's host crates. S4's
# protocol crate is a git dependency, whose lints Cargo caps, so clippy runs on its
# checkout as a package of its own, with S4's bans given again so that a later pin
# cannot drop them; its other lints are S4's own affair. Its build is kept apart for
# each checkout, as Cargo does not tell the copies of one crate apart. The system
# daemon must link no S4, which is AGPL. The demo and stress apps are checked, not
# tested.
# Run every test that needs no VM.
test:
    cargo test -p qdos-system --features distro-linux
    cargo check -p qdos-system
    cargo test --workspace --exclude qdos-system --exclude qdos-user-test --exclude qdos-demo --exclude qdos-stress --exclude qdos-companion --exclude qdos-wifi --exclude qdos-voice --exclude qdos-speaker --exclude qdos --exclude conduits
    cargo test -p qdos -p conduits --all-features
    cargo clippy -p qdos -- -D warnings
    cargo clippy -p qdos --all-features -- -D warnings
    cargo clippy -p conduits -- -D warnings
    cargo clippy -p conduits --all-features -- -D warnings
    cargo clippy -p s4-conduit -- -D warnings
    cargo clippy -p qdos-demo -- -D warnings
    cargo clippy -p qdos-stress -- -D warnings
    let s4 = (cargo metadata --format-version 1 | from json | get packages | where name == "s4-protocol" | get manifest_path.0); \
    let checkout = ($s4 | path dirname | path dirname | path basename); \
    cargo clippy --locked --manifest-path $s4 --target-dir $"target/s4/($checkout)" -- -A warnings -F unsafe_code \
        -D clippy::indexing_slicing -D clippy::unwrap_used -D clippy::expect_used -D clippy::panic -D clippy::unreachable \
        -D clippy::todo -D clippy::unimplemented -D clippy::arithmetic_side_effects
    let tree = (cargo tree -p qdos-system --all-features --target all --prefix none); \
    if ($tree | lines | any {|line| $line starts-with "s4" or ($line | str contains "codeberg.org/Virto/s4") }) { \
        error make { msg: "qdos-system depends on S4" } \
    }
    cargo clippy -p link -- -D warnings
    cargo clippy -p wpa2 -- -D warnings
    cargo clippy -p sae -- -D warnings
    cargo clippy -p esprom -- -D warnings
    cargo clippy -p gpt -- -D warnings
    cargo clippy -p udisks -- -D warnings
    cargo clippy -p rusty-alsa -- -D warnings
    cargo clippy -p rusty-drm -- -D warnings
    cargo clippy -p rusty-usb -- -D warnings
    cargo clippy -p rusty-input --all-features -- -D warnings
    cargo clippy -p glasses -- -D warnings
    cargo clippy -p panels -- -D warnings
    cargo clippy -p panels -F taffy/default -- -D warnings
    cargo clippy -p portal -- -D warnings
    cargo clippy -p pinned -- -D warnings
    cargo clippy -p pisugar -- -D warnings
    cargo clippy -p pulse -- -D warnings
    cargo clippy -p sntp -- -D warnings
    cargo clippy -p spatial -- -D warnings
    cargo clippy -p models -- -D warnings
    cargo clippy -p speaker -- -D warnings
    cargo clippy -p speech -- -D warnings
    cargo clippy -p cores -- -D warnings
    cargo clippy -p voice -- -D warnings
    cargo clippy -p qdos-voice -- -D warnings
    cargo clippy -p qdos-speaker -- -D warnings
    cargo clippy -p pictures -- -D warnings
    cargo clippy -p qdos-shell --all-targets -- -D warnings
    cargo clippy -p qdos-window --all-targets -- -D warnings
    cargo check -p qdos-window --lib --target aarch64-linux-android
    cargo clippy -p bundle -- -D warnings
    cargo clippy -p bootstate -- -D warnings
    cargo clippy -p companion -- -D warnings
    cargo clippy -p wifi -- -D warnings
    cargo clippy -p qdos-wifi -- -D warnings
    cargo clippy -p bench -- -D warnings
    cargo clippy -p app --all-targets -- -D warnings

# Android's list says of a word how often it is used, from 0 to 255, and flags those that are
# offensive, abbreviated, technical and so on, which are left out; and so are those of a letter or
# with other than ASCII letters and apostrophes, and the `unwanted`. Of the others these are all that
# are used as often as 104 or more, about 10,000, and the `wanted`, as the other days of the week
# are among those. The site gives a file in Base64. It needs gzip.
# Make shell/words/en.txt, the words the shell completes, from the en_US list of Android's LatinIME.
words:
    let repo = "https://android.googlesource.com/platform/packages/inputmethods/LatinIME"; \
    let commit = "127336e9f29d69607eab55982324b210279ae8c5"; \
    let sha256 = "0f78dd455b532be169a23f233227b811fabced4b5bd7fc9c40cc05839793bcbd"; \
    let list = (http get --raw $"($repo)/+/($commit)/dictionaries/en_US_wordlist.combined.gz?format=TEXT" | decode base64); \
    if ($list | hash sha256) != $sha256 { error make { msg: $"the list's SHA-256 is not ($sha256)" } }; \
    let unwanted = [Hitler Nazi]; \
    let wanted = [Tuesday Thursday]; \
    let word = "^ word=(?<word>[A-Za-z][A-Za-z']+),f=(?<often>[0-9]+),flags=(australian|hand-added)?,originalFreq=[0-9]+(,whitelist=.*)?$"; \
    $list | ^gzip -dc | lines | parse -r $word | update often { into int } | where often >= 104 and word not-in $unwanted or word in $wanted \
        | sort-by {|it| 0 - $it.often } | uniq-by --ignore-case word | each {|it| $"($it.word)\n" } | str join | save -f shell/words/en.txt

# Fetch the models that hear, 286 MB, unless they are there, and test that they hear two recorded clips.
hears:
    cargo run -q -p qdboot --release -- fetch voice/models.toml target/models
    cargo test -p voice -- --ignored

# The model that speaks and its words are 29 MB. `voice`: plain | calm | light | deep | thin.
# Fetch the model that speaks, unless it is there, and say `text` through this desktop's speakers.
says $text="Hello. The window is open, and it is 5 degrees outside." $voice="plain":
    cargo run -q -p qdboot --release -- fetch speaker/models.toml target/models
    cargo run -q -p speaker --release --example says -- target/models $env.voice $env.text

# An app whose texts are always the same has them said from the first start on so: its distro names the folder as its
# `sounds`, and `app` is its name there, that of `[app.<app>]`. The file is named after the app, the voice, the text
# and the model: with another of these it is not found.
# Fetch the model that speaks, unless it is there, and write the sound of the `app` saying `text` into `folder`.
renders $app $voice $text $folder:
    cargo run -q -p qdboot --release -- fetch speaker/models.toml target/models
    cargo run -q -p speaker --release --example says -- target/models $env.voice $env.text $env.app $env.folder

# It plays three soft tones, listens by the microphone, and keeps no sound.
# Measure how long this desktop's speakers sound on after a cut, for which the shell waits before it listens.
rings:
    cargo run -q -p pulse --release --example rings

# ── Companion firmware ───────────────────────────────────────────

fw := "firmware/target/xtensa-esp32s3-none-elf/release"

# Espressif's gcc and libclang are the ones espup installs beside its toolchain, set
# as its ~/export-esp.sh would. The image is for offset 0 of the flash: Espressif's
# bootloader, a partition table and the app.
# Build the T4-S3 firmware's binary `bin` and pack it into an image beside it.
firmware bin="t4-s3":
    let esp = ($env.HOME | path join .rustup/toolchains/esp); \
    $env.PATH = ($env.PATH | prepend (glob $"($esp)/xtensa-esp-elf/*/xtensa-esp-elf/bin" | sort | last)); \
    $env.LIBCLANG_PATH = (glob $"($esp)/xtensa-esp32-elf-clang/*/esp-clang/lib" | sort | last); \
    cd firmware; cargo build --release --bin {{ bin }}
    espflash save-image -S --chip esp32s3 --merge --skip-padding --flash-size 16mb {{ fw }}/{{ bin }} {{ fw }}/{{ bin }}.merged.bin

# Build that image and write it into the T4-S3 on `tty`, through its ROM.
flash bin="t4-s3" tty="/dev/ttyACM0": (firmware bin)
    cargo run -p esprom -- {{ tty }} flash 16M 0x0={{ fw }}/{{ bin }}.merged.bin

# ── The A7Z on the bench ─────────────────────────────────────────

# `bench`: one process holds the board's console (the CH343 adapter, found by its USB
# ids) for a whole step, reopening it when it goes, its lines stamped with the seconds
# since the start and its raw bytes appended to target/bench/console.log.
bench := "cargo run -q -p bench --profile quick --"

# Flags are `bench console --help`'s, such as `--for 60` or `--until login:`.
# Watch the A7Z's console until stopped.
console *flags:
    {{ bench }} console {{ flags }}

# Stop the A7Z at U-Boot's prompt: power it on within `seconds`.
uboot seconds="600":
    {{ bench }} console --uboot --for {{ seconds }}

# Send the A7Z's Linux the magic SysRq `key` (`h` lists them) and watch for `seconds`.
sysrq key seconds="10":
    {{ bench }} console --sysrq {{ key }} --for {{ seconds }}

# U-Boot reads the card back into RAM at 0x80000000 and prints its CRC-32, which must
# be the image's. Power the board on within ten minutes.
# Write `image`, of 1 GiB, or 1.5 GiB with models, to the card in the A7Z through U-Boot's fastboot and check it: `data` on it is lost.
card image="out/qdos-a7z.img":
    if (ls {{ image }} | get 0.size) not-in [1GiB 1.5GiB] { error make { msg: "{{ image }} is neither 1 nor 1.5 GiB" } }
    {{ bench }} console --uboot --send "fastboot usb 0" --for 600
    fastboot flash 0:0 {{ image }}
    {{ bench }} console --ctrl-c --until "=>" --for 10
    let bytes = (ls {{ image }} | get 0.size | into int); \
    let hex = {|n| $n | format number | get lowerhex }; \
    let card = ({{ bench }} console --send $"mmc dev 0; mmc read 0x80000000 0 (do $hex ($bytes // 512)); crc32 0x80000000 (do $hex $bytes)" \
        --until "==> [0-9a-f]{8}" --for 300 | tee { print } | parse -r "==> (?<crc>[0-9a-f]{8})" | last | get crc); \
    let image = ({{ bench }} crc32 {{ image }} | str trim); \
    if $card != $image { error make { msg: $"the card's CRC-32 is ($card), the image's ($image)" } }; \
    print $"the card holds the image, CRC-32 ($card)"

# It shows what is on the card and asks before it writes. `disk`, such as sdb, is needed only
# if more than one disk can be taken out of this PC.
# Write `image` to a card in this PC's reader, which keeps its `data`, without root.
write image="out/qdos-a7z.img" *disk:
    cargo run -p qdboot --release -- write {{ image }} {{ disk }}

# Through UDisks2, without root; any disk not of exactly `size` bytes is refused.
# Write `bundle` to the start of the USB stick `device` (such as sdb) and read it back.
stick bundle device size:
    {{ bench }} stick {{ bundle }} --device {{ device }} --size {{ size }}

# ── Install (build + pack initrd) ───────────────────────────────

# The file of the recipe's `$distro`: from its environment, as a path may hold any character.
distro_file := 'if ($env.distro | str ends-with ".toml") { $env.distro } else { $"distros/($env.distro).toml" }'

# Boards: the profiles in boards/ (qemu-x86 | qemu-aarch64 | qemu-x86-mcu | qemu-x86-wifi | rpi-zero2w | librem5 | a7z)
# Distros: the profiles in distros/ (dev | shell | stress | bare), or the path of one elsewhere, from the repository's root, ending in .toml
# The image takes bundles signed with the development key, keys/dev.key (not in git).
# Build what the image of `board` and `distro` carries and pack it into an image at out/.
install board="qemu-x86" profile="release" $distro="dev": (binaries board profile distro)
    cargo run -p qdboot --release -- build --board boards/{{ board }}.toml --distro ({{ distro_file }}) --cargo-profile {{ profile }} --bundle-pub keys/dev.pub

# `qdboot build` packs them, and so does `cargo run -p qdboot`, which guides.
# Build the daemon for `board` and what else the image carries: the board's kernel, module and library files that are missing, the distro's apps, except those with a `program`, and the board's companion process and MCU firmware, each if named, and the process for Wi-Fi if it has that.
binaries board="qemu-x86" profile="release" $distro="dev":
    let cfg = (open boards/{{ board }}.toml); \
    let apps = ((open ({{ distro_file }})).app? | default {} | values); \
    let library_files = (if ($apps | any {|app| $app.musl? | default false }) { $cfg.library_file? }); \
    for built in ([$cfg.module_file? $cfg.extra_module? $library_files] | compact | each { values } | flatten | append $cfg.boot?.kernel_file? | compact) { \
        if not ("boards" | path join $built.file | path exists) { just $built.recipe } \
    }; \
    just build $cfg.rust_target ($cfg.features | str join ",") {{ profile }}; \
    for app in ($apps | where package? != null | uniq-by package) { \
        if ($app.musl? | default false) { just build_musl {{ board }} {{ profile }} $app.package } \
        else { just build $cfg.rust_target "" {{ profile }} $app.package } \
    }; \
    if $cfg.companion? != null { just build $cfg.rust_target "" {{ profile }} qdos-companion }; \
    if ($cfg.wifi? | default false) { just build $cfg.rust_target "" {{ profile }} qdos-wifi }; \
    if $cfg.companion_firmware? != null { just firmware $cfg.companion_firmware.bin }

# Pin the packages of `board` to what the signed index offers now.
lock board:
    cargo run -p qdboot --release -- lock --board boards/{{ board }}.toml

# `tree` is the kernel source the tree is written against, with its patches
# applied: for the A7Z, DockSeed's a7s-linux-mainline at the commit of the release
# the board pins. As the kernel's build does it, then with 32 KiB of room for U-Boot's
# edits.
# Build the device tree `board` carries, boards/<board>.dtb, from boards/<board>.dts.
dtb tree board="a7z":
    let dts = ("{{ tree }}" | path expand | path join arch/arm64/boot/dts/allwinner); \
    let prefixes = ("{{ tree }}" | path expand | path join scripts/dtc/include-prefixes); \
    mkdir target; \
    ^cpp -nostdinc -I $dts -I $prefixes -undef -D__DTS__ -x assembler-with-cpp -o target/{{ board }}.dts.pre boards/{{ board }}.dts; \
    ^dtc -q -b 0 -p 32768 -i $dts -i $prefixes -o boards/{{ board }}.dtb target/{{ board }}.dts.pre

# DockSeed's release of the kernel that boards/a7z.toml pins: its commit, its revision, and
# where our checkout of it is.
a7z_commit := "c4c04908f9eba50aaf8e47ec8c61cf996f976d5f"
a7z_revision := "r1"
a7z_checkout := "target/a7z/dp-module"

# DockSeed's own build.sh runs their stages in their build container (podman or docker):
# fetch and verify kernel.org's tarball, unpack it afresh with their patches, configure as
# their release but for boards/a7z-kernel.config.
_a7z_source:
    let repo = ("{{ a7z_checkout }}" | path expand); \
    if not ($repo | path exists) { git clone -q https://github.com/DockSeed/a7s-linux-mainline $repo }; \
    if (git -C $repo status --porcelain --untracked-files=no | is-not-empty) { \
        error make { msg: $"($repo) has changes to DockSeed's files: undo them, or remove the checkout" } \
    }; \
    git -C $repo fetch -q origin {{ a7z_commit }}; \
    git -C $repo checkout -q --detach {{ a7z_commit }}; \
    hide-env -i A7S_WORK A7S_OUT A7S_KERNEL_MIRROR A7S_LOCALVERSION A7S_W1 SOURCE_DATE_EPOCH; \
    $env.A7S_CONFIG_FRAGMENT = ("boards/a7z-kernel.config" | path expand); \
    $env.A7S_KERNEL_REVISION = "{{ a7z_revision }}"; \
    ^$"($repo)/build.sh" fetch verify prepare config

# `make` in that tree, with the release's name and path maps.
_a7z_make +args:
    let maps = "-fdebug-prefix-map=/work/src= -fdebug-prefix-map=/work/obj=."; \
    ^{{ a7z_checkout }}/build.sh shell make -C /work/src O=/work/obj ARCH=arm64 CROSS_COMPILE=aarch64-linux-gnu- \
        LOCALVERSION=-a7s-{{ a7z_revision }} $"KCFLAGS=($maps)" $"KAFLAGS=($maps)" $"-j(sys cpu | length)" {{ args }}

# With our patches, and with the release's name, so that its other modules load in this kernel.
# What CONFIG_SUSPEND changes for a module is the end of `struct cpuidle_state_usage`, and some
# of suspend.h that turns from empty inlines into functions: no module that we pack uses either.
# Look at that again before boards/a7z-kernel.config gets another setting.
#
# Without the other modules built, modpost cannot see the symbols that one of ours takes from
# them: they are warnings, and the module names no dependencies, which the release's
# modules.dep gives. The risk: a symbol that is missing there too would show only when the
# module loads.
# Build the kernel boards/a7z.toml takes in place of the release's, and the modules: target/a7z/Image, and beside it a `.ko` each.
a7z_kernel: _a7z_source
    for patch in [ \
        a7z-dp-pixel-clock a7z-dp-training a7z-dp-glasses-settle a7z-asu-scaler a7z-dp-blank a7z-usb-incr16 \
        a7z-sleep-wakeup a7z-sleep-watchdog a7z-sleep-clocks a7z-sleep-domains a7z-sleep-pins a7z-sleep-phys a7z-sleep-thermal \
    ] { \
        cp $"boards/($patch).patch" {{ a7z_checkout }}/work/; \
        ^{{ a7z_checkout }}/build.sh shell patch -d /work/src -p1 --fuzz=0 --batch --forward -i $"/work/($patch).patch" \
    }; \
    let modules = ([sun4i/sun60i_dp sun4i/sun8i-mixer] | each { $"drivers/gpu/drm/($in).ko" }) \
        ++ ([phy-sun60i-a733-combophy phy-sun60i-a733-dp-aux] | each { $"drivers/phy/allwinner/($in).ko" }) \
        ++ [drivers/watchdog/sunxi_wdt.ko]; \
    let released = (open --raw {{ a7z_checkout }}/work/source-date-epoch | into int | $in * 1sec + 1970-01-01T00:00:00Z); \
    just _a7z_make $"KBUILD_BUILD_TIMESTAMP=($released | format date '%FT%TZ')" KBUILD_BUILD_USER=qdos \
        KBUILD_BUILD_HOST=qdos KBUILD_BUILD_VERSION=1 KBUILD_MODPOST_WARN=1 Image ...$modules; \
    for built in [arch/arm64/boot/Image ...$modules] { \
        let name = ($built | path basename); \
        cp $"{{ a7z_checkout }}/work/obj/($built)" target/a7z/; \
        print $"target/a7z/($name): SHA-256 (open --raw $"target/a7z/($name)" | hash sha256)" \
    }

# The driver is the vendor's, as Radxa ships it, with the patches that DockSeed keeps for it
# beside their other kernel, applied by their own script, and with Radxa's later one for
# Linux 7.3 (all at the commits below). It is built against the symbols of the release's own
# kernel and modules, which its headers hold: so each module names what it needs, and a
# symbol that is missing stops the build.
# With CONFIG_RADAR_OR_IR_DETECT, which the vendor leaves off, the driver tells the chip on
# which channels it must only listen, and which are shared with radar. A scan that names no
# network, as ours, is then to listen on all.
# Build the Wi-Fi chip's modules, which the kernel hasn't: target/a7z/{aic_load_fw,aic8800_fdrv}.ko.
wifi_modules: _a7z_source
    let work = "{{ a7z_checkout }}/work"; \
    let fetch = {|dir, url, commits| \
        rm -rf $dir; git init -q $dir; git -C $dir fetch -q --depth 1 $url ...$commits; git -C $dir checkout -q $commits.0 \
    }; \
    let radxa = [b6e136a9fe30a4babf0dde5ba9d02313e1c99c30 5a7b23b5e0b4f984718dedfa92bb4d85fa94be73]; \
    do $fetch $"($work)/aic8800" https://github.com/radxa-pkg/aic8800 $radxa; \
    do $fetch $"($work)/a7s-linux-lts" https://github.com/DockSeed/a7s-linux-lts [10a98f688f2d30723f40ce758c8195fd957e65af]; \
    ^{{ a7z_checkout }}/build.sh shell bash -euc "ROOT_DIR=/work/a7s-linux-lts; for lib in common series aic8800; do . $ROOT_DIR/scripts/lib/$lib.sh; done; \
        aic8800_prepare_tree /work/aic8800 $ROOT_DIR/out-of-tree/aic8800/patches"; \
    git -C $"($work)/aic8800" show $"($radxa.1):debian/patches/fix-linux-7.3-usb-firmware-init-fs.patch" \
        | save -f $"($work)/aic8800/7.3.patch"; \
    ^{{ a7z_checkout }}/build.sh shell patch -d /work/aic8800 -p1 --fuzz=0 --batch --forward -i 7.3.patch; \
    let headers = (http get --raw "https://github.com/DockSeed/a7s-linux-mainline/releases/download/v7.3.8-R1/a7s-linux-mainline-7.3.8-a7s-r1-headers.tar.gz"); \
    if ($headers | hash sha256) != "dd9f2a9a92e1188db82851d76d0faa5f4afbfcdd6dadef2ae70ade4e1240deda" { error make { msg: "other headers than the release's" } }; \
    $headers | tar -xzO --wildcards "*/Module.symvers" | save -f $"($work)/obj/Module.symvers"; \
    let driver = "aic8800/src/USB/driver_fw/drivers/aic8800"; \
    just _a7z_make modules_prepare; \
    just _a7z_make $"M=/work/($driver)" CONFIG_RADAR_OR_IR_DETECT=y modules; \
    for module in [aic_load_fw aic8800_fdrv] { \
        ^{{ a7z_checkout }}/build.sh shell aarch64-linux-gnu-strip --strip-debug $"/work/($driver)/($module)/($module).ko"; \
        let built = $"target/a7z/($module).ko"; \
        cp $"($work)/($driver)/($module)/($module).ko" $built; \
        print $"($built): SHA-256 (open --raw $built | hash sha256)" \
    }

# In a container (podman or docker), which holds all it needs: Mesa's build tools are
# Python, which stays in there. It builds with Alpine's packages as they are that day,
# so a later build may give other bytes and need a new pin.
# Build target/a7z/mesa/libvulkan_powervr_mesa.so, the GPU driver boards/a7z.toml takes in place of Alpine's.
mesa_driver:
    let engine = (which podman docker | get 0?.command); \
    if $engine == null { error make { msg: "mesa_driver needs podman or docker" } }; \
    ^$engine build -f boards/a7z-mesa.containerfile -o target/a7z/mesa boards; \
    let driver = "target/a7z/mesa/libvulkan_powervr_mesa.so"; \
    print $"($driver): SHA-256 (open --raw $driver | hash sha256)"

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

# On a fresh copy of the disk, unless `disk` names one. The daemon finds the MCU, runs the
# companion and flashes the firmware the image carries. The host needs write access
# to the device's USB node (a udev rule), and loses its /dev/ttyACM0 meanwhile.
# Same as `run`, with the T4-S3 handed over from the host's USB (303a:1001).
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
# Boot the image of `board` once for each way a run can end, some with an MCU on a virtio console, and check the serial logs.
smoke profile="quick" board="qemu-x86": (_vm_tests profile board "--skip a_late_failure_reboots --skip a_dead_kernel_is_reset --skip wifi_ --skip sound_")

# Boot an x86 VM with two simulated radios, one of them an access point, whose network the other joins; then one with a USB sound card, played to nowhere.
smoke_wifi profile="quick": (_vm_tests profile "qemu-x86-wifi" "wifi_ sound_")

# Check that a failure after 30 s reboots and that the watchdog resets a dead kernel; too slow for `smoke`.
smoke_slow profile="quick" board="qemu-x86": (_vm_tests profile board "a_late_failure_reboots a_dead_kernel_is_reset")

# Also packs the image of the tests' two-app distro, whose programs `install` built, into out/two-apps.
_vm_tests profile board filter: (install board profile)
    cargo run -p qdboot --release -- build --board boards/{{ board }}.toml --distro system-tests/distros/two-apps.toml --cargo-profile {{ profile }} --out out/two-apps
    let boot = (open boards/{{ board }}.toml).boot; \
    $env.QDOS_BOARD = "{{ board }}"; \
    $env.QDOS_IMAGE = $boot.image; \
    $env.QDOS_KERNEL = $boot.kernel; \
    $env.QDOS_CMDLINE = (open --raw out/direct.cmdline | str trim); \
    cargo test -p qdos-system-tests --test boot -- --ignored {{ filter }}

# aarch64 only: the one architecture Alpine packages a U-Boot for QEMU for.
# Boot the aarch64 image through U-Boot, as a board does: a normal boot, trials and a rollback.
bootchain profile="quick": (_bootchain profile "--skip an_armed_slot_is_committed --skip lost_state_is_written_again --skip a_bundle_on_a_drive_is_installed_once --skip a_bundle_is_installed_again_on_a_card_written_anew --skip a_trial_that_cannot_commit_rolls_back --skip a_trial_whose_essential_app_is_never_ready_rolls_back")

# The boot-chain cases that wait for a commit, 30 s into a boot, updates that do, and trials that never can; too slow for `bootchain`.
bootchain_slow profile="quick": (_bootchain profile "an_armed_slot_is_committed lost_state_is_written_again a_bundle_on_a_drive_is_installed_once a_bundle_is_installed_again_on_a_card_written_anew a_trial_that_cannot_commit_rolls_back a_trial_whose_essential_app_is_never_ready_rolls_back")

_bootchain profile filter: (install "qemu-aarch64" profile)
    let boot = (open boards/qemu-aarch64.toml).boot; \
    $env.QDOS_IMAGE = $boot.image; \
    $env.QDOS_BIOS = ($boot.bootloader.file | path basename); \
    cargo test -p qdos-system-tests --test bootchain -- --ignored {{ filter }}

# Build the daemon without hw drivers and pack it into out-container/.
_pack_container: (binaries "container" "release" "bare")
    cargo run -p qdboot --release -- build --board boards/container.toml --distro distros/bare.toml --out out-container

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
