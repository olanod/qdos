use flate2::bufread::GzDecoder;
use kameo::{message::StreamMessage, prelude::*};
use modules_db::ModulesDb;
use qdos_system_api::{Envelope, device};

use crate::BrokerRef;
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
    str,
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
use tracing::{debug, info, trace, warn};

pub(crate) mod audio;
pub(crate) mod display;
pub mod input;
mod modules_db;
pub(crate) mod network;
pub(crate) mod storage;

/// Read a sysfs file and trim whitespace. Returns empty string on failure.
pub(crate) async fn read_sysfs_trimmed(path: &str) -> String {
    fs::read_to_string(path)
        .await
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

type DeviceDetected = StreamMessage<device::Event, Vec<device::Info>, ()>;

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
    { &["vc4", "v3d", "bcm2835_dma", "sdhci_iproc", "dwc2", "snd_bcm2835"] }
    #[cfg(feature = "hw-rpi5")]
    { &["vc4", "v3d", "bcm2835_dma", "sdhci_iproc", "dwc2", "snd_bcm2835"] }
    #[cfg(feature = "hw-rpi-zero2w")]
    { &["vc4", "bcm2835_dma", "sdhci_iproc", "brcmfmac", "snd_bcm2835"] }
    #[cfg(feature = "hw-librem5")]
    { &["etnaviv", "imx_dcss", "dwc3_imx8mp", "brcmfmac"] }
    #[cfg(not(any(
        feature = "hw-qemu-x86", feature = "hw-qemu-aarch64",
        feature = "hw-rpi4", feature = "hw-rpi5",
        feature = "hw-rpi-zero2w", feature = "hw-librem5",
    )))]
    { &[] }
};

pub async fn device_manager(broker: BrokerRef) -> ActorRef<Devices> {
    let kernel_ver = crate::kernel::release().await;
    let mod_db = ModulesDb::new(Path::new("/lib/modules").join(kernel_ver)).await;
    Devices::spawn(Devices::new(mod_db, broker))
}

pub struct Devices {
    broker: BrokerRef,
    devices: HashMap<String, device::Info>,
    cards: HashMap<String, ActorRef<audio::Audio>>,
    disks: HashMap<String, ActorRef<storage::Storage>>,
    displays: HashMap<String, ActorRef<display::Display>>,
    ifaces: HashMap<String, ActorRef<network::NetIface>>,
    modules: HashSet<PathBuf>,
    mod_db: ModulesDb,
    mon_socket: StdUnixStream,
    mon_abort: Option<AbortHandle>,
}

#[messages]
impl Devices {
    #[message]
    pub fn enumerate(&self) -> Vec<device::Info> {
        self.devices.values().cloned().collect()
    }

    #[message]
    pub fn list_modules(&self) -> Vec<PathBuf> {
        self.modules.iter().cloned().collect()
    }

    /// Query mount point for a disk by name (e.g. "vda").
    #[message]
    pub async fn disk_mount(&self, name: String) -> Option<PathBuf> {
        let disk = self.disks.get(&name)?;
        disk.ask(storage::MountPoint).await.ok().flatten()
    }

    #[message]
    pub async fn load_modules(&mut self, modules: HashSet<String>) -> io::Result<()> {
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

        // Rescan for devices that appeared during module loading
        // (uevents may have been missed if they arrived while loading)
        self.scan_drm_devices().await;
        self.scan_sound_cards().await;
        // Block devices scanned AFTER StreamMessage::Started loads
        // ESSENTIAL_MODULES (btrfs) — otherwise mount fails with ENODEV.

        Ok(())
    }

