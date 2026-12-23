//! An app's process, started as qdos starts one: its connection to the system is its file
//! descriptor `CONNECTION_FD`, and a conduit to the shell comes over it. The window is no
//! system, so that conduit is all the app is ever sent: what it asks for is not answered.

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

/// How long an app has to end once its connection is closed.
const ENDS: Duration = Duration::from_secs(1);

/// An app's process. Dropped, it is asked to end, and made to if it does not.
pub struct Host {
    pub process: Child,
    system: Option<SystemEnd>,
}

impl Host {
    /// Starts `app`, and gives the shell's end of its conduit.
    pub fn start(mut app: Command) -> Result<(Host, OwnedFd)> {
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
        Ok((Host { process, system: Some(system) }, view))
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.system = None;
        let until = Instant::now() + ENDS;
        while matches!(self.process.try_wait(), Ok(None)) && Instant::now() < until {
            thread::sleep(Duration::from_millis(5));
        }
        // Nothing, for one that ended.
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}
