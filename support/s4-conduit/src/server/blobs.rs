//! The files an app sends the shell, as S4's blobs: the app's session offers those that its document
//! names, as pictures, and sends the bytes of each over a flow, as fast as the shell takes them.

use s4_protocol::{Close, FlowData, FlowId, FlowSelection, Message, ResourceAccept, ResourceId, ResourceOffer};
use s4_rui::{DocumentTurn, EffectKey, EffectOutput, SubscriptionSource};

use super::Server;
use crate::Error;

/// A file, which holds a place among the session's open resources until it closes or is refused.
pub(super) enum Blob {
    /// Offered for the effect of the key, not yet answered.
    Offered(EffectKey),
    /// Offered, its effect ended since: it is closed once accepted.
    Cancelled,
    Taken(EffectKey),
}

/// The bytes of a file on their way over a flow: none is dropped, and none sent before the shell gave
/// credit for it.
pub(super) struct Sending {
    max_chunk: usize,
    credit: usize,
    bytes: Vec<u8>,
    /// How many of them were sent, and in how many chunks.
    sent: usize,
    chunks: u64,
    /// Why the flow closes after the last, once the app's session says so.
    pub closes: Option<String>,
}

impl Sending {
    pub fn new(selection: FlowSelection) -> Self {
        let [max_chunk, credit] = [selection.max_chunk, selection.initial_credit].map(|bytes| bytes as usize);
        Sending { max_chunk, credit, bytes: Vec::new(), sent: 0, chunks: 0, closes: None }
    }

    pub fn push(&mut self, mut bytes: Vec<u8>) {
        self.bytes.append(&mut bytes);
    }

    pub fn grant(&mut self, bytes: u32) {
        self.credit = self.credit.saturating_add(bytes as usize);
    }

    /// The next chunk that may go, with its sequence.
    fn next(&mut self) -> Option<(u64, Vec<u8>)> {
        let rest = self.bytes.get(self.sent..)?;
        let chunk = rest.get(..rest.len().min(self.credit).min(self.max_chunk)).filter(|chunk| !chunk.is_empty())?;
        let next = (self.chunks, chunk.to_vec());
        self.credit -= chunk.len();
        self.sent += chunk.len();
        self.chunks += 1;
        Some(next)
    }
}

impl Server {
    /// Offers the file of `offer` for the effect of `key`, or refuses it if the session has no room
    /// for another.
    pub(super) fn offer_blob(
        &mut self,
        key: EffectKey,
        mut offer: ResourceOffer,
    ) -> Result<Option<DocumentTurn>, Error> {
        let room = self.blobs.len() < self.link.limits.max_open_resources.into();
        let Some(id) = self.last_blob.checked_add(1).filter(|_| room) else {
            let refused = EffectOutput::Resource { id: 0, accepted: false };
            return self.session.complete_effect(&key, refused).map(Some).map_err(Error::Session);
        };
        offer.resource = id;
        self.send(&Message::ResourceOffer(offer))?;
        self.last_blob = id;
        self.blobs.insert(id, Blob::Offered(key));
        Ok(None)
    }

    /// Takes the shell's `answer` to an offer: the turn the app makes of it, unless its effect ended
    /// since, when an accepted file is closed at once.
    pub(super) fn blob_accepted(&mut self, answer: ResourceAccept) -> Result<Option<DocumentTurn>, Error> {
        let ResourceAccept { resource: id, accepted } = answer;
        match self.blobs.remove(&id) {
            Some(Blob::Offered(key)) => {
                if accepted {
                    self.blobs.insert(id, Blob::Taken(key.clone()));
                }
                let turn = self.session.complete_effect(&key, EffectOutput::Resource { id, accepted });
                turn.map(Some).map_err(Error::Session)
            }
            Some(Blob::Cancelled) if accepted => self.close_blob(id).map(|()| None),
            // S4 takes one answer to an offer.
            _ => Ok(None),
        }
    }

    /// Ends the effect of `key`, if a file was offered for it: the shell is to forget that.
    pub(super) fn cancel_blob(&mut self, key: &EffectKey) -> Result<(), Error> {
        let of_key = |blob: &Blob| matches!(blob, Blob::Offered(of) | Blob::Taken(of) if of == key);
        let Some((&id, blob)) = self.blobs.iter_mut().find(|(_, blob)| of_key(blob)) else { return Ok(()) };
        if let Blob::Offered(_) = blob {
            *blob = Blob::Cancelled;
            return Ok(());
        }
        self.blobs.remove(&id);
        self.close_blob(id)
    }

    fn close_blob(&mut self, id: ResourceId) -> Result<(), Error> {
        self.send(&Message::ResourceClose(Close { id, code: 0, reason: "not shown any more".into() }))
    }

    /// Sends the bytes of `flow` that the shell gave credit for, if it is a file's; and closes it
    /// after the last, which gives the turn the app makes of that.
    pub(super) fn send_on(&mut self, flow: FlowId) -> Result<Option<DocumentTurn>, Error> {
        while let Some((sequence, bytes)) = self.sending(flow).and_then(Sending::next) {
            self.send(&Message::FlowData(FlowData { flow, sequence, bytes }))?;
        }
        let done = self.sending(flow).filter(|sending| sending.sent == sending.bytes.len());
        let Some(reason) = done.and_then(|sending| sending.closes.take()) else { return Ok(None) };
        self.flows.remove(&flow);
        self.close(flow, reason)?;
        self.closed(SubscriptionSource::Flow { flow }).map(Some)
    }
}
