//! An app's own folder on the root, `/qdos/kept/<app>`, for its files from one start to
//! the next. The app gets it as a descriptor alone: `/qdos/kept` is ours, mode 0700, so no
//! app reaches a folder in it by path or by a symlink. And the descriptor is the top of a
//! mount of its own, in no namespace: a plain one would let the app go up by `..`, held
//! back only by the modes above it.
//!
//! What is in the folder is untrusted, and never looked at: an app's files stay its user's,
//! whatever apps come and go ([`Name::id`]), so there is nothing to give it anew.

use std::{io, os::fd::OwnedFd};

use qdos::apps::Name;
use rustix::{
    fs::{CWD, Gid, Mode, OFlags, Uid, fchmod, fchown, mkdirat, openat},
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
    let kept = private(CWD, KEPT, 0)?;
    let folder = private(kept, &**app, app.id())?;
    let flags = OpenTreeFlags::OPEN_TREE_CLONE | OpenTreeFlags::OPEN_TREE_CLOEXEC | OpenTreeFlags::AT_EMPTY_PATH;
    let mount = open_tree(folder, c"", flags)?;
    // The mount's own descriptor only names it: a folder is read and synced through one of these.
    let folder = openat(&mount, c".", DIRECTORY, Mode::empty())?;
    Ok((mount, folder))
}

/// The directory `name` in `dir`, made if missing, as the user `id`'s alone.
fn private(dir: impl std::os::fd::AsFd, name: impl Arg + Copy, id: u32) -> io::Result<OwnedFd> {
    match mkdirat(&dir, name, Mode::RWXU) {
        Err(Errno::EXIST) => {}
        made => made?,
    }
    let made = openat(dir, name, DIRECTORY, Mode::empty())?;
    fchown(&made, Some(Uid::from_raw(id)), Some(Gid::from_raw(id)))?;
    fchmod(&made, Mode::RWXU)?;
    Ok(made)
}
