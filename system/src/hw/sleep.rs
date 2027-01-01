//! "Sleep": the board in the kernel's deepest sleep until glasses are plugged in. Whoever asks for it is told whether
//! it begins. If a step on the way there fails, those before it are undone, and the board stays awake. Once it slept it
//! goes on trying instead: it may lie in a pocket.

use std::{fs, io, time::Duration};

use qdos::{Reply, system::Event};
use tokio::{
    sync::{OwnedRwLockReadGuard, OwnedRwLockWriteGuard, oneshot},
    task::{JoinSet, block_in_place},
    time::{Instant, sleep},
};
use tracing::{info, warn};

use super::{battery::Looks, cgroup, port::Port, write_at};
use crate::{app::Writing, bus::Bus};

const MODE: &str = "/sys/power/mem_sleep";
const STATE: &str = "/sys/power/state";
/// For how many ms the kernel tries to have all processes stand still. One that hangs in the kernel doesn't, and ours
/// stands still then, which feeds the watchdog: its 10 s must not pass.
const STILL: &str = "/sys/power/pm_freeze_timeout";
/// The alarm that ends a sleep: `+` and in how many seconds, or `0` for none; and that clock's own time.
const ALARM: &str = "/sys/class/rtc/rtc0/wakealarm";
const CLOCK: &str = "/sys/class/rtc/rtc0/since_epoch";
const DRM: &str = "/sys/class/drm";

/// How long it sleeps at most, to look then at the battery, and whether the plug is as it was: the kernel may miss that
/// one came as it fell asleep.
const LOOK: Duration = Duration::from_secs(15 * 60);
/// How long the glasses keep their 5 V once the apps are told, for the sound that says so.
const SIGN: Duration = Duration::from_millis(1500);
/// How long the display may take to go, and the port to stop feeding it; and the GPU, once no app runs.
const DARK: Duration = Duration::from_secs(3);
const REST: Duration = Duration::from_secs(1);
/// How long the port's chip gets to tell what is plugged in, once it is to notice that.
const NOTICED: Duration = Duration::from_millis(300);
/// How long the board stays awake at least between two sleeps: the Wi-Fi's driver takes 3 s to come back. And how
/// often the first sleep is tried if the kernel refuses, as it does while something wakes it.
const SETTLED: Duration = Duration::from_secs(5);
const TRIES: usize = 3;
/// How long the glasses' plug may take to come back once it was pulled, which alone wakes the board.
const PLUG: Duration = Duration::from_secs(10);

pub struct Sleeps {
    bus: Bus,
    battery: Option<Looks>,
    writing: Writing,
    /// Held until this boot committed its slot, if it is to.
    trial: Option<OwnedRwLockReadGuard<()>>,
    /// The one under way, if any: it ends with the device task, as the system stops.
    task: JoinSet<()>,
}

impl Sleeps {
    /// In a boot that is `uncommitted`, none begins until it has [`committed`](Self::committed).
    pub fn new(bus: Bus, battery: Option<Looks>, writing: Writing, uncommitted: bool) -> Self {
        let trial = writing.clone().try_read_owned().ok().filter(|_| uncommitted);
        Self { bus, battery, writing, trial, task: JoinSet::new() }
    }

    pub fn committed(&mut self) {
        self.trial = None;
    }

    /// Begins one, if it can, and answers whether it does.
    pub fn ask(&mut self, answer: oneshot::Sender<Reply>) {
        match self.may().and_then(|writing| Ok((writing, Kernel::find(self.battery.clone())?))) {
            // Dropped, the answer is `Refused`.
            Err(e) => info!("No sleep now: {e}"),
            Ok((writing, board)) => {
                let _ = answer.send(Reply::Ok);
                self.task = JoinSet::from_iter([run(board, self.bus.clone(), writing)]);
            }
        }
    }

    fn may(&self) -> io::Result<OwnedRwLockWriteGuard<()>> {
        let why = if self.trial.is_some() {
            "this version is still on trial"
        } else {
            "something is being written, an app starts, or a sleep is under way"
        };
        self.writing.clone().try_write_owned().map_err(|_| io::Error::other(why))
    }
}

