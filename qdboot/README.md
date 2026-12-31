# qdboot

`qdboot` creates bootable qdOS disk images. It fetches the Alpine Linux
packages a board needs, packs the system binary into an initrd, and produces a
single `.img` file that can be flashed to an SD card or booted in QEMU.

## Usage

From the repository's root:

```sh
# Pick a board and pack its image into out/, guided
cargo run -p qdboot

# The same for a script: pack what `just binaries qemu-x86` built
# (`just install qemu-x86` does both)
cargo run -p qdboot -- build --board boards/qemu-x86.toml --distro distros/dev.toml --bundle-pub keys/dev.pub

# Write it to the card in this PC's reader (name the disk, such as sdb, if there are several)
cargo run -p qdboot -- write out/qdos-a7z.img

# Pin the board's packages to what the signed index offers now
cargo run -p qdboot -- lock --board boards/qemu-x86.toml

# Put the files of a list into a folder, unless they are there: the models that hear, say.
# A list is `[[file]]` entries, as a board has them (below)
cargo run -p qdboot -- fetch voice/models.toml target/models
```

An image is a board and a distro. It carries the daemon at `/init`, each app the distro
names at `/apps/<name>` with their manifest at `/etc/qdos/apps`, and the companion
process at `/companion`, the Wi-Fi process at `/wifi` and the MCU's firmware if the board does, all as `just binaries
<board> [<cargo profile>] [<distro>]` builds them (`build` takes `--cargo-profile`,
`release` by default). The guided build shows which are built.
`--bundle-pub <file>` is the key the image takes updates signed with; without it the
image takes none. `--bundle-key <file> --bundle-version <n>` also writes the update
bundle of the image's slot next to it (`out/<image name>.bundle`), for board
`<profile name>` at version `n`, signed with the SLH-DSA-SHA2-256s secret key whose
128 raw bytes are in the file, as `qdboot keygen <path>` writes it. No recipe passes
them. The output directory is emptied first, unless it holds files qdboot did not
write.

`write` shows what is on the card and asks before it writes. On a card larger than the image
`data` gets all but the end, which is for `models`. A card of an earlier image keeps its
`data`, so all else can be written anew without losing anything; `--empty` empties it too.
For the system its files are gone then, but many can still be read from the card with other
tools: don't rely on it before you give a card away.
Any other card loses all it holds, and then the disk's name has to be typed. Only what
differs is written, and all is read back. If it is cut short, the card doesn't start, but it
keeps its `data`: write it again. UDisks2 opens the disk, so no root is needed; a file takes
the place of a disk if one is named.

A `qdboot` from before `data` got the whole card doesn't recognise such a card: it says that
nothing is kept, and erases it once the disk's name is typed. Write it only with a newer one.

## Boards

A board is a profile in `boards/<name>.toml`, what the hardware needs: architecture,
the daemon's Rust target and features, the companion MCU's USB id
(`companion`) and firmware (`companion_firmware`), whether it has Wi-Fi (`wifi`), the Alpine release branch, the
packages, the libraries apps linked against Alpine's musl link and load
(`libraries`), the kernel modules the daemon loads, packages from postmarketOS
(`[postmarketos]`) or Debian (`[debian]`, Radxa's U-Boot for the A7Z), files fetched
by URL, and the boot section (image name, kernel, device tree, command line, first
partition, firmware blob, bootloader file, U-Boot environment). The container profile
has no boot section and is packed as a directory.

A file fetched by URL, over HTTPS, is pinned by its size and SHA-256 in the profile,
which are all that vouches for it, and is cached by that hash:

```toml
# A gzip tar whose files are all below one top directory, such as a kernel
# release's linux-1.0/. It is taken as a Debian package is, with that directory
# as its root: only the kernel (`boot.kernel`, which may sit at that root, as
# `Image` does), the device tree and the selected modules are packed.
[[tarball]]
url = "https://host/linux-1.0.tar.gz"
size = 119765093   # bytes
sha256 = "…"