    async fn scan_sound_cards(&mut self) {
        let Ok(mut entries) = fs::read_dir("/sys/class/sound").await else {
            return;
        };
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            // Only card devices (card0, card1, …)
            let Some(idx_str) = name_str.strip_prefix("card") else {
                continue;
            };
            let Ok(idx) = idx_str.parse::<u32>() else {
                continue;
            };
            if self.cards.contains_key(name_str) {
                continue;
            }
            debug!("Sound card rescan: found {name_str}");
            let actor =
                audio::Audio::spawn(audio::Audio::new(self.broker.clone(), idx));
            actor.wait_for_startup().await;
            self.cards.insert(name_str.to_owned(), actor);
        }
    }

    async fn scan_block_devices(&mut self) {
        let Ok(mut entries) = fs::read_dir("/sys/block").await else {
            return;
        };
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else { continue };
            // Skip non-storage devices.
            if name_str.starts_with("loop")
                || name_str.starts_with("ram")
                || name_str.starts_with("zram")
                || name_str.starts_with("dm-")
            {
                continue;
            }
            if self.disks.contains_key(name_str) {
                continue;
            }
            let size_bytes = storage::read_dev_size(name_str).await;
            if size_bytes < 1024 * 1024 {
                continue;
            }
            info!("Block device found during scan: {name_str} ({} MB)", size_bytes / (1024 * 1024));
            let actor = storage::Storage::spawn(storage::Storage::new(
                self.broker.clone(),
                name_str.to_owned(),
                size_bytes,
            ));
            actor.wait_for_startup().await;
            self.disks.insert(name_str.to_owned(), actor);
        }
    }

    async fn scan_net_ifaces(&mut self) {
        let Ok(mut entries) = fs::read_dir("/sys/class/net").await else {
            return;
        };
        while let Ok(Some(entry)) = entries.next_entry().await {
            if let Some(name) = entry.file_name().to_str() {
                self.add_iface(name).await;
            }
        }
    }

    async fn scan_drm_devices(&mut self) {
        let Ok(mut entries) = fs::read_dir("/sys/class/drm").await else {
            return;
        };
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            // Only look at card devices (card0, card1, ...) not connectors (card0-HDMI-A-1)
            if !name_str.starts_with("card") || name_str.contains('-') {
                continue;
            }
            if self.displays.contains_key(name_str) {
                continue;
            }
            debug!("DRM rescan: found {name_str}");
            let actor = display::Display::spawn(display::Display::new(
                self.broker.clone(),
                name_str.to_owned(),
            ));
            actor.wait_for_startup().await;
            self.displays.insert(name_str.to_owned(), actor);
        }
    }
}

impl Message<DeviceDetected> for Devices {
    type Reply = io::Result<()>;

    async fn handle(
        &mut self,
        msg: DeviceDetected,
        _ctx: &mut Context<Self, Self::Reply>,
    ) -> Self::Reply {
        match msg {
            StreamMessage::Started(initial) => {
                debug!("Initial scan: {} devices", initial.len());
                let modalias_list = initial.iter().filter_map(|d| d.modalias.as_deref());
                let mut modules = self.mod_db.find_all_modules(modalias_list);
                modules.extend(ESSENTIAL_MODULES.iter().map(|s| s.to_string()));
                for blocked in BLACKLISTED_MODULES {
                    modules.remove(*blocked);
                }
                debug!("Loading {} modules", modules.len());
                // Load directly (not via tell) so we block until ALL modules
                // are registered before scanning block devices.
                self.load_modules(modules).await?;
                self.scan_block_devices().await;
                // Interfaces that existed before the uevent socket was bound
                // (built-in drivers, modules loaded in on_start) sent no event.
                self.scan_net_ifaces().await;
            }
            StreamMessage::Next(event) => {
                let (topic, subsystem) = match &event {
                    device::Event::Added(i) => ("device/added", &i.subsystem),
                    device::Event::Removed(i) => ("device/removed", &i.subsystem),
                    device::Event::Changed(i) => ("device/changed", &i.subsystem),
                };
                match subsystem.as_deref() {
                    Some("block") => self.handle_block_event(&event).await,
                    Some("net") => self.handle_net_event(&event).await,
                    Some("drm") => self.handle_drm_event(&event).await,
                    Some("sound") => self.handle_sound_event(&event).await,
                    _ => {}
                }
                let _ = self
                    .broker
                    .tell(qdos_broker::Publish { topic: topic.into(), message: Envelope::new(topic, event) })
                    .try_send();

            }
            StreamMessage::Finished(_) => debug!("Device stream finished"),
        }
        Ok(())
    }
}

impl Devices {
    pub fn new(mod_db: ModulesDb, broker: BrokerRef) -> Self {
        let socket = net::socket_with(
            AddressFamily::NETLINK,
            SocketType::RAW,
            SocketFlags::NONBLOCK,
            Some(KOBJECT_UEVENT),
        )
        .expect("create uevent socket");
        Devices {
            broker,
            devices: HashMap::new(),
            cards: HashMap::new(),
            disks: HashMap::new(),
            displays: HashMap::new(),
            ifaces: HashMap::new(),
            mod_db,
            modules: HashSet::new(),
            mon_socket: StdUnixStream::from(socket),
            mon_abort: None,
        }
    }