async fn run(board: Kernel, bus: Bus, _writing: OwnedRwLockWriteGuard<()>) {
    match until_plugged(&board, &bus).await {
        Ok(()) => info!("Awake"),
        Err(e) => warn!("The board stays awake: {e}"),
    }
}

/// What a sleep needs of the board. The first two are steps on the way down, which `false` undoes.
trait Board {
    /// Cuts the glasses' 5 V, which takes them from the apps as if unplugged.
    fn cut(&self, on: bool) -> io::Result<()>;
    /// Has the apps stand still.
    fn freeze(&self, on: bool) -> io::Result<()>;
    /// Whether the port is done with the cut, and doesn't notice a plug yet.
    fn is_cut(&self) -> io::Result<bool>;
    fn is_dark(&self) -> io::Result<bool>;
    fn gpu_rests(&self) -> io::Result<bool>;
    /// Has a port that is cut notice a plug, and wake the board as one comes or goes; and whether it does.
    fn notice(&self) -> io::Result<()>;
    fn notices(&self) -> io::Result<bool>;
    fn is_plugged(&self) -> io::Result<bool>;
    /// Sleeps for `LOOK` at most, and says whether it was that long.
    fn sleep(&self) -> io::Result<bool>;
    async fn is_empty(&self) -> bool;
}

/// Puts the board to sleep, again and again until glasses are plugged in, or the battery is empty and the device is
/// about to be switched off. As it returns, all is as before.
async fn until_plugged(board: &impl Board, bus: &Bus) -> io::Result<()> {
    bus.lock().publish(Event::Sleeping);
    sleep(SIGN).await;
    let _cut = step(board, Board::cut)?;
    noticing(board).await?;
    in_time(DARK, || board.is_dark(), "an app keeps its display").await?;
    let _still = step(board, Board::freeze)?;
    in_time(REST, || board.gpu_rests(), "the GPU doesn't rest").await?;

    let mut was_plugged = board.is_plugged()?;
    let (mut slept, mut tries) = (false, 1..TRIES);
    // Whether a plug came or went since.
    let mut moved = false;
    loop {
        // Not held in the sleep, as others need it once they run again.
        let ready = bus.lock().retains("system/ready");
        if !ready {
            return Err(io::Error::other("the system is stopping"));
        }
        if moved {
            match is_back(board).await {
                Ok(true) => return Ok(()),
                Ok(false) => (was_plugged, moved) = (false, false),
                Err(e) if !slept => return Err(e),
                Err(e) => {
                    info!("Not asleep yet: {e}");
                    sleep(SETTLED).await;
                }
            }
            continue;
        }
        match asleep(board).await {
            Ok(to_its_end) => (slept, moved) = (true, !to_its_end),
            Err(e) if !slept && tries.next().is_none() => return Err(e),
            Err(e) => info!("Not asleep yet: {e}"),
        }
        if slept && !moved && board.is_empty().await {
            return Ok(());
        }
        moved = moved || changes(board, was_plugged).await;
    }
}

/// Gives the glasses their 5 V, and says whether they are plugged in, or are soon. Cuts them again if not.
async fn is_back(board: &impl Board) -> io::Result<bool> {
    board.cut(false)?;
    if within(PLUG, || board.is_plugged()).await? {
        return Ok(true);
    }
    board.cut(true)?;
    noticing(board).await?;
    // They may have come as it was cut.
    board.is_plugged()
}

/// Has the port that was cut notice a plug. At once, as it would have a charger turn its power on before.
async fn noticing(board: &impl Board) -> io::Result<()> {
    in_time(DARK, || board.is_cut(), "the glasses' port doesn't rest").await?;
    board.notice()?;
    sleep(NOTICED).await;
    Ok(())
}

/// Sleeps until the next look, which it says, or until something else wakes the board, as a plug that comes or goes
/// does, even one that is back by now.
async fn asleep(board: &impl Board) -> io::Result<bool> {
    // Nothing but the alarm would wake it.
    if !board.notices()? {
        noticing(board).await?;
    }
    board.sleep()
}