# A file the initrd carries as it is, at a path it has nothing else at, such as a
# GPU's firmware.
[[file]]
url = "https://host/gpu.fw"
size = 131072
sha256 = "…"
path = "lib/firmware/vendor/gpu.fw"
```

A download that breaks off is kept, and goes on from there, in the next run too.

The device tree is a file of the kernel package (`dtb`), or one beside the profile
(`dtb_file`), taken as it is.

`modules` is required with a boot section. Its order is the load order, each
module after what it depends on. The initrd holds exactly those, unpacked, as
`lib/modules/<name>.ko`, and `lib/modules/order` names them in load order. A module
of `modules` built apart is packed in place of the package's, once it matches its pin
and the package module's `vermagic`:

```toml
[module_file.foo]
file = "../target/foo.ko"   # relative to the profile
sha256 = "…"
recipe = "foo_module"       # the justfile recipe that builds it; `just binaries`
                            # runs it when the file is missing
```

A module the package hasn't, such as a driver from outside the kernel's tree, has the same
keys under `[extra_module.foo]`. It is loaded after the modules that its own `depends`
names (`modinfo`), which the kernel's build fills in only from that kernel's
`Module.symvers`: build it with that file, and without `KBUILD_MODPOST_WARN`, or it is
loaded too early and fails on the board.

A file of the `libraries` is replaced the same way, by its path in the initrd:

```toml
[library_file."usr/lib/libfoo.so"]
file = "../target/libfoo.so"
sha256 = "…"
recipe = "foo_library"
```

Next to it, `boards/<name>.lock` pins every package to a version, size and
SHA-256. A build uses exactly what the lock names, from the cache or the
mirror, and never reads the index. `qdboot lock` is the only command that reads
the index: it verifies its signature, checks each package against it and
rewrites the lock. Commit the lock.

The Librem 5's U-Boot comes from postmarketOS, whose signing key is not pinned,
so that board cannot be locked.

## Distros

A distro is a profile in `distros/<name>.toml`, which apps run on any board and what
each may use:

```toml
[app.granted]
package = "qdos-user-test"            # the cargo package of its program
grants = ["display", "input", "power"]
conduits = ["other"]                  # a conduit between granted and other

