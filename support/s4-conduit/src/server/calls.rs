//! The texts that an app has the shell say, one after the other.

use std::mem;

use s4_protocol::{CallId, EncodeError, FacilityCall, FacilityResult, Message};
use s4_rui::{DocumentTurn, EffectKey, EffectOutput};
use speech::speaker::Said;

use super::Server;
use crate::{Error, say};

/// The shell has at most so many as the session lets it: the one that is said, and one that cuts it. One
/// newer than those waits here for the shell's next answer, in place of any that did.
#[derive(Default)]
pub(super) struct Calls {
    /// The last id of this session, which counts them up from 1.
    last: CallId,
    /// How many the shell is still to answer.
    out: u16,
    /// The call of the text whose end the app is to hear: of the others it hears nothing.
    wanted: Option<CallId>,
    waits: Option<FacilityCall>,
    /// The app is to hear of one that the last session took with it.
    cut: bool,
}

impl Calls {
    /// Those of a new session, after `self`.
    pub(super) fn anew(&self) -> Calls {
        Calls { cut: self.cut || self.wanted.is_some(), ..Calls::default() }
    }

    /// The app wants to hear of none any more.
    pub(super) fn forget(&mut self) {
        (self.wanted, self.waits, self.cut) = (None, None, false);
    }
}

impl Server {
    /// Has the shell say the text of `call`, whose id is still to be given. Or gives the turn that the app
    /// makes of its end: if the shell doesn't let it speak, or if it was being said as the last session
    /// ended, as S4 starts each effect again in the next, and it is not to be said twice.
    pub(super) fn say(&mut self, call: FacilityCall) -> Result<Option<DocumentTurn>, Error> {
        let offered = self.link.state.negotiated_capabilities().facilities.contains(&call.facility);
        let ends = match mem::take(&mut self.calls.cut) {
            true => Said::Cut,
            false if !offered => Said::Refused,
            false => return self.call(call).map(|()| None),
        };
        self.ends(EffectOutput::Facility(Ok(say::told(ends)))).map(Some)
    }

    /// Has the shell answer this `call`, whose id is still to be given, for the app.
    fn call(&mut self, call: FacilityCall) -> Result<(), Error> {
        let id = self.calls.last.saturating_add(1);
        (self.calls.last, self.calls.wanted) = (id, Some(id));
        self.calls.waits = Some(FacilityCall { call: id, ..call });
        self.send_call()
    }

    /// Sends the call that waits, if one does and the session has room for it.
    fn send_call(&mut self) -> Result<(), Error> {
        let room = self.calls.out < self.link.limits.max_pending_calls;
        if let Some(call) = self.calls.waits.take_if(|_| room) {
            self.send(&Message::FacilityCall(call))?;
            self.calls.out += 1;
        }
        Ok(())
    }

    /// Takes the shell's answer to a call: the turn the app makes of it, if it is still to hear of that.
    pub(super) fn said(&mut self, answer: FacilityResult) -> Result<Option<DocumentTurn>, Error> {
        self.calls.out = self.calls.out.saturating_sub(1);
        self.send_call()?;
        if self.calls.wanted.take_if(|wanted| *wanted == answer.call).is_none() {
            return Ok(None);
        }
        if answer.result.as_ref().is_ok_and(|said| say::heard(said) == Said::Begun) {
            self.call(say::over().map_err(|_| Error::Encode(EncodeError::Invalid("call")))?)?;
            return self.ends(say::BEGUN).map(Some);
        }
        self.ends(EffectOutput::Facility(answer.result)).map(Some)
    }

    /// The turn the app makes of this `output` of its effect.
    fn ends(&mut self, output: EffectOutput) -> Result<DocumentTurn, Error> {
        self.session.complete_effect(&EffectKey(say::KEY.into()), output).map_err(Error::Session)
    }
}
