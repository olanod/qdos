//! The files an app sends the shell, as S4's blobs: the pictures that its document names. S4 has
//! checked each message before, and a file's bytes against its length and hash as its flow closes.

use std::{collections::BTreeMap, mem};

use s4_protocol::{Close, FlowCredit, FlowData, FlowId, FlowOffer, PictureRef, ResourceId, ResourceOffer, Value};

use super::{File, Received};
use crate::{MAX_SIDE, VIEW_PIXELS};

/// The most bytes of a file that an app may have under way: so many come before a page that the
/// app sends meanwhile, and are written before it takes the next press.
const WINDOW: u32 = 64 << 10;

/// The files taken, each until the app closes it.
#[derive(Default)]
pub(super) struct Blobs(BTreeMap<ResourceId, Blob>);

struct Blob {
    picture: PictureRef,
    length: u32,
    /// How many of its bytes the app may send so far.
    granted: u32,
    flow: Option<FlowId>,
    bytes: Vec<u8>,
}

impl Blobs {
    /// Whether to take what is offered: a picture of those `named` and not yet taken, a PNG of at
    /// most `longest` bytes and [`MAX_SIDE`], that has room in the view's [`VIEW_PIXELS`].
    pub fn offered(&mut self, offer: &ResourceOffer, named: &[PictureRef], longest: u32) -> bool {
        let Some(&picture) = named.iter().find(|named| offer.digest == Some(named.digest)) else { return false };
        let Some(length) = offer.length.and_then(|length| u32::try_from(length).ok()) else { return false };
        let pixels = |picture: PictureRef| u64::from(picture.width) * u64::from(picture.height);
        let held = self.0.values().map(|blob| pixels(blob.picture)).sum::<u64>();
        let taken = offer.media_type == "image/png"
            && length <= longest
            && picture.width.max(picture.height) <= MAX_SIDE
            && held + pixels(picture) <= VIEW_PIXELS
            && self.0.values().all(|blob| blob.picture.digest != picture.digest);
        if taken {
            self.0.insert(offer.resource, Blob { picture, length, granted: 0, flow: None, bytes: Vec::new() });
        }
        taken
    }

    /// How many bytes the app may send at first over the flow `offer`, if it is that of a file taken,
    /// and no other's is open. S4's sessions send one at a time; an app that did not could have the
    /// shell keep all but the last byte of each.
    pub fn opened(&mut self, offer: &FlowOffer) -> Option<u32> {
        let Value::Map(parameters) = &offer.parameters else { return None };
        let Some(Value::Integer(resource)) = parameters.get("resource") else { return None };
        if self.0.values().any(|blob| blob.flow.is_some()) {
            return None;
        }
        let blob = self.0.get_mut(&u64::try_from(i128::from(*resource)).ok()?)?;
        (blob.flow, blob.granted) = (Some(offer.flow), blob.length.min(WINDOW));
        Some(blob.granted)
    }

    /// The file whose bytes come over `flow`, if it is a file's.
    pub fn of(&self, flow: FlowId) -> Option<ResourceId> {
        self.0.iter().find(|(_, blob)| blob.flow == Some(flow)).map(|(&resource, _)| resource)
    }

    /// Keeps `data`, of the file `resource`, and says what more the app may send, once it is worth a
    /// message.
    pub fn sent(&mut self, resource: ResourceId, data: &FlowData) -> Option<FlowCredit> {
        let blob = self.0.get_mut(&resource)?;
        blob.bytes.extend_from_slice(&data.bytes);
        let came = blob.bytes.len() as u32;
        let bytes = blob.length.min(came + WINDOW).saturating_sub(blob.granted);
        if bytes == 0 || blob.granted > came + WINDOW / 2 {
            return None;
        }
        blob.granted += bytes;
        Some(FlowCredit { flow: data.flow, bytes })
    }

    /// The file `resource`, whose flow the app closed: whole, unless the app says that it failed.
    pub fn closed(&mut self, resource: ResourceId, close: &Close) -> Option<Received> {
        let blob = self.0.get_mut(&resource)?;
        if close.code != 0 {
            self.gone(resource);
            return None;
        }
        blob.flow = None;
        Some(Received::Picture { picture: blob.picture, file: File(mem::take(&mut blob.bytes)) })
    }

    /// Forgets the file `resource`, which the app closed.
    pub fn gone(&mut self, resource: ResourceId) {
        self.0.remove(&resource);
    }
}
