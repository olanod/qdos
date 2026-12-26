//! The apps' processes, started as qdos starts one: its connection to the system is its file
//! descriptor `CONNECTION_FD`, and a conduit to the shell comes over it. The window is no
//! system, so that conduit is all the app is ever sent, but for the answers to what it asks for
//! ([`requests`](crate::requests)). Nor is it confined: it runs as the user.

use std::{
    mem,
    os::{
        fd::{FromRawFd, OwnedFd},
        unix::process::CommandExt,
    },
    process::{Child, Command},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use qdos::{CONNECTION_FD, SystemEnd, ToUser, Update, VERSION, apps::Name};
use qdos_shell::{Result, failed};
use rustix::{
    io::{Errno, dup2, fcntl_dupfd_cloexec, retry_on_intr},
    net::{AddressFamily, Shutdown, SocketFlags, SocketType, shutdown, socketpair},
    process::{Pid, Signal, WaitId, WaitIdOptions, set_parent_process_death_signal, waitid},
};

use crate::requests;

/// How long the apps have to end, all together, once their connections are closed.
const ENDS: Duration = Duration::from_secs(1);

/// The apps. Dropped, all that run are asked to end at once, and made to if they do not.
#[derive(Default)]
pub struct Apps {
    running: Vec<App>,
    /// The first that did not end well.
    crashed: Option<String>,
}

struct App {
    name: String,
    process: Child,
    system: Arc<SystemEnd>,
    /// Whether the user faces it.
    faced: Arc<AtomicBool>,
}

impl Apps {
    /// Starts `app`, and gives the shell's end of its conduit; or fails if one runs that has
    /// its `name`, as its view would take the place of that one's. Once it ended, `wake` is
    /// called, from a thread of its own.
    pub fn start(&mut self, name: &str, mut app: Command, wake: impl FnOnce() + Send + 'static) -> Result<OwnedFd> {
        if self.runs(name) {
            return Err(format!("two apps are named {name}").into());
        }
        let pair = || {
            socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None)
                .map_err(failed::<Errno>("a conduit for the app"))
        };
        let ((ours, theirs), (view, socket)) = (pair()?, pair()?);
        let system = Arc::new(SystemEnd::try_from(ours)?);
        system.send(&ToUser::Hello { version: VERSION })?;
        let shell = Name::try_from("shell".to_string())?;
        system.send(&ToUser::Update(Update::Conduit { app: shell, world: false, says: false, socket }))?;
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
        let id = Pid::from_child(&process);
        let faced = Arc::default();
        self.running.push(App { name: name.into(), process, system: Arc::clone(&system), faced: Arc::clone(&faced) });
        let asks = name.to_string();
        thread::Builder::new().name(format!("asks {name}")).spawn(move || {
            requests::answer(&asks, &system, &faced, |title, endings, wanted| portal::choose(title, endings, wanted))
        })?;
        thread::Builder::new().name(format!("wait {name}")).spawn(move || {
            // Leaves it for `reap`; if that was first, there is none to wait for.
            let _ = retry_on_intr(|| waitid(WaitId::Pid(id), WaitIdOptions::EXITED | WaitIdOptions::NOWAIT));
            wake();
        })?;
        Ok(view)
    }

    /// Says which app the user faces now, if any, by its name.
    pub fn face(&self, faced: impl Fn(&str) -> bool) {
        self.running.iter().for_each(|app| app.faced.store(faced(&app.name), Ordering::Relaxed));
    }

    /// Whether one runs that has the `name`.
    pub fn runs(&self, name: &str) -> bool {
        self.running.iter().any(|app| app.name == name)
    }

    /// Ends the one that has the `name`, if it runs, without asking it to: it is let go of by `reap`.
    pub fn kill(&mut self, name: &str) {
        for app in self.running.iter_mut().filter(|app| app.name == name) {
            // It fails only if that has ended.
            let _ = app.process.kill();
        }
    }

    /// Lets go of those that ended, noting a crash: whether the last just did.
    pub fn reap(&mut self) -> bool {
        let ran = !self.running.is_empty();
        self.running.retain_mut(|App { name, process, .. }| {
            let ended = process.try_wait();
            if let Ok(Some(how)) = ended
                && !how.success()
            {
                eprintln!("App {name} ended: {how}");
                self.crashed.get_or_insert(mem::take(name));
            }
            matches!(ended, Ok(None))
        });
        ran && self.running.is_empty()
    }

    /// Whether all that ended did so well; or fails with the first that did not.
    pub fn went(&self) -> Result<()> {
        self.crashed.as_ref().map_or(Ok(()), |name| Err(format!("{name} stopped unexpectedly").into()))
    }
}