/// Waits until the drivers are done with the last sleep, or a plug comes or goes, and says whether one did.
async fn changes(board: &impl Board, was_plugged: bool) -> bool {
    let is = || Ok(board.is_plugged().is_ok_and(|is| is != was_plugged));
    within(SETTLED, is).await.is_ok_and(|changed| changed)
}

/// Undoes a step as it is dropped.
struct Undo<'a, B: Board>(&'a B, Step<B>);
type Step<B> = fn(&B, bool) -> io::Result<()>;

/// Takes a step, undone at the latest with what this returns, and at once if it fails.
fn step<B: Board>(board: &B, step: Step<B>) -> io::Result<Undo<'_, B>> {
    let undo = Undo(board, step);
    step(board, true)?;
    Ok(undo)
}

impl<B: Board> Drop for Undo<'_, B> {
    fn drop(&mut self) {
        if let Err(e) = self.1(self.0, false) {
            warn!("Not undone for the sleep: {e}");
        }
    }
}

/// Waits until it `is` so, for so long at most, and says whether it is.
async fn within(most: Duration, is: impl Fn() -> io::Result<bool>) -> io::Result<bool> {
    let until = Instant::now() + most;
    while !is()? {
        if Instant::now() >= until {
            return Ok(false);
        }
        sleep(Duration::from_millis(10)).await;
    }
    Ok(true)
}

/// The same, but fails for the reason `why` if it isn't.
async fn in_time(most: Duration, is: impl Fn() -> io::Result<bool>, why: &str) -> io::Result<()> {
    if within(most, is).await? { Ok(()) } else { Err(io::Error::other(why)) }
}

/// The board, by the kernel's files.
struct Kernel {
    port: Port,
    battery: Option<Looks>,
}

impl Kernel {
    /// Fails if it can't sleep, or nothing would wake it.
    fn find(battery: Option<Looks>) -> io::Result<Self> {
        if !read(MODE)?.contains("deep") {
            return Err(io::Error::other("this kernel has no deep sleep"));
        }
        read(ALARM)?;
        Ok(Self { port: Port::find()?, battery })
    }
}

impl Board for Kernel {
    fn cut(&self, on: bool) -> io::Result<()> {
        self.port.feed(!on)
    }

    fn freeze(&self, on: bool) -> io::Result<()> {
        let (apps, _) = cgroup("apps")?;
        Ok(write_at(&apps, "cgroup.freeze", if on { "1" } else { "0" })?)
    }

    fn is_cut(&self) -> io::Result<bool> {
        self.port.is_sink()
    }

    /// No connector is in use.
    fn is_dark(&self) -> io::Result<bool> {
        all_say("card", "enabled", &["disabled"])
    }

    fn gpu_rests(&self) -> io::Result<bool> {
        all_say("renderD", "device/power/runtime_status", &["suspended", "unsupported"])
    }

    fn notice(&self) -> io::Result<()> {
        self.port.notice()
    }

    fn notices(&self) -> io::Result<bool> {
        self.port.notices()
    }

    fn is_plugged(&self) -> io::Result<bool> {
        self.port.is_plugged()
    }

    fn sleep(&self) -> io::Result<bool> {
        let clock = || read(CLOCK)?.trim().parse::<u64>().map_err(io::Error::other);
        write(MODE, "deep")?;
        write(STILL, "3000")?;
        write(ALARM, "0")?;
        write(ALARM, &format!("+{}", LOOK.as_secs()))?;
        let begun = clock()?;
        info!("Asleep");
        let slept = block_in_place(|| write(STATE, "mem"));
        // Left on, it might start a board that was switched off by then.
        if let Err(e) = write(ALARM, "0") {
            warn!("The alarm stays on: {e}");
        }
        slept?;
        // If that is not to be known, something else woke it: a plug may have.
        let slept = clock().map_or(0, |now| now.saturating_sub(begun));
        info!("Woken after {slept} s");
        // The clock tells whole seconds.
        Ok(slept + 1 >= LOOK.as_secs())
    }

