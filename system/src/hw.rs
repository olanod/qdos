use qdos::{
    Reply,
    network::{InterfaceInfo, InterfaceKind, LinkState},
    wifi::Failure,
};

use crate::{
    app::{AboutSleep, AboutSound, AboutWifi, Essential, Readiness, Writing},
    bus::Bus,
    network::{Iface, RESOLV_CONF, has_link, read_iface},
    system::Outcome,
};
use bootstate::Slot;
use rustix::{
    fs::{AtFlags, Mode, OFlags, mkdirat, open, openat, unlinkat},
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
    ffi::CString,
    fmt,
    fs::File,
    os::fd::OwnedFd,
    path::Path,
    str,
    sync::OnceLock,
};
use tokio::{
    fs,
    io::{self, Interest, unix::AsyncFd},
    sync::{mpsc, watch},
    task,
    time::{self, Duration, Instant},
};
use tracing::{debug, info, trace, warn};

mod battery;
mod clock;
pub(crate) mod companion;
pub(crate) mod display;
pub(crate) mod glasses;
mod i2c;
pub mod input;
mod link;
mod port;
pub mod secrets;
mod sleep;
pub(crate) mod sound;
mod speed;
pub(crate) mod storage;
mod update;
pub(crate) mod watchdog;
mod wifi;

pub(crate) use storage::{keep_failure_log, unmount_root};

/// A uevent: what happened to which device.
struct Uevent {
    action: Action,
    path: String,
    subsystem: Option<String>,
    devname: Option<String>,
    /// A whole disk's media changed (`DISK_MEDIA_CHANGE=1`) or its size did (`RESIZE=1`).
    media: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    Add,
    Remove,
    /// Its driver is gone from it.
    Unbind,
    Change,
}

/// How long the root stays mounted before the running slot counts as healthy and a
/// trial commits (docs/how-it-works.md, "Health and the watchdog").
const HEALTHY: Duration = Duration::from_secs(30);
/// How long a trial has to commit, from the system's start: about twice what the
/// root's tries take at most, then `HEALTHY`.
const TRIAL: Duration = Duration::from_secs(120);

/// Mounts /dev, /proc, /sys and /run, reads the boot script's arguments, then loads
/// the board's modules, the last that may be loaded. Starts the companion's task if
/// the image has one: the devices tell it when its tty is there. By `stop` it asks for a stop as
/// the battery is empty. No sleep begins while `writing` is held.
pub async fn start(
    bus: Bus,
    net: mpsc::Sender<Iface>,
    stop: mpsc::Sender<Outcome>,
    writing: Writing,
) -> io::Result<(Devices, Option<companion::Companion>)> {
    mount_essential().await?;
    let cmdline = fs::read_to_string("/proc/cmdline").await.unwrap_or_default();
    let args = BootArgs::parse(&cmdline);
    match args.slot {
        Some(slot) if args.state_lost => info!("Booted slot {slot}, the boot state was lost"),
        Some(slot) => info!("Booted slot {slot}"),
        None => {}
    }
    if args.root.is_none() {
        warn!("No qd.root on the kernel command line: no root is mounted");
    }
    // Without a slot from the boot script, the boot state is left alone.
    let slot = args.slot.and_then(|name| {
        Slot::parse(name).or_else(|| {
            warn!("qd.slot={name} is neither A nor B: the boot state is left alone");
            None
        })
    });
    let trust = slot.and_then(|_| update::Trust::read());
    // Bound before the first module load, so no uevent is missed.
    let socket = net::socket_with(
        AddressFamily::NETLINK,
        SocketType::RAW,
        SocketFlags::NONBLOCK | SocketFlags::CLOEXEC,
        Some(KOBJECT_UEVENT),
    )?;
    net::bind(&socket, &SocketAddrNetlink::new(0, 1))?;
    let uevents = AsyncFd::with_interest(socket, Interest::READABLE)?;
    let links = AsyncFd::with_interest(link::listen(None, link::GROUP)?, Interest::READABLE)?;
    load_modules(cmdline.clone()).await;
    speed::start();
    // After the drivers: the kernel sets the clock from the board's own as that appears.
    clock::start();
    tokio::spawn(clock::run(bus.clone()));
    let battery = battery::start(bus.clone(), stop);
    // The image holds no other module, and none may come from anywhere else: no
    // driver to bind to what is plugged in, and no code in the kernel. Until the
    // next boot.
    if let Err(e) = fs::write("/proc/sys/kernel/modules_disabled", "1").await {
        warn!("Disabling module loading failed: {e}");
    }
    let (mcu, companion) = companion::device()
        .map(|device| {
            let (tty, present) = watch::channel(None);
            let (committed, committed_rx) = watch::channel(false);
            let cgroup = confined_cgroup("companion");
            let companion = companion::Companion::start(present, committed_rx, writing.clone(), cgroup);
            (Mcu { device, tty, committed }, companion)
        })
        .unzip();
    let uncommitted = args.trial || args.state_lost;
    let devices = Devices {
        mcu,
        displays: display::Displays::new(bus.clone(), "/sys/class/drm", display::modesets),
        sound: sound::Sound::new(bus.clone()),
        wifi: wifi::Wifi::new(bus.clone(), writing.clone()),
        disks: HashSet::new(),
        root_uuid: args.root.map(str::to_owned),
        retries: Retries::default(),
        root: None,
        slot,
        uncommitted,
        sleeps: sleep::Sleeps::new(bus.clone(), battery, writing.clone(), uncommitted),
        writing,
        bus,
        trust,
        updater: None,
        healthy_at: None,
        commit_by: trial_deadline(&args, slot, Instant::now()),
        ifaces: HashMap::new(),
        net,
        uevents,
        links,
    };
    Ok((devices, companion))
}