    async fn scan_devices(&self) -> io::Result<Vec<device::Info>> {
        let mut devices = Vec::new();
        let mut bus_entries = fs::read_dir(&Path::new("/sys/bus")).await?;

        while let Ok(Some(bus_entry)) = bus_entries.next_entry().await {
            let devices_path = bus_entry.path().join("devices");
            let mut device_entries = fs::read_dir(&devices_path).await?;
            while let Ok(Some(device_entry)) = device_entries.next_entry().await {
                let path = device_entry.path().to_string_lossy().into_owned();
                let modalias = fs::read_to_string(device_entry.path().join("modalias"))
                    .await
                    .ok()
                    .map(|s| s.trim().to_string());
                devices.push(device::Info {
                    path,
                    modalias,
                    subsystem: None,
                    devname: None,
                });
            }
        }
        Ok(devices)
    }

    fn device_monitor(
        socket: StdUnixStream,
    ) -> io::Result<(impl Stream<Item = device::Event>, AbortHandle)> {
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
                    let Some(uevent) = parse_uevent(&buf[..n]) else {
                        warn!("failed to parse uevent");
                        continue;
                    };
                    tx.send(uevent).await.map_err(io::Error::other)?;
                }
                Ok::<_, io::Error>(())
            }
            .inspect_err(|e| debug!("uevent monitor err: {e}"))
        });
        Ok((ReceiverStream::new(rx), handle.abort_handle()))
    }

    async fn mount_essential() -> io::Result<()> {
        trace!("mounting essential");
        for dir in ["/proc", "/sys", "/run", "/qdos", "/data"] {
            fs::create_dir(dir).await.or_else(|e| {
                if e.kind() == io::ErrorKind::AlreadyExists {
                    Ok(())
                } else {
                    Err(e)
                }
            })?;
        }

        const NSD: MountFlags = MountFlags::from_bits_truncate(
            MountFlags::NOSUID.bits() | MountFlags::NODEV.bits(),
        );
        const NSDX: MountFlags =
            MountFlags::from_bits_truncate(NSD.bits() | MountFlags::NOEXEC.bits());

        let mounts: &[(&str, &str, &str, MountFlags, &std::ffi::CStr)] = &[
            ("devtmpfs", "/dev",  "devtmpfs", MountFlags::empty(), c""),
            ("proc",     "/proc", "proc",     NSDX,                c"hidepid=2"),
            ("sysfs",    "/sys",  "sysfs",    MountFlags::empty(), c""),
            ("tmpfs",    "/run",  "tmpfs",    NSDX,                c"size=8m,mode=755"),
            ("tmpfs",    "/data", "tmpfs",    NSDX,                c"size=1m,mode=755"),
            ("tmpfs",    "/qdos", "tmpfs",    NSD,                 c"size=32m,mode=755"),
        ];
        for &(src, target, fstype, flags, data) in mounts {
            mount(src, target, fstype, flags, data)?;
        }
        debug!("mounted /dev /proc /sys /run /data /qdos");

        // Rootfs is the initramfs — remount read-only now that the
        // directories for mount points have been created.
        // MS_REMOUNT (0x20) isn't exposed by rustix's MountFlags, smuggle it via from_bits_retain
        const MS_REMOUNT: u32 = 0x20;
        mount("", "/", "", MountFlags::from_bits_retain(MS_REMOUNT) | MountFlags::RDONLY, c"")?;
        debug!("rootfs remounted read-only");

        fs::create_dir_all("/run/qdos").await.ok();
        Ok(())
    }
}

impl Actor for Devices {
    type Args = Self;
    type Error = io::Error;

