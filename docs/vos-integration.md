# qdos ↔ VOS integration design

**Status:** design captured, implementation **deferred** until VOS runtime-v2 stabilizes.
**Decision date:** 2026-07-23.

## Context

VOS (`~/src/virto/vos`) replaces the retired `bonzo`/`aipex` agent runtime (deleted
from qdos in commit `69ad27e`). VOS runs deterministic actors on a JAM-aligned RISC-V
PVM, replicated across nodes via CRDT/Raft, grouped into **spaces**. `vosx` is the
per-space node daemon.

qdos's role becomes the **OS layer that hosts a VOS node per space**: boot, hardware,
compositor/UI, IPC, and lifecycle supervision of the nodes. The user connects to one
or more spaces — usually a default **home space** for the household's devices, with
other spaces as separate instances.

## The decision

**Run one VOS node in-process per space, linking the `vos` crate directly.** No
shelling out to the `vosx` binary (`vosx` is binary-only — no `lib.rs` — and shelling
out violates the project's "never shell out, use kernel APIs or Rust crates only"
rule). The system daemon links `vos` and drives nodes in-process.

Tradeoff accepted: nodes share the daemon's address space (weakest cross-space
*process* isolation). Mitigations that make this acceptable:
- Actor code runs inside the **PVM sandbox** (deterministic, gas-metered) regardless.
- Each space's node owns its **own redb** and **own `node.key`**, so space *data* is
  separated by construction; only a compromised `vos` runtime would cross spaces.
- If stronger isolation is later needed for untrusted/internet spaces, an individual
  space can be moved to a sandboxed subprocess node without changing the client API
  (the seam below is backend-agnostic).

## What stays fixed — the client contract

The client-facing `aipe`/`space` API does **not** change. planet-aipe and ui/system
consume only these and are unaffected by the backend swap:
- Types: `system-api/src/msg/aipe.rs` (`aipe::Msg/Request/Response/Event`, `AipeInfo`,
  `AipeId`, `AipeStatus`) and `system-api/src/msg/space.rs`.
- Client traits: `system-api/src/api/aipe.rs` (`AipeApi`), `.../api/space.rs`.
- Topics: request on `aipe/request`; events on `aipe/created|removed|...` and per-aipe
  `aipe/{id}/log|exec|emit`. Clients subscribe `aipe/**`.

## Current seam (what gets rewritten)

One `AipeManager` actor exists **per space** (`SpaceHandle.aipes`,
`system/src/space/mod.rs:148`), scoped to that space's local broker. The entire
backend coupling is three things:

1. `sandbox::spawn(id, volume) -> SandboxHandle` — `system/src/sandbox.rs` (whole file).
   Currently spawns `/usr/bin/aipex` over a `UnixStream` socketpair.
2. The lazy-start/resolve/dispatch block in `AipeManager::exec`
   (`system/src/aipe.rs:250–326`).
3. `aipex_relay(id, handle, cmd_rx, broker)` (`system/src/aipe.rs:522–683`) — forwards
   `DaemonCmd`↔`AipexEvt` and translates backend events into the stable `aipe::Event`
   broker publishes.

Backend protocol (to be replaced): `system-api/src/msg/aipex.rs` (`DaemonCmd`,
`AipexEvt`, `ResolvedWireStage`, `AsyncOp`), gated by the `aipex` cargo feature.

Backend-agnostic and **kept**: the CRUD/skills/tasks/log/meta handlers and the
envelope dispatcher in `aipe.rs`, `SpaceRegistry`/`BrokerTable`/`SpaceHandle`
(`system/src/space/mod.rs`), `SpaceBroker` (`.../space/broker.rs`), `MachineAdapter`,
`system-api/src/pipeline.rs` (`parse`, `Stage`).

## VOS integration surface (the `vos` crate)

`vos` is the real library (`vos/src/lib.rs`); `vosx` is only a binary built on it.
In-process entry points (from `vosx/src/commands/space/up.rs`, `.../client.rs`):

- `vos::node::VosNode` — `with_prefix`, `with_program_blobs_dir`, `register_at_id` /
  `register`, `attach_network`, `run_forever_with`, `shutdown_handle`, `collect`,
  `invoke_with_timeout`, `set_operator_signer`.
- `vos::node::{AgentConfig, Consistency, REGISTRY_AGENT_NAME}`; registry at the
  well-known `ServiceId::REGISTRY` with `Consistency::Crdt`.
- `vos::network::{Network, NetworkConfig, derive_node_prefix}` — TCP+Noise+Yamux
  libp2p; default listen `/ip4/127.0.0.1/tcp/0`. Set `VOSX_DISABLE_MDNS=1` on a
  multi-tenant host.
- `vos::registry::RegistryRef` — typed client for programs/agents/install/publish/
  invites; works against any `Invoker` including a local `VosNode`.
- `vos::{block_on, Encode, Decode}`, `vos::value::{Msg, Value, Args}`.
- Host features: `vos = { features = ["std","http","storage","network"] }`.

