use flate2::bufread::GzDecoder;
use kameo::prelude::*;
use modules_db::ModulesDb;
use qdos_system_api::{
    Envelope, Msg, device,
    network::{self, Event::InterfaceUp, LinkState},
};

use crate::{
    BrokerRef,
    network::{Iface, read_iface},
};
use rustix::{
    io::Errno,
    mount::{MountFlags, mount},
    net::{
        self, AddressFamily, RecvFlags, SocketFlags, SocketType,
        netlink::{KOBJECT_UEVENT, SocketAddrNetlink},
    },
    system,
};
use std::{
    collections::{HashMap, HashSet},
    io::Read,
    os::fd::OwnedFd,
    path::{Path, PathBuf},
    str,
    sync::Arc,
};
use tokio::{
    fs,
    io::{self, Interest, unix::AsyncFd},
    sync::{Semaphore, mpsc},
    task::JoinSet,
};
use tracing::{debug, trace, warn};

pub(crate) mod display;
pub mod input;
mod modules_db;
pub(crate) mod storage;

/// Read a sysfs file and trim whitespace. Returns empty string on failure.
pub(crate) async fn read_sysfs_trimmed(path: &str) -> String {
    fs::read_to_string(path)
        .await
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

/// Modules required by the OS that aren't discoverable via hardware modalias.
///
/// `evdev` is the userspace input interface that exposes `/dev/input/eventN`
/// character devices. Without it, input class devices exist in sysfs but
/// never materialize under /dev — the input manager would see nothing.
const ESSENTIAL_MODULES: &[&str] = &["af_packet", "crc32c", "btrfs", "evdev"];

/// Modules we never want loaded even if a modalias resolves to them.
///
/// `tiny_power_button` is a kernel debug helper that calls
/// `kernel_power_off()` immediately on the very first ACPI power-button
/// press, with no chance for userspace to react. We use the regular
/// `button` driver instead, which exposes the power button as a normal
/// evdev device that our InputManager can route to whoever wants it.
const BLACKLISTED_MODULES: &[&str] = &["tiny_power_button"];

/// Board-specific modules loaded before hardware scanning for fast boot.
/// These are the critical drivers (GPU, storage, input) for each board.
const BOARD_MODULES: &[&str] = {
    #[cfg(feature = "hw-qemu-x86")]
    { &["virtio_gpu", "virtio_blk", "virtio_net", "virtio_input"] }
    #[cfg(feature = "hw-qemu-aarch64")]
    { &["virtio_gpu", "virtio_blk", "virtio_net", "virtio_input"] }
    #[cfg(feature = "hw-rpi4")]
    { &["vc4", "v3d", "bcm2835_dma", "sdhci_iproc", "dwc2"] }
    #[cfg(feature = "hw-rpi5")]
    { &["vc4", "v3d", "bcm2835_dma", "sdhci_iproc", "dwc2"] }
    #[cfg(feature = "hw-rpi-zero2w")]
    { &["vc4", "bcm2835_dma", "sdhci_iproc", "brcmfmac"] }
    #[cfg(feature = "hw-librem5")]
    { &["etnaviv", "imx_dcss", "dwc3_imx8mp", "brcmfmac"] }
    #[cfg(not(any(
        feature = "hw-qemu-x86", feature = "hw-qemu-aarch64",
        feature = "hw-rpi4", feature = "hw-rpi5",
        feature = "hw-rpi-zero2w", feature = "hw-librem5",
    )))]
    { &[] }
};

/// Mounts /dev, /proc, /sys and /run, then loads the board and essential
/// modules, which the input manager needs before it starts.
pub async fn start(broker: BrokerRef, net: mpsc::Sender<Iface>) -> io::Result<Devices> {
    mount_essential().await?;
    // Bound before the first module load, so no uevent is missed.
    let socket = net::socket_with(
        AddressFamily::NETLINK,
        SocketType::RAW,
        SocketFlags::NONBLOCK,
        Some(KOBJECT_UEVENT),
    )?;
    net::bind(&socket, &SocketAddrNetlink::new(0, 1))?;
    let kernel_ver = crate::kernel::release().await;
    let mut hw = Devices {
        broker,
        disks: HashSet::new(),
        root: None,
        displays: HashMap::new(),
        ifaces: HashMap::new(),
        net,
        modules: HashSet::new(),
        mod_db: ModulesDb::new(Path::new("/lib/modules").join(kernel_ver)).await,
        uevents: AsyncFd::with_interest(socket, Interest::READABLE)?,
    };
    let boot_mods = BOARD_MODULES.iter().chain(ESSENTIAL_MODULES);
    hw.load_modules(boot_mods.map(|m| m.to_string()).collect()).await;
    Ok(hw)
}

