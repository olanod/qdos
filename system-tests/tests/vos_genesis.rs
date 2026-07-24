//! P0 vos-spike: identities and offline space genesis (Space-mode groundwork).
//!
//! Proves the vosx-internal reimplementations in `qdos_system::vos` — peer-id
//! shape, node-prefix derivation, and the genesis mint — against the real
//! registry PVM blob (`fixtures/vos/space-registry.pvm`).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use kameo::prelude::*;
use qdos_broker::{Broker, Policy, Subscribe};
use qdos_system::vos::{
    BootMode, MintedSpace, NodeKey, OperatorKey, VosError, VosSpaceConfig, VosSpaceNode,
    derive_node_prefix, derive_space_id, mint_space, read_genesis_root,
};
use qdos_system_api::msg::{H3Cell, aipe};
use qdos_system_api::{Envelope, Msg};
use tokio::sync::mpsc;
use tokio::time::timeout;
use vos::abi::service::ServiceId;
use vos::node::Consistency;
use vos::registry::{AUTH_ROLE_ADMIN, Status};
use vos::value::{Msg as VosMsg, Value};

static REGISTRY_PVM: &[u8] = include_bytes!("../fixtures/vos/space-registry.pvm");
static MATH_PVM: &[u8] = include_bytes!("../fixtures/vos/math.pvm");

const CELL: H3Cell = H3Cell(0x8c2_a100_89ab_cdef);

#[derive(Actor)]
struct EventSink(mpsc::UnboundedSender<(String, aipe::Event)>);

impl Message<Arc<Envelope>> for EventSink {
    type Reply = ();
    async fn handle(&mut self, msg: Arc<Envelope>, _ctx: &mut Context<Self, Self::Reply>) {
        let envelope = Arc::unwrap_or_clone(msg);
        if let Msg::Aipe(aipe::Msg::Event(event)) = envelope.msg {
            let _ = self.0.send((envelope.topic, event));
        }
    }
}

type Events = mpsc::UnboundedReceiver<(String, aipe::Event)>;

fn math_hash() -> [u8; 32] {
    vos::crypto::blake2b_hash(b"", &[MATH_PVM])
}

/// Mint a space in `dir` with fresh operator + node keys at the qdos
/// conventional paths.
fn mint_in(dir: &std::path::Path) -> (OperatorKey, MintedSpace) {
    let operator = OperatorKey::load_or_create(&dir.join("operator.key")).unwrap();
    let node_key = NodeKey::load_or_create(&dir.join("node.key")).unwrap();
    let minted = mint_space(dir, &operator, &node_key, REGISTRY_PVM.to_vec()).unwrap();
    (operator, minted)
}

async fn boot_space(
    dir: &std::path::Path,
    operator: Option<OperatorKey>,
    minted: MintedSpace,
    programs: HashMap<[u8; 32], Vec<u8>>,
) -> (VosSpaceNode, Events) {
    let broker = Broker::spawn(Broker::new());
    let (tx, rx) = mpsc::unbounded_channel();
    let sink = EventSink::spawn(EventSink(tx));
    broker
        .ask(Subscribe {
            pattern: "aipe/**".into(),
            recipient: sink.recipient(),
            policy: Policy::Reliable,
        })
        .await
        .unwrap();

    let mut cfg = VosSpaceConfig::new(
        CELL,
        dir.to_path_buf(),
        broker,
        BootMode::Space { registry_pvm: REGISTRY_PVM.to_vec(), operator, minted, programs },
    );
    cfg.reconcile_every = Duration::from_millis(100);
    let node = VosSpaceNode::boot(cfg).await.expect("boot space node");
    (node, rx)
}

/// Wait until a `Created` event announces `id` (reconcile-spawn latency).
async fn wait_created(events: &mut Events, id: ServiceId) {
    timeout(Duration::from_secs(5), async {
        loop {
            let (_, event) = events.recv().await.expect("event channel closed");
            if let aipe::Event::Created(info) = event
                && info.id.0 == id.0
            {
                return;
            }
        }
    })
    .await
    .expect("timed out waiting for Created");
}

#[test]
fn peer_id_round_trips_through_vos() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("op.key");
    let key = OperatorKey::load_or_create(&path).unwrap();

    let peer = key.peer_id_bytes();
    assert_eq!(peer.len(), 38);
    assert!(
        vos::registry::ed25519_pubkey_from_peer_id(&peer).is_some(),
        "peer id must parse as a libp2p ed25519 identity multihash"
    );

    // Same file loads the same identity.
    let again = OperatorKey::load_or_create(&path).unwrap();
    assert_eq!(again.peer_id_bytes(), peer);
}

#[test]
fn node_prefix_is_deterministic() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("node.key");
    let key = NodeKey::load_or_create(&path).unwrap();

    assert_eq!(key.prefix(), derive_node_prefix(&key.peer_id_bytes()));
    let again = NodeKey::load_or_create(&path).unwrap();
    assert_eq!(key.prefix(), again.prefix());
}

