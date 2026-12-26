//! Makes the sound of a text, on a thread of its own: a piece can take seconds, and meanwhile the one
//! before plays, and can be cut.

use std::{
    io,
    os::fd::{AsFd, BorrowedFd, OwnedFd},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        mpsc::{Receiver, SyncSender, sync_channel},
    },
    thread,
    time::Duration,
};

use rustix::event::{EventfdFlags, eventfd};
use speech::speaker::{Text, Voice};

use crate::Speaker;

/// A piece of a text's sound, or why there is none.
pub type Piece = io::Result<Vec<i16>>;

/// What makes sound of a text.
pub trait Says {
    /// Fails as [`io::ErrorKind::FileTooLarge`] if it takes more than `most` phonemes.
    fn pieces(&self, text: &str, voice: Voice, most: usize) -> io::Result<Box<dyn Iterator<Item = Piece> + '_>>;
}

impl Says for Speaker {
    fn pieces(&self, text: &str, voice: Voice, most: usize) -> io::Result<Box<dyn Iterator<Item = Piece> + '_>> {
        Ok(Box::new(self.say(text, voice, most)?))
    }
}

pub struct Maker(Arc<Shared>);

struct Shared {
    /// The text to be made next.
    next: Mutex<Option<Ask>>,
    asked: Condvar,
    /// Readable once more was given.
    given: OwnedFd,
}

struct Ask {
    text: Text,
    voice: Voice,
    most: usize,
    gives: SyncSender<Piece>,
}

/// Readable once there may be more of a text's sound.
impl AsFd for Maker {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.given.as_fd()
    }
}

impl Maker {
    /// With what `load` gives at the first text. It is let go of once none came for as long as `rest`, and
    /// loaded anew at the next.
    pub fn new<S: Says>(load: impl Fn() -> io::Result<S> + Send + 'static, rest: Duration) -> io::Result<Self> {
        let given = eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)?;
        let shared = Arc::new(Shared { next: Mutex::default(), asked: Condvar::new(), given });
        let own = shared.clone();
        thread::Builder::new().name("maker".into()).spawn(move || own.make(load, rest))?;
        Ok(Self(shared))
    }

    /// The sound of `text`, of so many phonemes at `most`, in place of any other that is still to be made. It ends
    /// after the last piece, or an error, which is `Interrupted` if another took its place before it was begun. No
    /// more than two pieces are made ahead; once it is dropped, none but the one at hand.
    pub fn sound(&self, text: Text, voice: Voice, most: usize) -> Receiver<Piece> {
        let (gives, sound) = sync_channel(1);
        self.0.put(Some(Ask { text, voice, most, gives }));
        self.0.asked.notify_one();
        sound
    }

    /// Makes nothing of a text that it has not begun.
    pub fn forget(&self) {
        self.0.put(None);
    }

    /// Is not readable any more, until there is more.
    pub fn seen(&self) {
        // It fails only if it was not.
        let _ = rustix::io::read(&self.0.given, &mut [0; 8]);
    }
}

impl Shared {
    /// This one is next, if any, and not the one that was.
    fn put(&self, ask: Option<Ask>) {
        if let Some(old) = std::mem::replace(&mut *self.next(), ask) {
            // It fails only if nobody waits for it.
            let _ = old.gives.try_send(Err(io::ErrorKind::Interrupted.into()));
        }
    }

    fn next(&self) -> MutexGuard<'_, Option<Ask>> {
        self.next.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The next text. None if there is a time to `rest`, and it is over before one comes.
    fn wait(&self, rest: Option<Duration>) -> Option<Ask> {
        let none = |next: &mut Option<Ask>| next.is_none();
        let mut next = if let Some(rest) = rest {
            self.asked.wait_timeout_while(self.next(), rest, none).unwrap_or_else(PoisonError::into_inner).0
        } else {
            self.asked.wait_while(self.next(), none).unwrap_or_else(PoisonError::into_inner)
        };
        next.take()
    }

    fn make<S: Says>(&self, load: impl Fn() -> io::Result<S>, rest: Duration) {
        let mut loaded = None;
        loop {
            let Some(Ask { text, voice, most, gives }) = self.wait(loaded.as_ref().map(|_| rest)) else {
                loaded = None;
                continue;
            };
            let give = |piece| {
                let wanted = gives.send(piece).is_ok();
                self.tell();
                wanted
            };
            if loaded.is_none() {
                loaded = load().map_err(|error| give(Err(error))).ok();
            }
            if let Some(says) = &loaded {
                match says.pieces(text.as_str(), voice, most) {
                    Ok(mut pieces) => _ = pieces.all(give),
                    Err(error) => _ = give(Err(error)),
                }
            }
            // It is known as the last by this.
            drop(gives);
            self.tell();
        }
    }

    fn tell(&self) {
        // It fails only if it is readable for ages.
        let _ = rustix::io::write(&self.given, &1u64.to_ne_bytes());
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Makes a piece of ten samples of each word, none of `-`, and says no to `no`. A word is
    /// as long as a phoneme.
    pub struct Words;

    impl Says for Words {
        fn pieces(&self, text: &str, _: Voice, most: usize) -> io::Result<Box<dyn Iterator<Item = Piece> + '_>> {
            if text == "no" {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            if text.split(' ').count() > most {
                return Err(io::ErrorKind::FileTooLarge.into());
            }
            if text == "-" {
                return Ok(Box::new(std::iter::empty()));
            }
            let sizes: Vec<_> = text.split(' ').map(|word| word.len() as i16).collect();
            Ok(Box::new(sizes.into_iter().map(|size| Ok(vec![size; 10]))))
        }
    }

    pub fn text(text: &str) -> Text {
        text.to_owned().try_into().unwrap()
    }

    #[test]
    fn it_makes_one_text_at_a_time() {
        let maker = Maker::new(|| Ok(Words), Duration::MAX).unwrap();
        let old = maker.sound(text("one two three four five"), Voice::Plain, 5);
        assert_eq!(old.recv().unwrap().unwrap(), [3; 10]);
        // The old one is still wanted, so this waits.
        let new = maker.sound(text("three"), Voice::Plain, 5);
        assert_eq!(old.iter().count(), 4);
        assert_eq!(new.iter().map(Result::unwrap).collect::<Vec<_>>(), [[5; 10]]);
        assert!(maker.sound(text("no"), Voice::Plain, 5).recv().unwrap().is_err());
    }

    #[test]
    fn it_loads_at_a_text_and_rests_after() {
        static LOADS: AtomicUsize = AtomicUsize::new(0);
        let load = || {
            // Its files are not there at first.
            if LOADS.fetch_add(1, Ordering::Relaxed) == 0 { Err(io::ErrorKind::NotFound.into()) } else { Ok(Words) }
        };
        let maker = Maker::new(load, Duration::from_millis(1)).unwrap();
        let says = |words| maker.sound(text(words), Voice::Plain, 5).iter().filter(Result::is_ok).count();
        assert_eq!(LOADS.load(Ordering::Relaxed), 0);
        assert_eq!(says("one two"), 0);
        assert_eq!(says("one two"), 2);
        thread::sleep(Duration::from_millis(100));
        assert_eq!(says("one"), 1);
        assert_eq!(LOADS.load(Ordering::Relaxed), 3);
    }
}
