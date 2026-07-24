# VOS PVM fixtures

Pre-transpiled canonical PVM program blobs (`b"JAR"` magic) for the P0 vos-spike
integration tests (`system-tests/tests/vos_spike.rs`, `vos_genesis.rs`). Checked in
so qdos needs no `grey-transpiler` dependency and no riscv toolchain to run tests.

| file | source | bytes |
|---|---|---|
| `math.pvm` | `~/src/virto/vos/examples/actors/math` (methods `add(a,b)->u64`, `multiply(a,b)->u64`) | 364,872 |
| `space-registry.pvm` | `~/src/virto/vos/vosx/blobs/space_registry.elf` (checked into the vos repo) | 797,823 |

## Provenance

- vos repo commit: `70066e520d85d62a7d5e9c833462860ca759526d`
- grey-transpiler (jar repo) rev: `66065e3808d43d86b3506ee2e79d8ee6768caa16`
  (must match `[workspace.dependencies]` in the vos repo's root `Cargo.toml`)

## Regeneration

Regenerate whenever vos bumps the pinned jar revision (a vos bump that breaks these
tests is the runtime-v2 drift canary doing its job):

```sh
# 1. Build the math actor ELF (self-contained toolchain config in the actor crate)
cd ~/src/virto/vos/examples/actors/math && cargo actor

# 2. Transpile both ELFs (update the rev in the script first if vos bumped it)
cd ~/src/me/qdos
cargo -Zscript scripts/regen-vos-fixtures.rs \
  ~/src/virto/vos/examples/actors/math/target/riscv64em-javm/release/math.elf \
  system-tests/fixtures/vos/math.pvm
cargo -Zscript scripts/regen-vos-fixtures.rs \
  ~/src/virto/vos/vosx/blobs/space_registry.elf \
  system-tests/fixtures/vos/space-registry.pvm
```

Then update the table and provenance hashes above.
