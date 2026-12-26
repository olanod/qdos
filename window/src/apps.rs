//! The apps, started as qdos starts one: a process, whose connection to the system is its file
//! descriptor `CONNECTION_FD`, and a conduit to the shell comes over it. The window is no
//! system, so that conduit is all the app is ever sent, but for the answers to what it asks for
//! ([`requests`](crate::requests)). Nor is it confined: it runs as the user. Where a program can start
//! no other, as on a phone, an app is a thread, with the same connection.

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
        mpsc::{Receiver, TryRecvError, channel},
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

/// How much a thread's stack may hold, which is a process's own too.
const STACK: usize = 8 << 20;

/// An app that is to run.
pub enum App {
    /// A program, in a process of its own.
    Program(Command),
    /// On a thread of the shell's own process, until this returns: it is given its connection to the system. Nothing
    /// keeps it from what is the shell's, and the shell can't end it: it ends by itself, once that is closed, or with
    /// the process, which a phone may end at any moment. Should it panic, it has crashed as a program does; but where
    /// a panic aborts, the shell ends with it.
    Thread(Box<dyn FnOnce(OwnedFd) -> Result<()> + Send>),
}

impl App {
    /// One that `runs` on a [`Thread`](App::Thread).
    pub fn thread(runs: impl FnOnce(OwnedFd) -> Result<()> + Send + 'static) -> App {
        App::Thread(Box::new(runs))
    }
}

impl From<Command> for App {
    fn from(program: Command) -> App {
        App::Program(program)
    }
}

/// The apps. Dropped, all that run are asked to end at once, and made to if they do not.
#[derive(Default)]
pub struct Apps {
    running: Vec<Running>,
    /// The first that did not end well.
    crashed: Option<String>,
}

struct Running {
    name: String,
    runs: Runs,
    system: Arc<SystemEnd>,
    /// Whether the user faces it.
    faced: Arc<AtomicBool>,
}

/// How an app ended: well, or how else.
type Ended = std::result::Result<(), String>;

enum Runs {
    Process(Child),
    /// The thread's end comes from it.
    Thread(Receiver<Ended>),
}

impl Runs {
    /// How it ended, once it did.
    fn ended(&mut self) -> Option<Ended> {
        match self {
            Runs::Process(process) => match process.try_wait() {
                Ok(how) => how.map(|how| if how.success() { Ok(()) } else { Err(how.to_string()) }),
                Err(_) => Some(Ok(())),
            },
            Runs::Thread(ended) => match ended.try_recv() {
                Err(TryRecvError::Empty) => None,
                ended => Some(ended.unwrap_or(Ok(()))),
            },
        }
    }

    /// Ends it without asking it to. A thread can't be made to end.
    fn kill(&mut self) {
        if let Runs::Process(process) = self {
            // It fails only if that has ended.
            let _ = process.kill();
        }
    }
}