impl Drop for Apps {
    fn drop(&mut self) {
        for app in &self.running {
            // Its thread holds the connection too.
            let _ = shutdown(&app.system, Shutdown::Both);
        }
        let until = Instant::now() + ENDS;
        while !self.running.is_empty() && Instant::now() < until {
            thread::sleep(Duration::from_millis(5));
            // Not a crash, whatever it returns: it was asked to end.
            self.running.retain_mut(|app| matches!(app.process.try_wait(), Ok(None)));
        }
        for App { process, .. } in &mut self.running {
            let _ = process.kill();
            let _ = process.wait();
        }
    }
}

/// Has the `program` killed as the thread that starts it ends, with the window or before: should that crash,
/// nothing else would.
pub fn ends_with_us(mut program: Command) -> Command {
    // SAFETY: after `fork` it makes one system call, and allocates nothing.
    unsafe { program.pre_exec(|| Ok(set_parent_process_death_signal(Some(Signal::KILL))?)) };
    program
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::process::kill_process;
    use std::{env, path::PathBuf, sync::mpsc::channel};

    use crate::front::tests::{SOON, app};

    impl Apps {
        /// Has the one that has the `name` hang, as a signal does.
        pub fn stop(&self, name: &str) {
            let app = self.running.iter().find(|app| app.name == name).unwrap();
            kill_process(Pid::from_child(&app.process), Signal::STOP).unwrap();
        }
    }

    fn processes(apps: &Apps) -> Vec<PathBuf> {
        apps.running.iter().map(|app| format!("/proc/{}", app.process.id()).into()).collect()
    }

    /// This program, with no test to run: it ends well, by itself.
    fn short() -> Command {
        let mut short = Command::new(env::current_exe().unwrap());
        short.arg("none");
        short
    }

    /// Apps that go on without their connection are made to end, and all in the time of one.
    #[test]
    fn apps_that_stay_are_ended_together() {
        let mut apps = Apps::default();
        let _views = ["one", "two", "three"].map(|name| apps.start(name, app("stays"), || ()).unwrap());
        let (processes, start) = (processes(&apps), Instant::now());
        drop(apps);
        assert!((ENDS..3 * ENDS).contains(&start.elapsed()), "{:?}", start.elapsed());
        assert!(processes.len() == 3 && !processes.iter().any(|process| process.exists()));
    }

    /// Apps are asked to end first: one that does is not waited for.
    #[test]
    fn apps_are_asked_to_end() {
        let mut apps = Apps::default();
        let _view = apps.start("demo", app("ends"), || ()).unwrap();
        let start = Instant::now();
        drop(apps);
        assert!(start.elapsed() < ENDS);
    }

    /// An app that crashes wakes the window, which knows, and leaves nothing behind while others
    /// run.
    #[test]
    fn an_app_that_crashes_is_gone() {
        let mut apps = Apps::default();
        let (wake, woken) = channel();
        let _long = apps.start("long", app("stays"), || ()).unwrap();
        let _short = apps.start("short", app("fails"), move || wake.send(()).unwrap()).unwrap();
        let processes = processes(&apps);
        woken.recv_timeout(SOON).unwrap();
        assert!(!apps.reap() && apps.went().is_err());
        assert_eq!([0, 1].map(|n| processes[n].exists()), [true, false]);
    }

    /// The last to end is told of once, and then which crashed first, whichever was last.
    #[test]
    fn the_last_to_end_tells_how_it_went() {
        for (programs, went) in [
            (vec![short()], None),
            (vec![short(), app("fails")], Some("app 1 stopped unexpectedly")),
            (vec![app("fails"), short()], Some("app 0 stopped unexpectedly")),
            (vec![app("fails"), app("fails")], Some("app 0 stopped unexpectedly")),
        ] {
            let mut apps = Apps::default();
            for (n, program) in programs.into_iter().enumerate() {
                let (wake, woken) = channel();
                apps.start(&format!("app {n}"), program, move || wake.send(()).unwrap()).unwrap();
                woken.recv_timeout(SOON).unwrap();
                assert!(apps.reap());
            }
            assert!(!apps.reap());
            assert_eq!(apps.went().err().map(|e| e.to_string()).as_deref(), went);
        }
    }

    /// Two apps of one name would have one view.
    #[test]
    fn a_name_is_of_one_app() {
        let mut apps = Apps::default();
        let _view = apps.start("demo", app("stays"), || ()).unwrap();
        assert!(apps.start("demo", app("stays"), || ()).is_err());
        assert_eq!(apps.running.len(), 1);
    }
}