/// Restarts at once through the kernel's emergency restart, a panic's: the reboot
/// notifiers and the drivers' shutdown hooks do not run, so a watchdog armed before
/// keeps running through it. Writing to `/proc/sysrq-trigger` needs root only, not
/// `kernel.sysrq`. Returns only if the restart could not be asked for.
pub fn emergency_restart() {
    // It does not wait for the serial console either, and would cut short what was
    // logged last (seen in the VM). On anything but a tty this does nothing.
    let _ = rustix::termios::tcdrain(std::io::stderr());
    if let Err(e) = std::fs::write("/proc/sysrq-trigger", "b") {
        warn!("supervisor: no emergency restart: {e}");
    }
}

/// The cgroup the app `name`, one of `apps`, is to run in, made afresh for each of
/// its starts in a cgroup v2 mounted at `/sys/fs/cgroup`: its directory, through
/// which the app joins it and is killed with whatever it started; an OOM kill takes
/// it whole. It runs at most `APP_PIDS` processes and uses at most an equal share of
/// the apps' memory limit. It is made in `apps`, which the first call makes, and
/// which holds that limit. Nothing if there can be no cgroup. Fails while the last
/// run's cgroup cannot be removed, such as while a process of it is still dying.
pub fn app_cgroup(name: &str, apps: u32) -> io::Result<Option<OwnedFd>> {
    static APPS: OnceLock<Option<(OwnedFd, Option<u64>)>> = OnceLock::new();
    let Some((all, limit)) = APPS.get_or_init(apps_cgroup) else { return Ok(None) };
    // The last run's, which its kill emptied: its counts, of OOM kills among them,
    // start over.
    match unlinkat(all, name, AtFlags::REMOVEDIR) {
        Ok(()) | Err(Errno::NOENT) => {}
        Err(e) => return Err(io::Error::new(e.kind(), format!("its last cgroup cannot be removed: {e}"))),
    }
    let app = match make_cgroup(all, name) {
        Ok(app) => app,
        Err(e) => {
            warn!("No cgroup for app {name}: what it starts can outlive it: {e}");
            return Ok(None);
        }
    };
    let memory = limit.map(|limit| (limit / u64::from(apps.max(1))).to_string());
    // Each holds without the others; the group kill without a limit too, for the
    // kernel's own OOM kill.
    let limits = [("pids.max", Some(APP_PIDS)), ("memory.max", memory.as_deref()), ("memory.oom.group", Some("1"))];
    for (file, value) in limits.into_iter().filter_map(|(file, value)| Some((file, value?))) {
        if let Err(e) = write_at(&app, file, value) {
            warn!("No {file} for app {name}: {e}");
        }
    }
    Ok(Some(app))
}

/// The cgroup of all apps, which holds their memory limit, all memory but
/// `RESERVE`, and gives them the controllers for their own limits; and that limit,
/// if there is one.
fn apps_cgroup() -> Option<(OwnedFd, Option<u64>)> {
    let (apps, root) = cgroup("apps").inspect_err(|e| warn!("No cgroups for the apps: {e}")).ok()?;
    // Without a controller the apps are still contained, only not limited.
    let enable = |controller| {
        write_at(root, "cgroup.subtree_control", controller)
            .and_then(|()| write_at(&apps, "cgroup.subtree_control", controller))
    };
    if let Err(e) = enable("+pids") {
        warn!("No limit on the apps' processes: {e}");
    }
    let info = system::sysinfo();
    let total = info.totalram * u64::from(info.mem_unit);
    let limit = memory_limit(total, RESERVE);
    let limited = enable("+memory")
        .and_then(|()| limit.map_or(Ok(()), |limit| write_at(&apps, "memory.max", &limit.to_string())));
    let limit = match (limited, limit) {
        (Err(e), _) => {
            warn!("No limit on the apps' memory: {e}");
            None
        }
        (Ok(()), Some(limit)) => {
            info!("The apps may use {} of {} MiB of memory", limit >> 20, total >> 20);
            Some(limit)
        }
        (Ok(()), None) => {
            warn!(
                "No limit on the apps' memory: {} MiB leave less than {} MiB past the reserve of {} MiB",
                total >> 20,
                MIN_APPS_MEMORY >> 20,
                RESERVE >> 20
            );
            None
        }
    };
    Some((apps, limit))
}

/// The cgroup `name` for the companion, or for a process that reads what access points send:
/// one process, which can start no other, and at most `CONFINED_MEMORY`, which the reserve
/// holds; an OOM kill takes it. Without a cgroup it runs all the same, and only it is killed.
fn confined_cgroup(name: &str) -> Option<OwnedFd> {
    let (dir, root) = cgroup(name).inspect_err(|e| warn!("No cgroup {name}: {e}")).ok()?;
    let limited = write_at(root, "cgroup.subtree_control", "+pids +memory")
        .and_then(|()| write_at(&dir, "pids.max", "1"))
        .and_then(|()| write_at(&dir, "memory.max", &CONFINED_MEMORY.to_string()))
        .and_then(|()| write_at(&dir, "memory.oom.group", "1"));
    if let Err(e) = limited {
        warn!("No limits on the cgroup {name}: {e}");
    }
    Some(dir)
}

/// cgroup v2, mounted at `/sys/fs/cgroup` by the first call.
fn cgroups() -> rustix::io::Result<&'static OwnedFd> {
    const PATH: &str = "/sys/fs/cgroup";
    static ROOT: OnceLock<rustix::io::Result<OwnedFd>> = OnceLock::new();
    let root = ROOT.get_or_init(|| mount("cgroup2", PATH, "cgroup2", NSDX, c"").and_then(|()| open(PATH, DIR, Mode::empty())));
    root.as_ref().map_err(|e| *e)
}

/// The directory of the cgroup `name`, made if need be, and the root's.
fn cgroup(name: &str) -> rustix::io::Result<(OwnedFd, &'static OwnedFd)> {
    let root = cgroups()?;
    Ok((make_cgroup(root, name)?, root))
}

/// The directory of the cgroup `name` in `parent`, made if need be.
fn make_cgroup(parent: &OwnedFd, name: &str) -> rustix::io::Result<OwnedFd> {
    match mkdirat(parent, name, Mode::from_raw_mode(0o755)) {
        Ok(()) | Err(Errno::EXIST) => {}
        Err(e) => return Err(e),
    }
    openat(parent, name, DIR, Mode::empty())
}