impl Apps {
    /// Starts `app`, and gives the shell's end of its conduit; or fails if one runs that has
    /// its `name`, as its view would take the place of that one's. Once it ended, `wake` is
    /// called, from a thread of its own.
    pub fn start(&mut self, name: &str, app: impl Into<App>, wake: impl FnOnce() + Send + 'static) -> Result<OwnedFd> {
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
        let runs = match app.into() {
            App::Program(program) => Runs::Process(process(name, program, &theirs, wake)?),
            App::Thread(app) => Runs::Thread(thread(name, app, theirs, wake)?),
        };
        let faced = Arc::default();
        self.running.push(Running { name: name.into(), runs, system: Arc::clone(&system), faced: Arc::clone(&faced) });
        let asks = name.to_string();
        thread::Builder::new().name(format!("asks {name}")).spawn(move || {
            requests::answer(&asks, &system, &faced, |title, endings, wanted| portal::choose(title, endings, wanted))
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

    /// Ends the one that has the `name`, if it runs, without asking it to: it is let go of by `reap`. What it
    /// started itself runs on, as the program does behind a script that doesn't `exec` it.
    pub fn kill(&mut self, name: &str) {
        self.running.iter_mut().filter(|app| app.name == name).for_each(|app| app.runs.kill());
    }

    /// Lets go of those that ended, noting a crash: whether the last just did.
    pub fn reap(&mut self) -> bool {
        let ran = !self.running.is_empty();
        self.running.retain_mut(|Running { name, runs, .. }| {
            let ended = runs.ended();
            if let Some(Err(how)) = &ended {
                eprintln!("App {name} ended: {how}");
                self.crashed.get_or_insert(mem::take(name));
            }
            ended.is_none()
        });
        ran && self.running.is_empty()
    }

    /// Whether all that ended did so well; or fails with the first that did not.
    pub fn went(&self) -> Result<()> {
        self.crashed.as_ref().map_or(Ok(()), |name| Err(format!("{name} stopped unexpectedly").into()))
    }
}

/// Starts `program` as the app `name`, with its connection to the system, `theirs`.
fn process(name: &str, mut program: Command, theirs: &OwnedFd, wake: impl FnOnce() + Send + 'static) -> Result<Child> {
    // Past CONNECTION_FD, for `dup2` to make another descriptor, which outlives `exec`.
    let given = fcntl_dupfd_cloexec(theirs, CONNECTION_FD + 1)?;
    let connect = move || {
        // SAFETY: the child's to replace: whatever it is, `exec` was to close it.
        let mut at = mem::ManuallyDrop::new(unsafe { OwnedFd::from_raw_fd(CONNECTION_FD) });
        Ok(dup2(&given, &mut at)?)
    };
    // SAFETY: after `fork`, `connect` makes one system call, and allocates nothing.
    let process = unsafe { program.pre_exec(connect) }.spawn();
    let process = process.map_err(|e| format!("starting {}: {e}", program.get_program().display()))?;
    let id = Pid::from_child(&process);
    thread::Builder::new().name(format!("wait {name}")).spawn(move || {
        // Leaves it for `reap`; if that was first, there is none to wait for.
        let _ = retry_on_intr(|| waitid(WaitId::Pid(id), WaitIdOptions::EXITED | WaitIdOptions::NOWAIT));
        wake();
    })?;
    Ok(process)
}

/// Has the thread of the app `name` do what it `runs`, and gives what will say how that went.
fn thread(
    name: &str,
    runs: impl FnOnce(OwnedFd) -> Result<()> + Send + 'static,
    theirs: OwnedFd,
    wake: impl FnOnce() + Send + 'static,
) -> Result<Receiver<Ended>> {
    let (tell, ended) = channel();
    let runs = thread::Builder::new()
        .name(name.into())
        .stack_size(STACK)
        .spawn(move || runs(theirs).map_err(|e| e.to_string()))?;
    thread::Builder::new().name(format!("wait {name}")).spawn(move || {
        let _ = tell.send(runs.join().unwrap_or_else(|_| Err("it panicked".into())));
        wake();
    })?;
    Ok(ended)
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
            self.running.retain_mut(|app| app.runs.ended().is_none());
        }
        for Running { runs, .. } in &mut self.running {
            runs.kill();
            if let Runs::Process(process) = runs {
                let _ = process.wait();
            }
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

    use qdos::System;

    use crate::front::tests::{SOON, app};

    impl Apps {
        /// Has the one that has the `name` hang, as a signal does.
        pub fn stop(&self, name: &str) {
            let app = self.running.iter().find(|app| app.name == name).unwrap();
            let Runs::Process(process) = &app.runs else { panic!("{name} is a thread") };
            kill_process(Pid::from_child(process), Signal::STOP).unwrap();
        }
    }

    fn processes(apps: &Apps) -> Vec<PathBuf> {
        let process = |app: &Running| match &app.runs {
            Runs::Process(process) => format!("/proc/{}", process.id()).into(),
            Runs::Thread(_) => panic!("{} is a thread", app.name),
        };
        apps.running.iter().map(process).collect()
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

    /// An app on a thread is asked to end as one in a process is, and counts as crashed if it fails or panics.
    #[test]
    fn an_app_is_a_thread() {
        let stays = |system| {
            let system = System::connect(system)?;
            while system.next().is_ok() {}
            Ok(())
        };
        let ways = [
            (App::thread(|_| Ok(())), true),
            (App::thread(|_| Err("no".into())), false),
            (App::thread(|_| panic!("no")), false),
        ];
        for (app, well) in ways {
            let mut apps = Apps::default();
            let (wake, woken) = channel();
            let _view = apps.start("thread", app, move || wake.send(()).unwrap()).unwrap();
            woken.recv_timeout(SOON).unwrap();
            assert!(apps.reap() && apps.went().is_ok() == well);
        }
        let mut apps = Apps::default();
        let _view = apps.start("thread", App::thread(stays), || ()).unwrap();
        assert!(!apps.reap());
        let start = Instant::now();
        drop(apps);
        assert!(start.elapsed() < ENDS);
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
