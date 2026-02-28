use kameo::prelude::*;
use kameo_actors::message_bus::MessageBus;

pub type Devices = DummyDev;

#[derive(Actor)]
pub struct DummyDev;

pub async fn device_manager(_bus: ActorRef<MessageBus>) -> ActorRef<Devices> {
    Devices::spawn(DummyDev)
}
