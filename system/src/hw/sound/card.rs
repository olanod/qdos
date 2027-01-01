//! The volume of one card, which reaches whatever plays on it. A call to its device can take seconds if
//! that hangs, so each card has a thread of its own.

use std::{
    error,
    fs::File,
    io,
    os::fd::{AsFd, OwnedFd},
    time::Duration,
};

use rusty_alsa::{Control, Controls, Error, Kind, Volume};
use tokio::{
    io::unix::AsyncFd,
    runtime::Handle,
    sync::watch,
    task::{self, JoinHandle},
    time::sleep,
};
use tracing::{debug, info, warn};

/// So much louder and quieter, of 100, at each step, so that no change is heard as a crack.
const LOUDER: u8 = 2;
const QUIETER: u8 = 10;
const STEP: Duration = Duration::from_millis(10);
/// Between two looks at what others changed, as a device can report changes without end.
const LOOK: Duration = Duration::from_millis(50);
/// Between two tries to silence a card that failed.
const AGAIN: Duration = Duration::from_secs(1);

/// What becomes of a card.
#[derive(Debug, PartialEq)]
pub enum Told {
    /// It is as silent as it can be, and from now on as loud as it is told.
    Silent(Info),
    /// It was set so loud by others, such as its own buttons.
    Set(u8),
    /// It can't be set, or no more, for this reason.
    Failed(String),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Info {
    /// The kernel's name for it.
    pub name: String,
    /// Its USB vendor and product, for example.
    pub components: String,
    pub can_be_silent: bool,
}

type Result<T> = std::result::Result<T, Box<dyn error::Error>>;

/// Silences the card, then makes it as loud as `target` says until that is dropped or the card is gone,
/// and tells `tell`. 0 is silence. It waits for `before`, the thread that did so for the last card of this
/// number, which may be the same one.
pub fn follow(
    card: u32,
    before: Option<JoinHandle<()>>,
    target: watch::Receiver<u8>,
    tell: impl Fn(Told) + Send + 'static,
) -> JoinHandle<()> {
    task::spawn_blocking(move || {
        Handle::current().block_on(async {
            if let Some(before) = before {
                _ = before.await;
            }
            attend(card, target, tell).await;
        })
    })
}

async fn attend(card: u32, mut target: watch::Receiver<u8>, tell: impl Fn(Told)) {
    let failed = |e: Box<dyn error::Error>| {
        if e.downcast_ref() != Some(&Error::Gone) {
            tell(Told::Failed(e.to_string()));
        }
    };
    let mut mixer = match Mixer::open(card) {
        Ok(mixer) => mixer,
        Err(e) => return failed(e),
    };
    if let Err(e) = set_again(card, &mut mixer, &mut target, &tell).await {
        failed(e);
        keep_silent(&mut mixer, &target).await;
    }
}

async fn set_again<C: Levels>(
    card: u32,
    mixer: &mut Mixer<C>,
    target: &mut watch::Receiver<u8>,
    tell: &impl Fn(Told),
) -> Result<()> {
    let events = AsyncFd::new(mixer.controls.events()?)?;
    mixer.silence()?;
    let (name, components) = mixer.controls.names()?;
    tell(Told::Silent(Info { name, components, can_be_silent: mixer.can_be_silent }));
    if target.changed().await.is_err() {
        return Ok(());
    }
    // What a card set itself to as it came is no button's doing.
    mixer.silence()?;
    // At once, not step by step: usually nothing plays on it yet, and the first sound would be lost on the way up.
    let mut to = *target.borrow_and_update();
    let mut now = mixer.go(to, to)?;
    mixer.says(card, now);
    // What others set comes back as the target.
    let mut told = None;
    loop {
        if now != to {
            now = mixer.go(now, to)?;
            if now == to {
                mixer.says(card, now);
            }
            sleep(STEP).await;
            let Ok(is_changed) = target.has_changed() else { return Ok(()) };
            if is_changed {
                to = *target.borrow_and_update();
            }
            continue;
        }
        tokio::select! {
            changed = target.changed() => match changed {
                Ok(()) => {
                    to = *target.borrow_and_update();
                    if told.take() == Some(to) {
                        // It stays as they did it: of several volumes some can be louder.
                        mixer.switch(to > 0)?;
                    } else if now == to {
                        mixer.go(now, to)?;
                    }
                }
                Err(_) => return Ok(()),
            },
            ready = events.readable() => {
                let mut ready = ready?;
                let is_silent = *target.borrow() == 0;
                if mixer.controls.changed()? && let Some(set) = mixer.set_by_others(is_silent)? {
                    now = if is_silent { 0 } else { set };
                    to = now;
                    told = Some(set);
                    tell(Told::Set(set));
                }
                ready.clear_ready();
                sleep(LOOK).await;
            }
        }
    }
}

/// Silences a card that failed, until it is gone: what plays on it goes on, as an app's copy of a stream
/// can't be taken back.
async fn keep_silent<C: Levels>(mixer: &mut Mixer<C>, target: &watch::Receiver<u8>) {
    while target.has_changed().is_ok() && mixer.silence() != Err(Error::Gone) {
        sleep(AGAIN).await;
    }
}

/// How loud it is next on its way.
fn step(now: u8, to: u8) -> u8 {
    match now < to {
        true => now.saturating_add(LOUDER).min(to),
        false => now.saturating_sub(QUIETER).max(to),
    }
}

/// What a mixer needs of a card's controls.
trait Levels {
    type Control;
    fn set(&self, control: &Self::Control, to: i64) -> rusty_alsa::Result<()>;
    fn value(&self, control: &Self::Control) -> rusty_alsa::Result<i64>;
    /// Whether any changed since the last call, also by `set`.
    fn changed(&self) -> rusty_alsa::Result<bool>;
    /// What a poll tells that by.
    fn events(&self) -> io::Result<OwnedFd>;
    /// The card's name and its components.
    fn names(&self) -> rusty_alsa::Result<(String, String)>;
}

impl Levels for Controls {
    type Control = Control;