#[test]
fn mint_space_id_stable_across_rederivation() {
    let dir = tempfile::tempdir().unwrap();
    let operator = OperatorKey::load_or_create(&dir.path().join("operator.key")).unwrap();
    let node_key = NodeKey::load_or_create(&dir.path().join("node.key")).unwrap();

    let minted = mint_space(dir.path(), &operator, &node_key, REGISTRY_PVM.to_vec()).unwrap();
    assert_eq!(minted.node_prefix, node_key.prefix());

    // The registry redb exists and re-derivation lands on the same id.
    let db = dir.path().join("agents/00000000.redb");
    assert!(db.exists(), "registry redb missing after mint");
    let root = read_genesis_root(&db).unwrap();
    assert_eq!(root, minted.genesis_root);
    assert_eq!(derive_space_id(&root), minted.space_id);

    // P0 FINDING (2026-07-24): `space_id` is a pure function of the operator
    // identity. The `seq == 0` commit is `set_root(operator_peer)` and its
    // content-addressed CID includes neither the node key nor a nonce, so the
    // SAME operator minting a second space — even with a fresh node key —
    // derives the IDENTICAL space_id. Distinct spaces per operator need
    // distinguishing genesis input upstream (see docs/vos-integration.md).
    let dir2 = tempfile::tempdir().unwrap();
    let node_key2 = NodeKey::load_or_create(&dir2.path().join("node.key")).unwrap();
    let minted2 = mint_space(dir2.path(), &operator, &node_key2, REGISTRY_PVM.to_vec()).unwrap();
    assert_eq!(
        minted.space_id, minted2.space_id,
        "vos changed: space_id no longer collides for one operator — update the finding"
    );

    // A different operator does mint a different space.
    let dir3 = tempfile::tempdir().unwrap();
    let operator3 = OperatorKey::load_or_create(&dir3.path().join("operator.key")).unwrap();
    let node_key3 = NodeKey::load_or_create(&dir3.path().join("node.key")).unwrap();
    let minted3 = mint_space(dir3.path(), &operator3, &node_key3, REGISTRY_PVM.to_vec()).unwrap();
    assert_ne!(minted.space_id, minted3.space_id);
}

#[tokio::test(flavor = "multi_thread")]
async fn boot_after_mint_answers_registry_queries() {
    let dir = tempfile::tempdir().unwrap();
    let (operator, minted) = mint_in(dir.path());
    let operator_peer = minted.operator_peer.clone();

    let (node, _events) =
        boot_space(dir.path(), Some(operator), minted.clone(), HashMap::new()).await;
    assert_eq!(node.space_id(), Some(minted.space_id));

    // The registry restarts from its persisted CRDT state: the genesis
    // anchors are still there.
    let root = node.registry_root().await.expect("root query");
    assert_eq!(root, operator_peer);
    let role = node.registry_peer_role(operator_peer).await.expect("role query");
    assert_eq!(role, AUTH_ROLE_ADMIN);

    node.shutdown_and_collect().await.expect("collect");
}

#[tokio::test(flavor = "multi_thread")]
async fn publish_install_reconcile_spawns_and_invokes() {
    let dir = tempfile::tempdir().unwrap();
    let (operator, minted) = mint_in(dir.path());
    let programs = HashMap::from([(math_hash(), MATH_PVM.to_vec())]);

    let (node, mut events) = boot_space(dir.path(), Some(operator), minted, programs).await;

    // Publish + install write catalog rows (signed on relay by the operator
    // signer); the on_tick reconcile pass spawns the instance.
    let hash = node.publish_program("math", "0.1", MATH_PVM).await.expect("publish");
    assert_eq!(hash, math_hash());
    let id = node
        .install_agent("math", "math", "0.1", hash, Consistency::Ephemeral)
        .await
        .expect("install");

    wait_created(&mut events, id).await;
    let value = node
        .invoke(id, VosMsg::new("add").with("a", 2u64).with("b", 3u64), None)
        .await
        .expect("invoke installed agent");
    assert!(matches!(value, Value::U64(5)), "unexpected reply: {value:?}");

    node.shutdown_and_collect().await.expect("collect");
}

#[tokio::test(flavor = "multi_thread")]
async fn installed_agent_respawns_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let (operator, minted) = mint_in(dir.path());
    let programs = HashMap::from([(math_hash(), MATH_PVM.to_vec())]);

    let (node, mut events) =
        boot_space(dir.path(), Some(operator.clone()), minted.clone(), programs.clone()).await;
    let hash = node.publish_program("math", "0.1", MATH_PVM).await.expect("publish");
    let id = node
        .install_agent("math", "math", "0.1", hash, Consistency::Ephemeral)
        .await
        .expect("install");
    wait_created(&mut events, id).await;
    node.shutdown_and_collect().await.expect("collect");

    // Re-boot over the same data dir: the catalog row survives in the
    // registry's redb and reconcile respawns the instance — no re-install.
    let (node, mut events) =
        boot_space(dir.path(), Some(operator), minted.clone(), programs).await;
    assert_eq!(node.space_id(), Some(minted.space_id));
    wait_created(&mut events, id).await;
    let value = node
        .invoke(id, VosMsg::new("add").with("a", 40u64).with("b", 2u64), None)
        .await
        .expect("invoke respawned agent");
    assert!(matches!(value, Value::U64(42)), "unexpected reply: {value:?}");

    node.shutdown_and_collect().await.expect("collect");
}

#[tokio::test(flavor = "multi_thread")]
async fn publish_without_signer_is_forbidden() {
    let dir = tempfile::tempdir().unwrap();
    let (_operator, minted) = mint_in(dir.path());

    // Boot with no operator signer installed: catalog mutations fail closed.
    let (node, _events) = boot_space(dir.path(), None, minted, HashMap::new()).await;
    let err = node
        .publish_program("math", "0.1", MATH_PVM)
        .await
        .expect_err("publish must be refused");
    assert!(
        matches!(err, VosError::Registry(Status::Forbidden)),
        "expected Forbidden, got {err:?}"
    );

    node.shutdown_and_collect().await.expect("collect");
}
