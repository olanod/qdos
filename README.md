# qdos

A small, personal operating system in Rust: a Linux kernel, and above it our own programs,
without a command line or a package manager. One of them starts the machine, manages the hardware and
runs the apps, which get no more than they are granted. It isn't a distro, but a playground for other
ways to use a computer.

It is made for a handheld "remote": a small aarch64 board (the Radxa Cubie A7Z) that drives
display glasses with a 3D interface, and beside it a microcontroller with a screen of its own.

- How it works: [docs/how-it-works.md](docs/how-it-works.md)
- What is planned: the [issues](https://github.com/olanod/qdos/issues)
- How we work on it: [CLAUDE.md](CLAUDE.md)

## Try it

You need [rustup](https://rustup.rs), [just](https://just.systems), [nushell](https://www.nushell.sh)
and QEMU, on an x86 PC with KVM and a Vulkan driver. The first build fetches the kernel and the other
packages of an image.

| Recipe | Does |
|---|---|
| `just window` | shows the demo app in a window of this desktop, as the glasses would |
| `just hears`, `just says` | fetch the models that hear and speak, for `just window` too: `just says "Hello"` says it aloud |
| `just run` | builds an image and starts it in QEMU, with its console here (`ctrl-a x` quits) |
| `just test` | runs every test that needs no VM |
| `just smoke`, `just bootchain` | start images in QEMU and check how they run, restart and update |
| `just install a7z release shell` | builds the A7Z's image into `out/`, with the shell; other boards are in `boards/`, other sets of apps in `distros/` |
| `just write` | writes that image to a card in this PC's reader; it keeps the `data` of a card that has our image, any other card loses all, and it asks first |
| `just stick <bundle> <device> <size>` | writes an update, which `qdboot build --bundle-key` makes ([its README](qdboot/README.md)), to a USB stick; `<size>` is the stick's, in bytes, so that no other disk is written |
| `just console` | shows the A7Z's serial console |
| `just flash` | builds the microcontroller's firmware and writes it there |

What is for another machine needs more:

- `just bootchain`: QEMU for aarch64, `aarch64-linux-gnu-gcc`, and Rust's target `aarch64-unknown-linux-gnu`.
- `just flash`: the toolchain of [espup](https://github.com/esp-rs/espup), and `espflash`.
- `just install a7z`: both of these but QEMU, the target `aarch64-unknown-linux-musl` for the shell, and podman or
  docker, in which the drivers are built.

`just --list` has the others. The recipes build fast with the profile `quick`, and for hardware with
`release`.

## What is where

| Folder | Holds |
|---|---|
| `system` | the system process: hardware, network, updates and the apps |
| `qdos` | the crate that an app links to talk to the system |
| `shell` | the interface in the glasses |
| `window` | the same in a window of a desktop |
| `voice`, `speaker` | the apps that hear and speak for the shell |
| `companion`, `firmware` | the process that talks to the microcontroller, and what runs on that |
| `wifi` | the process that reads what access points send |
| `demo`, `stress`, `user-test` | an app to start from, one that draws a lot, and one for the tests |
| `qdboot` | builds images and writes them to cards ([its README](qdboot/README.md)) |
| `boards`, `distros` | what each board needs, and which apps an image has |
| `bench` | the A7Z on the desk: its console, and writing a stick |
| `system-tests` | tests that start images in QEMU |
| `support` | the crates that these share, each with its purpose at the top of its `lib.rs` |

## Licence

qdos is under the [GPL-3.0](LICENSE). Programs that link S4, such as the shell, are under the AGPL-3.0's
§13 as a whole ([docs/how-it-works.md](docs/how-it-works.md), "Conduits"). Fonts, models and lists of words
have terms of their own: each crate's `Cargo.toml` names its licence. The A7Z's image has the firmware
of its Wi-Fi chip too, which comes without terms from its maker: that is to be settled before an image
goes public ([#236](https://github.com/olanod/qdos/issues/236)).
