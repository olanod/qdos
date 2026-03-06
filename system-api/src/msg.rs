use derive_more::From;
use rkyv::{Archive, Deserialize, Serialize};

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum ClientMsg {
    Subscribe { pattern: String },
    Unsubscribe { pattern: String },
    Publish(Envelope),
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum ServerMsg {
    Delivery(Envelope),
    Ack,
    Error(String),
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub struct Envelope {
    pub topic: String,
    pub msg: Msg,
}

impl Envelope {
    pub fn new(topic: impl Into<String>, msg: impl Into<Msg>) -> Self {
        Self {
            topic: topic.into(),
            msg: msg.into(),
        }
    }
}

#[derive(Clone, Debug, From, Archive, Serialize, Deserialize)]
pub enum Msg {
    Device(device::Event),
    System(system::Event),
}

pub mod device {
    use rkyv::{Archive, Deserialize, Serialize};

    #[derive(Clone, Debug, Archive, Serialize, Deserialize)]
    pub enum Event {
        Added(Info),
        Removed(Info),
        Changed(Info),
    }

    #[derive(Clone, Debug, Archive, Serialize, Deserialize)]
    pub struct Info {
        pub path: String,
        pub modalias: Option<String>,
    }
}

pub mod system {
    use rkyv::{Archive, Deserialize, Serialize};

    #[derive(Clone, Debug, Archive, Serialize, Deserialize)]
    pub enum Event {
        Ready,
        Stopping,
        Status(Status),
    }

    #[derive(Clone, Debug, Archive, Serialize, Deserialize)]
    pub struct Status {
        pub device_count: u64,
        pub module_count: u64,
        pub uptime_secs: u64,
    }
}