    fn set(&self, control: &Control, to: i64) -> rusty_alsa::Result<()> {
        Controls::set(self, control, to)
    }

    fn value(&self, control: &Control) -> rusty_alsa::Result<i64> {
        Controls::value(self, control)
    }

    fn changed(&self) -> rusty_alsa::Result<bool> {
        Controls::changed(self)
    }

    fn events(&self) -> io::Result<OwnedFd> {
        self.as_fd().try_clone_to_owned()
    }

    fn names(&self) -> rusty_alsa::Result<(String, String)> {
        Ok((self.name()?, self.components()?))
    }
}

/// What a card has to make all that plays on it louder and quieter.
struct Mixer<C: Levels> {
    controls: C,
    /// Each with the value that it has since it was set.
    volumes: Vec<(C::Control, Volume, i64)>,
    switches: Vec<C::Control>,
    can_be_silent: bool,
}

impl Mixer<Controls> {
    fn open(card: u32) -> Result<Self> {
        let file = File::options().read(true).write(true).open(format!("/dev/snd/controlC{card}"))?;
        let controls = Controls::new(file)?;
        let all = controls.all()?;
        let (mut volumes, mut switches) = (Vec::new(), Vec::new());
        for control in &all {
            match control.kind() {
                Kind::Volume(volume) if volume.min < volume.max => {
                    volumes.extend(control.name().strip_suffix(" Playback Volume").map(|of| (of, control, volume)));
                }
                Kind::Volume(_) => {}
                Kind::Switch => switches.extend(control.name().strip_suffix(" Playback Switch").map(|of| (of, control))),
            }
        }
        let that_play = that_play(&volumes.iter().map(|(of, ..)| *of).collect::<Vec<_>>());
        volumes.retain(|(of, ..)| that_play.contains(of));
        switches.retain(|(of, _)| that_play.contains(of));
        if volumes.is_empty() {
            return Err("it has no volume that is known to be of what plays".into());
        }
        let set_by: Vec<_> = volumes.iter().map(|(_, control, _)| control).chain(switches.iter().map(|(_, control)| control)).collect();
        info!("Sound card {card} is set by {set_by:?}");
        let can_be_silent = volumes.iter().all(|(of, _, volume)| {
            volume.decibels.is_some_and(|decibels| decibels.mutes) || switches.iter().any(|(switch, _)| switch == of)
        });
        if !can_be_silent {
            warn!("Sound card {card} may be heard when it is muted: it has no switch, and doesn't say that its least volume is silence");
        }
        let volumes = volumes.into_iter().map(|(_, control, volume)| (control.clone(), volume, volume.min)).collect();
        let switches = switches.into_iter().map(|(_, control)| control.clone()).collect();
        Ok(Mixer { controls, volumes, switches, can_be_silent })
    }
}

impl<C: Levels> Mixer<C> {
    /// One step of the way, and how loud it is then. The switches turn on only on the way up: one that a
    /// button of the device turned off stays so on the way down.
    fn go(&mut self, now: u8, to: u8) -> rusty_alsa::Result<u8> {
        let next = step(now, to);
        if next == 0 {
            self.silence()?;
        } else {
            self.set_volumes(next)?;
            if now <= to {
                self.switch(true)?;
            }
        }
        Ok(next)
    }

