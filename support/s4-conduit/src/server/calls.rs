//! The texts that an app has the shell say, one after the other, and those that it has kept.

use std::mem;

use s4_protocol::{CallId, EncodeError, FacilityCall, FacilityResult, Message};
use s4_rui::{DocumentTurn, EffectKey, EffectOutput};
use speech::speaker::{Kept, Said};

use super::Server;
use crate::{Error, say};

/// So many texts to say the shell has at most: the one that is said, and one that cuts it.
const SAYS: u16 = 2;

/// What the shell has of the app's texts to say. One newer than [`SAYS`] waits here for the shell's next answer,
/// in place of any that did.
#[derive(Default)]
pub(super) struct Calls {
    /// The last id of this session, which counts them up from 1.
    last: CallId,
    /// How many of those the shell is still to answer.
    out: u16,
    /// The call of the text whose end the app is to hear: of the others it hears nothing.
    wanted: Option<CallId>,
    waits: Option<FacilityCall>,
    /// The app is to hear of one that the last session took with it.
    cut: bool,
    pub(super) keeps: Keeps,
}

/// The same of its texts to keep, of which the shell has one at a time.
#[derive(Default)]
pub(super) struct Keeps {
    out: Option<CallId>,
    wanted: Option<CallId>,
    waits: Option<FacilityCall>,
}

impl Keeps {
    /// The app wants to hear of none any more.
    pub(super) fn forget(&mut self) {
        (self.wanted, self.waits) = (None, None);
    }
}

impl Calls {
    /// Those of a new session, after `self`.
    pub(super) fn anew(&self) -> Calls {
        Calls { cut: self.cut || self.wanted.is_some(), ..Calls::default() }
    }

    /// The app wants to hear of no text to say any more.
    pub(super) fn forget(&mut self) {
        (self.wanted, self.waits, self.cut) = (None, None, false);
    }
}

impl Server {
    /// Has the shell say or keep the text of `call`, whose id is still to be given. Or gives the turn that the app
    /// makes of its end: if the shell doesn't let it speak, or if it was being said as the last session
    /// ended, as S4 starts each effect again in the next, and it is not to be said twice.
    pub(super) fn say(&mut self, call: FacilityCall) -> Result<Option<DocumentTurn>, Error> {
        let offered = self.link.state.negotiated_capabilities().facilities.contains(&call.facility);
        if call.operation.as_str() == say::KEEP {
            if !offered {
                return self.ends(say::KEEP_KEY, EffectOutput::Facility(Ok(say::kept(Kept::No)))).map(Some);
            }
            let id = self.next_id();
            (self.calls.keeps.wanted, self.calls.keeps.waits) = (Some(id), Some(FacilityCall { call: id, ..call }));
            return self.send_call().map(|()| None);
        }
        let ends = match mem::take(&mut self.calls.cut) {
            true => Said::Cut,
            false if !offered => Said::Refused,
            false => return self.call(call).map(|()| None),
        };
        self.ends(say::KEY, EffectOutput::Facility(Ok(say::told(ends)))).map(Some)
    }

    fn next_id(&mut self) -> CallId {
        self.calls.last = self.calls.last.saturating_add(1);
        self.calls.last
    }

    /// Has the shell answer this `call`, whose id is still to be given, for the app.
    fn call(&mut self, call: FacilityCall) -> Result<(), Error> {
        let id = self.next_id();
        self.calls.wanted = Some(id);
        self.calls.waits = Some(FacilityCall { call: id, ..call });
        self.send_call()
    }

    /// Sends the calls that wait, as far as the shell takes them now.
    fn send_call(&mut self) -> Result<(), Error> {
        let keeps = self.calls.keeps.out.is_some();
        let room = self.calls.out + u16::from(keeps) < self.link.limits.max_pending_calls;
        if let Some(call) = self.calls.waits.take_if(|_| room && self.calls.out < SAYS) {
            self.send(&Message::FacilityCall(call))?;
            self.calls.out += 1;
        }
        let room = !keeps && self.calls.out < self.link.limits.max_pending_calls;
        if let Some(call) = self.calls.keeps.waits.take_if(|_| room) {
            self.calls.keeps.out = Some(call.call);
            self.send(&Message::FacilityCall(call))?;
        }
        Ok(())
    }

    /// Takes the shell's answer to a call: the turn the app makes of it, if it is still to hear of that.
    pub(super) fn said(&mut self, answer: FacilityResult) -> Result<Option<DocumentTurn>, Error> {
        if self.calls.keeps.out.take_if(|out| *out == answer.call).is_some() {
            self.send_call()?;
            let wanted = self.calls.keeps.wanted.take_if(|wanted| *wanted == answer.call);
            let output = EffectOutput::Facility(answer.result);
            return wanted.map(|_| self.ends(say::KEEP_KEY, output)).transpose();
        }
        self.calls.out = self.calls.out.saturating_sub(1);
        self.send_call()?;
        if self.calls.wanted.take_if(|wanted| *wanted == answer.call).is_none() {
            return Ok(None);
        }
        if answer.result.as_ref().is_ok_and(|said| say::heard(said) == Said::Begun) {
            self.call(say::over().map_err(|_| Error::Encode(EncodeError::Invalid("call")))?)?;
            return self.ends(say::KEY, say::BEGUN).map(Some);
        }
        self.ends(say::KEY, EffectOutput::Facility(answer.result)).map(Some)
    }

    /// The turn the app makes of this `output` of its effect of this `key`.
    fn ends(&mut self, key: &str, output: EffectOutput) -> Result<DocumentTurn, Error> {
        self.session.complete_effect(&EffectKey(key.into()), output).map_err(Error::Session)
    }
}
