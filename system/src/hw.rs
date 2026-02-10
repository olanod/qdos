use kameo::{message::StreamMessage, prelude::*};
use rustix::{
    mount::{MountFlags, mount},
    net::{
        self, AddressFamily, SocketFlags, SocketType,
        netlink::{KOBJECT_UEVENT, SocketAddrNetlink},
    },
    system,
};
use std::{
    collections::{HashMap, HashSet},
    os::unix::net::UnixStream as StdUnixStream,
    path::{Path, PathBuf},
    str::{self, FromStr},
};
use tokio::{
    fs::{self, File},
    io::{self, AsyncReadExt},
    net::UnixStream,
    sync::mpsc,
    task::AbortHandle,
};
use tokio_stream::{Stream, StreamExt, wrappers::ReceiverStream};
use tracing::{debug, trace, warn};

type DeviceDetected = StreamMessage<DeviceEvent, Vec<Device>, ()>;

pub async fn manager(kernel_ver: &'static str) -> ActorRef<HwManager> {
    let mod_db = get_modalias_db(kernel_ver).await.expect("modalias db");
    HwManager::spawn(HwManager::new(kernel_ver, mod_db))
}

pub struct HwManager {
    devices: HashMap<String, Device>,
    modules: HashSet<String>,
    mod_db: HashMap<String, String>,
    kernel_ver: &'static str,
    mon_socket: StdUnixStream,
    mon_abort: Option<AbortHandle>,
}

#[messages]
impl HwManager {
    #[message]
    pub fn enumerate_devices(&self) -> Vec<Device> {
        self.devices.values().cloned().collect()
    }

    #[message]
    pub fn list_modules(&self) -> Vec<String> {
        self.list_loaded_modules().map(String::from).collect()
    }

    #[message]
    pub async fn load_modules(&mut self, modules: Vec<String>) -> io::Result<()> {
        for module in modules {
            // TODO
            trace!("Loading module {module}");
            let mod_path = Path::new("/lib/modules")
                .join(self.kernel_ver)
                .join(&module);
            let mod_file = File::open(mod_path).await?;
            system::finit_module(mod_file, c"", 0)?;
            self.modules.insert(module);
        }
        Ok(())
    }
}

impl Message<DeviceDetected> for HwManager {
    type Reply = io::Result<()>;

    async fn handle(
        &mut self,
        msg: DeviceDetected,
        ctx: &mut Context<Self, Self::Reply>,
    ) -> Self::Reply {
        debug!("------> detected");
        match msg {
            StreamMessage::Started(initial) => {
                let modules = initial.into_iter().filter_map(|dev| dev.modalias).collect();
                trace!("gonna load {modules:?}");
                ctx.actor_ref()
                    .tell(LoadModules { modules })
                    .await
                    .map_err(io::Error::other)?;
                // self.load_modules(mods).await.ins;
            }
            StreamMessage::Next(DeviceEvent { action, device }) => {
                debug!("Device action {action:?} {:?}", &device.path);
                match action {
                    Action::Add | Action::Change => todo!(),
                    Action::Remove => todo!(),
                    _ => { /* TODO ignore? */ }
                }
            }
            StreamMessage::Finished(_) => debug!("Device stream finished"),
        }
        Ok(())
    }
}

impl HwManager {
    pub fn new(kernel_ver: &'static str, mod_db: HashMap<String, String>) -> Self {
        let socket = net::socket_with(
            AddressFamily::NETLINK,
            SocketType::RAW,
            SocketFlags::NONBLOCK,
            Some(KOBJECT_UEVENT),
        )
        .expect("create uevent socket");
        HwManager {
            devices: HashMap::new(),
            mod_db,
            kernel_ver,
            modules: HashSet::new(),
            mon_socket: StdUnixStream::from(socket),
            mon_abort: None,
        }
    }

    fn list_loaded_modules(&self) -> impl Iterator<Item = &str> {
        self.modules.iter().map(String::as_str)
    }

    async fn scan_devices(&self) -> io::Result<Vec<Device>> {
        let mut devices = Vec::new();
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
                devices.push(device);
            }
        }
        Ok(devices)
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

    async fn mount_essential() -> io::Result<()> {
        trace!("mounting essential");
        fs::create_dir("/proc").await?;
        fs::create_dir("/sys").await?;
        mount("devtmpfs", "/dev", "devtmpfs", MountFlags::empty(), c"")?;
        mount("proc", "/proc", "proc", MountFlags::empty(), c"")?;
        mount("sysfs", "/sys", "sysfs", MountFlags::empty(), c"")?;
        debug!("mounted /dev /proc /sys");
        Ok(())
    }
}

impl Actor for HwManager {
    type Args = Self;
    type Error = io::Error;
    async fn on_start(mut hw: Self::Args, actor_ref: ActorRef<Self>) -> Result<Self, Self::Error> {
        trace!("Starting HwManager");
        Self::mount_essential().await?;
        net::bind(&hw.mon_socket, &SocketAddrNetlink::new(0, 1))?;
        // hw.scan_loadable_modules().await;
        let initial = hw.scan_devices().await?;
        let (stream, mon_handle) = Self::device_monitor(hw.mon_socket.try_clone()?)?;
        actor_ref.attach_stream(stream, initial, ());
        hw.mon_abort = Some(mon_handle);
        Ok(hw)
    }

    async fn on_stop(
        &mut self,
        _actor_ref: WeakActorRef<Self>,
        _reason: ActorStopReason,
    ) -> Result<(), Self::Error> {
        if let Some(task) = self.mon_abort.as_ref() {
            trace!("Stopping monitor stream");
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

async fn get_modalias_db(ver: &str) -> Option<HashMap<String, String>> {
    let modalias = fs::read_to_string(&Path::new("/lib/modules/").join(ver).join("modules.alias"))
        .await
        .inspect_err(|e| warn!("{e}"))
        .ok()?;
    modalias.lines().try_fold(HashMap::new(), |mut m, a| {
        if a.starts_with("alias")
            && let Some((pattern, name)) = a.strip_prefix("alias")?.split_once(' ')
        {
            m.insert(pattern.into(), name.into());
        }
        Some(m)
    })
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
