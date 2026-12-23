//! The apps' processes, started as qdos starts one: its connection to the system is its file
//! descriptor `CONNECTION_FD`, and a conduit to the shell comes over it. The window is no
//! system, so that conduit is all the app is ever sent: what it asks for is not answered. Nor
//! is it confined: it runs as the user.

use std::{
    mem,
    os::{
        fd::{FromRawFd, OwnedFd},
        unix::process::CommandExt,
    },
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
};

use qdos::{CONNECTION_FD, SystemEnd, ToUser, Update, VERSION, apps::Name};
use qdos_shell::{Result, failed};
use rustix::{
    io::{Errno, dup2, fcntl_dupfd_cloexec},
    net::{AddressFamily, SocketFlags, SocketType, socketpair},
};

/// How long the apps have to end, all together, once their connections are closed.
const ENDS: Duration = Duration::from_secs(1);

/// The apps that run. Dropped, all are asked to end at once, and made to if they do not.
#[derive(Default)]
pub struct Apps(Vec<App>);

struct App {
    name: String,
    process: Child,
    system: Option<SystemEnd>,
}

impl Apps {
    /// Starts `app`, and gives the shell's end of its conduit; or fails if one runs that has
    /// its `name`, as its view would take the place of that one's.
    pub fn start(&mut self, name: &str, mut app: Command) -> Result<OwnedFd> {
        if self.0.iter().any(|app| app.name == name) {
            return Err(format!("two apps are named {name}").into());
        }
        let pair = || {
            socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None)
                .map_err(failed::<Errno>("a conduit for the app"))
        };
        let ((ours, theirs), (view, socket)) = (pair()?, pair()?);
        let system = SystemEnd::try_from(ours)?;
        system.send(&ToUser::Hello { version: VERSION })?;
        system.send(&ToUser::Update(Update::Conduit { app: Name::try_from("shell".to_string())?, socket }))?;
        // Past CONNECTION_FD, for `dup2` to make another descriptor, which outlives `exec`.
        let given = fcntl_dupfd_cloexec(&theirs, CONNECTION_FD + 1)?;
        let connect = move || {
            // SAFETY: the child's to replace: whatever it is, `exec` was to close it.
            let mut at = mem::ManuallyDrop::new(unsafe { OwnedFd::from_raw_fd(CONNECTION_FD) });
            Ok(dup2(&given, &mut at)?)
        };
        // SAFETY: after `fork`, `connect` makes one system call, and allocates nothing.
        let process = unsafe { app.pre_exec(connect) }.spawn();
        let process = process.map_err(|e| format!("starting {}: {e}", app.get_program().display()))?;
        self.0.push(App { name: name.into(), process, system: Some(system) });
        Ok(view)
    }

    /// Lets go of those that ended. The window does as it wakes: one that ended since then is
    /// a zombie until it wakes again.
    pub fn reap(&mut self) {
        self.0.retain_mut(|app| matches!(app.process.try_wait(), Ok(None)));
    }
}

impl Drop for Apps {
    fn drop(&mut self) {
        self.0.iter_mut().for_each(|app| app.system = None);
        let until = Instant::now() + ENDS;
        self.reap();
        while !self.0.is_empty() && Instant::now() < until {
            thread::sleep(Duration::from_millis(5));
            self.reap();
        }
        for App { process, .. } in &mut self.0 {
            let _ = process.kill();
            let _ = process.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{env, path::PathBuf};

    use crate::front::tests::{SOON, app};

    fn processes(apps: &Apps) -> Vec<PathBuf> {
        apps.0.iter().map(|app| format!("/proc/{}", app.process.id()).into()).collect()
    }

    /// Apps that go on without their connection are made to end, and all in the time of one.
    #[test]
    fn apps_that_stay_are_ended_together() {
        let mut apps = Apps::default();
        let _views = ["one", "two", "three"].map(|name| apps.start(name, app("stays")).unwrap());
        let (processes, start) = (processes(&apps), Instant::now());
        drop(apps);
        assert!((ENDS..2 * ENDS).contains(&start.elapsed()), "{:?}", start.elapsed());
        assert!(processes.len() == 3 && !processes.iter().any(|process| process.exists()));
    }

    /// Apps are asked to end first: one that does is not waited for.
    #[test]
    fn apps_are_asked_to_end() {
        let mut apps = Apps::default();
        let _view = apps.start("demo", app("ends")).unwrap();
        let start = Instant::now();
        drop(apps);
        assert!(start.elapsed() < ENDS);
    }

    /// An app that ends by itself leaves nothing behind while the others run.
    #[test]
    fn an_app_that_ends_is_gone() {
        let mut apps = Apps::default();
        // This program, with no test to run.
        let mut short = Command::new(env::current_exe().unwrap());
        short.arg("none");
        let _views = [("short", short), ("long", app("stays"))].map(|(name, app)| apps.start(name, app).unwrap());
        let (processes, start) = (processes(&apps), Instant::now());
        while processes[0].exists() && start.elapsed() < SOON {
            thread::sleep(Duration::from_millis(5));
            apps.reap();
        }
        assert_eq!([0, 1].map(|n| processes[n].exists()), [false, true]);
    }

    /// Two apps of one name would have one view.
    #[test]
    fn a_name_is_of_one_app() {
        let mut apps = Apps::default();
        let _view = apps.start("demo", app("stays")).unwrap();
        assert!(apps.start("demo", app("stays")).is_err());
        assert_eq!(apps.0.len(), 1);
    }
}
