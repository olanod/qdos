use libp2p::gossipsub::{IdentTopic, TopicHash};
use qdos_system_api::msg::H3Cell;

const TOPIC_PREFIX: &str = "qdos/space/";

/// Map an H3 cell to a gossipsub topic for that space.
pub fn space_topic(cell: H3Cell) -> IdentTopic {
    IdentTopic::new(format!("{TOPIC_PREFIX}{:016x}", cell.0))
}

/// Try to extract an H3Cell from a gossipsub topic hash.
///
/// Gossipsub hashes topics, so we need the original topic string.
/// This parses the string form `qdos/space/{hex}` back to an H3Cell.
pub fn cell_from_topic(topic: &TopicHash) -> Option<H3Cell> {
    let s = topic.as_str();
    let hex = s.strip_prefix(TOPIC_PREFIX)?;
    u64::from_str_radix(hex, 16).ok().map(H3Cell)
}