const DIR: OFlags = OFlags::RDONLY.union(OFlags::DIRECTORY).union(OFlags::CLOEXEC);

/// The most memory such a process may use: a guess, far above the few buffers of
/// kilobytes that each holds.
const CONFINED_MEMORY: u64 = 16 << 20;

/// The most processes an app may run, its threads included: a choice until a
/// distro sizes it, as it is to size each app's memory.
const APP_PIDS: &str = "1024";

/// The memory kept from the apps, for PID 1, the system process, the companion
/// and the kernel. A choice, to revisit once the A7Z's RAM is measured.
const RESERVE: u64 = 256 << 20;
/// The least memory limit worth setting: below it the apps are left unlimited,
/// as a smaller limit would leave them nothing to run in.
const MIN_APPS_MEMORY: u64 = 64 << 20;

/// The apps' memory limit out of `total`: all of it but `reserve`, if that
/// leaves at least `MIN_APPS_MEMORY`.
fn memory_limit(total: u64, reserve: u64) -> Option<u64> {
    total.checked_sub(reserve).filter(|&limit| limit >= MIN_APPS_MEMORY)
}

/// Writes `value` to the file `name` in the directory `dir`.
fn write_at(dir: &OwnedFd, name: &str, value: &str) -> rustix::io::Result<()> {
    let file = openat(dir, name, OFlags::WRONLY | OFlags::CLOEXEC, Mode::empty())?;
    rustix::io::write(file, value.as_bytes()).map(drop)
}

/// What the boot script adds to the kernel command line. It appends its words after
/// the slot's own text, so the last of each wins.
#[derive(Debug, Default, PartialEq)]
struct BootArgs<'a> {
    /// The partition UUID of the root filesystem.
    root: Option<&'a str>,
    slot: Option<&'a str>,
    /// The boot script consumed a trial of this slot.
    trial: bool,
    /// Neither copy of the boot state could be read.
    state_lost: bool,
}

impl<'a> BootArgs<'a> {
    fn parse(cmdline: &'a str) -> Self {
        let words = || cmdline.split_ascii_whitespace();
        // An empty last value is none: it must not match, nor fall back to an earlier one.
        let last = |key| words().filter_map(|word| word.strip_prefix(key)).last().filter(|v| !v.is_empty());
        BootArgs {
            root: last("qd.root="),
            slot: last("qd.slot="),
            trial: words().any(|word| word == "qd.trial"),
            state_lost: words().any(|word| word == "qd.state=lost"),
        }
    }
}

/// When a boot that started at `now` must have committed: a trial the boot script
/// consumed, whose restart boots the committed slot. Not a boot with lost state,
/// which has no committed slot to go back to, nor one without a slot, which commits
/// nothing.
fn trial_deadline(args: &BootArgs, slot: Option<Slot>, now: Instant) -> Option<Instant> {
    slot.filter(|_| args.trial).map(|_| now + TRIAL)
}

/// Loads the modules `/lib/modules/order` names, in its order. They are the only
/// ones in the image, and nothing a device sends picks one.
async fn load_modules(cmdline: String) {
    let loaded = task::spawn_blocking(move || {
        let order = match std::fs::read_to_string("/lib/modules/order") {
            Ok(order) => order,
            Err(e) => return warn!("No modules: /lib/modules/order: {e}"),
        };
        let mut feeds = false;
        for name in order.lines() {
            let module = File::open(format!("/lib/modules/{name}.ko"));
            let parameters = module_parameters(&cmdline, name);
            match module.and_then(|ko| Ok(system::finit_module(ko, &parameters, 0)?)) {
                Err(e) if e.kind() != io::ErrorKind::AlreadyExists => {
                    warn!("Failed loading {name}: {e}")
                }
                _ => {}
            }
            // At once after its driver, whichever that was.
            feeds = feeds || port::only_feeds();
        }
    });
    if let Err(e) = loaded.await {
        warn!("Loading modules failed: {e}");
    }
}

/// The parameters that the kernel command line gives the module `name`: each word
/// `<name>.<parameter>`, in which `-` and `_` are the same, less the name.
fn module_parameters(cmdline: &str, name: &str) -> CString {
    let underscored = |name: &str| name.replace('-', "_");
    let of_module = |word: &str| {
        let (module, parameter) = word.split_once('.')?;
        (underscored(module) == underscored(name)).then(|| parameter.to_owned())
    };
    let parameters: Vec<_> = cmdline.split_ascii_whitespace().filter_map(of_module).collect();
    // The kernel gives a command line without a NUL.
    CString::new(parameters.join(" ")).unwrap_or_default()
}

/// What the companion's task is told of the board's MCU.
struct Mcu {
    device: ::companion::Device,
    /// The tty of it that is there.
    tty: watch::Sender<Option<String>>,
    /// The slot has committed, and the root is mounted: its firmware may be flashed.
    committed: watch::Sender<bool>,
}

pub struct Devices {
    bus: Bus,
    mcu: Option<Mcu>,
    /// Block devices already looked at: the scan and a uevent can both report one.
    disks: HashSet<String>,
    /// The partition UUID `qd.root` names: the only device read.
    root_uuid: Option<String>,
    /// Root candidates that failed, to try again until a root is mounted.
    retries: Retries,
    /// The device the root filesystem was mounted from. Kept after its removal:
    /// the mount outlives the device node.
    root: Option<String>,
    /// The slot the boot script booted, if it named one: the update machinery is on.
    slot: Option<Slot>,
    /// Booted as a trial or with lost state: not committed, until this boot commits.
    uncommitted: bool,
    writing: Writing,
    sleeps: sleep::Sleeps,
    /// What bundles must match; without it no slot is written.
    trust: Option<update::Trust>,
    /// Started once the root is mounted.
    updater: Option<update::Updater>,
    /// When the slot counts as healthy and may commit; set when the root is mounted.
    healthy_at: Option<Instant>,
    /// A trial not committed by then ends the system process: the root never
    /// mounted, the commit failed, the system was not ready or an essential app was
    /// not. Only while it is set does the commit wait for the essential apps.
    commit_by: Option<Instant>,
    displays: display::Displays,
    /// Network interfaces by name, with their last link state.
    ifaces: HashMap<String, InterfaceInfo>,
    net: mpsc::Sender<Iface>,
    /// If the image can read what access points send.
    wifi: Option<wifi::Wifi>,
    sound: sound::Sound,
    uevents: AsyncFd<OwnedFd>,
    /// The kernel's messages on interfaces: a link that comes or goes gives no uevent.
    links: AsyncFd<OwnedFd>,
}

