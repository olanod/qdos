//! Descriptors as fields of a message. A field of a type that holds one, such as
//! `OwnedFd` or `File`, takes `#[serde(with = "conduits::fd")]`; a [`Conduit`] is
//! one as it is. Each counts towards the message's `MAX_FDS`, and takes one byte of
//! its `MAX_LEN`:
//!
//! ```
//! use conduits::{Conduit, Message};
//! use serde::{Deserialize, Serialize};
//! # #[derive(Serialize, Deserialize)]
//! # struct Line(String);
//! # impl Message for Line { const MAX_LEN: usize = 64; }
//!
//! #[derive(Serialize, Deserialize)]
//! struct Open {
//!     #[serde(with = "conduits::fd")]
//!     file: std::fs::File,
//!     lines: Conduit<Line, Line>,
//! }
//!
//! impl Message for Open {
//!     /// An index for each.
//!     const MAX_LEN: usize = 2;
//!     const MAX_FDS: usize = 2;
//! }
//! ```
//!
//! A descriptor in an `Option` or a `Vec` takes a newtype of one line, such as
//! `struct Fence(#[serde(with = "conduits::fd")] OwnedFd);`.
//!
//! On the wire each is an index into the descriptors of its datagram. Sending
//! copies each (`dup`), and the copy goes with the message: the sender keeps its
//! own until it drops the message and any [`Datagram`] of it, and so the other end
//! of a conduit sent reads no `Closed` until then. Only a conduit's send and
//! receive encode and decode descriptors: [`encode`] and [`decode`] refuse them.
//!
//! [`Conduit`]: crate::Conduit
//! [`Datagram`]: crate::Datagram
//! [`encode`]: crate::encode
//! [`decode`]: crate::decode

use std::{
    cell::Cell,
    os::fd::{AsFd, BorrowedFd, OwnedFd},
};

use serde::{Deserialize, Deserializer, Serializer, de, ser};

use crate::{DecodeError, Error};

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
    pub(crate) fault: Option<Error>,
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

    fn put(&mut self, fd: BorrowedFd<'_>) -> Result<u8, Error> {
        let index = u8::try_from(self.fds.len()).ok().filter(|_| self.fds.len() < self.max);
        let index = index.ok_or(Error::TooManyFds { max: self.max })?;
        self.fds.push(Some(fd.try_clone_to_owned()?));
        Ok(index)
    }

    fn take(&mut self, index: u8) -> Result<OwnedFd, Error> {
        let fd = self.fds.get_mut(usize::from(index)).and_then(Option::take);
        fd.ok_or(Error::Decode(DecodeError::MissingFd(index)))
    }
}

/// Runs `f` with `table` as the thread's, or none, and returns what it gave and
/// what is left of the table. Whatever way `f` ends, the thread's table before it
/// is back after it. A thread whose locals are gone runs `f` with none.
pub(crate) fn scope<T>(table: Option<Table>, f: impl FnOnce() -> T) -> (T, Option<Table>) {
    /// The thread's table before, if the thread's locals could be reached.
    struct Restore(Option<Option<Table>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            if let Some(outer) = self.0.take() {
                let _ = TABLE.try_with(|cell| cell.set(outer));
            }
        }
    }
    let mut table = table;
    let restore = Restore(TABLE.try_with(|cell| cell.replace(table.take())).ok());
    let out = f();
    if restore.0.is_some() {
        table = TABLE.try_with(Cell::take).ok().flatten();
    }
    drop(restore);
    (out, table)
}

/// Runs `f` on the thread's table, if it has one, and keeps the first fault.
fn with_table<T>(f: impl FnOnce(&mut Table) -> Result<T, Error>) -> Option<T> {
    let mut table = TABLE.try_with(Cell::take).ok().flatten()?;
    let out = f(&mut table).map_err(|fault| table.fault.get_or_insert(fault)).ok();
    let _ = TABLE.try_with(|cell| cell.set(Some(table)));
    out
}

/// Encodes `fd` as the index of a copy of it among the message's descriptors.
pub fn serialize<F: AsFd, S: Serializer>(fd: &F, serializer: S) -> Result<S::Ok, S::Error> {
    let fd = fd.as_fd();
    let index = with_table(|table| table.put(fd));
    serializer.serialize_u8(index.ok_or_else(|| ser::Error::custom("a descriptor not sent by a conduit"))?)
}

/// Takes the descriptor whose index comes next.
pub fn deserialize<'de, F: From<OwnedFd>, D: Deserializer<'de>>(deserializer: D) -> Result<F, D::Error> {
    take(deserializer, |fd| Some(F::from(fd)))
}

/// Takes the descriptor whose index comes next, made into `T` by `check`; the
/// descriptor is closed if `check` refuses it.
pub(crate) fn take<'de, T, D: Deserializer<'de>>(
    deserializer: D,
    check: impl FnOnce(OwnedFd) -> Option<T>,
) -> Result<T, D::Error> {
    let index = u8::deserialize(deserializer)?;
    let fd = with_table(|table| table.take(index)).ok_or_else(|| de::Error::custom("no such descriptor"))?;
    check(fd).ok_or_else(|| {
        with_table(|_| Err::<(), _>(Error::Decode(DecodeError::WrongFd(index))));
        de::Error::custom("not a descriptor its field takes")
    })
}
