//! Operator and per-space node identities for in-process VOS nodes.
//!
//! Both are raw-seed ed25519 keys persisted as 32-byte files (the
//! `/qdos/p2p_key` precedent, `crate::p2p::identity`). The operator key is
//! daemon-wide and author-signs registry catalog mutations; each space's node
//! key names the node (libp2p `PeerId` shape) and derives its `ServiceId`
//! prefix. vos never writes keys — the embedder owns them.

use std::{fs, io, path::Path};

use ed25519_dalek::{Signer, SigningKey};
use vos::registry::{OP_SIG_LEN, canonical_op_bytes, pack_auth};

/// libp2p ed25519 PeerId shape: identity multihash over the protobuf-encoded
/// public key (see `vos::registry::ed25519_pubkey_from_peer_id`).
const PEER_ID_PREFIX: [u8; 6] = [0x00, 0x24, 0x08, 0x01, 0x12, 0x20];

fn load_or_create_seed(path: &Path) -> io::Result<SigningKey> {
    match fs::read(path) {
        Ok(bytes) => {
            let seed: [u8; 32] = bytes.as_slice().try_into().map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "key file is not 32 bytes")
            })?;
            Ok(SigningKey::from_bytes(&seed))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let mut seed = [0u8; 32];
            getrandom::getrandom(&mut seed).map_err(io::Error::other)?;
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(path, seed)?;
            Ok(SigningKey::from_bytes(&seed))
        }
        Err(e) => Err(e),
    }
}

fn peer_id_bytes(key: &SigningKey) -> Vec<u8> {
    let mut out = Vec::with_capacity(38);
    out.extend_from_slice(&PEER_ID_PREFIX);
    out.extend_from_slice(key.verifying_key().as_bytes());
    out
}

/// Node ServiceId prefix from a peer id — port of the network-gated
/// `vos::network::derive_node_prefix` (blake2b, 2-byte digest, LE).
pub fn derive_node_prefix(peer_id: &[u8]) -> u16 {
    let hash = blake2b_simd::Params::new()
        .hash_length(2)
        .to_state()
        .update(peer_id)
        .finalize();
    let bytes = hash.as_bytes();
    u16::from_le_bytes([bytes[0], bytes[1]])
}

/// Daemon-wide operator identity: signs registry catalog mutations
/// (`install`/`publish`/…) and anchors space genesis (`set_root`).
#[derive(Clone)]
pub struct OperatorKey(SigningKey);

impl OperatorKey {
    pub fn load_or_create(path: &Path) -> io::Result<Self> {
        load_or_create_seed(path).map(Self)
    }

    /// 38-byte libp2p-compatible PeerId bytes.
    pub fn peer_id_bytes(&self) -> Vec<u8> {
        peer_id_bytes(&self.0)
    }

    /// Signed auth blob for an explicit registry op:
    /// `canonical_op_bytes(op, fields)` → ed25519 → `pack_auth(peer, sig)`.
    pub fn op_auth(&self, op: &str, fields: &[&[u8]]) -> Vec<u8> {
        let canonical = canonical_op_bytes(op, fields);
        let sig: [u8; OP_SIG_LEN] = self.0.sign(&canonical).to_bytes();
        pack_auth(&self.peer_id_bytes(), &sig)
    }

    /// Closure for `VosNode::set_operator_signer` — the registry agent relays
    /// empty-`auth` catalog ops through this (sign-on-relay). ed25519-dalek
    /// interops with the registry actor's `verify_strict`.
    pub fn catalog_signer(&self) -> impl Fn(&[u8]) -> Option<Vec<u8>> + Send + Sync + 'static {
        let key = self.0.clone();
        let peer = peer_id_bytes(&key);
        move |canonical: &[u8]| {
            let sig: [u8; OP_SIG_LEN] = key.sign(canonical).to_bytes();
            Some(pack_auth(&peer, &sig))
        }
    }
}

/// Per-space node identity; derives the node's ServiceId prefix.
pub struct NodeKey(SigningKey);

impl NodeKey {
    pub fn load_or_create(path: &Path) -> io::Result<Self> {
        load_or_create_seed(path).map(Self)
    }

    /// 38-byte libp2p-compatible PeerId bytes.
    pub fn peer_id_bytes(&self) -> Vec<u8> {
        peer_id_bytes(&self.0)
    }

    /// Top 16 bits of every ServiceId this node allocates.
    pub fn prefix(&self) -> u16 {
        derive_node_prefix(&self.peer_id_bytes())
    }
}
