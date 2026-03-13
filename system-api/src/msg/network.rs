use rkyv::{Archive, Deserialize, Serialize};

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Msg {
    Event(Event),
    /// Request from UI / IPC clients.
    Request(Request),
    /// Response to a request.
    Response(Response),
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Request {
    /// List all known network interfaces.
    ListInterfaces,
    /// List active connections.
    ListConnections,
    /// Connect a wired interface via DHCP.
    ConnectWired { interface: String },
    /// Connect to a wifi network.
    ConnectWifi {
        interface: String,
        ssid: String,
        passphrase: String,
    },
    /// Disconnect an interface.
    Disconnect { interface: String },
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Response {
    Interfaces(Vec<InterfaceInfo>),
    Connections(Vec<ConnectionInfo>),
    Ok,
    Error(String),
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Event {
    /// A network interface appeared and was identified.
    InterfaceUp(InterfaceInfo),
    /// A network interface went down or was removed.
    InterfaceDown(String),
    /// An IP address was assigned to an interface.
    AddressAssigned(AddressInfo),
    /// An IP address was removed from an interface.
    AddressRemoved(AddressInfo),
    /// A higher-level connection was established (e.g. wifi associated, DHCP lease obtained).
    Connected(ConnectionInfo),
    /// A connection was lost or torn down.
    Disconnected {
        interface: String,
        reason: String,
    },
    /// A connection attempt failed.
    ConnectionFailed {
        interface: String,
        reason: String,
    },
}

/// The kind of network interface.
#[derive(Clone, Debug, PartialEq, Eq, Archive, Serialize, Deserialize)]
pub enum InterfaceKind {
    Ethernet,
    Wifi,
    Bluetooth,
    Lora,
    Loopback,
    Other(String),
}

/// The operational state of an interface (mirrors RFC 2863 / sysfs operstate).
#[derive(Clone, Debug, PartialEq, Eq, Archive, Serialize, Deserialize)]
pub enum LinkState {
    Up,
    Down,
    Dormant,
    Unknown,
}

/// Information about a network interface.
#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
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

/// An address assigned to an interface.
#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub struct AddressInfo {
    /// Interface name
    pub interface: String,
    /// IP address with prefix length (e.g. "192.168.1.10/24", "fe80::1/64")
    pub address: String,
}

/// Describes an active connection.
#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub struct ConnectionInfo {
    /// Interface name
    pub interface: String,
    /// Connection type-specific details
    pub details: ConnectionDetails,
}

/// Connection details vary by interface kind.
#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum ConnectionDetails {
    Wired,
    Wifi {
        ssid: String,
        signal_dbm: i32,
    },
    Bluetooth {
        peer_name: String,
        peer_mac: String,
    },
    Lora {
        frequency_hz: u32,
        spreading_factor: u8,
    },
}
