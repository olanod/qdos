//! Offline genesis for a new space — port of vosx `space new`'s scaffold
//! (`vosx/src/commands/space/new.rs`) minus the temp-dir dance: qdos mints
//! directly into the space's data dir.
//!
//! A space exists once three genesis commits ride the registry's DAG:
//! unsigned `set_root` (the operator anchor, first-write-wins), a signed
//! ADMIN `grant_role` for the operator, and a signed `add_node` enrolling
//! this node as first voter. `space_id` binds to the `seq == 0` commit's
//! CID. No run loop is needed — host invokes ride `invoke_routes` straight
//! to the registry agent's thread.

use std::{fs, io, path::Path};

use vos::abi::service::ServiceId;
use vos::node::{AgentConfig, Consistency, REGISTRY_AGENT_NAME, VosNode};
use vos::registry::{AUTH_ROLE_ADMIN, NODE_ROLE_VOTER, RegistryRef, SPACE_ID_DOMAIN_TAG, Status};

use super::identity::{NodeKey, OperatorKey};

/// `space_id = blake2b(SPACE_ID_DOMAIN_TAG ‖ 0x00 ‖ genesis_dag_root)` —
/// the 0x00 comes from `blake2b_hash`'s `domain || parts` concatenation
/// (mirror of vosx `common::derive_space_id`).
pub fn derive_space_id(genesis_dag_root: &[u8; 32]) -> [u8; 32] {
    vos::crypto::blake2b_hash(SPACE_ID_DOMAIN_TAG, &[&[0u8], genesis_dag_root])
}

/// Per-space registry replication id, deterministic from `space_id`
/// (mirror of vosx `common::registry_replication_id`).
pub fn registry_replication_id(space_id: &[u8; 32]) -> [u8; 32] {
    vos::crypto::blake2b_hash(b"vos-space-registry/v1", &[&[0u8], space_id])
}

/// Open the registry's redb and return the CID of the `seq == 0` commit —
/// the genesis anchor `space_id` derives from. Keys on `seq == 0`, not the
/// DAG tip: the tip moves with every post-genesis commit.
pub fn read_genesis_root(db_path: &Path) -> io::Result<[u8; 32]> {
    use redb::ReadableTable;
    const DAG_TABLE: redb::TableDefinition<&[u8], &[u8]> = redb::TableDefinition::new("dag");

    let db = redb::Database::open(db_path).map_err(io::Error::other)?;
    let txn = db.begin_read().map_err(io::Error::other)?;
    let table = txn.open_table(DAG_TABLE).map_err(io::Error::other)?;

    for row in table.iter().map_err(io::Error::other)? {
        let (key, value) = row.map_err(io::Error::other)?;
        let bytes: &[u8] = value.value();
        // DagNode wire: [payload_len:u64 LE][payload][n_children:u64 LE][children…]
        if bytes.len() < 8 {
            continue;
        }
        let payload_len = u64::from_le_bytes(bytes[..8].try_into().unwrap()) as usize;
        if bytes.len() < 8 + payload_len {
            continue;
        }
        let Some(event) = vos::effect_log::CrdtEvent::from_bytes(&bytes[8..8 + payload_len])
        else {
            continue;
        };
        if event.seq != 0 {
            continue;
        }
        let key_bytes: &[u8] = key.value();
        if key_bytes.len() == 32 {
            let mut cid = [0u8; 32];
            cid.copy_from_slice(key_bytes);
            return Ok(cid);
        }
    }
    Err(io::Error::other("registry has no seq==0 commit after genesis"))
}

/// Identity of a freshly minted space.
#[derive(Clone)]
pub struct MintedSpace {
    pub space_id: [u8; 32],
    pub genesis_root: [u8; 32],
    pub node_prefix: u16,
    pub operator_peer: Vec<u8>,
}

/// Mint a new space into `data_dir` (offline, synchronous — call from
/// `spawn_blocking`). The caller owns key placement; `node_key` is
/// typically `NodeKey::load_or_create(data_dir.join("node.key"))`.
pub fn mint_space(
    data_dir: &Path,
    operator: &OperatorKey,
    node_key: &NodeKey,
    registry_pvm: Vec<u8>,
) -> io::Result<MintedSpace> {
    fs::create_dir_all(data_dir.join("agents"))?;
    let prefix = node_key.prefix();

    let mut node = VosNode::with_prefix(prefix);
    // The replication id here is a network-only concern not engaged for this
    // offline boot; `[0;32]` matches vosx. Boots after genesis use the
    // space_id-derived id.
    let cfg = AgentConfig::new(registry_pvm)
        .with_name(REGISTRY_AGENT_NAME)
        .with_consistency(Consistency::Crdt)
        .with_replication_id([0u8; 32])
        .persist(data_dir);
    node.register_at_id(cfg, ServiceId::REGISTRY);

    let operator_peer = operator.peer_id_bytes();
    let reg = RegistryRef::at(ServiceId::REGISTRY);

    let status = vos::block_on(reg.set_root(&mut &node, operator_peer.clone()))
        .map_err(|e| io::Error::other(format!("genesis set_root: {e}")))?;
    check_ok("set_root", status)?;

    // Fresh registry: the operator's grant epoch starts at 1 (the read
    // returns 0). The epoch is signed into the canonical bytes.
    let epoch = vos::block_on(reg.peer_epoch(&mut &node, operator_peer.clone()))
        .map_err(|e| io::Error::other(format!("genesis peer_epoch: {e}")))?
        + 1;
    let auth = operator.op_auth(
        "grant_role",
        &[&operator_peer, &[AUTH_ROLE_ADMIN], &epoch.to_le_bytes()],
    );
    let status = vos::block_on(reg.grant_role(
        &mut &node,
        operator_peer.clone(),
        AUTH_ROLE_ADMIN,
        epoch,
        auth,
    ))
    .map_err(|e| io::Error::other(format!("genesis grant_role: {e}")))?;
    check_ok("grant_role", status)?;

    let node_peer = node_key.peer_id_bytes();
    let auth = operator.op_auth(
        "add_node",
        &[&(prefix as u32).to_le_bytes(), &node_peer, &[NODE_ROLE_VOTER]],
    );
    let status = vos::block_on(reg.add_node(
        &mut &node,
        prefix as u32,
        node_peer,
        NODE_ROLE_VOTER,
        auth,
    ))
    .map_err(|e| io::Error::other(format!("genesis add_node: {e}")))?;
    check_ok("add_node", status)?;

    // Drain the runtime so the commits are fully flushed and the redb is
    // released for the read below (collect joins the sync threads).
    node.shutdown();
    for r in node.collect() {
        if let Some(err) = r.error {
            return Err(io::Error::other(format!("genesis registry boot: {err}")));
        }
    }

    let db = data_dir
        .join("agents")
        .join(format!("{:08x}.redb", ServiceId::REGISTRY.0));
    let genesis_root = read_genesis_root(&db)?;
    let space_id = derive_space_id(&genesis_root);
    fs::write(data_dir.join("space_id"), space_id)?;

    Ok(MintedSpace { space_id, genesis_root, node_prefix: prefix, operator_peer })
}

fn check_ok(op: &str, status: Status) -> io::Result<()> {
    if status == Status::Ok {
        Ok(())
    } else {
        Err(io::Error::other(format!("genesis {op} returned status {status}")))
    }
}