[app.other]
package = "qdos-user-test"
grants = []
optional = true
```

An app's name is up to 32 of `a-z`, `0-9` and `-`, from a letter. The grants are
those of the table in [docs/how-it-works.md](../docs/how-it-works.md), "Grants", which says too
which of them only one app may hold. An app with `world` or `say` needs a conduit to the shell.
An app runs as a user whose number follows from its name: two names with one number are
refused, and an app renamed starts with an empty folder.
An app is essential unless it says `optional = true`: an update's trial (`qd.trial`)
commits only once every essential app has said it is ready, and one that fails
before rolls the update back. Two apps have a conduit between them if either names the other in `conduits`
(`qdos::apps`, "Conduits"); one to an unknown app, or to itself, is refused.

The image's logo, which the shell shows alone on black before all else, is a file that the profile names
before its first `[app.…]`, relative to its directory: `logo = "logo.png"`. It is a PNG of 8 bits a channel, not
interlaced, clear around its shape or black, of at most 4096 pixels a side and 4 million in all. It shows in its own
size on a screen 2160 pixels high, and half as large on one of 1080; with sides that four divides it is sharp on both.
Without one the screen stays dark meanwhile.

`memory_gib = 8`, there too, is for an image for one board whose memory is known: the board's first stage then
doesn't search for it, which saves 13 s of each start on the A7Z. **On a board with other memory such a card
starts wrongly or not at all.** It was tested on one board with 8 GB; one with 8 GB in another layout may not start
either. The build refuses a size, a firmware or a board that this wasn't tested with (`[boot.known_memory]` in the
board's profile). An update doesn't change the first stage: write the card anew to get this, or to be rid of it.

An app is built with eyra for the board's `rust_target`, unless it says
`musl = true`, to load a C library: then it is built for the musl target of the
board's architecture, linked dynamically against the musl of the board's
`libraries`, and the image carries their `lib/` and `usr/lib/`.
`qdboot sysroot --board <profile>` unpacks them into `target/sysroot/<board>` to link
with, and `just build_musl` builds such an app.

An app built elsewhere names its program's file, `program = "<path>"`, in place of a
`package`: the path is relative to the profile's directory, the file an ELF program for
the board's architecture, linked statically, or with `musl = true` against those
libraries. Its distro can be kept elsewhere too, by its path from the repository's
root: `just install a7z release ../app/distro.toml`.

The licences an app's program must ship with, such as that of a font it draws with,
are files it names in `licences`: the image carries each at `/usr/share/licenses/<name>/`,
by its file name. A path is relative to the profile's directory, as `program` is, or, if it
names a directory, to the root of this source tree. So a distro kept elsewhere can name its
own licences and those of qdos:

```toml
licences = ["LICENSE", "../fonts/OFL.txt", "support/s4-conduit/AGPL-3.0.txt"]
```

`LICENSE`, a bare name, is always the one beside the profile, never that of qdos, and a path
with `..` is looked for only from there too; an absolute one is refused. The build stops if a
file isn't there, or is in both places, or if an app names two with the same file name.

The folder with the sounds of what an app always says is named in `sounds`, relative to the profile's directory:
`just renders` makes them, and the image carries them at `/usr/share/sounds`.

The models an app reads, too large for the initrd, are in a list that it names in
`models`, such as `voice/models.toml`: files pinned as a board's `[[file]]` are, and the
texts of their `licences`, found by the same rule, from the list's directory or this tree. The
image has them on a partition of their own of 512 MiB (`write` puts it at the card's end, where
there is more room), which every app can read at `/models`.
A build downloads what the cache lacks. An update doesn't bring models: `write` does, and
keeps `data`. The board's kernel needs FAT: `vfat`, `nls_cp437` and `nls_utf8` in `modules`,
unless it has them built in. A distro that packs `voice` without this line builds, but
dictation says that speech isn't set up; without that of `speaker` no text is said aloud.

`dev` runs the development stand-in `qdos-user-test` as the essential app `test`;
`bare` runs the base system alone. `shell` runs the shell, linked against musl to load
Mesa's Vulkan driver, with the display and the GPU, beside the stand-in with neither:
on the A7Z, `just install a7z release shell`.

## Output

- **Hardware targets**: `out/<image>` — raw GPT disk image, laid out as in
  [docs/how-it-works.md](../docs/how-it-works.md), "The image"
  - `boot`: FAT32 holding `boot.scr`, the U-Boot script that picks a slot, and on a
    board with `[boot.uboot_env]` (the A7Z) `uboot.env`, U-Boot's environment
  - `state1`, `state2`: the two raw copies of the boot state
  - `slot-a`, `slot-b`: FAT32 holding `Image` (in gzip with `compressed_kernel`),
    `initrd` (in zstd), `cmdline` and the board's `dtb`; both get the same bytes
  - `data`: btrfs labelled `qdos`, empty: the root filesystem, which the daemon finds by
    the partition's UUID and mounts at `/qdos`
  - `models`, of a distro that names models: FAT32 holding them and their licences
- `out/direct.cmdline`: `qd.root=<the data partition's UUID>`, the argument the boot
  script adds and a direct kernel boot (`just run`, the smoke tests) has to pass itself
- `out/<image stem>.bundle`, only with `--bundle-key` and `--bundle-version`: the signed
  update bundle of the slot, the same bytes as `slot-a` up to its last used block
- A board's `bootloader` file, if it names one, is copied next to the image
  (`out/u-boot.bin` for the aarch64 QEMU board)
- **Container**: a directory with an OCI-compatible rootfs (`out-container/` from
  `just rc`)

## No external tools

All disk formatting is pure Rust — no `sgdisk`, `mkfs.fat`, `mkfs.btrfs`,
`losetup`, `mount`, or `qemu-img` required.
