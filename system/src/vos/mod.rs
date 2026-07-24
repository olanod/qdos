//! In-process VOS node hosting — the P0 spike of the qdos↔VOS integration
//! (`docs/vos-integration.md`).
//!
//! One `VosSpaceNode` runs per space: a `vos::node::VosNode` driven on a
//! dedicated OS thread (`run_forever_with` blocks), with cross-thread access via
//! `InvokeHandle` and an `on_tick` command channel, emitting the stable
//! `aipe::Event` set on the space-local broker. Not yet wired into
//! `AipeManager`/`create_handle` — that is P1; for now the module is exercised by
//! `system-tests/tests/{vos_spike,vos_genesis}.rs`.

mod events;
mod genesis;
mod identity;
mod supervisor;

pub use genesis::{
    MintedSpace, derive_space_id, mint_space, read_genesis_root, registry_replication_id,
};
pub use identity::{NodeKey, OperatorKey, derive_node_prefix};
pub use supervisor::{
    AgentSummary, BootMode, InitialAgent, VosError, VosSpaceConfig, VosSpaceNode,
};
