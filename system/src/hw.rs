use kameo::{message::StreamMessage, prelude::*};
use rustix::net::{
    AddressFamily, SocketFlags, SocketType, bind,
    netlink::{KOBJECT_UEVENT, SocketAddrNetlink},
    socket_with,
};
use std::{
    collections::BTreeMap,
    os::unix::net::UnixStream as StdUnixStream,
    path::{Path, PathBuf},
    str::{self, FromStr},
};
use tokio::{
    fs,
    io::{self, AsyncReadExt},
    net::UnixStream,
    sync::mpsc,
    task::AbortHandle,
};
use tokio_stream::{Stream, wrappers::ReceiverStream};
use tracing::debug;

const ALPINE_KERNEL: &str = "virt";

type DeviceDetected = StreamMessage<DeviceEvent, (), ()>;

pub async fn manager() -> ActorRef<HwManager> {
    let kernel_ver =
        fs::read_to_string(format!("/usr/share/kernel/{ALPINE_KERNEL}/kernel.release"))
            .await
            .expect("alpine kernel release");
    HwManager::spawn(HwManager::new(kernel_ver))
}

pub struct HwManager {
    devices: BTreeMap<u16, Device>,
    kernel_ver: String,
    socket: StdUnixStream,
    mon_abort: Option<AbortHandle>,
}

#[messages]
impl HwManager {
    #[message]
    pub fn enumerate(&self) -> Vec<Device> {
        self.devices.values().cloned().collect()
    }

    async fn load_modules(&self) {}
}

impl HwManager {
    pub fn new(kernel_ver: String) -> Self {
        let socket = socket_with(
            AddressFamily::NETLINK,
            SocketType::RAW,
            SocketFlags::NONBLOCK,
            Some(KOBJECT_UEVENT),
        )
        .expect("create uevent socket");
        HwManager {
            devices: BTreeMap::new(),
            kernel_ver,
            socket: StdUnixStream::from(socket),
            mon_abort: None,
        }
    }

    fn scan_devices(&self) -> impl Stream<Item = Device> {
        let (tx, rx) = mpsc::channel(10);
        tokio::spawn(async move {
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
                    tx.send(device).await;
                }
            }
            Ok::<_, io::Error>(())
        });
        ReceiverStream::new(rx)
    }

    fn device_monitor(
        socket: StdUnixStream,
    ) -> io::Result<(impl Stream<Item = DeviceEvent>, AbortHandle)> {
        let mut sock_stream = UnixStream::from_std(socket)?;
        let (tx, rx) = mpsc::channel(10);
        let handle = tokio::spawn(async move {
            {
                let mut buf = vec![0u8; 8192];
                loop {
                    let n = sock_stream.read(&mut buf).await?;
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
}

impl Actor for HwManager {
    type Args = Self;
    type Error = io::Error;
    async fn on_start(mut hw: Self::Args, actor_ref: ActorRef<Self>) -> Result<Self, Self::Error> {
        bind(&hw.socket, &SocketAddrNetlink::new(0, 1))?;
        hw.load_modules().await;
        let (stream, mon_handle) = Self::device_monitor(hw.socket.try_clone()?)?;
        actor_ref.attach_stream(stream, (), ());
        hw.mon_abort = Some(mon_handle);
        Ok(hw)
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

impl Message<DeviceDetected> for HwManager {
    type Reply = ();

    async fn handle(
        &mut self,
        msg: DeviceDetected,
        _ctx: &mut Context<Self, Self::Reply>,
    ) -> Self::Reply {
        match msg {
            StreamMessage::Next(DeviceEvent { action, device }) => {
                debug!("{action:?} {:?}", &device.path);
                match action {
                    Action::Add | Action::Change => todo!(),
                    Action::Remove => todo!(),
                    _ => { /* TODO ignore? */ }
                }
            }
            StreamMessage::Started(_) => debug!("Device stream started"),
            StreamMessage::Finished(_) => debug!("Device stream finished"),
        }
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
