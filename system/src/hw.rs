use flate2::bufread::GzDecoder;
use kameo::{message::StreamMessage, prelude::*};
use kameo_actors::message_bus::{MessageBus, Publish};
use modules_db::ModulesDb;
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
    io::Read,
    os::unix::net::UnixStream as StdUnixStream,
    path::{Path, PathBuf},
    str::{self, FromStr},
    sync::Arc,
};
use tokio::{
    fs,
    io::{self, AsyncReadExt},
    net::UnixStream,
    sync::{Semaphore, mpsc},
    task::{AbortHandle, JoinSet},
};
use tokio_stream::{Stream, wrappers::ReceiverStream};
use tracing::{debug, trace, warn};

mod modules_db;

type DeviceDetected = StreamMessage<DeviceEvent, Vec<Device>, ()>;

pub async fn device_manager(bus: ActorRef<MessageBus>) -> ActorRef<Devices> {
    let kernel_ver = crate::kernel::release().await;
    let mod_db = ModulesDb::new(Path::new("/lib/modules").join(kernel_ver)).await;
    Devices::spawn(Devices::new(mod_db, bus))
}

pub struct Devices {
    bus: ActorRef<MessageBus>,
    devices: HashMap<String, Device>,
    modules: HashSet<PathBuf>,
    mod_db: ModulesDb,
    mon_socket: StdUnixStream,
    mon_abort: Option<AbortHandle>,
}

#[messages]
impl Devices {
    #[message]
    pub fn enumerate(&self) -> Vec<Device> {
        self.devices.values().cloned().collect()
    }

    #[message]
    pub fn list_modules(&self) -> Vec<PathBuf> {
        self.list_loaded_modules().map(PathBuf::from).collect()
    }

    #[message]
    pub async fn load_modules(&mut self, modules: HashSet<String>) -> io::Result<()> {
        for module in modules.into_iter() {
            let Some(mod_paths) = self.mod_db.resolve(&module) else {
                return Err(io::ErrorKind::NotFound.into());
            };
            let mut set = JoinSet::<io::Result<_>>::new();
            // TODO: could load modules concurrently but we might face race conditions with a dependency loading after
            let semaphore = Arc::new(Semaphore::new(1));
            for path in mod_paths {
                let permit = semaphore.clone().acquire_owned().await.expect("opened");
                set.spawn_blocking(move || {
                    use std::{fs::File, io::BufReader};
                    let _p = permit;
                    let mut file = GzDecoder::new(BufReader::new(File::open(&path)?));
                    let mut buf = Vec::new();
                    file.read_to_end(&mut buf)?;
                    trace!("Loading module {:?}", path.file_stem());
                    system::init_module(&buf, c"")?;
                    Ok(path)
                });
            }
            while let Some(Ok(res)) = set.join_next().await {
                match res {
                    Ok(mod_path) => {
                        trace!("Loaded {:?}", mod_path.file_stem());
                        self.modules.insert(mod_path);
                    }
                    Err(e) => warn!("Failed loading {e}"),
                }
            }
        }
        Ok(())
    }
}

impl Message<DeviceDetected> for Devices {
    type Reply = io::Result<()>;

    async fn handle(
        &mut self,
        msg: DeviceDetected,
        ctx: &mut Context<Self, Self::Reply>,
    ) -> Self::Reply {
        match msg {
            StreamMessage::Started(initial) => {
                let modalias_list = initial.iter().filter_map(|dev| dev.modalias.as_deref());
                let modules = self.mod_db.find_all_modules(modalias_list);
                ctx.actor_ref()
                    .tell(LoadModules { modules })
                    .await
                    .map_err(io::Error::other)?;
            }
            StreamMessage::Next(event) => {
                let _ = self
                    .bus
                    .tell(Publish(event))
                    .await
                    .inspect_err(|e| warn!("{e}"));
            }
            StreamMessage::Finished(_) => debug!("Device stream finished"),
        }
        Ok(())
    }
}

impl Devices {
    pub fn new(mod_db: ModulesDb, bus: ActorRef<MessageBus>) -> Self {
        let socket = net::socket_with(
            AddressFamily::NETLINK,
            SocketType::RAW,
            SocketFlags::NONBLOCK,
            Some(KOBJECT_UEVENT),
        )
        .expect("create uevent socket");
        Devices {
            bus,
            devices: HashMap::new(),
            mod_db,
            modules: HashSet::new(),
            mon_socket: StdUnixStream::from(socket),
            mon_abort: None,
        }
    }

    fn list_loaded_modules(&self) -> impl Iterator<Item = &Path> {
        self.modules.iter().map(PathBuf::as_path)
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
                device.modalias = fs::read_to_string(&modalias_path)
                    .await
                    .ok()
                    .map(|s| s.trim().to_string());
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
                    let Ok(n) = sock_stream
                        .read(&mut buf)
                        .await
                        .inspect_err(|e| warn!("{e}"))
                    else {
                        break;
                    };

                    let Some(event) = parse_uevent(&buf[..n]) else {
                        warn!("failed to parse uevent");
                        continue;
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

impl Actor for Devices {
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
    pub modalias: Option<String>,
    pub _subsystem: Option<String>,
    pub _devname: Option<String>,
}
impl Device {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            modalias: None,
            _subsystem: None,
            _devname: None,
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
    trace!("parsing uevent {:?}", str::from_utf8(data));
    let fields: HashMap<&str, String> = str::from_utf8(data)
        .ok()?
        .split('\0')
        .filter_map(|line| line.split_once('='))
        .map(|(k, v)| (k, v.to_string()))
        .collect();

    Some(DeviceEvent {
        action: fields.get("ACTION").and_then(|s| s.parse().ok())?,
        device: Device {
            path: PathBuf::from("/sys").join(fields.get("DEVPATH")?.trim_start_matches('/')),
            modalias: fields.get("MODALIAS").cloned(),
            _subsystem: fields.get("SUBSYSTEM").cloned(),
            _devname: fields.get("DEVNAME").cloned(),
        },
    })
}
