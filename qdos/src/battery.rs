use serde::{Deserialize, Serialize};

/// How the battery that the device is on is, if it has one that tells: for the apps granted
/// [`power`](crate::apps::Grant::Power).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Event {
    /// It is on its charger. How full it is can't be told then.
    OnCharger,
    /// It is not, and about so many percent of the time that a full one lasts are left, in tens and never
    /// 0; and whether that is so `low` that the user should charge it.
    Left { percent: u8, low: bool },
    /// It doesn't tell any more, as if it was taken away, or doesn't feed the device.
    Gone,
    /// It is nearly empty: the system switches the device off, half a minute after this, unless it comes on its
    /// charger or its voltage rises again.
    Empty,
}
