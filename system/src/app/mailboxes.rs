//! The conduits between the apps a distro names, under the rules in
//! `qdos::apps` ("Conduits"): which apps are connected, and the ends of
//! new conduits that wait to go out to each. The daemon only makes each socket pair
//! and hands out its two ends; it never reads or writes one. Of the ends of an app
//! granted `microphone` its connection keeps copies, to see the conduits end.

use std::{
    collections::{BTreeMap, BTreeSet},
    mem,
    os::fd::OwnedFd,
    sync::{Arc, Mutex, MutexGuard},
};

use qdos::{
    Update,
    apps::{App, Grant, Name},
};
use rustix::net::{AddressFamily, SocketFlags, SocketType, socketpair};
use tokio::sync::Notify;
use tracing::warn;

/// The mailboxes of the apps of a manifest. Cheap to clone: every clone is the same.
#[derive(Clone)]
pub struct Mailboxes {
    /// The apps at the other end of each app's conduits, whichever end named the
    /// other.
    others: Arc<BTreeMap<Name, BTreeSet<Name>>>,
    /// The apps that may show a world, and those that may have texts said.
    world: Arc<BTreeSet<Name>>,
    say: Arc<BTreeSet<Name>>,
    /// The apps connected, each with what waits for it.
    connected: Arc<Mutex<BTreeMap<Name, Waiting>>>,
}

/// What waits for a connected app: its end of a new conduit to each other app, a
/// newer replacing an older. And what wakes its connection.
struct Waiting {
    ends: BTreeMap<Name, OwnedFd>,
    wake: Arc<Notify>,
}

/// A connected app's mailbox, from its Hello to the end of its connection. Dropped,
/// it takes back what waits for the app, and each end that waits for another app of
/// a conduit to this one, whose other end is gone.
pub struct Mailbox {
    mailboxes: Mailboxes,
    app: Name,
    wake: Arc<Notify>,
}

impl Mailboxes {
    /// The mailboxes of `apps`, none connected.
    pub fn new(apps: &[App]) -> Self {
        let mut others: BTreeMap<Name, BTreeSet<Name>> = BTreeMap::new();
        for app in apps {
            for other in &app.conduits {
                others.entry(app.name.clone()).or_default().insert(other.clone());
                others.entry(other.clone()).or_default().insert(app.name.clone());
            }
        }
        let holders = |grant| {
            let holders = apps.iter().filter(|app| app.grants.contains(&grant));
            Arc::new(holders.map(|app| app.name.clone()).collect())
        };
        let (world, say) = (holders(Grant::World), holders(Grant::Say));
        Mailboxes { others: Arc::new(others), world, say, connected: Arc::default() }
    }

    /// Connects `app`: a conduit is opened with each other app connected, and its two
    /// ends wait, one for each app. A failed pair is logged, and not made again until
    /// one of the two connects again. One mailbox of an app at a time: a run's
    /// connection ends before the next one's Hello.
    pub fn connect(&self, app: &Name) -> Mailbox {
        let wake = Arc::new(Notify::new());
        let mut connected = self.lock();
        connected.insert(app.clone(), Waiting { ends: BTreeMap::new(), wake: wake.clone() });
        let mut failed = Vec::new();
        for other in self.others(app) {
            if !connected.contains_key(other) {
                continue;
            }
            match socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None) {
                Ok((end, other_end)) => {
                    post(&mut connected, app, other, end);
                    post(&mut connected, other, app, other_end);
                }
                Err(e) => failed.push((other, e)),
            }
        }
        drop(connected);
        for (other, e) in failed {
            warn!("No conduit between apps {app} and {other}: {e}");
        }
        Mailbox { mailboxes: self.clone(), app: app.clone(), wake }
    }

    /// The apps at the other end of `app`'s conduits.
    fn others(&self, app: &Name) -> impl Iterator<Item = &Name> {
        self.others.get(app).into_iter().flatten()
    }

    fn lock(&self) -> MutexGuard<'_, BTreeMap<Name, Waiting>> {
        self.connected.lock().expect("mailboxes lock")
    }
}

