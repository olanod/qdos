# space — Per-Space Messaging and Registry

Every space is a private shared network. Each space gets its own message broker
that bridges to gossipsub for multi-device sync. There is no local/remote
distinction — actors publish and subscribe on their space's broker and messages
reach all peers transparently.

## Module Structure

```
space/
  mod.rs      — SpaceRegistry actor, BrokerTable, SpaceHandle
  broker.rs   — SpaceBroker, BrokerEcho
```

## Two Domains

The system has two messaging domains with a clear boundary:

```
Machine Domain (local-only)              Space Domain (shared, syncs)
┌────────────────────────────┐    ┌──────────────────────────────────┐
│ Global Broker              │    │ SpaceRegistry                    │
│  ├─ Devices (hw probe)     │    │  ├─ home: SpaceHandle            │
│  ├─ Display, Storage       │    │  │   ├─ SpaceBroker              │
│  ├─ NetworkManager         │    │  │   │   ├─ local Broker         │
│  ├─ ContainerManager       │    │  │   │   ├─ BrokerEcho → global  │
│  └─ Compositor             │    │  │   │   └─ BrokerEcho → gossip  │
│                            │    │  │   └─ AipeManager              │
│                            │    │  ├─ work: SpaceHandle            │
│                            │    │  │   └─ ...                      │
│                            │    │  └─ ...                          │
└────────────────────────────┘    └──────────────────────────────────┘
```

**Machine domain**: hardware, containers, compositor, networking. Tied to the
physical device. Uses the global `Broker<Envelope>`.

**Space domain**: aipes, documents, settings. Each space gets a `SpaceBroker`
wrapping a local kameo `Broker<Envelope>` plus a gossipsub bridge. Messages
published locally forward to gossipsub; messages from gossipsub inject locally.

## Key Types

### BrokerTable

Shared lookup: `H3Cell → ActorRef<Broker<Envelope>>`. Thread-safe
(`Arc<RwLock>`). Populated by SpaceRegistry on space create/delete, read by
IpcBridge to route `SetContext` requests.

```rust
broker_table.get(&cell)    // → Option<ActorRef<Broker<Envelope>>>
broker_table.home()        // → home space's broker
broker_table.home_cell()   // → home space's H3Cell
```

### SpaceBroker

Per-space broker wrapping a local `Broker<Envelope>` instance. On construction:

1. Spawns a local `Broker<Envelope>`
2. Spawns a `BrokerEcho` actor subscribed to `**` on the local broker
3. If swarm is available, subscribes to the gossipsub topic `qdos/space/{cell}`

```rust
let sb = SpaceBroker::new(cell, global_broker, Some(swarm_tx));
sb.publish("aipe/created", envelope).await;  // → local + echo to global + gossipsub
sb.local()  // raw broker ref for direct Subscribe/Publish
```

### BrokerEcho

Subscribes to all topics (`**`) on a space's local broker and:

- **Forwards events to the global broker** — so machine-domain actors and
  non-contexted IPC clients can see space events (e.g. `aipe/created`)
- **Skips `/request` topics** — requests stay on the local broker and are
  handled directly by per-space actors (AipeManager), avoiding O(n) fan-out
  across all spaces
- **Forwards everything to gossipsub** — all topics (including requests) are
  broadcast to remote peers on the same space

### SpaceRegistry

Kameo actor managing all spaces. Handles `space/*` requests (Create, Update,
Get, List, Delete) from the global broker. Each space gets a `SpaceHandle`:

```rust
pub struct SpaceHandle {
    pub info: space::SpaceInfo,    // metadata (cell, region, kind, layers)
    pub broker: SpaceBroker,       // local broker + gossipsub bridge
    pub aipes: ActorRef<AipeManager>,  // per-space aipe lifecycle
}
```

**On boot:**
1. Load persisted spaces from `/qdos/spaces.bin` (rkyv)
2. Create SpaceBroker + AipeManager for each
3. Register all brokers in BrokerTable
4. If no home space exists, create one with a random res-12 H3 cell
5. After 3s delay, publish `space/announce` to each space's local broker
   (propagates to gossipsub for peer discovery)

**On space create:** validates res-12 cell, creates SpaceHandle, registers in
BrokerTable, persists, publishes `space/created` event.

**On space delete:** removes from BrokerTable, stops AipeManager, persists,
publishes `space/removed` event. Home space cannot be deleted.

## IPC Context Routing

IPC clients call `SetContext { space: H3Cell }` to route subsequent messages to
a specific space's local broker. Without SetContext, messages go to the global
broker.

```
Client                  ClientProxy             BrokerTable        SpaceBroker
  │─ SetContext{cell} ─→│── get(cell) ──────────→│                    │
  │                     │←─ Some(broker_ref) ────│                    │
  │                     │  active_broker = broker_ref                 │
  │←─ ContextSet ──────│                                             │
  │                     │                                             │
  │─ Subscribe ────────→│── Subscribe ──────────────────────────────→│
  │←─ Ack ─────────────│                                             │
  │                     │                                             │
  │─ Publish(request) ─→│── Publish ───────────────────────────────→│
  │                     │                              AipeManager ←─│
  │←─ Delivery(resp) ──│←───────────────────────────────────────────│
```

This eliminates O(n) fan-out: requests hit only the target space's AipeManager
instead of every AipeManager filtering by space cell.

## Gossipsub Integration

Each SpaceBroker maps to a gossipsub topic: `qdos/space/{cell:016x}`.

- **Outbound**: BrokerEcho serializes envelopes with rkyv and sends via
  `SwarmCmd::Publish` to the p2p swarm task
- **Inbound**: The swarm task deserializes received gossipsub messages and
  publishes them to the global broker with the original topic
- **Discovery**: mDNS discovers peers on the LAN; peers sharing a space cell
  subscribe to the same gossipsub topic

## MachineAdapter

Bridges machine-domain events from the global broker into the home space's
local broker. Subscribes to `device/**`, `display/**`, `network/**`,
`storage/**`, `machine/**`, and `system/**` on the global broker. When an
event matches, it's republished to the home space's local broker so UI clients
see hardware state through a single space subscription.

Defined in `system/src/machine_adapter.rs`, not in the space module, since it
belongs to the machine domain side of the bridge.

## Testing

Unit tests cover the core integration points:

- `space::broker::tests` — BrokerEcho forwards events, skips request topics
- `space::tests` — BrokerTable CRUD/home, scoped aipe routing (two spaces,
  request reaches only the target)
- `ipc::tests` — SetContext routing, unknown space error, no-context fallback,
  full vertical (IPC → SetContext → Create → AipeManager → response back)
- `just p2p_test` — two containers on a shared network, verifies mDNS discovery
  and gossipsub message exchange
