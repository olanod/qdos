use libp2p::gossipsub::IdentTopic;
use qdos_system_api::msg::H3Cell;

/// Map an H3 cell to a gossipsub topic for that space.
pub fn space_topic(cell: H3Cell) -> IdentTopic {
    IdentTopic::new(format!("qdos/space/{:016x}", cell.0))
}