impl Devices {
    /// Looks at what exists, then handles uevents and changes of links. A trial commits
    /// once healthy and once `essential` has every essential app ready. Returns only if
    /// receiving fails, or a trial did not commit in time, or an essential app failed in it.
    pub async fn run(
        mut self,
        mut essential: watch::Receiver<Essential>,
        mut about_wifi: mpsc::Receiver<AboutWifi>,
        mut about_sound: mpsc::Receiver<AboutSound>,
        mut about_sleep: mpsc::Receiver<AboutSleep>,
    ) -> io::Result<()> {
        self.scan().await;
        // Each future of the loop has one of its own.
        let (mut buf, mut link_buf) = (vec![0u8; 8192], vec![0u8; 8192]);
        let mut poll = time::interval(Duration::from_secs(2));
        loop {
            // Seen whatever the boot, or `changed` would wake the loop again at once.
            let ready = essential.borrow_and_update().ready();
            // Only a consumed trial waits for the essential apps: any other boot
            // commits once healthy, as one with lost state must, whose next update is
            // how a broken app gets mended.
            let open = self.commit_by.is_none()
                || match ready {
                    Readiness::Ready => true,
                    Readiness::Waiting => false,
                    // Once the root is mounted, which keeps the failure log; a root
                    // that never mounts leaves it to the deadline.
                    Readiness::Failed(failed) if self.root.is_some() => {
                        // The supervisor restarts at once in a trial, and the committed
                        // slot boots.
                        warn!("In the trial, {failed}: it ends, and the committed slot boots next");
                        return Err(io::Error::other(failed.to_string()));
                    }
                    Readiness::Failed(_) => false,
                };
            tokio::select! {
                received = recv(&self.links, &mut link_buf, link::parse) => {
                    let (mut changes, lost) = received?;
                    if lost {
                        changes.clear();
                        for name in self.ifaces.keys() {
                            let info = read_iface(name).await;
                            changes.push((info.index, info.link_state, true));
                        }
                    }
                    for (index, state, up) in changes {
                        self.link_changed(index, state, up).await;
                    }
                },
                received = recv(&self.uevents, &mut buf, parse_uevent) => {
                    let (events, lost) = received?;
                    for event in events {
                        self.handle(event).await;
                    }
                    if lost {
                        // A device may have gone, or come back under another name,
                        // unseen: disks but the mounted root, the MCU's tty, input
                        // devices, glasses and sound streams are looked at afresh, and root
                        // candidates tried at once. Interfaces and displays are not (#11).
                        input::forget_all(&self.bus);
                        glasses::forget_all(&self.bus);
                        self.sound.forget_all();
                        let root = &self.root;
                        self.disks.retain(|name| root.as_ref() == Some(name));
                        self.retries = Retries::default();
                        if let Some(mcu) = &self.mcu {
                            mcu.tty.send_replace(None);
                        }
                        self.scan().await;
                    }
                },
                Some(asked) = about_wifi.recv() => match &self.wifi {
                    Some(wifi) => wifi.ask(asked),
                    None => _ = asked.answer.send(Reply::Wifi(Failure::NoRadio)),
                },
                Some(asked) = about_sound.recv() => self.sound.ask(asked),
                Some(asked) = about_sleep.recv() => self.sleeps.ask(asked.answer),
                Some(news) = self.sound.news() => self.sound.handle(news),
                _ = poll.tick(), if self.displays.polled() => self.displays.refresh().await,
                () = sleep_until(self.retries.next()) => {
                    for name in self.retries.take_due(Instant::now()) {
                        self.add_block(&name).await;
                    }
                },
                // Once healthy, and in a trial as soon as the essential apps are ready.
                () = sleep_until(self.healthy_at), if open => {
                    self.healthy_at = None;
                    // A system that is stopping, for a failure perhaps, is not healthy:
                    // committing now would reboot into the slot that just failed.
                    let ready = self.bus.lock().retains("system/ready");
                    if let (true, Some(root), Some(slot)) = (ready, &self.root, self.slot)
                        && storage::commit(root, slot).await
                    {
                        self.commit_by = None;
                        self.sleeps.committed();
                        if let Some(updater) = &self.updater {
                            updater.committed();
                        }
                        if let Some(mcu) = &self.mcu {
                            mcu.committed.send_replace(true);
                        }
                    }
                },
                // Looked at again at the top.
                () = changed(&mut essential) => {},
                // The supervisor restarts at once in a trial, and the committed slot boots.
                () = sleep_until(self.commit_by) => {
                    let root = if self.root.is_some() { "" } else { ", no root was mounted" };
                    let waiting = Vec::from_iter(essential.borrow().waiting().map(ToString::to_string));
                    let waiting = match waiting.is_empty() {
                        true => String::new(),
                        false => format!("; it waited for essential apps {}", waiting.join(", ")),
                    };
                    warn!(
                        "The trial did not commit within {} s{root}: it ends, and the committed slot boots next{waiting}",
                        TRIAL.as_secs()
                    );
                    return Err(io::Error::other("the trial did not commit in time"));
                },
            }
        }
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
                self.displays.add(card).await;
            }
        }
        for id in class_entries("input").await.iter().filter_map(|name| input::device_id(name)) {
            input::add(&self.bus, id);
        }
        for name in class_entries("tty").await {
            self.add_tty(&name);
        }
        for name in entries(Path::new(crate::app::glasses::DEVICES)).await {
            glasses::add(&self.bus, &name);
        }
        for name in class_entries("sound").await {
            self.sound.add(&name);
        }
    }

    async fn handle(&mut self, event: Uevent) {
        match event.subsystem.as_deref() {
            Some("block") => self.handle_block_event(&event).await,
            Some("net") => self.handle_net_event(&event).await,
            Some("drm") => self.handle_drm_event(&event).await,
            Some("input") => self.handle_input_event(&event),
            // A USB device's or interface's: `1-1`, `1-1:1.3`.
            Some("usb") => match (event.action, event.path.rsplit_once('/')) {
                (Action::Add, Some((_, name))) => glasses::add(&self.bus, name),
                (Action::Remove, Some((_, name))) => glasses::remove(&self.bus, name),
                (Action::Unbind, Some((_, name))) => glasses::unbound(&self.bus, name),
                _ => {}
            },
            // A stream's, `snd/pcmC0D0c`, or another of a sound card's nodes.
            Some("sound") => match (event.action, event.devname.as_deref().and_then(|name| name.strip_prefix("snd/"))) {
                (Action::Add, Some(name)) => self.sound.add(name),
                (Action::Remove, Some(name)) => self.sound.remove(name),
                _ => {}
            },
            Some("tty") => match (event.action, event.devname.as_deref()) {
                (Action::Add, Some(name)) => self.add_tty(name),
                (Action::Remove, Some(name)) => self.remove_tty(name),
                _ => {}
            },
            _ => {}
        }
    }

    /// The companion's tty, if it is the board's MCU device and none is held. A
    /// tty whose device left may still be listed, as a virtio console's is: the
    /// companion's start fails then.
    fn add_tty(&self, name: &str) {
        let Some(Mcu { device, tty, .. }) = &self.mcu else { return };
        if tty.borrow().is_none() && device.matches(Path::new("/sys/class/tty"), name) {
            tty.send_replace(Some(name.to_owned()));
        }
    }

    fn remove_tty(&self, name: &str) {
        if let Some(Mcu { tty, .. }) = &self.mcu {
            tty.send_if_modified(|tty| tty.take_if(|tty| tty == name).is_some());
        }
    }

    /// Whether the slot this boot runs from the root `root` is committed. A boot
    /// without slots, the kernel started directly, has no other system to fall
    /// back to: it counts as committed.
    async fn committed(&self, root: &str) -> bool {
        let Some(slot) = self.slot else { return true };
        let root = root.to_owned();
        let read = task::spawn_blocking(move || storage::is_committed(&root, slot)).await;
        match read.map_err(io::Error::other).and_then(|read| read) {
            Ok(committed) => !self.uncommitted && committed,
            Err(e) => {
                warn!("No boot state, so the slot counts as uncommitted: {e}");
                false
            }
        }
    }

    /// Acts on `input/eventN` devices only: the subsystem also reports `inputN`,
    /// `mouseN` and `mice`.
    fn handle_input_event(&self, event: &Uevent) {
        let devname = event.devname.as_deref().and_then(|name| name.strip_prefix("input/"));
        let Some(id) = devname.and_then(input::device_id) else {
            return;
        };
        match event.action {
            Action::Add => input::add(&self.bus, id),
            Action::Remove => input::remove(&self.bus, id),
            Action::Change | Action::Unbind => {}
        }
    }
}

