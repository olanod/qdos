//! The process that speaks (`speaker`), as the shell has it: it is given a text, one at a time, and says
//! as its sound begins, and once that is over. It is trusted no further than that: what it says of an older text is
//! dropped, and one that takes no more texts, or is not silent soon after it is told to be, is let go of,
//! by which it sees its conduit end. When a text may be said, `voice` knows. A text may be kept at any time.

use std::{
    collections::BTreeMap,
    os::fd::OwnedFd,
    time::{Duration, Instant},
};

use conduits::{Error, TrySend};
use speech::speaker::{FromSpeaker, Kept, Said, ShellEnd, Sign, ToSpeaker, Utterance};

/// So long it may take to be silent. It answers within some 0.1 s, unless it hangs.
const STOPS: Duration = Duration::from_secs(1);
/// So long after its answer the speakers may still sound, with what their device holds. On a PC with speakers of
/// its own a microphone heard them for 241, 250 and 267 ms (`just rings`).
const RINGS: Duration = Duration::from_millis(400);
/// So long after a dictation was to begin last, none is said: it tries again each `voice::READS`.
const WAITS: Duration = Duration::from_millis(500);
/// So many of its messages are read at once: it sends two for each text.
const AT_ONCE: usize = 32;
/// It has at most so many texts to answer. Each comes with at most one `Stop`, and so its conduit is never full,
/// however many the apps want, while it takes none as the speakers open.
const OUT: usize = 8;
/// And so many more to keep, of all apps.
const KEEPS: usize = 8;

pub(crate) struct Speaker {
    /// The process, if there is one.
    conduit: Option<ShellEnd>,
    /// The id of the last text or sign, how far that is, and whether it is a sign.
    id: u32,
    last: Last,
    is_sign: bool,
    /// How many texts it is still to say the end of.
    out: usize,
    /// Until when it may be heard, by its last answer.
    rings: Option<Instant>,
    /// Until when the microphone goes first.
    waits: Option<Instant>,
    /// The texts to keep that somebody waits for, by their ids, and whether each is kept, once it answered; and
    /// the last id.
    keeps: BTreeMap<u32, Option<Kept>>,
    last_keep: u32,
    /// How many it is still to answer, also those that nobody waits for any more.
    keeps_out: usize,
}

enum Last {
    /// It is said, if its sound has `begun`, or about to be, unless it was `stopped` then.
    Goes { begun: bool, stopped: Option<Instant> },
    Over(Said),
}

impl Default for Speaker {
    fn default() -> Self {
        Speaker {
            conduit: None,
            id: 0,
            last: Last::Over(Said::Refused),
            is_sign: false,
            out: 0,
            rings: None,
            waits: None,
            keeps: BTreeMap::new(),
            last_keep: 0,
            keeps_out: 0,
        }
    }
}

impl Speaker {
    pub fn speak_by(&mut self, socket: OwnedFd) {
        self.lets_go();
        self.conduit = ShellEnd::try_from(socket).inspect_err(|e| eprintln!("No speech: {e}")).ok();
    }

    /// Has this said, in place of the last text: its id, unless there is nothing to say it now, or a sign plays.
    pub fn say(&mut self, what: &Utterance) -> Option<u32> {
        if self.signs() {
            return None;
        }
        self.plays(false, |id| ToSpeaker::Say { id, what: what.clone() })
    }

    /// Has this sign played, in place of the last text, if there is something to play it now.
    pub fn sign(&mut self, sign: Sign) {
        self.plays(true, |id| ToSpeaker::Sign { id, sign });
    }

    /// Whether a sign plays, or is about to.
    pub fn signs(&mut self) -> bool {
        self.look();
        self.is_sign && matches!(self.last, Last::Goes { .. })
    }

    fn plays(&mut self, is_sign: bool, ask: impl FnOnce(u32) -> ToSpeaker) -> Option<u32> {
        self.look();
        if self.conduit.is_none() || self.out >= OUT {
            return None;
        }
        (self.id, self.last) = (self.id.wrapping_add(1), Last::Goes { begun: false, stopped: None });
        self.is_sign = is_sign;
        self.out += 1;
        self.tell(&ask(self.id)).then_some(self.id)
    }

    /// Has the sound of this kept: its id, unless there is nothing to do it now.
    pub fn keep(&mut self, what: &Utterance) -> Option<u32> {
        self.look();
        if self.conduit.is_none() || self.keeps_out >= KEEPS {
            return None;
        }
        self.last_keep = self.last_keep.wrapping_add(1);
        let id = self.last_keep;
        self.keeps_out += 1;
        self.tell(&ToSpeaker::Keep { id, what: what.clone() }).then(|| self.keeps.insert(id, None))?;
        Some(id)
    }

    /// Whether the text to keep `id` is, once that is known.
    pub fn kept(&mut self, id: u32) -> Option<Kept> {
        self.look();
        // One that is not there went with the process.
        self.keeps.get(&id).copied().unwrap_or(Some(Kept::No))
    }

    /// Nobody waits for the text to keep `id` any more.
    pub fn forget(&mut self, id: u32) {
        self.keeps.remove(&id);
    }

    /// Until when the microphone goes first, if it does by `now`.
    pub fn yields(&self, now: Instant) -> Option<Instant> {
        self.waits.filter(|&until| now < until)
    }

