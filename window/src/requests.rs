//! What an app asks of the system, answered as far as a window can: a file to read, which the
//! user chooses in the desktop's own dialog. The window has no power over the machine.

use std::{
    fs::File,
    os::fd::AsFd,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
};

use portal::Result;
use qdos::{
    FromUser, Reply, Request, SystemEnd, ToUser, Update, conduits,
    files::{Chosen, Endings, Name, NoFile},
};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    fs::{Mode, OFlags, open},
    net::{Shutdown, shutdown},
};

/// How long the user has peace from an app once they chose no file for it, to leave it if it asks
/// again and again.
const PEACE: Duration = Duration::from_secs(3);

/// Answers the app `name`, one request after another, until its connection `system` ends. Only
/// while the user faces it, as `faced` says, may it ask them, whom `choose` asks as
/// [`portal::choose`] does.
pub fn answer(
    name: &str,
    system: &SystemEnd,
    faced: &AtomicBool,
    choose: impl Fn(&str, &Endings, &dyn Fn() -> bool) -> Result<Option<PathBuf>>,
) {
    loop {
        let (id, request) = match system.recv() {
            Ok(FromUser::Request { id, request }) => (id, request),
            Ok(FromUser::Hello { .. } | FromUser::Ready) => continue,
            Err(conduits::Error::Closed) => return,
            // As the system does, which ends the app too.
            Err(e) => {
                eprintln!("App {name} is not listened to any more: it sent {e}");
                let _ = shutdown(system, Shutdown::Both);
                return;
            }
        };
        let reply = match request {
            Request::Power(_) => Reply::Refused,
            Request::File(_) if !faced.load(Ordering::Relaxed) => Reply::File(Err(NoFile::Elsewhere)),
            Request::File(endings) => {
                Reply::File(match choose(&format!("A file for {name}"), &endings, &|| !ended(system)) {
                    Ok(Some(path)) => file(&path).map_err(|e| {
                        eprintln!("The file chosen for {name} can't be read: {e}");
                        NoFile::Unreadable
                    }),
                    Ok(None) => Err(NoFile::Cancelled),
                    Err(e) => {
                        eprintln!("No file can be chosen for {name}: {e}");
                        Err(NoFile::NoPicker)
                    }
                })
            }
        };
        let cancelled = matches!(reply, Reply::File(Err(NoFile::Cancelled)));
        if system.send(&ToUser::Update(Update::Reply { id, reply })).is_err() {
            return;
        }
        if cancelled {
            thread::sleep(PEACE);
        }
    }
}

/// Whether the app closed its connection, or the window did.
fn ended(system: &SystemEnd) -> bool {
    let mut end = [PollFd::from_borrowed_fd(system.as_fd(), PollFlags::empty())];
    poll(&mut end, Some(&Timespec::default())).is_ok_and(|ended| ended > 0)
}

