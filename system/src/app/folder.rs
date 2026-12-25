//! An app's own folder on the root, `/qdos/kept/<app>`, for its files from one start to
//! the next. The app gets it as a descriptor alone: `/qdos/kept` is ours, mode 0700, so no
//! app reaches a folder in it by path or by a symlink. And the descriptor is the top of a
//! mount of its own, in no namespace: a plain one would let the app go up by `..`, held
//! back only by the modes above it.
//!
//! What is in the folder is untrusted, and never looked at: an app's files stay its user's,
//! whatever apps come and go ([`Name::id`]), so there is nothing to give it anew.

use std::{
    io,
    os::fd::{AsFd, OwnedFd},
};

use qdos::apps::Name;
use rustix::{
    fs::{CWD, Gid, Mode, OFlags, Uid, fchmod, fchown, fstat, mkdirat, openat},
    io::Errno,
    mount::{OpenTreeFlags, open_tree},
    path::Arg,
};

/// Where the folders are.
const KEPT: &str = "/qdos/kept";

const DIRECTORY: OFlags = OFlags::DIRECTORY.union(OFlags::NOFOLLOW).union(OFlags::CLOEXEC);

/// Opens the folder of `app`, made at its first time: returns its mount, and the
/// folder at the mount's top. The mount has the flags of the root's: nosuid, nodev, noexec.
pub fn open(app: &Name) -> io::Result<(OwnedFd, OwnedFd)> {
    let kept = private(CWD, KEPT, (Uid::ROOT, Gid::ROOT))?;
    let folder = private(kept, &**app, (Uid::from_raw(app.id()), Gid::from_raw(app.id())))?;
    let flags = OpenTreeFlags::OPEN_TREE_CLONE | OpenTreeFlags::OPEN_TREE_CLOEXEC | OpenTreeFlags::AT_EMPTY_PATH;
    let mount = open_tree(folder, c"", flags)?;
    // The mount's own descriptor only names it: a folder is read and synced through one of these.
    let folder = openat(&mount, c".", DIRECTORY, Mode::empty())?;
    Ok((mount, folder))
}

/// The directory `name` in `dir`, made if missing, as `owner`'s alone. One that is so already is not
/// written to: that would fail on a root that is read-only, and may on a full one, on which the app
/// is still to read its files, and to delete them.
fn private(dir: impl AsFd, name: impl Arg + Copy, owner: (Uid, Gid)) -> io::Result<OwnedFd> {
    match mkdirat(&dir, name, Mode::RWXU) {
        Err(Errno::EXIST) => {}
        made => made?,
    }
    let made = openat(dir, name, DIRECTORY, Mode::empty())?;
    let stat = fstat(&made)?;
    if (stat.st_uid, stat.st_gid) != (owner.0.as_raw(), owner.1.as_raw()) {
        fchown(&made, Some(owner.0), Some(owner.1))?;
    }
    if Mode::from_raw_mode(stat.st_mode) != Mode::RWXU {
        fchmod(&made, Mode::RWXU)?;
    }
    Ok(made)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::process::{getegid, geteuid};

    /// The second time it is not written to, or the kernel would have noted a change.
    #[test]
    fn a_folder_is_made_private_once() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../target/test-folder");
        let _ = std::fs::remove_dir_all(dir);
        std::fs::create_dir_all(dir).unwrap();
        let (dir, owner) = (rustix::fs::open(dir, DIRECTORY, Mode::empty()).unwrap(), (geteuid(), getegid()));
        let given = || {
            let stat = fstat(private(&dir, "app", owner).unwrap()).unwrap();
            assert_eq!((stat.st_uid, Mode::from_raw_mode(stat.st_mode)), (owner.0.as_raw(), Mode::RWXU));
            (stat.st_ino, stat.st_ctime, stat.st_ctime_nsec)
        };
        let made = given();
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert_eq!(given(), made);
        // As the app may leave it.
        fchmod(openat(&dir, "app", DIRECTORY, Mode::empty()).unwrap(), Mode::RWXU | Mode::RWXO).unwrap();
        assert_eq!(given().0, made.0);
    }
}
