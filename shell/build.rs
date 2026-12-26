//! Compiles the shaders, `src/quads.wgsl` and so on, to SPIR-V with naga: each entry point alone, as `main` of a
//! module of its own, `OUT_DIR/shaders/quads.vs_main.spv`. Qualcomm's driver makes no pipeline of a module that has
//! two fragment shaders.

use naga::{
    EntryPoint, Module,
    back::spv,
    compact::{KeepUnused, compact},
    valid::{Capabilities, ValidationFlags, Validator},
};
use std::{env, fs, path::PathBuf};

fn main() {
    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR")).join("shaders");
    // None is left of an entry point that is no more.
    if out.exists() {
        fs::remove_dir_all(&out).expect("clearing the shaders");
    }
    fs::create_dir_all(&out).expect("a folder for the shaders");
    for name in ["quads", "boxes", "world"] {
        let source = format!("src/{name}.wgsl");
        println!("cargo::rerun-if-changed={source}");
        let wgsl = fs::read_to_string(&source).expect("the shaders");
        let module = naga::front::wgsl::parse_str(&wgsl).unwrap_or_else(|e| panic!("{}", e.emit_to_string(&wgsl)));
        let valid = |module: &Module| {
            Validator::new(ValidationFlags::all(), Capabilities::IMMEDIATES)
                .validate(module)
                .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&wgsl)))
        };
        valid(&module);
        for entry in &module.entry_points {
            let main = EntryPoint { name: "main".into(), ..entry.clone() };
            let mut alone = Module { entry_points: vec![main], ..module.clone() };
            compact(&mut alone, KeepUnused::No);
            let words = spv::write_vec(&alone, &valid(&alone), &spv::Options::default(), None).expect("SPIR-V");
            let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
            fs::write(out.join(format!("{name}.{}.spv", entry.name)), bytes).expect("the SPIR-V");
        }
    }
}