pub struct Devices {
    broker: BrokerRef,
    /// Block devices already looked at: the scan and a uevent can both report one.
    disks: HashSet<String>,
    /// The device the root filesystem was mounted from. Kept after its removal:
    /// the mount outlives the device node.
    root: Option<String>,
    displays: HashMap<String, ActorRef<display::Display>>,
    /// Network interfaces and their last link state.
    ifaces: HashMap<String, LinkState>,
    net: mpsc::Sender<Iface>,
    modules: HashSet<PathBuf>,
    mod_db: ModulesDb,
    uevents: AsyncFd<OwnedFd>,
}

impl Devices {
    /// Loads the drivers for the devices present, looks at what exists, then
    /// handles uevents. Returns only if listing the buses or receiving fails.
    pub async fn run(mut self) -> io::Result<()> {
        let modaliases = modaliases().await?;
        debug!("Initial scan: {} modaliases", modaliases.len());
        let mut modules = self.mod_db.find_all_modules(modaliases.iter().map(String::as_str));
        for blocked in BLACKLISTED_MODULES {
            modules.remove(*blocked);
        }
        debug!("Loading {} modules", modules.len());
        self.load_modules(modules).await;
        self.scan().await;

        let mut buf = vec![0u8; 8192];
        loop {
            for event in recv_uevents(&self.uevents, &mut buf).await? {
                self.handle(event).await;
            }
        }
    }

