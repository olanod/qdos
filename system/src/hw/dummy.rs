use std::path::PathBuf;

use kameo::prelude::*;
use kameo_actors::broker::Broker;
use qdos_system_api::{Envelope, device};

pub type Devices = DummyDev;

#[derive(Actor)]
pub struct DummyDev;

#[messages]
impl DummyDev {
    #[message]
    pub fn enumerate(&self) -> Vec<device::Info> {
        Vec::new()
    }

    #[message]
    pub fn list_modules(&self) -> Vec<PathBuf> {
        Vec::new()
    }
}

pub async fn device_manager(_broker: ActorRef<Broker<Envelope>>) -> ActorRef<Devices> {
    Devices::spawn(DummyDev)
}