    async fn on_start(mut hw: Self::Args, actor_ref: ActorRef<Self>) -> Result<Self, Self::Error> {
        Self::mount_essential().await?;

        // Load board-specific + essential modules before returning from
        // on_start. This guarantees they're available when wait_for_startup()
        // resolves — critical because input_manager needs `evdev` (which
        // creates /dev/input/eventN nodes) to be loaded before its coldplug
        // loop starts.
        {
            let mut boot_mods: HashSet<String> = BOARD_MODULES.iter().map(|s| s.to_string()).collect();
            boot_mods.extend(ESSENTIAL_MODULES.iter().map(|s| s.to_string()));
            let _ = hw.load_modules(boot_mods).await;
        }

        net::bind(&hw.mon_socket, &SocketAddrNetlink::new(0, 1))?;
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
        stop_all(&mut self.cards).await;
        stop_all(&mut self.ifaces).await;
        stop_all(&mut self.displays).await;
        stop_all(&mut self.disks).await;
        if let Some(task) = self.mon_abort.as_ref() {
            trace!("Stopping monitor stream");
            task.abort()
        };
        Ok(())
    }
}

impl Devices {
    async fn handle_block_event(&mut self, event: &device::Event) {
        match &event {
            device::Event::Added(device::Info {
                devname: Some(devname),
                ..
            }) => {
                if self.disks.contains_key(devname) {
                    return;
                }
                let size_bytes = storage::read_dev_size(devname).await;
                if size_bytes < 1024 * 1024 {
                    return;
                }
                debug!("Block device added: {devname}");
                let actor = storage::Storage::spawn(storage::Storage::new(
                    self.broker.clone(),
                    devname.to_owned(),
                    size_bytes,
                ));
                actor.wait_for_startup().await;
                self.disks.insert(devname.to_owned(), actor);
            }
            device::Event::Removed(device::Info {
                devname: Some(devname),
                ..
            }) => {
                if let Some(actor) = self.disks.remove(devname) {
                    debug!("Block device removed: {devname}");
                    let _ = actor.stop_gracefully().await;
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
            device::Event::Added(_) => {
                if self.displays.contains_key(card_name) {
                    return;
                }
                debug!("DRM device added: {card_name}");
                let actor = display::Display::spawn(display::Display::new(
                    self.broker.clone(),
                    card_name.to_owned(),
                ));
                actor.wait_for_startup().await;
                self.displays.insert(card_name.to_owned(), actor);
            }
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

    async fn handle_sound_event(&mut self, event: &device::Event) {
        let info = match &event {
            device::Event::Added(i) => i,
            device::Event::Removed(i) => i,
            device::Event::Changed(_) => return,
        };
        // Sound uevents arrive for many sub-nodes (pcmC0D0p, controlC0, timer, …).
        // We only care about the card-level device whose sysfs name is "card{N}".
        let card_name = std::path::Path::new(&info.path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("");
        let Some(idx_str) = card_name.strip_prefix("card") else {
            return;
        };
        let Ok(idx) = idx_str.parse::<u32>() else {
            return;
        };

        match &event {
            device::Event::Added(_) => {
                if self.cards.contains_key(card_name) {
                    return;
                }
                debug!("Sound card added: {card_name}");
                let actor =
                    audio::Audio::spawn(audio::Audio::new(self.broker.clone(), idx));
                actor.wait_for_startup().await;
                self.cards.insert(card_name.to_owned(), actor);
            }
            device::Event::Removed(_) => {
                if let Some(actor) = self.cards.remove(card_name) {
                    debug!("Sound card removed: {card_name}");
                    let _ = actor.stop_gracefully().await;
                }
            }
            _ => {}
        }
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
                if let Some(actor) = self.ifaces.remove(iface_name) {
                    debug!("Network interface removed: {iface_name}");
                    let _ = actor.stop_gracefully().await;
                }
            }
            device::Event::Changed(_) => {
                if let Some(actor) = self.ifaces.get(iface_name) {
                    let _ = actor.tell(network::LinkChanged).await;
                }
            }
        }
    }

    async fn add_iface(&mut self, name: &str) {
        if self.ifaces.contains_key(name) {
            return;
        }
        debug!("Network interface added: {name}");
        let actor =
            network::NetIface::spawn(network::NetIface::new(self.broker.clone(), name.to_owned()));
        actor.wait_for_startup().await;
        self.ifaces.insert(name.to_owned(), actor);
    }
}

async fn stop_all<A: Actor>(map: &mut HashMap<String, ActorRef<A>>) {
    for (_, actor) in map.drain() {
        let _ = actor.stop_gracefully().await;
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
