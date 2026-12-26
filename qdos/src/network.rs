use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Event {
    /// A network interface appeared.
    InterfaceUp(InterfaceInfo),
    /// Its link state changed.
    LinkChanged(InterfaceInfo),
    /// It went away; if it was connected, `Disconnected` comes first.
    InterfaceDown(String),
    /// It was configured: by DHCP, or before the daemon started.
    Connected { interface: String },
    /// It has no address any more, as its lease ended, or as it or its cable is gone. The
    /// system configures it again as soon as it can.
    Disconnected { interface: String },
}

/// The kind of network interface.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum InterfaceKind {
    Ethernet,
    Wifi,
    Bluetooth,
    Lora,
    Loopback,
    Other(String),
}

/// The operational state of an interface (mirrors RFC 2863 / sysfs operstate).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LinkState {
    Up,
    Down,
    Dormant,
    Unknown,
}

/// Information about a network interface.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InterfaceInfo {
    /// Kernel interface name (e.g. "eth0", "wlan0")
    pub name: String,
    /// Hardware (MAC) address
    pub mac: String,
    /// Kind of interface
    pub kind: InterfaceKind,
    /// Current link state
    pub link_state: LinkState,
    /// Interface index (ifindex)
    pub index: u32,
    /// MTU in bytes
    pub mtu: u32,
}
