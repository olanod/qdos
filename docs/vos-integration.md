# qdos ↔ VOS integration design

> **Superseded (2026-12-02).** qdos no longer runs a VOS node in-process: a VOS light
> node will run as a separate, less-privileged process, and the in-process spike
> (`system/src/vos/`) was removed. Its identity/genesis code is in git history
> (commit `21bc445`). The VOS-side findings below (space_id collision per operator,
> DEBUG_WRITE sink) still apply.

**Status:** P0 spike **implemented** (2026-07-24, see "P0 spike results" below);
P1+ (backend swap) deferred until VOS runtime-v2 stabilizes.
**Decision date:** 2026-07-23.

## Context

VOS (`~/src/virto/vos`) replaces the retired `bonzo`/`aipex` agent runtime (deleted
from qdos in commit `5d01321`). VOS runs deterministic actors on a JAM-aligned RISC-V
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
  libp2p. `NetworkConfig::default()` is dial-only (empty listen list); the
  `/ip4/127.0.0.1/tcp/0` listen addr and `VOSX_DISABLE_MDNS` are vosx `up.rs`
  behavior, not the library's — qdos sets `NetworkConfig` fields directly. Note
  mDNS is always compiled in and broadcasting; the vosx env var only disables
  auto-dialing discovered peers.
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

## Embedding contract (verified against `vos/src/node.rs`, 2026-07-23)

- `run_forever_with` **blocks** (50 ms `recv_timeout` loop) — each space's node
  gets a dedicated OS thread, not a tokio task. `Network` needs nothing from the
  embedder: it spawns its own thread with an internal current-thread runtime.
- Cross-thread handles are the intended integration points: `invoke_handle()`
  (thread-safe, **local-only** sync invokes — exactly what same-space `exec`
  needs), `outbox_sender()` (envelope injection), `shutdown()` (safe from any
  thread, noticed within ~50 ms). The kameo supervisor holds these; the node
  owns its thread. Cost: ~2 threads per space (router + network).
- Post-boot mutation happens only via the `on_tick` callback — `create_aipe`
  after boot must queue registration through it. Caveat: a sync invoke from
  inside `on_tick` against an extension doing a plain `ctx.ask` deadlocks
  routing until the invoke timeout.
- Idle-exit: the router loop returns when every agent thread finishes — with zero
  live agents it returns **immediately**, before `on_tick` ever fires, so the first
  agent must be registered before the loop starts. The always-present registry agent
  keeps real nodes alive; the supervisor treats "loop returned" as a state, not a
  crash (P0: `VosSpaceNode::idle_exited()` captures the cause before teardown
  clobbers the shutdown flag).
- redb forbids two processes opening one store — the daemon is the sole owner of
  each space's data dir (this also reinforces the in-process decision).
  Consequence: the `vosx` CLI can inspect a live qdos-hosted space only as a
  libp2p client peer, which requires a listen addr; a no-listen local space is
  opaque to external tooling (see P3).
- `collect()` consumes the node — join-and-drain teardown, distinct from
  `shutdown()`.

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
  `VosNode`**. `AipeManager` (or a new `VosSupervisor` sub-actor) owns the node on a
  dedicated thread (`run_forever_with` blocks — see embedding contract) and holds the
  cross-thread handles (`invoke_handle`/`outbox_sender`/shutdown).
- `create_aipe` → register/install an agent into the space's node (deterministic
  `ServiceId`, persisted redb).
- `exec` → `invoke_with_timeout` against the local node (no libp2p hop for same-space
  calls — `VosNode::invoke` routes locally first), still emitting the identical
  `aipe::Event` set on the space-local broker.
- Delete `sandbox.rs`, `msg/aipex.rs`, the `aipex` feature, `aipex_relay`, and the dead
  `AsyncOp`/`Shutdown`/`Ping` paths.

## Open questions (resolve when implementing)

1. **Executor coexistence — answered empirically (P0).** Dedicated thread per node
   (`system/src/vos/supervisor.rs`); async side holds `InvokeHandle` (via
   `spawn_blocking`) + an `on_tick`-drained command channel; registry sync-invokes
   from `on_tick` (the contract-safe PVM-actor case) verified by the reconcile pass;
   idle-exit and restart-over-persisted-redb proven
   (`vos_spike.rs::{idle_exit_is_a_state_not_a_crash,bare_restart_reuses_redb}`).
2. **No push events — confirmed, and worse for logs than assumed.** Actor `log::*`
   output is a raw **fd-2 write** in the DEBUG_WRITE hostcall handler
   (`vos/src/runtime.rs:1537`) — it bypasses the host `log`/`tracing` facades
   entirely and carries no service id (`vos_spike.rs::log_capture_experiment`).
   Polling (a) and CRDT-observation (b) both stay possible for *state*, but live
   `aipe/{id}/log` needs (c): **a host-installable DEBUG_WRITE sink callback
   carrying `svc_id`** — the smallest possible vos-side hook (the handler already
   has `svc_id` in scope). That is the P1 ask.
3. **Exec semantics — essentially answered.** `support/vos-shell` runs real nu-script
   (pipelines, `let`/`if`/`for`, `each`/`where`/`get` data builtins; fs/network/external
   commands compiled out) with actor messages as commands (`<agent> <method> <args>`) —
   a direct fit for the `aipe::exec` + `system-api/pipeline.rs` shape. Residual:
   confirm auth-gating integration via its `SpaceClient` trait (untouched in P0).
4. **Lifecycle gaps to close** (pre-existing): the backend child is not killed on
   `delete_aipe` today; `ContainerManager::allocate` (`system/src/container.rs:82`) has
   no caller. P0 datapoint: in-process nodes ran entirely without `ContainerManager`.
