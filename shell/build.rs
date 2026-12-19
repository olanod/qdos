//! Compiles the shaders, `src/quads.wgsl` and `src/boxes.wgsl`, to SPIR-V with naga:
//! `OUT_DIR/quads.spv` and `OUT_DIR/boxes.spv`.

use naga::{
    back::spv,
    valid::{Capabilities, ValidationFlags, Validator},
};
use std::{env, fs, path::Path};

fn main() {
    for name in ["quads", "boxes"] {
        let source = format!("src/{name}.wgsl");
        println!("cargo::rerun-if-changed={source}");
        let wgsl = fs::read_to_string(&source).expect("the shaders");
        let module = naga::front::wgsl::parse_str(&wgsl).unwrap_or_else(|e| panic!("{}", e.emit_to_string(&wgsl)));
        let info = Validator::new(ValidationFlags::all(), Capabilities::IMMEDIATES)
            .validate(&module)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&wgsl)));
        let words = spv::write_vec(&module, &info, &spv::Options::default(), None).expect("SPIR-V");
        let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
        let out = Path::new(&env::var("OUT_DIR").expect("OUT_DIR")).join(format!("{name}.spv"));
        fs::write(out, bytes).expect("the SPIR-V");
    }
}