Space identity: `space_id = blake2b(genesis DAG root)`. First boot applies a banked
**recipe** (TOML) at genesis; joining an existing space uses a `vos1…` invite token.
Data root today: `~/.local/share/vosx/<space_id>/` — qdos will relocate this under its
own per-space storage (H3 cell → data dir).

Note: embedding pulls `grey-transpiler` (`link_elf`, ELF→PVM) back into qdos
transitively via `vos` — the same grey fork the deleted `aipex` used (see
`reference_grey_fork` in memory). This is expected.

## Concept mapping

| qdos (aipe model) | VOS |
|---|---|
| space (H3 res12 cell) + its `AipeManager` | one **in-process `VosNode`** per space, 1:1 |
| aipe (agent) | a **vos installed agent** in the space's node (`register`/registry install) |
| `exec(nushell pipeline of skills)` | invoke agent method(s), or drive `support/vos-shell` (VOS's sandboxed nushell engine) |
| skill (riscv32 PVM blob) | vos **actor/program** (`#[actor]`, riscv64 PVM) in the registry |
| live `aipe/{id}/log\|exec\|emit` push events | **no VOS push bus** — see open question below |

## Target architecture

- Replace `AipeManager`'s per-aipe process model with a **per-space in-process
  `VosNode`**. `AipeManager` (or a new `VosSupervisor` sub-actor) owns the node, drives
  it as a non-blocking task (not `run_forever` blocking), and holds a local `Invoker`.
- `create_aipe` → register/install an agent into the space's node (deterministic
  `ServiceId`, persisted redb).
- `exec` → `invoke_with_timeout` against the local node (no libp2p hop for same-space
  calls — `VosNode::invoke` routes locally first), still emitting the identical
  `aipe::Event` set on the space-local broker.
- Delete `sandbox.rs`, `msg/aipex.rs`, the `aipex` feature, `aipex_relay`, and the dead
  `AsyncOp`/`Shutdown`/`Ping` paths.

## Open questions (resolve when implementing)

1. **Executor coexistence.** qdos runs tokio + kameo; `vos` exposes `block_on` and a
   `run_forever_with` drive loop. Confirm how a `VosNode` is pumped from inside a kameo
   actor without blocking the tokio reactor (dedicated task? `vos` runtime handle?).
2. **No push events.** planet-aipe expects live `aipe/{id}/log` streaming. VOS clients
   poll (`#[msg(job)]` streams) or observe CRDT convergence. Options: (a) poll a job and
   republish as `LogAppended`; (b) have agents log to a CRDT the local node observes on
   convergence; (c) add a small vos event/subscribe extension. **(b) or a vos-side event
   hook preferred** — avoids polling in the daemon.
3. **Exec semantics.** Confirm `support/vos-shell` can run the skill-pipeline shape that
   `aipe::exec` + `system-api/pipeline.rs` produce, or map pipelines to sequential
   agent invokes.
4. **Lifecycle gaps to close** (pre-existing): the backend child is not killed on
   `delete_aipe` today; `ContainerManager::allocate` (`system/src/container.rs:82`) has
   no caller. Decide whether in-process nodes need `ContainerManager` at all.
5. **Storage location.** Map per-space `VosNode` data dirs onto qdos's H3-cell storage
   layout instead of `~/.local/share/vosx/`.
6. **Operator identity.** Where qdos stores the shared operator key
   (`set_operator_signer`) vs. per-space `node.key`.

## Phased plan (deferred)

Gated on VOS runtime-v2 stabilizing (`docs/runtime-v2.md` in the vos repo — the
production node still runs a legacy native journal executor while v2 lands; build
against the v2 contracts as the target).

- **P0 — spike (optional, de-risk):** home space → one in-process `VosNode` → install
  one agent → `invoke` → emit the stable `aipe::Event` set to the broker. Answers open
  questions 1–3.
- **P1 — backend swap:** implement `VosSupervisor` behind the 3-function seam; keep the
  `aipe`/`space` client API byte-for-byte. planet-aipe/ui-system untouched.
- **P2 — remove aipex remnants:** delete `sandbox.rs`, `msg/aipex.rs`, the `aipex`
  feature, `aipex_relay`.
- **P3 — spaces & networking:** recipes/genesis for the home space, invite-token join
  for external spaces, listen-addr/mDNS policy for a multi-tenant host.

## References

- qdos seam: `system/src/aipe.rs`, `system/src/sandbox.rs`, `system-api/src/msg/aipex.rs`,
  `system-api/src/msg/aipe.rs`, `system/src/space/mod.rs`.
- vos surface: `vos/src/node.rs`, `vos/src/network/{mod,wire,codec}.rs`,
  `vos/src/registry.rs`, `vos/vos-macros/src/lib.rs`.
- vosx boot/control (reference for the in-process reimplementation):
  `vosx/src/commands/space/{up,client,endpoint,down}.rs`, `vosx/src/paths.rs`.
- vos docs: `docs/{runtime-v2,replication,extensions,architecture}.md`.
