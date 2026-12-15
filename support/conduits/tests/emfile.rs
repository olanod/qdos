//! A descriptor that cannot be copied. Alone in its binary, as it lowers the
//! process's limit of open files.

use std::{
    fs::File,
    os::fd::{AsRawFd, OwnedFd},
};

use conduits::{Conduit, Error, Message};
use rustix::{
    io::Errno,
    process::{Resource, Rlimit, getrlimit, setrlimit},
};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
struct Note(#[serde(with = "conduits::fd")] OwnedFd);

impl Message for Note {
    const MAX_LEN: usize = 1;
    const MAX_FDS: usize = 1;
}

/// At `EMFILE` the send fails with it, and sends nothing; the conduit still works.
#[test]
fn a_descriptor_that_cannot_be_copied_fails_its_message_alone() {
    let (ours, theirs) = Conduit::<Note, Note>::pair().unwrap();
    let note = Note(File::open("/dev/null").unwrap().into());
    let limit = getrlimit(Resource::Nofile);
    // The number the next copy would take.
    let next = note.0.try_clone().unwrap().as_raw_fd() as u64;
    setrlimit(Resource::Nofile, Rlimit { current: Some(next), ..limit.clone() }).unwrap();
    let sent = ours.send(&note);
    setrlimit(Resource::Nofile, limit).unwrap();
    assert!(matches!(sent, Err(Error::Io(e)) if e.raw_os_error() == Some(Errno::MFILE.raw_os_error())));
    assert!(matches!(theirs.try_recv(), Ok(None)));
    ours.send(&note).unwrap();
    assert!(theirs.recv().is_ok());
}
