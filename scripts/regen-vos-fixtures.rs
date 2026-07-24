#!/usr/bin/env -S cargo -Zscript
---
[package]
edition = "2024"

[dependencies]
grey-transpiler = { git = "https://github.com/olanod/jar.git", rev = "66065e3808d43d86b3506ee2e79d8ee6768caa16" }
---

//! Regenerate the checked-in canonical PVM fixtures in `system-tests/fixtures/vos/`.
//!
//! The grey-transpiler revision above must match the `[workspace.dependencies]`
//! pin in the vos repo (`~/src/virto/vos/Cargo.toml`); regenerate the fixtures
//! whenever vos bumps it. See `system-tests/fixtures/vos/README.md` for the
//! source ELFs.
//!
//! Usage: ./scripts/regen-vos-fixtures.rs <input.elf> <output.pvm>

fn main() {
    let mut args = std::env::args().skip(1);
    let (input, output) = match (args.next(), args.next()) {
        (Some(i), Some(o)) => (i, o),
        _ => {
            eprintln!("usage: regen-vos-fixtures.rs <input.elf> <output.pvm>");
            std::process::exit(2);
        }
    };
    let elf = std::fs::read(&input).expect("read input ELF");
    let pvm = grey_transpiler::link_elf(&elf).expect("transpile ELF -> PVM");
    assert!(pvm.starts_with(b"JAR"), "output is not a canonical JAR blob");
    std::fs::write(&output, &pvm).expect("write output PVM");
    println!("{input} -> {output} ({} bytes)", pvm.len());
}