/// How often a root candidate is tried in all, and the wait after its first failure,
/// which grows by as much after each: a card that is slow to answer at first, or a
/// mount that fails once, does not leave the boot without its root.
const ROOT_TRIES: u32 = 4;
const ROOT_RETRY: Duration = Duration::from_secs(2);

/// Root candidates that failed, by name: how often, and when each is tried next.
#[derive(Default)]
struct Retries(HashMap<String, (u32, Option<Instant>)>);

impl Retries {
    /// `name` failed at `now`: the wait before it is tried again, none once it has had
    /// all its tries.
    fn failed(&mut self, name: &str, now: Instant) -> Option<Duration> {
        let (failures, due) = self.0.entry(name.to_owned()).or_default();
        *failures += 1;
        let wait = (*failures < ROOT_TRIES).then(|| ROOT_RETRY * *failures);
        *due = wait.map(|wait| now + wait);
        wait
    }

    /// When the next try is due.
    fn next(&self) -> Option<Instant> {
        self.0.values().filter_map(|&(_, due)| due).min()
    }

    /// Those due at `now`, in the order of their names: each is due again only once it
    /// failed again.
    fn take_due(&mut self, now: Instant) -> Vec<String> {
        let mut due: Vec<_> = self
            .0
            .iter_mut()
            .filter_map(|(name, (_, due))| due.take_if(|due| *due <= now).map(|_| name.clone()))
            .collect();
        due.sort();
        due
    }

    /// `name` is gone: one that comes back has all its tries.
    fn forget(&mut self, name: &str) {
        self.0.remove(name);
    }
}

/// Waits until more became of the essential apps; for ever once no app is left.
async fn changed(essential: &mut watch::Receiver<Essential>) {
    if essential.changed().await.is_err() {
        std::future::pending().await
    }
}