/// The file at `path`, to be read. Another kind of file, such as a pipe, may never end, or hold
/// up who opens it.
fn file(path: &Path) -> Result<Chosen> {
    let name = Name::of(path).ok_or("it has no name")?;
    let fd = open(path, OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC, Mode::empty())?;
    let file = File::from(fd);
    if !file.metadata()?.is_file() {
        return Err("it is no regular file".into());
    }
    Ok(Chosen { name, fd: file.into() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, env, fs, io::Read, process, time::Instant};

    use qdos::{AppEnd, Power};
    use rustix::{
        fs::{CWD, FileType, mknodat},
        io::Errno,
        net::{SendFlags, send},
    };

    /// What the app is told of its `request`, as `choose` is what the user does.
    fn told(
        request: Request,
        faced: bool,
        choose: impl Fn(&str, &Endings, &dyn Fn() -> bool) -> Result<Option<PathBuf>> + Send,
    ) -> Reply {
        let (app, system) = AppEnd::pair().unwrap();
        thread::scope(|scope| {
            scope.spawn(move || answer("notes", &system, &AtomicBool::new(faced), choose));
            app.send(&FromUser::Request { id: 7, request }).unwrap();
            let ToUser::Update(Update::Reply { id: 7, reply }) = app.recv().unwrap() else { panic!("another answer") };
            drop(app);
            reply
        })
    }

    fn text() -> Request {
        Request::File(Endings::new(["txt"]).unwrap())
    }

    /// A folder of the test's own, gone after it.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Folder {
            let folder = env::temp_dir().join(format!("qdos-window-{name}-{}", process::id()));
            fs::create_dir(&folder).unwrap();
            Folder(folder)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// The user is told which app asks, and the app gets the file they choose and its name, but
    /// can't write to it.
    #[test]
    fn an_app_reads_the_file_that_is_chosen() {
        let folder = Folder::new("reads");
        let path = folder.0.join("peas.txt");
        fs::write(&path, "sown in March").unwrap();
        let reply = told(text(), true, |title, endings, _| {
            assert_eq!((title, &endings[..]), ("A file for notes", &["txt".to_string()][..]));
            Ok(Some(path.clone()))
        });
        let Reply::File(Ok(Chosen { name, fd })) = reply else { panic!("{reply:?}") };
        let mut read = String::new();
        File::from(fd.try_clone().unwrap()).read_to_string(&mut read).unwrap();
        assert_eq!((&*name, &*read), ("peas.txt", "sown in March"));
        assert_eq!(rustix::io::write(&fd, b"!"), Err(Errno::BADF));
    }

    /// Nothing but a regular file is handed on, nor waited for.
    #[test]
    fn what_cannot_be_read_is_told_of() {
        let folder = Folder::new("odd");
        let pipe = folder.0.join("pipe");
        mknodat(CWD, &pipe, FileType::Fifo, Mode::RUSR | Mode::WUSR, 0).unwrap();
        for path in [&folder.0, &pipe, &folder.0.join("none")] {
            let reply = told(text(), true, |_, _, _| Ok(Some(path.clone())));
            assert!(matches!(reply, Reply::File(Err(NoFile::Unreadable))), "{path:?}: {reply:?}");
        }
    }

    #[test]
    fn an_app_is_told_why_there_is_no_file() {
        assert!(matches!(told(text(), true, |_, _, _| Ok(None)), Reply::File(Err(NoFile::Cancelled))));
        assert!(matches!(told(text(), true, |_, _, _| Err("no portal".into())), Reply::File(Err(NoFile::NoPicker))));
    }

    /// The user is not asked for an app they don't face; nor does an app end the machine.
    #[test]
    fn what_is_not_the_apps_to_ask_is_refused() {
        let told = |request, faced| told(request, faced, |_, _, _| panic!("the user is asked"));
        assert!(matches!(told(text(), false), Reply::File(Err(NoFile::Elsewhere))));
        assert!(matches!(told(Request::Power(Power::Shutdown), true), Reply::Refused));
    }

    /// The user who chose no file is not asked for the next one at once, though the app does so.
    #[test]
    fn an_app_asks_again_only_after_a_while() {
        let (app, system) = AppEnd::pair().unwrap();
        (0..2).for_each(|id| app.send(&FromUser::Request { id, request: text() }).unwrap());
        let (app, asked) = (Cell::new(Some(app)), Cell::new(None));
        answer("notes", &system, &AtomicBool::new(true), |_, _, _| {
            if let Some(last) = asked.replace(Some(Instant::now())) {
                assert!(last.elapsed() >= PEACE);
                app.take();
            }
            Ok(None)
        });
        assert!(app.take().is_none(), "it was asked twice");
    }

    /// An app that sends what is no message has its connection closed, rather than wait for good.
    #[test]
    fn an_app_that_breaks_the_protocol_is_told() {
        let (app, system) = AppEnd::pair().unwrap();
        send(&app, &[0xff], SendFlags::empty()).unwrap();
        answer("notes", &system, &AtomicBool::new(true), |_, _, _| panic!("the user is asked"));
        assert!(matches!(app.recv(), Err(conduits::Error::Closed)));
    }

    /// While the user chooses, the file is wanted until the app ends.
    #[test]
    fn an_app_that_ends_wants_no_file() {
        let (app, system) = AppEnd::pair().unwrap();
        app.send(&FromUser::Request { id: 0, request: text() }).unwrap();
        let app = Cell::new(Some(app));
        answer("notes", &system, &AtomicBool::new(true), |_, _, wanted| {
            assert!(wanted());
            app.take();
            // Until they start, the processes of other tests may have its connection too.
            let until = Instant::now() + Duration::from_secs(5);
            while wanted() {
                assert!(Instant::now() < until);
            }
            Err("no longer wanted".into())
        });
    }
}
