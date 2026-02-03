use kameo::{message::StreamMessage, prelude::*};
use rustix::net::{
    AddressFamily, SocketFlags, SocketType, bind,
    netlink::{KOBJECT_UEVENT, SocketAddrNetlink},
    socket_with,
};
use std::{
    path::{Path, PathBuf},
    str::{self, FromStr},
};
use tokio::{
    fs,
    io::{self},
    net::UnixStream,
    sync::mpsc,
    task::AbortHandle,
};
use tokio_stream::{Stream, wrappers::ReceiverStream};
use tracing::debug;

type DeviceDetected = StreamMessage<DeviceEvent, (), ()>;

pub fn monitor() -> ActorRef<HwManager> {
    HwManager::spawn(HwManager { mon_abort: None })
}

pub struct HwManager {
    mon_abort: Option<AbortHandle>,
}

impl Message<DeviceDetected> for HwManager {
    type Reply = ();

    async fn handle(
        &mut self,
        msg: DeviceDetected,
        _ctx: &mut Context<Self, Self::Reply>,
    ) -> Self::Reply {
        match msg {
            StreamMessage::Next(dev) => debug!("{dev:?}"),
            StreamMessage::Started(_) => debug!("Device stream started"),
            StreamMessage::Finished(_) => debug!("Device stream finished"),
        }
    }
}

pub struct Enumerate;
impl Message<Enumerate> for HwManager {
    type Reply = io::Result<Vec<Device>>;

    async fn handle(
        &mut self,
        _msg: Enumerate,
        _ctx: &mut Context<Self, Self::Reply>,
    ) -> Self::Reply {
        scan_devices().await
    }
}

impl Actor for HwManager {
    type Args = Self;
    type Error = io::Error;
    async fn on_start(
        mut state: Self::Args,
        actor_ref: ActorRef<Self>,
    ) -> Result<Self, Self::Error> {
        let (stream, mon_handle) = monitor_devices()?;
        actor_ref.attach_stream(stream, (), ());
        state.mon_abort = Some(mon_handle);
        Ok(state)
    }

    async fn on_stop(
        &mut self,
        _actor_ref: WeakActorRef<Self>,
        _reason: ActorStopReason,
    ) -> Result<(), Self::Error> {
        debug!("stopping monitor service");
        if let Some(task) = self.mon_abort.as_ref() {
            task.abort()
        };
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct Device {
    pub path: PathBuf,
    pub subsystem: Option<String>,
    pub modalias: Option<String>,
    pub devname: Option<String>,
}
impl Device {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            subsystem: None,
            modalias: None,
            devname: None,
        }
    }
}

async fn scan_devices() -> io::Result<Vec<Device>> {
    let mut device_list = Vec::new();
    let mut bus_entries = fs::read_dir(&Path::new("/sys/bus")).await?;

    while let Ok(Some(bus_entry)) = bus_entries.next_entry().await {
        // let bus_name = bus_entry.file_name().to_string_lossy().to_string();
        let devices_path = bus_entry.path().join("devices");

        let mut device_entries = fs::read_dir(&devices_path).await?;
        while let Ok(Some(device_entry)) = device_entries.next_entry().await {
            let mut device = Device::new(device_entry.path());

            let modalias_path = device_entry.path().join("modalias");
            device.modalias = fs::read_to_string(&modalias_path).await.ok();

            // TODO get other properties
            device_list.push(device);
        }
    }
    Ok(device_list)
}

pub fn monitor_devices() -> io::Result<(impl Stream<Item = DeviceEvent>, AbortHandle)> {
    let sock = socket_with(
        AddressFamily::NETLINK,
        SocketType::RAW,
        SocketFlags::NONBLOCK,
        Some(KOBJECT_UEVENT),
    )?;
    bind(&sock, &SocketAddrNetlink::new(0, 1))?;
    let sock_stream = UnixStream::from_std(std::os::unix::net::UnixStream::from(sock))?;

    let (tx, rx) = mpsc::channel(100);
    let handle = tokio::spawn(async move {
        {
            let mut buf = vec![0u8; 8192];
            loop {
                let n = sock_stream.try_read(&mut buf)?;
                let Some(event) = parse_uevent(&buf[..n]) else {
                    debug!("failed to parse uevent");
                    break;
                };
                tx.send(event).await.map_err(io::Error::other)?;
            }
            Ok::<_, io::Error>(())
        }
        .inspect_err(|e| debug!("uevent monitor err: {e}"))
    });

    Ok((ReceiverStream::new(rx), handle.abort_handle()))
}

#[derive(Debug, Clone)]
pub struct DeviceEvent {
    pub action: Action,
    pub device: Device,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Add,
    Remove,
    Change,
    Move,
    Online,
    Offline,
}
impl FromStr for Action {
    type Err = ();
    fn from_str(s: &str) -> Result<Self, ()> {
        Ok(match s {
            "add" => Action::Add,
            "remove" => Action::Remove,
            "change" => Action::Change,
            "move" => Action::Move,
            "online" => Action::Online,
            "offline" => Action::Offline,
            _ => return Err(()),
        })
    }
}

fn parse_uevent(data: &[u8]) -> Option<DeviceEvent> {
    let s = str::from_utf8(data).ok()?;
    let mut action = None;
    let mut devpath = None;
    let mut subsystem = None;
    let mut modalias = None;
    let mut devname = None;

    for line in s.split('\0').filter(|l| !l.is_empty()) {
        if let Some((key, value)) = line.split_once('=') {
            match key {
                "ACTION" => action = value.parse().ok(),
                "DEVPATH" => devpath = Some(value.to_string()),
                "SUBSYSTEM" => subsystem = Some(value.to_string()),
                "MODALIAS" => modalias = Some(value.to_string()),
                "DEVNAME" => devname = Some(value.to_string()),
                _ => {} // Ignore other fields for now
            }
        }
    }

    Some(DeviceEvent {
        action: action?,
        device: Device {
            path: PathBuf::from("/sys").join(devpath?.trim_start_matches('/')),
            subsystem,
            modalias,
            devname,
        },
    })
}