    async fn load_modules(&mut self, modules: HashSet<String>) {
        for module in modules.into_iter() {
            let Some(mod_paths) = self.mod_db.resolve(&module) else {
                warn!("Module not found: {module}");
                continue;
            };
            debug!("Loading module: {module}");
            let mut set = JoinSet::<io::Result<_>>::new();
            let semaphore = Arc::new(Semaphore::new(1));
            for path in mod_paths {
                if self.modules.contains(&path) {
                    continue;
                }
                let permit = semaphore.clone().acquire_owned().await.expect("opened");
                set.spawn_blocking(move || {
                    use std::{fs::File, io::BufReader};
                    let _p = permit;
                    let mut file = GzDecoder::new(BufReader::new(File::open(&path)?));
                    let mut buf = Vec::new();
                    file.read_to_end(&mut buf)?;
                    trace!("Loading module {:?}", path.file_stem());
                    system::init_module(&buf, c"")
                        .map_err(|e| io::Error::from_raw_os_error(e.raw_os_error()))?;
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
        debug!("Module loading complete ({} loaded)", self.modules.len());
    }

    /// Looks at the devices that exist. Those of built-in drivers sent their
    /// uevent before the socket was bound.
    async fn scan(&mut self) {
        for name in class_entries("block").await {
            self.add_block(&name).await;
        }
        for name in class_entries("net").await {
            self.add_iface(&name).await;
        }
        for name in class_entries("drm").await {
            if let Some(card) = display::extract_card_name(None, &name) {
                self.add_display(card).await;
            }
        }
    }

    async fn handle(&mut self, event: device::Event) {
        let (topic, subsystem) = match &event {
            device::Event::Added(i) => ("device/added", &i.subsystem),
            device::Event::Removed(i) => ("device/removed", &i.subsystem),
            device::Event::Changed(i) => ("device/changed", &i.subsystem),
        };
        match subsystem.as_deref() {
            Some("block") => self.handle_block_event(&event).await,
            Some("net") => self.handle_net_event(&event).await,
            Some("drm") => self.handle_drm_event(&event).await,
            _ => {}
        }
        self.publish(topic, event);
    }
}

/// The names under `/sys/class/<class>`.
async fn class_entries(class: &str) -> Vec<String> {
    let mut names = Vec::new();
    let Ok(mut entries) = fs::read_dir(Path::new("/sys/class").join(class)).await else {
        return names;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        names.extend(entry.file_name().into_string());
    }
    names
}

/// The modaliases of the devices on every bus.
async fn modaliases() -> io::Result<Vec<String>> {
    let mut modaliases = Vec::new();
    let mut buses = fs::read_dir("/sys/bus").await?;
    while let Ok(Some(bus)) = buses.next_entry().await {
        let Ok(mut devices) = fs::read_dir(bus.path().join("devices")).await else {
            continue;
        };
        while let Ok(Some(device)) = devices.next_entry().await {
            if let Ok(modalias) = fs::read_to_string(device.path().join("modalias")).await {
                modaliases.push(modalias.trim().to_owned());
            }
        }
    }
    Ok(modaliases)
}

/// Waits for the socket to be readable and receives the uevents queued, dropping
/// those not sent by the kernel.
async fn recv_uevents(socket: &AsyncFd<OwnedFd>, buf: &mut [u8]) -> io::Result<Vec<device::Event>> {
    let mut ready = socket.readable().await?;
    let mut events = Vec::new();
    // Each receive returns one datagram: drain the queue before waiting again.
    while let Ok(received) = ready.try_io(|fd| {
        net::recvfrom(fd, &mut *buf, RecvFlags::empty()).map_err(io::Error::from)
    }) {
        let (n, from) = match received {
            Ok((n, _, from)) => (n, from),
            // Rescanning for the lost events belongs to the device-handling redesign.
            Err(e) if e.raw_os_error() == Some(Errno::NOBUFS.raw_os_error()) => {
                warn!("uevents lost, receive buffer overflowed");
                continue;
            }
            Err(e) => return Err(e),
        };
        let from_kernel = from
            .and_then(|addr| SocketAddrNetlink::try_from(addr).ok())
            .is_some_and(|addr| addr.pid() == 0);
        if !from_kernel {
            debug!("dropped a uevent not sent by the kernel");
            continue;
        }
        match parse_uevent(&buf[..n]) {
            Some(uevent) => events.push(uevent),
            None => warn!("failed to parse uevent"),
        }
    }
    Ok(events)
}

async fn mount_essential() -> io::Result<()> {
    trace!("mounting essential");
    // /qdos is only a mount point here: the root filesystem goes there.
    for dir in ["/proc", "/sys", "/run", "/qdos"] {
        fs::create_dir(dir).await.or_else(|e| {
            if e.kind() == io::ErrorKind::AlreadyExists {
                Ok(())
            } else {
                Err(e)
            }
        })?;
    }

    const NSDX: MountFlags = MountFlags::from_bits_truncate(
        MountFlags::NOSUID.bits() | MountFlags::NODEV.bits() | MountFlags::NOEXEC.bits(),
    );

    let mounts: &[(&str, &str, &str, MountFlags, &std::ffi::CStr)] = &[
        ("devtmpfs", "/dev",  "devtmpfs", MountFlags::empty(), c""),
        ("proc",     "/proc", "proc",     NSDX,                c"hidepid=2"),
        ("sysfs",    "/sys",  "sysfs",    MountFlags::empty(), c""),
        ("tmpfs",    "/run",  "tmpfs",    NSDX,                c"size=8m,mode=755"),
    ];
    for &(src, target, fstype, flags, data) in mounts {
        mount(src, target, fstype, flags, data)?;
    }
    debug!("mounted /dev /proc /sys /run");

    // Rootfs is the initramfs — remount read-only now that the
    // directories for mount points have been created.
    // MS_REMOUNT (0x20) isn't exposed by rustix's MountFlags, smuggle it via from_bits_retain
    const MS_REMOUNT: u32 = 0x20;
    mount("", "/", "", MountFlags::from_bits_retain(MS_REMOUNT) | MountFlags::RDONLY, c"")?;
    debug!("rootfs remounted read-only");

    fs::create_dir_all("/run/qdos").await.ok();
    Ok(())
}

impl Devices {
    async fn handle_block_event(&mut self, event: &device::Event) {
        match &event {
            device::Event::Added(device::Info {
                devname: Some(devname),
                ..
            }) => self.add_block(devname).await,
            device::Event::Removed(device::Info {
                devname: Some(devname),
                ..
            }) => {
                if !self.disks.remove(devname) {
                    return;
                }
                if self.root.as_ref() == Some(devname) {
                    warn!("Root device {devname} removed, /qdos stays mounted");
                } else {
                    debug!("Block device removed: {devname}");
                }
            }
            _ => {}
        }
    }

    async fn handle_drm_event(&mut self, event: &device::Event) {
        let info = match &event {
            device::Event::Added(i) => i,
            device::Event::Removed(i) => i,
            device::Event::Changed(i) => i,
        };

        let Some(card_name) = display::extract_card_name(info.devname.as_deref(), &info.path)
        else {
            return;
        };

        match &event {
            device::Event::Added(_) => self.add_display(card_name).await,
            device::Event::Removed(_) => {
                if let Some(actor) = self.displays.remove(card_name) {
                    debug!("DRM device removed: {card_name}");
                    let _ = actor.stop_gracefully().await;
                }
            }
            device::Event::Changed(_) => {
                if let Some(actor) = self.displays.get(card_name) {
                    let _ = actor.tell(display::ConnectorChanged).await;
                }
            }
        }
    }

    async fn add_display(&mut self, card: &str) {
        if self.displays.contains_key(card) {
            return;
        }
        debug!("DRM device added: {card}");
        let actor = display::Display::spawn(display::Display::new(self.broker.clone(), card.to_owned()));
        actor.wait_for_startup().await;
        self.displays.insert(card.to_owned(), actor);
    }

    async fn handle_net_event(&mut self, event: &device::Event) {
        let info = match &event {
            device::Event::Added(i) => i,
            device::Event::Removed(i) => i,
            device::Event::Changed(i) => i,
        };
        // Net uevents don't always carry DEVNAME; extract interface name from
        // the sysfs path (e.g. "/sys/devices/.../net/eth0").
        let iface_name = info
            .devname
            .as_deref()
            .or_else(|| Path::new(&info.path).file_name()?.to_str())
            .unwrap_or("");
        if iface_name.is_empty() {
            return;
        }

        match &event {
            device::Event::Added(_) => self.add_iface(iface_name).await,
            device::Event::Removed(_) => {
                if self.ifaces.remove(iface_name).is_some() {
                    debug!("Network interface removed: {iface_name}");
                    let event = network::Event::InterfaceDown(iface_name.into());
                    self.report_iface("network/interface_down", event, Iface::Removed(iface_name.into()))
                        .await;
                }
            }
            device::Event::Changed(_) => {
                let Some(link) = self.ifaces.get_mut(iface_name) else {
                    return;
                };
                let info = read_iface(iface_name).await;
                if *link == info.link_state {
                    return;
                }
                *link = info.link_state.clone();
                let topic = match info.link_state {
                    LinkState::Up => "network/link_up",
                    _ => "network/link_down",
                };
                self.report_iface(topic, InterfaceUp(info.clone()), Iface::Updated(info)).await;
            }
        }
    }

    /// Probes a disk or partition and mounts it if it is the first root
    /// filesystem. Skips virtual devices and whole disks that have partitions.
    async fn add_block(&mut self, name: &str) {
        const VIRTUAL: [&str; 4] = ["loop", "ram", "zram", "dm-"];
        if self.disks.contains(name)
            || VIRTUAL.iter().any(|prefix| name.starts_with(prefix))
            || storage::has_partitions(name).await
        {
            return;
        }
        let size_bytes = storage::read_dev_size(name).await;
        if size_bytes < 1024 * 1024 {
            return;
        }
        debug!("Block device added: {name} ({} MB)", size_bytes / (1024 * 1024));
        self.disks.insert(name.to_owned());
        let Some(fs) = storage::probe_root(name).await else {
            return;
        };
        if self.root.is_some() {
            warn!("{name} also carries the root label, not mounted (uuid={})", fs.uuid);
            return;
        }
        match storage::mount_root(name, size_bytes, fs).await {
            Ok(info) => {
                self.root = Some(name.to_owned());
                self.publish("storage/root", qdos_system_api::storage::Event::Root(info));
            }
            Err(e) => warn!("Failed to mount {name}: {e}"),
        }
    }

    fn publish(&self, topic: &str, msg: impl Into<Msg>) {
        let message = Envelope::new(topic, msg);
        let _ = self.broker.tell(qdos_broker::Publish { topic: topic.into(), message }).try_send();
    }

    async fn add_iface(&mut self, name: &str) {
        if self.ifaces.contains_key(name) {
            return;
        }
        debug!("Network interface added: {name}");
        let info = read_iface(name).await;
        self.ifaces.insert(name.to_owned(), info.link_state.clone());
        self.report_iface("network/interface_up", InterfaceUp(info.clone()), Iface::Updated(info)).await;
    }

    /// Publishes `event` for IPC clients and reports the interface to the network task.
    async fn report_iface(&self, topic: &str, event: network::Event, iface: Iface) {
        self.publish(topic, network::Msg::Event(event));
        let _ = self.net.send(iface).await;
    }
}

fn parse_uevent(data: &[u8]) -> Option<device::Event> {
    let fields: HashMap<&str, &str> = str::from_utf8(data)
        .ok()?
        .split('\0')
        .filter_map(|line| line.split_once('='))
        .collect();

    let info = device::Info {
        path: format!("/sys/{}", fields.get("DEVPATH")?.trim_start_matches('/')),
        modalias: fields.get("MODALIAS").map(|s| s.to_string()),
        subsystem: fields.get("SUBSYSTEM").map(|s| s.to_string()),
        devname: fields.get("DEVNAME").map(|s| s.to_string()),
    };

    let event = match *fields.get("ACTION")? {
        "add" => device::Event::Added(info),
        "remove" => device::Event::Removed(info),
        _ => device::Event::Changed(info),
    };

    Some(event)
}
