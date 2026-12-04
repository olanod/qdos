//! One side of the link: what it sends and what it accepts, with no clock. The caller
//! owns the transport and the timer. It sends [`Session::hello`] when it starts and
//! every period after, and no other hello: there are no replies, so a dirty channel
//! cannot make either side send more. Silence is no event either: a caller that has to
//! notice a silent peer counts its own periods without a hello.
//!
//! A hello that carries our own session id is our own, echoed back: a tty is created
//! cooked, with echo on, and no call opens it raw, so what one side sends between the
//! other's open and its switch to raw comes back to it. It is ignored: no peer, no
//! state dropped. A peer that drew the same id, one start in 2^32 with ids drawn at
//! random, is then never heard, and the link stays down until either side restarts.
//! An echoed message cannot be told from the peer's.

use core::num::NonZeroU32;

use crate::{Frame, Hello, VERSION};

/// What a received frame means to the caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event<'a> {
    /// The peer started, restarted, or changed version or identity: forget what it said. If
    /// `hello.version` is not [`VERSION`], no message is delivered until it is. `up`
    /// replaces [`Event::Up`] and [`Event::Down`] here: if it is set, send your state,
    /// even if this side was up before; if not, this side is down.
    Peer {
        hello: Hello,
        up: bool,
    },
    /// The peer holds our hello, so it takes our messages: send your state.
    Up,
    /// It no longer does: it restarted under the same session id.
    Down,
    Message(&'a [u8]),
}

#[derive(Debug)]
pub struct Session {
    id: NonZeroU32,
    identity: [u8; 32],
    /// The latest hello received.
    peer: Option<Hello>,
}

impl Session {
    /// `id` must be new at each start, from a random source: a peer cannot tell a
    /// restart under the same id from a heartbeat unless its "heard" goes back to 0.
    pub fn new(id: NonZeroU32, identity: [u8; 32]) -> Self {
        Self { id, identity, peer: None }
    }

    pub fn hello(&self) -> Hello {
        Hello { version: VERSION, session: self.id, heard: self.peer.map(|p| p.session), identity: self.identity }
    }

    /// The peer holds our current hello, of our version, so it takes our messages.
    pub fn is_up(&self) -> bool {
        self.peer.is_some_and(|p| p.version == VERSION && p.heard == Some(self.id))
    }

    pub fn receive<'a>(&mut self, frame: Frame<'a>) -> Option<Event<'a>> {
        match frame {
            // A message is the peer's only if its hello came first: the stream keeps order.
            Frame::Message(body) => self.peer.is_some_and(|p| p.version == VERSION).then_some(Event::Message(body)),
            // Our own, echoed by a tty that is not yet raw.
            Frame::Hello(hello) if hello.session == self.id => None,
            Frame::Hello(hello) => {
                let was_up = self.is_up();
                let held = self.peer.replace(hello);
                let up = self.is_up();
                // The same peer says the same of itself; what it heard may change.
                if held.map(|p| Hello { heard: None, ..p }) != Some(Hello { heard: None, ..hello }) {
                    Some(Event::Peer { hello, up })
                } else {
                    (was_up != up).then_some(if up { Event::Up } else { Event::Down })
                }
            }
        }
    }
}
