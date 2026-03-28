use rkyv::{Archive, Deserialize, Serialize};

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Msg {
    Event(Event),
    Request(Request),
    Response(Response),
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Request {
    /// List all known sound cards.
    ListCards,
    /// List capture devices on a given card.
    ListCaptures { card: u32 },
    /// List playback devices on a given card.
    ListPlaybacks { card: u32 },
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Response {
    Cards(Vec<CardInfo>),
    Captures(Vec<CaptureDevice>),
    Playbacks(Vec<PlaybackDevice>),
    Ok,
    Error(String),
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Event {
    /// A sound card was probed and is ready.
    CardReady(CardInfo),
    /// A sound card was removed.
    CardLost { card: u32 },
}

/// Information about an ALSA sound card.
#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub struct CardInfo {
    /// Card index (0, 1, …)
    pub index: u32,
    /// Card name from sysfs (e.g. "bcm2835 Headphones")
    pub name: String,
    /// Number of PCM capture subdevices
    pub capture_count: u32,
    /// Number of PCM playback subdevices
    pub playback_count: u32,
}

/// A PCM capture device on a card.
#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub struct CaptureDevice {
    /// Card index
    pub card: u32,
    /// Device index within the card
    pub device: u32,
    /// Device name/id from sysfs
    pub name: String,
}

/// A PCM playback device on a card.
#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub struct PlaybackDevice {
    /// Card index
    pub card: u32,
    /// Device index within the card
    pub device: u32,
    /// Device name/id from sysfs
    pub name: String,
}