    fn silence(&mut self) -> rusty_alsa::Result<()> {
        self.set_volumes(0).and(self.switch(false))
    }

    /// Sets all, also after one failed: the others are to be silent all the same.
    fn set_volumes(&mut self, percent: u8) -> rusty_alsa::Result<()> {
        let mut result = Ok(());
        for (control, volume, value) in &mut self.volumes {
            // It may have no such value, and take one near it.
            match self.controls.set(control, volume.at(percent)).and_then(|()| self.controls.value(control)) {
                Ok(is) => *value = is,
                Err(e) => result = result.and(Err(e)),
            }
        }
        result
    }

    /// All, as [`set_volumes`](Self::set_volumes).
    fn switch(&self, on: bool) -> rusty_alsa::Result<()> {
        let mut result = Ok(());
        for switch in &self.switches {
            result = result.and(self.controls.set(switch, on.into()));
        }
        result
    }

    /// Has the log say how loud it is, once it is as it was told.
    fn says(&self, card: u32, now: u8) {
        let values: Vec<_> = self.volumes.iter().map(|(.., value)| value).collect();
        debug!("Sound card {card} is at {now} of 100: {values:?}");
    }

    /// How loud it is, if a volume has another value than we set. Of several it is the least: they are all set
    /// to that at the next change, and none is to get louder by it. What `is_silent` is so again at once.
    fn set_by_others(&mut self, is_silent: bool) -> rusty_alsa::Result<Option<u8>> {
        let mut is_changed = false;
        for (control, _, value) in &mut self.volumes {
            let is = self.controls.value(control)?;
            is_changed |= is != *value;
            *value = is;
        }
        let least = self.volumes.iter().map(|(_, volume, value)| volume.percent(*value)).min();
        // Also if no volume was changed: it may have been a switch.
        if is_silent {
            self.silence()?;
        }
        Ok(least.filter(|_| is_changed))
    }
}

/// Of the `sources` with a volume for playback, those that reach what plays: `Master`, or else `PCM`, as the
/// kernel calls what comes from programs, or else each way out. Not one that may be an input, which a card
/// lets through to be heard: what plays would stay as loud as it was.
fn that_play<'a>(sources: &[&'a str]) -> Vec<&'a str> {
    match ["Master", "PCM"].into_iter().find(|main| sources.contains(main)) {
        Some(main) => vec![main],
        None => sources.iter().copied().filter(|source| !may_be_input(source)).collect(),
    }
}