/// Sleeps until `deadline`; without one, for ever.
async fn sleep_until(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

/// The names under `/sys/class/<class>`.
async fn class_entries(class: &str) -> Vec<String> {
    entries(&Path::new("/sys/class").join(class)).await
}

/// The names in the directory `dir`; none if it cannot be read.
async fn entries(dir: &Path) -> Vec<String> {
    let mut names = Vec::new();
    let Ok(mut entries) = fs::read_dir(dir).await else {
        return names;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        names.extend(entry.file_name().into_string());
    }
    names
}

/// Waits for the netlink socket to be readable and receives the messages queued, each as
/// `parse` reads it, dropping those not sent by the kernel, and whether some were lost to a full
/// receive buffer. Cancel safe: nothing is awaited once the socket is readable.
async fn recv<T>(
    socket: &AsyncFd<OwnedFd>,
    buf: &mut [u8],
    parse: impl Fn(&[u8]) -> Option<T>,
) -> io::Result<(Vec<T>, bool)> {
    let mut ready = socket.readable().await?;
    let (mut events, mut lost) = (Vec::new(), false);
    // Each receive returns one datagram: drain the queue before waiting again.
    while let Ok(received) = ready.try_io(|fd| {
        net::recvfrom(fd, &mut *buf, RecvFlags::empty()).map_err(io::Error::from)
    }) {
        let (n, from) = match received {
            Ok((n, _, from)) => (n, from),
            Err(e) if e.raw_os_error() == Some(Errno::NOBUFS.raw_os_error()) => {
                warn!("messages of the kernel lost, receive buffer overflowed");
                lost = true;
                continue;
            }
            Err(e) => return Err(e),
        };
        let from_kernel = from
            .and_then(|addr| SocketAddrNetlink::try_from(addr).ok())
            .is_some_and(|addr| addr.pid() == 0);
        if !from_kernel {
            debug!("dropped a message not sent by the kernel");
            continue;
        }
        match parse(&buf[..n]) {
            Some(event) => events.push(event),
            None => debug!("skipped a message of the kernel"),
        }
    }
    Ok((events, lost))
}

const NSDX: MountFlags = MountFlags::from_bits_truncate(
    MountFlags::NOSUID.bits() | MountFlags::NODEV.bits() | MountFlags::NOEXEC.bits(),
);

async fn mount_essential() -> io::Result<()> {
    trace!("mounting essential");
    // /qdos and /models are only mount points here: the root filesystem goes to the one, and the
    // partition with the models to the other.
    for dir in ["/etc", "/proc", "/sys", "/run", "/qdos", "/models"] {
        fs::create_dir(dir).await.or_else(|e| {
            if e.kind() == io::ErrorKind::AlreadyExists {
                Ok(())
            } else {
                Err(e)
            }
        })?;
    }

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

    // Any keyboard, or anything posing as one, could otherwise kill every
    // process or reboot the machine. The kernel's `sysrq_always_enabled` wins.
    if let Err(e) = fs::write("/proc/sys/kernel/sysrq", "0").await {
        warn!("Disabling sysrq failed: {e}");
    }
    // It names access points, which tells where the device is.
    if let Err(e) = fs::write("/proc/sys/kernel/dmesg_restrict", "1").await {
        warn!("Keeping the kernel's log from the apps failed: {e}");
    }
    // Nothing needs user namespaces, and in one of its own any process is root.
    if let Err(e) = fs::write("/proc/sys/user/max_user_namespaces", "0").await {
        warn!("Disabling user namespaces failed: {e}");
    }

    if let Err(e) = fs::symlink(RESOLV_CONF, "/etc/resolv.conf").await {
        warn!("Linking /etc/resolv.conf failed: {e}");
    }

    // Rootfs is the initramfs — remount read-only now that the
    // directories for mount points have been created.
    // MS_REMOUNT (0x20) isn't exposed by rustix's MountFlags, smuggle it via from_bits_retain
    const MS_REMOUNT: u32 = 0x20;
    mount("", "/", "", MountFlags::from_bits_retain(MS_REMOUNT) | MountFlags::RDONLY, c"")?;
    debug!("rootfs remounted read-only");

    Ok(())
}

impl Devices {
    async fn handle_block_event(&mut self, event: &Uevent) {
        let Some(devname) = &event.devname else { return };
        match event.action {
            Action::Add => self.add_block(devname).await,
            Action::Remove => {
                self.retries.forget(devname);
                if !self.disks.remove(devname) {
                    return;
                }
                if self.root.as_ref() == Some(devname) {
                    warn!("Root device {devname} removed, /qdos stays mounted");
                } else {
                    debug!("Block device removed: {devname}");
                }
            }
            // A card put into a reader that was there, or taken out: offered afresh.
            Action::Change if event.media => {
                self.disks.remove(devname);
                self.add_block(devname).await;
            }
            Action::Change | Action::Unbind => {}
        }
    }

    async fn handle_drm_event(&mut self, event: &Uevent) {
        let Some(card_name) = display::extract_card_name(event.devname.as_deref(), &event.path) else {
            return;
        };
        match event.action {
            Action::Add => self.displays.add(card_name).await,
            Action::Remove => self.displays.remove(card_name),
            Action::Change | Action::Unbind => self.displays.refresh().await,
        }
    }

    async fn handle_net_event(&mut self, event: &Uevent) {
        // Net uevents don't always carry DEVNAME; extract interface name from
        // the sysfs path (e.g. "/sys/devices/.../net/eth0").
        let iface_name = event
            .devname
            .as_deref()
            .or_else(|| Path::new(&event.path).file_name()?.to_str())
            .unwrap_or("");
        if iface_name.is_empty() {
            return;
        }

        match event.action {
            Action::Add => self.add_iface(iface_name).await,
            Action::Remove => {
                if self.ifaces.remove(iface_name).is_some() {
                    debug!("Network interface removed: {iface_name}");
                    if let Some(wifi) = &mut self.wifi {
                        wifi.removed(iface_name);
                    }
                    let _ = self.net.send(Iface::Removed(iface_name.into())).await;
                }
            }
            Action::Change | Action::Unbind => {}
        }
    }

    /// The interface `index`, if it is known, is in `state` now, and `up` or not. Told if it got its
    /// link or lost it, and if it is down.
    async fn link_changed(&mut self, index: u32, state: LinkState, up: bool) {
        let Some(info) = self.ifaces.values_mut().find(|info| info.index == index) else { return };
        let had_link = has_link(info);
        info.link_state = state;
        if has_link(info) != had_link {
            let _ = self.net.send(Iface::Changed(info.clone())).await;
        }
        if !up {
            let _ = self.net.send(Iface::TakenDown(info.name.clone())).await;
        }
    }

    /// Mounts the partition `name` as the root if `qd.root` names it and no root is
    /// mounted yet: the UUID of a partition named `data` is read from its disk's GPT,
    /// within a time limit, and no other partition's disk is opened for it. Otherwise
    /// only the updater reads it, for a bundle; once a root is mounted, no GPT is read,
    /// so a copy of the same card is not looked at.
    async fn add_block(&mut self, name: &str) {
        if !self.disks.insert(name.to_owned()) {
            return;
        }
        debug!("Block device added: {name}");
        storage::poll_media(name).await;
        if let Some(updater) = &self.updater {
            updater.disk(name);
        }
        let Some(root_uuid) = self.root_uuid.as_ref().filter(|_| self.root.is_none()) else {
            return;
        };
        match storage::part_uuid(name).await {
            Ok(Some(uuid)) if uuid.eq_ignore_ascii_case(root_uuid) => {}
            Ok(_) => return,
            Err(e) => return self.root_failed(name, format_args!("{name}: no partition UUID: {e}")),
        }
        match storage::mount_root(name).await {
            Ok(info) => {
                self.root = Some(name.to_owned());
                self.retries = Retries::default();
                if let Some(mcu) = &self.mcu
                    && self.committed(name).await
                {
                    mcu.committed.send_replace(true);
                }
                if let Some(wifi) = &self.wifi {
                    wifi.root_mounted();
                }
                self.sound.root_mounted();
                if let Some(slot) = self.slot {
                    self.healthy_at = Some(Instant::now() + HEALTHY);
                    if let Some(trust) = self.trust.take() {
                        let (writing, bus) = (self.writing.clone(), self.bus.clone());
                        let updater = update::Updater::start(trust, name.to_owned(), slot, self.uncommitted, writing, bus);
                        // Those seen before the root, in the order of their names: with two
                        // bundles in, which one ends up armed must not be chance.
                        let mut seen: Vec<_> = self.disks.iter().collect();
                        seen.sort();
                        seen.into_iter().for_each(|disk| updater.disk(disk));
                        self.updater = Some(updater);
                    }
                }
                storage::mount_models(name).await;
                self.bus.lock().retain("storage/root", qdos::storage::Event::Root(info));
            }
            Err(e) => self.root_failed(name, format_args!("Failed to mount {name}: {e}")),
        }
    }

    /// The root candidate `name` failed, as `why` says: until a root is mounted, it is
    /// tried again a few times, after a wait that grows.
    fn root_failed(&mut self, name: &str, why: fmt::Arguments) {
        match self.retries.failed(name, Instant::now()) {
            Some(wait) => {
                self.disks.remove(name);
                warn!("{why}; tried again in {} s", wait.as_secs());
            }
            None => warn!("{why}"),
        }
    }

    async fn add_iface(&mut self, name: &str) {
        if self.ifaces.contains_key(name) {
            return;
        }
        debug!("Network interface added: {name}");
        let info = read_iface(name).await;
        self.ifaces.insert(name.to_owned(), info.clone());
        if let Some(wifi) = &mut self.wifi
            && info.kind == InterfaceKind::Wifi
        {
            wifi.added(&info);
        }
        let _ = self.net.send(Iface::Added(info)).await;
    }
}

fn parse_uevent(data: &[u8]) -> Option<Uevent> {
    let fields: HashMap<&str, &str> = str::from_utf8(data)
        .ok()?
        .split('\0')
        .filter_map(|line| line.split_once('='))
        .collect();
    let action = match *fields.get("ACTION")? {
        "add" => Action::Add,
        "remove" => Action::Remove,
        "unbind" => Action::Unbind,
        _ => Action::Change,
    };
    let set = |key| fields.get(key) == Some(&"1");
    Some(Uevent {
        action,
        path: format!("/sys/{}", fields.get("DEVPATH")?.trim_start_matches('/')),
        subsystem: fields.get("SUBSYSTEM").map(|s| s.to_string()),
        devname: fields.get("DEVNAME").map(|s| s.to_string()),
        media: fields.get("DEVTYPE") == Some(&"disk") && (set("DISK_MEDIA_CHANGE") || set("RESIZE")),
    })
}

#[cfg(test)]
mod tests {
    use super::{
        Action, AsyncFd, BootArgs, Duration, HEALTHY, Instant, MIN_APPS_MEMORY, ROOT_RETRY, ROOT_TRIES, Retries, Slot,
        TRIAL, link, memory_limit, module_parameters, recv, storage::GPT_READ_LIMIT, trial_deadline,
    };
    use rustix::net::{SendFlags, netlink::SocketAddrNetlink, sendto, sockopt};

    /// A module gets the words that name it, whichever way it is spelled, and no other's.
    #[test]
    fn a_module_gets_its_parameters_of_the_command_line() {
        let cmdline =
            "quiet drm_kms_helper.fbdev_emulation=0 drm.debug=1 usb-storage.quirks=a:b:u usb_storage.delay_use=0 x.\n";
        for (name, parameters) in [
            ("drm_kms_helper", c"fbdev_emulation=0"),
            ("drm", c"debug=1"),
            ("usb_storage", c"quirks=a:b:u delay_use=0"),
            ("usb-storage", c"quirks=a:b:u delay_use=0"),
            ("quiet", c""),
        ] {
            assert_eq!(module_parameters(cmdline, name).as_c_str(), parameters, "{name}");
        }
    }

    /// The kernel answers a request about an interface as it tells of a change: more answers than
    /// the socket has room for are lost, which is told, and those before them are not.
    #[tokio::test]
    async fn an_overrun_is_told() {
        let socket = AsyncFd::new(link::listen(None, link::GROUP).unwrap()).unwrap();
        sockopt::set_socket_recv_buffer_size(&socket, 4096).unwrap();
        // RTM_GETLINK with NLM_F_REQUEST, of the interface 1, which is `lo`.
        let mut request = [0; 32];
        request[0] = 32;
        request[4..6].copy_from_slice(&18u16.to_ne_bytes());
        request[6..8].copy_from_slice(&1u16.to_ne_bytes());
        request[20..24].copy_from_slice(&1u32.to_ne_bytes());
        let mut buf = [0; 8192];
        for (asked, overrun) in [(1, false), (20, true)] {
            for _ in 0..asked {
                sendto(&socket, &request, SendFlags::empty(), &SocketAddrNetlink::new(0, 0)).unwrap();
            }
            let (links, lost) = recv(&socket, &mut buf, link::parse).await.unwrap();
            assert_eq!(lost, overrun);
            assert!(links.iter().any(|&(index, ..)| index == 1));
        }
    }

    #[test]
    fn only_a_consumed_trial_must_commit_in_time() {
        let now = Instant::now();
        let deadline = |cmdline| trial_deadline(&BootArgs::parse(cmdline), Some(Slot::B), now);
        assert_eq!(deadline("qd.slot=B qd.trial"), Some(now + TRIAL));
        assert_eq!(deadline("qd.slot=B qd.state=lost"), None, "lost state has no slot to go back to");
        assert_eq!(deadline("qd.slot=B"), None);
        assert_eq!(trial_deadline(&BootArgs::parse("qd.trial"), None, now), None, "no slot");
    }

    /// A root found at the start that fails all but its last try, each after the
    /// GPT's time limit, still leaves the trial time to commit.
    #[test]
    fn a_trial_has_time_for_the_roots_tries_and_health() {
        let waits = (1..ROOT_TRIES).map(|failure| ROOT_RETRY * failure).sum::<Duration>();
        let root = GPT_READ_LIMIT * ROOT_TRIES + waits;
        assert!(root + HEALTHY < TRIAL / 3 * 2, "{root:?} and {HEALTHY:?} leave too little of {TRIAL:?}");
    }

    #[test]
    fn a_failed_root_is_tried_again_a_few_times_after_a_growing_wait() {
        let (mut retries, start) = (Retries::default(), Instant::now());
        assert_eq!(retries.next(), None);
        let mut now = start;
        for failure in 1..ROOT_TRIES {
            let wait = retries.failed("vda4", now).unwrap();
            assert_eq!(wait, ROOT_RETRY * failure);
            assert_eq!(retries.next(), Some(now + wait));
            assert!(retries.take_due(now + wait - Duration::from_millis(1)).is_empty(), "early");
            now += wait;
            assert_eq!(retries.take_due(now), ["vda4"]);
            assert_eq!((retries.next(), retries.take_due(now + ROOT_RETRY * 10)), (None, vec![]), "due only once");
        }
        assert_eq!(retries.failed("vda4", now), None, "its tries are used");
        assert_eq!(retries.next(), None);
        // Another, removed in its wait and plugged in again, has all its tries.
        retries.failed("sda1", start).unwrap();
        retries.failed("sda1", start).unwrap();
        retries.forget("sda1");
        assert_eq!(retries.failed("sda1", start), Some(ROOT_RETRY));
        // Those due together are tried in the order of their names.
        for name in ["vdb4", "sda4"] {
            retries.failed(name, start);
        }
        assert_eq!(retries.take_due(start + ROOT_RETRY), ["sda1", "sda4", "vdb4"]);
    }

    /// A driver gone from a device, as from glasses that the kernel resets, is neither its removal nor a mere change.
    #[test]
    fn a_driver_gone_is_told_apart() {
        for (action, wanted) in [("unbind", Action::Unbind), ("bind", Action::Change), ("remove", Action::Remove)] {
            let uevent = format!("ACTION={action}\0DEVPATH=/devices/x/1-1/1-1:1.3\0SUBSYSTEM=usb");
            assert_eq!(super::parse_uevent(uevent.as_bytes()).unwrap().action, wanted, "{action}");
        }
    }

    #[test]
    fn a_whole_disks_new_media_or_size_is_told_apart() {
        let media = |fields: &str| {
            let uevent = format!("ACTION=change\0DEVPATH=/devices/x/block/sda\0SUBSYSTEM=block\0DEVNAME=sda\0{fields}");
            super::parse_uevent(uevent.replace(' ', "\0").as_bytes()).unwrap().media
        };
        assert!(media("DEVTYPE=disk DISK_MEDIA_CHANGE=1"));
        assert!(media("DEVTYPE=disk RESIZE=1"));
        assert!(!media("DEVTYPE=disk"), "another change");
        assert!(!media("DEVTYPE=partition DISK_MEDIA_CHANGE=1"));
        assert!(!media("DISK_MEDIA_CHANGE=1"), "no type");
        assert!(!media("DEVTYPE=disk DISK_MEDIA_CHANGE=0"));
    }

    /// All memory but the reserve, unless that leaves less than its minimum.
    #[test]
    fn the_apps_get_all_memory_but_the_reserve() {
        const MIB: u64 = 1 << 20;
        assert_eq!(memory_limit(1024 * MIB, 256 * MIB), Some(768 * MIB));
        assert_eq!(memory_limit(256 * MIB + MIN_APPS_MEMORY, 256 * MIB), Some(MIN_APPS_MEMORY));
        for total in [0, 255 * MIB, 256 * MIB, 256 * MIB + MIN_APPS_MEMORY - 1] {
            assert_eq!(memory_limit(total, 256 * MIB), None, "{total}");
        }
    }

    /// The last of each, and nothing from what is absent, empty, merely alike or
    /// any other text.
    #[test]
    fn boot_args_take_the_last_of_each() {
        let cmdline = "qd.root=old qd.slot=B quiet qd.slot=A qd.trial qd.root=AbC-1 qd.state=lost\n";
        let args = BootArgs { root: Some("AbC-1"), slot: Some("A"), trial: true, state_lost: true };
        assert_eq!(BootArgs::parse(cmdline), args);
        assert_eq!(BootArgs::parse("qd.state=lost"), BootArgs { state_lost: true, ..BootArgs::default() });
        assert_eq!(BootArgs::parse("qd.root==").root, Some("="));
        let alike = "xqd.root=a qd.rootfs=b qd.root QD.ROOT=c qd.state=lostx qd.state=found qd.trials xqd.trial";
        let empty = "qd.root=x qd.slot=A qd.root= qd.slot=";
        for cmdline in ["", "quiet console=ttyS0", empty, alike] {
            assert_eq!(BootArgs::parse(cmdline), BootArgs::default(), "{cmdline:?}");
        }
        for cmdline in ["=", " = ", "qd.root=\0", "\u{a0}qd.root=é\u{a0}", "qd.", "\n\t\r"] {
            BootArgs::parse(cmdline);
        }
    }
}