5. **Storage location.** Map per-space `VosNode` data dirs onto qdos's H3-cell storage
   layout instead of `~/.local/share/vosx/`. P0 proposal: `/qdos/spaces/<cell-hex>/vos/`
   (`VosSpaceConfig.data_dir` already parameterizes it; tests use temp dirs). Layout
   inside: `agents/{svc:08x}.redb`, `node.key`, `space_id`.
6. **Operator identity.** P0 proposal: daemon-wide `/qdos/operator_key` (raw 32-byte
   ed25519 seed, the `/qdos/p2p_key` precedent) + per-space `node.key` in the space
   dir — both via `vos::identity::{OperatorKey,NodeKey}::load_or_create`. Caveat for
   P3: vosx writes a protobuf-encoded `node.key`, qdos a raw seed — align if CLI
   tooling should ever peer in.

## Phased plan (deferred)

Gated on VOS runtime-v2 stabilizing (`docs/runtime-v2.md` in the vos repo — the
production node still runs a legacy native journal executor while v2 lands; build
against the v2 contracts as the target).

- **P0 — spike: DONE (2026-07-24).** See "P0 spike results" below. The test suite
  doubles as the canary for v2 contract drift — legacy host behavior is explicitly
  not evidence of v2 conformance, so re-run it on every vos bump.
- **P1 — backend swap:** implement `VosSupervisor` behind the 3-function seam; keep the
  `aipe`/`space` client API byte-for-byte. planet-aipe/ui-system untouched.
- **P2 — remove aipex remnants:** delete `sandbox.rs` (and `mod sandbox;` in
  `system/src/lib.rs:50`), `msg/aipex.rs` (and its gated re-exports at
  `system-api/src/lib.rs:15` and `system-api/src/msg/mod.rs:2`), the `aipex` feature
  (both the declaration in `system-api/Cargo.toml:18` and the enable in
  `system/Cargo.toml:26`), `aipex_relay`, the `AIPEX_BIN` const
  (`system/src/aipe.rs:22`), and the stale README mention.
- **P3 — spaces & networking:** recipes/genesis for the home space, invite-token join
  for external spaces, listen-addr/mDNS policy for a multi-tenant host. Decide whether
  local spaces always listen on loopback so `vosx` CLI tooling can peer in — otherwise
  a live space's store is uninspectable (sole redb ownership, see embedding contract).

## P0 spike results (2026-07-24)

Implemented: `system/src/vos/` (`VosSpaceNode` supervisor + `identity`, `genesis`,
`events`) behind the `vos` cargo feature — an optional path dep on
`../virto/vos/vos` with `["std","storage"]` only, keeping libp2p out of the graph.
Exercised by `system-tests/tests/{vos_spike,vos_genesis}.rs` (14 tests + 1 manual
experiment); PVM fixtures under `system-tests/fixtures/vos/` (regeneration:
`scripts/regen-vos-fixtures.rs`, pin discipline in the fixtures README). Not wired
into `AipeManager` — that is P1.

Findings, in decreasing order of consequence:

1. **`space_id` collides per operator.** `space_id` derives from the `seq == 0`
   `set_root(operator_peer)` commit's content-addressed CID, which includes neither
   the node key nor any nonce — the same operator minting two spaces gets the
   IDENTICAL `space_id` (different operators differ). Documented by
   `vos_genesis.rs::mint_space_id_stable_across_rederivation`. Blocks
   multi-space-per-operator (home + other spaces under one identity); needs
   distinguishing genesis input upstream in vos/vosx.
2. **vos's no-network build was broken** — one missing
   `#[cfg(all(feature = "network", feature = "storage"))]` on the async
   `forward_to_raft_leader` (vos `node.rs`; a doc-comment/attribute got separated
   from its fn by an inserted sibling). Fixed in the vos working tree
   (**uncommitted there — commit it upstream**). The combo is load-bearing for qdos:
   vos's libp2p 0.56 exact-pins `libp2p-swarm-derive =0.35.1` while qdos's libp2p
   0.54 pins `=0.35.0` — same 0.35 minor, so the two trees can never co-resolve in
   one lockfile; the no-network feature set is the only way to link vos at all
   without migrating qdos to libp2p 0.56.
3. **Live agent logs need a vos hook** (open question 2 above): DEBUG_WRITE →
   raw fd 2, no attribution. Ask: host-installable sink callback with `svc_id`.
4. **`gas_used` does not cross the invoke seam** (`ExecDone` emits 0) and
   **`Event::Emitted` has no vos analog** — both need vos-side surface if P1 wants
   them faithful.
5. **Invoke `None` is ambiguous** (timeout / no-route / disconnect) — collapsed into
   one `VosError::TimeoutOrNoRoute`; a typed error from vos would be nicer.
6. Toolchain skew is a non-issue: vos + the pinned jar crates build cleanly on
   qdos's `nightly-2026-03-05`. Registry catalog ops fail closed without the
   operator signer (`Status::Forbidden`) and ed25519-dalek keys interop with the
   registry's sign-on-relay/verify path. Reconcile-spawn, restart-respawn from the
   persisted catalog, idle-exit classification, and 500 ms shutdown grace all hold.

## References

- qdos seam: `system/src/aipe.rs`, `system/src/sandbox.rs`, `system-api/src/msg/aipex.rs`,
  `system-api/src/msg/aipe.rs`, `system/src/space/mod.rs`.
- vos surface: `vos/src/node.rs`, `vos/src/network/{mod,wire,codec}.rs`,
  `vos/src/registry.rs`, `vos/vos-macros/src/lib.rs`.
- vosx boot/control (reference for the in-process reimplementation):
  `vosx/src/commands/space/{up,client,endpoint,down}.rs`, `vosx/src/paths.rs`.
- vos docs: `docs/{runtime-v2,replication,extensions,architecture}.md`.