    /// Cuts the last text by `now`, unless it is over, or cut already. A sign plays on.
    pub fn hush(&mut self, now: Instant) {
        if !self.is_sign {
            self.stop(now);
        }
    }

    fn stop(&mut self, now: Instant) {
        if let Last::Goes { stopped: stopped @ None, .. } = &mut self.last {
            *stopped = Some(now);
            self.tell(&ToSpeaker::Stop);
        }
    }

    /// Whether it is silent by `now`, for the microphone to open. If not, the text is cut, and none begins
    /// for a while.
    pub fn gives_way(&mut self, now: Instant) -> bool {
        self.waits = Some(now + WAITS);
        self.look();
        self.stop(now);
        let hangs = |since| now.saturating_duration_since(since) >= STOPS;
        if matches!(self.last, Last::Goes { stopped: Some(since), .. } if hangs(since)) {
            eprintln!("No more speech: what speaks was not silent when told to be");
            self.lets_go();
        }
        let silent = matches!(self.last, Last::Over(_)) && self.rings.is_none_or(|until| now >= until);
        self.waits.take_if(|_| silent);
        silent
    }

    /// Cuts the text `id` by `now`, if it is not over.
    pub fn cut(&mut self, id: u32, now: Instant) {
        self.look();
        if id == self.id {
            self.stop(now);
        }
    }

    /// How far the text `id` is, once its sound begins. A newer one cut it.
    pub fn said(&mut self, id: u32) -> Option<Said> {
        self.look();
        match self.last {
            _ if id != self.id => Some(Said::Cut),
            Last::Over(said) => Some(said),
            Last::Goes { begun, .. } => begun.then_some(Said::Begun),
        }
    }

    /// Takes in what the process said.
    fn look(&mut self) {
        for _ in 0..AT_ONCE {
            let Some(conduit) = &self.conduit else { return };
            match conduit.try_recv() {
                Ok(None) => return,
                Ok(Some(FromSpeaker::Said { id, said: Said::Begun })) => match &mut self.last {
                    Last::Goes { begun, .. } if id == self.id => *begun = true,
                    _ => {}
                },
                Ok(Some(FromSpeaker::Said { id, said })) => {
                    self.out = self.out.saturating_sub(1);
                    if id == self.id {
                        self.ends(said);
                    }
                }
                Ok(Some(FromSpeaker::Kept { id, kept })) => {
                    self.keeps_out = self.keeps_out.saturating_sub(1);
                    self.keeps.entry(id).and_modify(|answer| *answer = Some(kept));
                }
                Err(Error::Closed | Error::Io(_)) => self.lets_go(),
                // No message.
                Err(_) => {}
            }
        }
    }

    /// Sends `ask`, without a wait: whether it went.
    fn tell(&mut self, ask: &ToSpeaker) -> bool {
        let sent = self.conduit.as_ref().is_some_and(|conduit| matches!(conduit.try_send(ask), Ok(TrySend::Sent)));
        if !sent {
            self.lets_go();
        }
        sent
    }

    fn ends(&mut self, said: Said) {
        if let Last::Goes { .. } = self.last {
            (self.last, self.rings) = (Last::Over(said), Some(Instant::now() + RINGS));
        }
    }

    fn lets_go(&mut self) {
        (self.conduit, self.out, self.keeps_out) = (None, 0, 0);
        self.keeps.clear();
        self.ends(Said::Cut);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    use speech::speaker::SpeakerEnd;

    /// The process that speaks, as a test plays it, and the id of the text or sign it was given last.
    pub(crate) struct Mouth {
        end: SpeakerEnd,
        pub id: u32,
    }

    impl Mouth {
        /// That, and the shell's end of its conduit.
        pub(crate) fn new() -> (Mouth, OwnedFd) {
            let (shell, end) = ShellEnd::pair().unwrap();
            (Mouth { end, id: 0 }, rustix::io::dup(&shell).unwrap())
        }

        /// What the shell asked for next: within a while.
        #[track_caller]
        pub(crate) fn asked(&mut self) -> ToSpeaker {
            let soon = Timespec { tv_sec: 10, tv_nsec: 0 };
            assert_eq!(poll(&mut [PollFd::new(&self.end, PollFlags::IN)], Some(&soon)), Ok(1), "nothing is asked");
            let asked = self.end.recv().unwrap();
            if let ToSpeaker::Say { id, .. } | ToSpeaker::Sign { id, .. } = asked {
                self.id = id;
            }
            asked
        }

        pub(crate) fn is_asked_nothing(&self) -> bool {
            matches!(self.end.try_recv(), Ok(None))
        }

        /// Whether the shell closed the conduit, once all it had asked is read.
        pub(crate) fn is_let_go_of(&self) -> bool {
            matches!(std::iter::repeat_with(|| self.end.try_recv()).find_map(Result::err), Some(Error::Closed))
        }

        /// Says how far the text `id` is.
        pub(crate) fn tells(&self, id: u32, said: Said) {
            self.end.send(&FromSpeaker::Said { id, said }).unwrap();
        }

        /// Says whether the text to keep `id` is.
        pub(crate) fn keeps(&self, id: u32, kept: Kept) {
            self.end.send(&FromSpeaker::Kept { id, kept }).unwrap();
        }
    }
}