impl Mailbox {
    /// Waits until an end may wait for the app.
    pub async fn changed(&self) {
        self.wake.notified().await;
    }

    /// The ends that wait for the app, each in the update that tells it of the app at the
    /// other end.
    pub fn take(&self) -> impl Iterator<Item = Update> + use<> {
        let ends = self.mailboxes.lock().get_mut(&self.app).map(|waiting| mem::take(&mut waiting.ends));
        let (world, say) = (self.mailboxes.world.clone(), self.mailboxes.say.clone());
        ends.into_iter().flatten().map(move |(app, socket)| Update::Conduit {
            world: world.contains(&app),
            says: say.contains(&app),
            app,
            socket,
        })
    }
}

impl Drop for Mailbox {
    fn drop(&mut self) {
        let mut connected = self.mailboxes.lock();
        connected.remove(&self.app);
        for other in self.mailboxes.others(&self.app) {
            if let Some(waiting) = connected.get_mut(other) {
                waiting.ends.remove(&self.app);
            }
        }
    }
}

/// Leaves for the app `to` its end of a new conduit to `of`.
fn post(connected: &mut BTreeMap<Name, Waiting>, to: &Name, of: &Name, end: OwnedFd) {
    if let Some(waiting) = connected.get_mut(to) {
        waiting.ends.insert(of.clone(), end);
        waiting.wake.notify_one();
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use conduits::{Conduit, Error, TrySend};
    use qdos::FromUser;
    use rustix::{
        io::{FdFlags, fcntl_getfd},
        net::sockopt,
    };
    use std::{thread::sleep, time::Duration};

    /// A conduit as the tests speak it: any message type the two apps agree on, here
    /// one of the system's own.
    pub type AppToApp = Conduit<FromUser, FromUser>;

    pub fn name(name: &str) -> Name {
        Name::try_from(name.to_string()).unwrap()
    }

    /// The app `app`, granted nothing, essential, that names a conduit to each of
    /// `conduits`.
    pub fn app(app: &str, conduits: &[&str]) -> App {
        App {
            name: name(app),
            grants: vec![],
            optional: false,
            conduits: conduits.iter().map(|other| name(other)).collect(),
        }
    }

    /// `end` as an app takes it: a Unix `SOCK_SEQPACKET` socket, or this fails.
    pub fn conduit(end: OwnedFd) -> AppToApp {
        AppToApp::try_from(end).unwrap()
    }

    /// Whether what is sent at `one` reaches `other`, and what is sent at `other`
    /// reaches `one`.
    pub fn joined(one: &AppToApp, other: &AppToApp) -> bool {
        let reaches = |from: &AppToApp, to: &AppToApp| {
            matches!(from.try_send(&FromUser::Ready), Ok(TrySend::Sent))
                && matches!(to.try_recv(), Ok(Some(FromUser::Ready)))
        };
        reaches(one, other) && reaches(other, one)
    }

    /// Whether the other end of `conduit` is closed within a second: a test that
    /// spawns a process, running beside, holds a copy of every descriptor from its
    /// fork to its exec.
    pub fn closed(conduit: &AppToApp) -> bool {
        for _ in 0..100 {
            if let Err(Error::Closed) = conduit.try_recv() {
                return true;
            }
            sleep(Duration::from_millis(10));
        }
        false
    }

    /// The ends that wait for `mailbox`'s app, by the app at the other end.
    fn ends(mailbox: &Mailbox) -> Vec<(String, OwnedFd)> {
        let end = |update| match update {
            Update::Conduit { app, socket, .. } => (app.to_string(), socket),
            update => panic!("{update:?}"),
        };
        mailbox.take().map(end).collect()
    }

    /// The end of a new conduit to `other`, the one end that waits for `mailbox`'s app.
    fn opened(mailbox: &Mailbox, other: &str) -> AppToApp {
        match ends(mailbox).pop() {
            Some((of, end)) if of == other => conduit(end),
            got => panic!("{} got {:?}, not a conduit to {other}", mailbox.app, got.map(|(of, _)| of)),
        }
    }

    /// The two ends are a `SOCK_SEQPACKET` pair, closed at an exec, that the apps
    /// speak a `Conduit` over.
    #[test]
    fn a_conduit_is_a_seqpacket_pair_closed_at_exec() {
        let mailboxes = Mailboxes::new(&[app("a", &["b"]), app("b", &[])]);
        let (a, b) = (mailboxes.connect(&name("a")), mailboxes.connect(&name("b")));
        let (a_end, b_end) = (ends(&a).pop().unwrap().1, ends(&b).pop().unwrap().1);
        for end in [&a_end, &b_end] {
            assert_eq!(sockopt::socket_type(end), Ok(SocketType::SEQPACKET));
            assert!(fcntl_getfd(end).unwrap().contains(FdFlags::CLOEXEC));
        }
        assert!(joined(&conduit(a_end), &conduit(b_end)));
    }

    /// A conduit opens once both its apps are connected, each getting one end: one
    /// conduit when both name the other. An app that names none, and that none
    /// names, gets nothing.
    #[test]
    fn a_conduit_opens_once_both_apps_are_connected() {
        let mailboxes = Mailboxes::new(&[app("a", &["b"]), app("b", &["a"]), app("c", &[])]);
        let (a, c) = (mailboxes.connect(&name("a")), mailboxes.connect(&name("c")));
        assert!(ends(&a).is_empty());
        let b = mailboxes.connect(&name("b"));
        assert!(joined(&opened(&a, "b"), &opened(&b, "a")));
        assert!(ends(&a).is_empty() && ends(&b).is_empty() && ends(&c).is_empty());
    }

    /// The app at the other end of a conduit to one that may show a world, or have texts said, is told so, and
    /// that one nothing of the kind.
    #[test]
    fn an_app_is_told_who_may_show_a_world_or_speak() {
        for (grant, is) in [(Grant::World, [true, false]), (Grant::Say, [false, true])] {
            let b = App { grants: vec![grant], ..app("b", &["a"]) };
            let mailboxes = Mailboxes::new(&[app("a", &[]), b]);
            let (a, b) = (mailboxes.connect(&name("a")), mailboxes.connect(&name("b")));
            let told = |mailbox: &Mailbox| match mailbox.take().next() {
                Some(Update::Conduit { app, world, says, .. }) => (app.to_string(), [world, says]),
                got => panic!("{got:?}"),
            };
            assert_eq!([told(&a), told(&b)], [("b".into(), is), ("a".into(), [false; 2])]);
        }
    }

    /// Once its ends are out, the system holds no copy of a conduit: it lasts past
    /// the mailboxes, and closing one end closes it. The one exception is the app's
    /// connection, if that is granted `microphone`
    /// (`an_app_with_the_microphone_ends_with_its_conduit`).
    #[test]
    fn the_system_keeps_no_copy_of_a_conduit() {
        let mailboxes = Mailboxes::new(&[app("a", &["b"]), app("b", &[])]);
        let (a, b) = (mailboxes.connect(&name("a")), mailboxes.connect(&name("b")));
        let (a_end, b_end) = (opened(&a, "b"), opened(&b, "a"));
        drop((a, b));
        assert!(joined(&a_end, &b_end));
        drop(b_end);
        assert!(closed(&a_end));
    }

    /// The end that waits for an app is taken back when the app at the other end
    /// goes first: no app is handed a conduit whose other end is gone.
    #[test]
    fn an_end_whose_other_app_is_gone_is_taken_back() {
        let mailboxes = Mailboxes::new(&[app("a", &["b"]), app("b", &[])]);
        let a = mailboxes.connect(&name("a"));
        drop(mailboxes.connect(&name("b")));
        assert!(ends(&a).is_empty());
    }
}
