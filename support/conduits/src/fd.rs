//! Descriptors as fields of a message. A field of a type that holds one, such as
//! `OwnedFd` or `File`, takes `#[serde(with = "conduits::fd")]`; a [`Conduit`] is
//! one as it is:
//!
//! ```
//! # use conduits::Message;
//! # #[derive(serde::Serialize, serde::Deserialize)]
//! # struct Line(String);
//! # impl Message for Line { const MAX_LEN: usize = 64; }
//! #[derive(serde::Serialize, serde::Deserialize)]
//! struct Open {
//!     #[serde(with = "conduits::fd")]
//!     file: std::fs::File,
//!     lines: conduits::Conduit<Line, Line>,
//! }
//! ```
//!
//! On the wire each is an index into the descriptors of its datagram. Encoding
//! one takes a copy of the descriptor (`dup`), which goes with the message. Only a
//! conduit's send and receive encode and decode them: [`encode`](crate::encode)
//! and [`decode`](crate::decode) refuse them.
//!
//! [`Conduit`]: crate::Conduit

use std::{
    cell::Cell,
    io,
    os::fd::{AsFd, BorrowedFd, OwnedFd},
};

use serde::{Deserialize, Deserializer, Serializer, de, ser};

thread_local! {
    /// The descriptors of the message this thread encodes or decodes, if any.
    static TABLE: Cell<Option<Table>> = const { Cell::new(None) };
}

/// The descriptors of one message, by index.
#[derive(Default)]
pub(crate) struct Table {
    /// Encoding, the copies made so far; decoding, those that came, each until a
    /// field takes it.
    pub(crate) fds: Vec<Option<OwnedFd>>,
    /// The most an encode may copy.
    max: usize,
    /// Why a descriptor field failed, the first time one did.
    pub(crate) fault: Option<Fault>,
}

pub(crate) enum Fault {
    /// More descriptors than the message's type carries.
    TooMany,
    /// A copy failed.
    Dup(io::Error),
    /// No descriptor at this index came, or a field took it already.
    Missing(u8),
    /// The descriptor at this index is not what its field takes.
    Wrong(u8),
}

impl Table {
    /// The table an encode of up to `max` descriptors fills.
    pub(crate) fn encoding(max: usize) -> Self {
        Table { max, ..Table::default() }
    }

    /// The table a decode takes `fds` from.
    pub(crate) fn decoding(fds: Vec<OwnedFd>) -> Self {
        Table { fds: fds.into_iter().map(Some).collect(), ..Table::default() }
    }

    /// Runs `f` with this as the thread's table, and returns what it gave and what
    /// is left of the table. Whatever way `f` ends, the table the thread had is
    /// back after it.
    pub(crate) fn scope<T>(self, f: impl FnOnce() -> T) -> (T, Table) {
        struct Restore(Option<Table>);
        impl Drop for Restore {
            fn drop(&mut self) {
                TABLE.set(self.0.take());
            }
        }
        let restore = Restore(TABLE.replace(Some(self)));
        let out = f();
        let table = TABLE.take().unwrap_or_default();
        drop(restore);
        (out, table)
    }

    fn put(&mut self, fd: BorrowedFd<'_>) -> Option<u8> {
        let index = u8::try_from(self.fds.len()).ok().filter(|_| self.fds.len() < self.max);
        let Some(index) = index else { return self.fail(Fault::TooMany) };
        match fd.try_clone_to_owned() {
            Ok(fd) => self.fds.push(Some(fd)),
            Err(e) => return self.fail(Fault::Dup(e)),
        }
        Some(index)
    }

    fn take(&mut self, index: u8) -> Option<OwnedFd> {
        match self.fds.get_mut(usize::from(index)).and_then(Option::take) {
            Some(fd) => Some(fd),
            None => self.fail(Fault::Missing(index)),
        }
    }

    fn fail<T>(&mut self, fault: Fault) -> Option<T> {
        self.fault.get_or_insert(fault);
        None
    }
}

/// Runs `f` on the thread's table, if it has one.
fn with_table<T>(f: impl FnOnce(&mut Table) -> Option<T>) -> Option<T> {
    let mut table = TABLE.take()?;
    let out = f(&mut table);
    TABLE.set(Some(table));
    out
}

/// Encodes `fd` as the index of a copy of it among the message's descriptors.
pub fn serialize<F: AsFd, S: Serializer>(fd: &F, serializer: S) -> Result<S::Ok, S::Error> {
    let index = with_table(|table| table.put(fd.as_fd()));
    serializer.serialize_u8(index.ok_or_else(|| ser::Error::custom("a descriptor not sent by a conduit"))?)
}

/// Takes the descriptor whose index comes next.
pub fn deserialize<'de, F: From<OwnedFd>, D: Deserializer<'de>>(deserializer: D) -> Result<F, D::Error> {
    take(deserializer, |fd| Ok(F::from(fd)))
}

/// Takes the descriptor whose index comes next, made into `T` by `check`; the
/// descriptor is closed if `check` fails.
pub(crate) fn take<'de, T, D: Deserializer<'de>>(
    deserializer: D,
    check: impl FnOnce(OwnedFd) -> io::Result<T>,
) -> Result<T, D::Error> {
    let index = u8::deserialize(deserializer)?;
    let fd = with_table(|table| table.take(index)).ok_or_else(|| de::Error::custom("no such descriptor"))?;
    check(fd).map_err(|e| {
        with_table(|table| table.fail::<()>(Fault::Wrong(index)));
        de::Error::custom(e)
    })
}
