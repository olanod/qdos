//! RISC-V ELF → PVM bytecode transpilation.
//!
//! Wraps `grey_transpiler::transpile_elf` for use by the CLI and other consumers.
//! Skills are authored as Rust `no_std` crates targeting `riscv32em-unknown-none-elf`,
//! then transpiled to PVM bytecode at install time (or on-the-fly for development).

pub use grey_transpiler::TranspileError;

/// Transpile a RISC-V ELF binary into a PVM bytecode blob.
///
/// The resulting blob can be passed to `loader::load_skill()` to initialize a PVM instance.
pub fn transpile_elf(elf_data: &[u8]) -> Result<Vec<u8>, TranspileError> {
    grey_transpiler::transpile_elf(elf_data)
}