    async fn is_empty(&self) -> bool {
        match &self.battery {
            Some(battery) => battery.is_empty().await,
            None => false,
        }
    }
}

/// Whether the `file` of each of the DRM devices named so, if it has one, says one of `what`.
fn all_say(device: &str, file: &str, what: &[&str]) -> io::Result<bool> {
    let is_one = |entry: &fs::DirEntry| entry.file_name().to_string_lossy().starts_with(device);
    let mut files = fs::read_dir(DRM)?.flatten().filter(is_one).map(|entry| entry.path().join(file));
    Ok(files.all(|file| fs::read_to_string(file).map_or(true, |says| what.contains(&says.trim()))))
}

fn read(path: &str) -> io::Result<String> {
    fs::read_to_string(path).map_err(|e| of(path, e))
}

fn write(path: &str, value: &str) -> io::Result<()> {
    fs::write(path, value).map_err(|e| of(path, e))
}

fn of(path: &str, e: io::Error) -> io::Error {
    io::Error::new(e.kind(), format!("{path}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        cell::{Cell, RefCell},
        ops::Range,
    };

    /// What ends a sleep: the alarm or something else, whether a plug is in then, and after how many ms one comes.
    struct Wake {
        alarm: bool,
        plugged: bool,
        comes: Option<u64>,
    }

    /// The alarm, with the plug as it was.
    const RANG: Wake = Wake { alarm: true, plugged: true, comes: None };
    /// It was pulled, and put back before anyone looked, or not.
    const BACK: Wake = Wake { alarm: false, plugged: true, comes: None };
    const PULLED: Wake = Wake { alarm: false, plugged: false, comes: None };

    #[derive(Clone, Copy, PartialEq)]
    enum Role {
        Feeds,
        Cut,
        Notices,
    }

    /// A board that sleeps until each of `wakes` in turn, plugged in at first, and that does all as it should but what
    /// `fails` names, the first time it is asked for that, the second and so on. It tells what was done to it.
    struct Fake {
        fails: (&'static str, Range<usize>),
        failed: Cell<usize>,
        wakes: RefCell<Vec<Wake>>,
        plugged: Cell<bool>,
        comes: Cell<Option<Instant>>,
        /// How many looks at the battery find some left.
        looks: Cell<usize>,
        role: Cell<Role>,
        done: RefCell<Vec<&'static str>>,
        bus: Bus,
    }

    impl Fake {
        fn new<const N: usize>(wakes: [Wake; N]) -> Self {
            let mut wakes = Vec::from(wakes);
            wakes.reverse();
            Self {
                fails: ("", 0..0),
                failed: Cell::default(),
                wakes: RefCell::new(wakes),
                plugged: Cell::new(true),
                comes: Cell::default(),
                looks: Cell::new(usize::MAX),
                role: Cell::new(Role::Feeds),
                done: RefCell::default(),
                bus: Bus::new(4),
            }
        }

        fn failing<const N: usize>(what: &'static str, when: Range<usize>, wakes: [Wake; N]) -> Self {
            Self { fails: (what, when), ..Self::new(wakes) }
        }

        fn works(&self, what: &str) -> bool {
            let nth = self.failed.get();
            self.failed.set(nth + usize::from(self.fails.0 == what));
            self.fails.0 != what || !self.fails.1.contains(&nth)
        }

        fn does(&self, what: &'static str) -> io::Result<()> {
            self.done.borrow_mut().push(what);
            if self.works(what) { Ok(()) } else { Err(io::Error::other(what)) }
        }
    }

    impl Board for Fake {
        fn cut(&self, on: bool) -> io::Result<()> {
            // Told again what it is, the driver does nothing.
            if on != (self.role.get() != Role::Feeds) {
                self.role.set(if on { Role::Cut } else { Role::Feeds });
            }
            self.does(if on { "cut" } else { "feed" })
        }

        fn freeze(&self, on: bool) -> io::Result<()> {
            self.does(if on { "freeze" } else { "thaw" })
        }

        fn is_cut(&self) -> io::Result<bool> {
            Ok(self.works("is_cut") && self.role.get() == Role::Cut)
        }

        fn is_dark(&self) -> io::Result<bool> {
            Ok(self.works("is_dark"))
        }

        fn gpu_rests(&self) -> io::Result<bool> {
            Ok(self.works("gpu_rests"))
        }

        fn notice(&self) -> io::Result<()> {
            assert!(self.role.replace(Role::Notices) == Role::Cut);
            self.does("notice")
        }

        fn notices(&self) -> io::Result<bool> {
            if !self.works("notices") {
                self.role.set(Role::Cut);
            }
            Ok(self.role.get() == Role::Notices)
        }

        fn is_plugged(&self) -> io::Result<bool> {
            if !self.works("is_plugged") {
                return Err(io::Error::other("is_plugged"));
            }
            Ok(self.plugged.get() || self.comes.get().is_some_and(|at| at <= Instant::now()))
        }

        fn sleep(&self) -> io::Result<bool> {
            // Free for others: held, this would hang.
            drop(self.bus.lock());
            assert!(self.role.get() == Role::Notices, "nothing wakes it");
            self.does("sleep")?;
            let wake = self.wakes.borrow_mut().pop().expect("one sleep too many");
            self.plugged.set(wake.plugged);
            self.comes.set(wake.comes.map(|ms| Instant::now() + Duration::from_millis(ms)));
            Ok(wake.alarm)
        }

        async fn is_empty(&self) -> bool {
            let left = self.looks.get();
            self.looks.set(left.saturating_sub(1));
            left == 0
        }
    }

    const DOWN: [&str; 4] = ["cut", "notice", "freeze", "sleep"];
    /// No plug came within 10 s.
    const AGAIN: [&str; 4] = ["feed", "cut", "notice", "sleep"];
    /// The apps go on first.
    const UP: [&str; 2] = ["thaw", "feed"];

    /// Sleeps, and tells what was done after the first sleep began, or all of it if none did, and how it ended.
    async fn slept(board: &Fake) -> (Vec<&'static str>, io::Result<()>) {
        board.bus.lock().retain("system/ready", Event::Ready);
        let mut events = board.bus.subscribe();
        let slept = until_plugged(board, &board.bus).await;
        assert!(events.try_recv().is_ok_and(|(_, event)| matches!(event, qdos::Event::System(Event::Sleeping))));
        let mut done = board.done.take();
        if done.starts_with(&DOWN) {
            done.drain(..DOWN.len());
        }
        (done, slept)
    }

    /// Whether the plug is back at once, some seconds later, or as the glasses' power is just cut again.
    #[tokio::test(start_paused = true)]
    async fn a_plug_ends_the_sleep() {
        for (wake, between) in [
            (BACK, &["feed"][..]),
            (Wake { comes: Some(9_000), ..PULLED }, &["feed"]),
            (Wake { comes: Some(10_100), ..PULLED }, &["feed", "cut", "notice"]),
        ] {
            let (done, slept) = slept(&Fake::new([wake])).await;
            slept.unwrap();
            assert_eq!(done, [between, &UP].concat());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_plug_that_was_only_pulled_does_not() {
        let rang = Wake { plugged: false, ..RANG };
        let (done, slept) = slept(&Fake::new([PULLED, rang, Wake { comes: Some(11_000), ..PULLED }, BACK])).await;
        slept.unwrap();
        // The third time it comes as the board is awake, but after it was looked for.
        assert_eq!(done, [&AGAIN[..], &["sleep"], &AGAIN, &["feed"], &UP].concat());
    }

    /// The glasses stay without power as the alarm rings, with their plug as it was. One that came as the kernel fell
    /// asleep and that nothing told of is found then.
    #[tokio::test(start_paused = true)]
    async fn the_alarm_does_not_but_finds_a_plug_that_was_missed() {
        let (done, slept) = slept(&Fake::new([RANG, RANG, Wake { plugged: false, ..RANG }, RANG])).await;
        slept.unwrap();
        assert_eq!(done, [&["sleep", "sleep"], &AGAIN[..], &["feed"], &UP].concat());
    }

    /// The board stays awake then to be switched off.
    #[tokio::test(start_paused = true)]
    async fn an_empty_battery_ends_the_sleep() {
        let (done, slept) = slept(&Fake { looks: Cell::new(2), ..Fake::new([RANG, RANG, RANG]) }).await;
        slept.unwrap();
        assert_eq!(done, [&["sleep", "sleep"], &UP[..]].concat());
    }

    /// Each step that fails, or never comes true, undoes itself and those before it, the last first.
    #[tokio::test(start_paused = true)]
    async fn a_failed_step_undoes_all() {
        for (fails, down, up) in [
            ("cut", 1, 1),
            ("is_cut", 1, 1),
            ("notice", 2, 1),
            ("is_dark", 2, 1),
            ("freeze", 3, 0),
            ("gpu_rests", 3, 0),
            ("is_plugged", 3, 0),
        ] {
            let (done, slept) = slept(&Fake::failing(fails, 0..usize::MAX, [])).await;
            slept.unwrap_err();
            assert_eq!(done, [&DOWN[..down], &UP[up..]].concat(), "{fails}");
        }
    }

    /// The first is tried three times.
    #[tokio::test(start_paused = true)]
    async fn a_sleep_that_the_kernel_refuses_is_tried_again() {
        let (done, tried) = slept(&Fake::failing("sleep", 0..2, [BACK])).await;
        tried.unwrap();
        assert_eq!(done, [&["sleep", "sleep", "feed"], &UP[..]].concat());

        let (done, tried) = slept(&Fake::failing("sleep", 0..3, [])).await;
        tried.unwrap_err();
        assert_eq!(done, [&["sleep", "sleep"], &UP[..]].concat());
    }

    /// Once it slept, nothing that fails for a while has it stay awake with the glasses fed, wherever that is.
    #[tokio::test(start_paused = true)]
    async fn after_a_sleep_it_goes_on_trying() {
        let (done, tried) = slept(&Fake::failing("sleep", 1..9, [RANG, BACK])).await;
        tried.unwrap();
        assert_eq!(done, [&["sleep"; 9][..], &["feed"], &UP].concat());

        for what in ["feed", "cut", "notice", "is_plugged", "is_cut"] {
            for nth in 0..20 {
                let board = Fake::failing(what, nth..nth + 1, [RANG, PULLED, Wake { plugged: false, ..RANG }, BACK]);
                let (done, slept) = slept(&board).await;
                // The first ones are on the way down.
                if done.contains(&"sleep") {
                    slept.unwrap();
                    assert!(board.wakes.borrow().is_empty(), "{what} {nth}: {done:?}");
                }
            }
        }
    }

    /// Something had the port's chip forget that it is to notice a plug.
    #[tokio::test(start_paused = true)]
    async fn a_port_that_forgot_is_told_again() {
        let (done, slept) = slept(&Fake::failing("notices", 1..2, [RANG, BACK])).await;
        slept.unwrap();
        assert_eq!(done, [&["notice", "sleep", "feed"], &UP[..]].concat());
    }

    /// Nor does the board sleep in the middle of a stop.
    #[tokio::test(start_paused = true)]
    async fn a_system_that_stops_does_not_sleep() {
        let board = Fake::new([]);
        until_plugged(&board, &board.bus).await.unwrap_err();
        assert_eq!(*board.done.borrow(), [&DOWN[..3], &UP].concat());
    }

    #[test]
    fn none_begins_on_trial_or_while_something_is_written() {
        let writing = Writing::default();
        let mut sleeps = Sleeps::new(Bus::new(4), None, writing.clone(), true);
        assert!(sleeps.may().is_err());
        sleeps.committed();
        assert!(sleeps.may().is_ok());
        let writes = writing.try_read().unwrap();
        assert!(sleeps.may().is_err());
        drop(writes);
        assert!(Sleeps::new(Bus::new(4), None, writing, false).may().is_ok());
    }
}