/// `Headset` alone too, by which the kernel can mean its microphone.
fn may_be_input(source: &str) -> bool {
    const INPUTS: [&str; 13] =
        ["Aux", "Beep", "Bypass", "CD", "IEC958", "In", "Input", "Mic", "Microphone", "Monitor", "Phone", "Sidetone", "Tuner"];
    // Those that are an input, unless they are said to be a way out, such as `Line Out`.
    const EITHER: [&str; 2] = ["Headset", "Line"];
    const WAYS_OUT: [&str; 4] = ["Earphone", "Headphone", "Out", "Speaker"];
    let has = |names: &[&str]| {
        let mut words = source.split(|c: char| !c.is_alphanumeric());
        // Such as `Mic1`.
        words.any(|word| names.iter().any(|name| word.trim_end_matches(|c: char| c.is_ascii_digit()).eq_ignore_ascii_case(name)))
    };
    has(&INPUTS) || has(&EITHER) && !has(&WAYS_OUT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        cell::{Cell, RefCell},
        io::{Read, Write},
        mem,
        os::unix::net::UnixStream,
    };
    use tokio::time::timeout;

    /// Controls by number. The first is `broken` for so many calls that set it.
    struct Card {
        values: RefCell<Vec<i64>>,
        broken: Cell<usize>,
        /// What the switch was set to.
        switched: RefCell<Vec<i64>>,
        /// Each change, and its other end.
        changes: [UnixStream; 2],
    }

    impl Levels for Card {
        type Control = usize;

        fn set(&self, control: &usize, to: i64) -> rusty_alsa::Result<()> {
            if *control == 0 && self.broken.get() > 0 {
                self.broken.update(|broken| broken - 1);
                return Err(Error::InvalidParam);
            }
            if mem::replace(&mut self.values.borrow_mut()[*control], to) != to {
                (&self.changes[0]).write_all(&[0]).unwrap();
            }
            if *control == 2 {
                self.switched.borrow_mut().push(to);
            }
            Ok(())
        }

        fn value(&self, control: &usize) -> rusty_alsa::Result<i64> {
            Ok(self.values.borrow()[*control])
        }

        fn changed(&self) -> rusty_alsa::Result<bool> {
            Ok((&self.changes[1]).read(&mut [0; 4096]).is_ok())
        }

        fn events(&self) -> io::Result<OwnedFd> {
            self.changes[1].as_fd().try_clone_to_owned()
        }

        fn names(&self) -> rusty_alsa::Result<(String, String)> {
            Ok(Default::default())
        }
    }

    /// Of two volumes and a switch, at 50.
    fn mixer() -> Mixer<Card> {
        let changes: [UnixStream; 2] = UnixStream::pair().unwrap().into();
        changes[1].set_nonblocking(true).unwrap();
        let controls = Card { values: vec![0; 3].into(), broken: 0.into(), switched: vec![].into(), changes };
        let volume = Volume { min: 0, max: 100, decibels: None };
        let volumes = vec![(0, volume, 0), (1, volume, 0)];
        let mut mixer = Mixer { controls, volumes, switches: vec![2], can_be_silent: true };
        go(&mut mixer, 0, 50);
        assert_eq!(*mixer.controls.values.borrow(), [50, 50, 1]);
        mixer.controls.switched.take();
        mixer
    }

    fn go(mixer: &mut Mixer<Card>, mut now: u8, to: u8) {
        while now != to {
            now = mixer.go(now, to).unwrap();
        }
    }

    #[test]
    fn it_gets_louder_slowly_and_quieter_fast() {
        let way = |from, to| std::iter::successors(Some(from), |now| (*now != to).then(|| step(*now, to))).collect::<Vec<_>>();
        assert_eq!(way(0, 5), [0, 2, 4, 5]);
        assert_eq!(way(95, 70), [95, 85, 75, 70]);
        assert_eq!([way(0, 100).len(), way(100, 0).len(), way(7, 7).len()], [51, 11, 1]);
    }

    /// As one that just came does, unless all is muted.
    #[test]
    fn it_is_loud_at_once_from_silence() {
        let mut mixer = mixer();
        for (to, values) in [(50, [50, 50, 1]), (0, [0, 0, 0])] {
            mixer.silence().unwrap();
            assert_eq!(mixer.go(to, to), Ok(to));
            assert_eq!(*mixer.controls.values.borrow(), values);
        }
    }

    /// It is told to be silent, and so many ms later, or before it looked, to be loud: then it is at once, for the first
    /// sound to be whole. Its own changes, which it hears of, are nobody else's.
    #[tokio::test(start_paused = true)]
    async fn a_card_that_is_unmuted_as_it_comes_gets_loud() {
        for gap in std::iter::once(None).chain((0..120).map(Some)) {
            let mut mixer = mixer();
            let (tell, mut target) = watch::channel(0);
            let told = |told| {
                assert!(matches!(told, Told::Silent(_)), "{told:?} after {gap:?} ms");
                tell.send_replace(0);
                if gap.is_none() {
                    tell.send_replace(50);
                }
            };
            let unmutes = async {
                if let Some(gap) = gap {
                    sleep(Duration::from_millis(gap)).await;
                    tell.send_replace(50);
                }
            };
            let long = if gap.is_none() { STEP / 2 } else { Duration::from_secs(1) };
            let goes_on = timeout(long, set_again(0, &mut mixer, &mut target, &told));
            assert!(tokio::join!(goes_on, unmutes).0.is_err(), "it ended");
            assert_eq!(*mixer.controls.values.borrow(), [50, 50, 1], "after {gap:?} ms");
        }
    }

    #[test]
    fn what_others_set_makes_nothing_else_louder() {
        let mut mixer = mixer();
        assert_eq!(mixer.set_by_others(false), Ok(None));
        mixer.controls.values.borrow_mut()[0] = 100;
        assert_eq!(mixer.set_by_others(false), Ok(Some(50)));
        assert_eq!(mixer.set_by_others(false), Ok(None));
        assert_eq!(*mixer.controls.values.borrow(), [100, 50, 1], "it is left as it was set");
        // The same number, picked by the user.
        assert_eq!(mixer.go(50, 50), Ok(50));
        assert_eq!(*mixer.controls.values.borrow(), [50, 50, 1]);
    }

    #[test]
    fn what_is_silent_stays_so_whatever_others_set() {
        let mut mixer = mixer();
        go(&mut mixer, 50, 0);
        assert_eq!(mixer.controls.switched.take(), [0]);
        for (set, told) in [([60, 60, 0], 60), ([40, 0, 1], 0)] {
            *mixer.controls.values.borrow_mut() = set.into();
            assert_eq!(mixer.set_by_others(true), Ok(Some(told)));
            assert_eq!(*mixer.controls.values.borrow(), [0, 0, 0]);
            assert_eq!(mixer.controls.switched.take(), [0], "it was heard for a moment");
        }
        // The device's own mute button, pressed again.
        mixer.controls.values.borrow_mut()[2] = 1;
        assert_eq!(mixer.set_by_others(true), Ok(None));
        assert_eq!(*mixer.controls.values.borrow(), [0, 0, 0]);
        assert_eq!(mixer.controls.switched.take(), [0]);
    }

    /// One that a button of the device turned off.
    #[test]
    fn only_the_way_up_turns_a_switch_on() {
        let mut mixer = mixer();
        mixer.controls.values.borrow_mut()[2] = 0;
        go(&mut mixer, 50, 30);
        assert!(mixer.controls.switched.take().is_empty());
        go(&mut mixer, 30, 0);
        assert_eq!(mixer.controls.switched.take(), [0]);
        go(&mut mixer, 0, 4);
        assert_eq!(mixer.controls.switched.take(), [1, 1]);
    }

    /// One that can't be set keeps no other from it, and is tried again until its card is silent.
    #[tokio::test(start_paused = true)]
    async fn a_card_that_failed_is_silenced_again_and_again() {
        let mut mixer = mixer();
        mixer.controls.broken.set(3);
        assert_eq!(mixer.silence(), Err(Error::InvalidParam));
        assert_eq!(*mixer.controls.values.borrow(), [50, 0, 0]);
        let (tell, target) = watch::channel(50);
        let began = tokio::time::Instant::now();
        let gone = async {
            sleep(AGAIN * 5 / 2).await;
            drop(tell);
        };
        tokio::join!(keep_silent(&mut mixer, &target), gone);
        assert_eq!(*mixer.controls.values.borrow(), [0, 0, 0]);
        assert_eq!(began.elapsed(), AGAIN * 3, "it ends once nobody asks for the card");
    }

    #[test]
    fn only_what_plays_is_set() {
        assert_eq!(that_play(&["Speaker", "PCM", "Master"]), ["Master"]);
        assert_eq!(that_play(&["Headset", "Speaker", "PCM"]), ["PCM"]);
        let out = ["Speaker", "Headphone", "Line Out", "Microsoft LifeChat", "Headset Earphone", "Audio Output Volume Control"];
        assert_eq!(that_play(&out), out);
        let inputs = [
            "Mic", "Front Mic", "Mic1", "Mic-In", "Mic/Line", "microphone", "Headset Mic Out", "Sidetone", "Headset", "Line",
            "Line 1 In", "CD", "Digital In", "Phone",
        ];
        assert_eq!(that_play(&inputs), [""; 0]);
    }
}
