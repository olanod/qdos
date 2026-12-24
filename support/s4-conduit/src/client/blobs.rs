//! The files an app sends the shell, as S4's blobs: the pictures that its document names. S4 has
//! checked each message before, and a file's bytes against its length and hash as its flow closes.

use std::collections::BTreeMap;

use s4_protocol::{Close, FlowCredit, FlowData, FlowId, FlowOffer, PictureRef, ResourceId, ResourceOffer, Value};

use super::{Bytes, Received};
use crate::{MAX_SIDE, VIEW_PIXELS};

/// The most bytes of a file that an app may have under way: so many come before a page that the
/// app sends meanwhile, and are written before it takes the next press.
const WINDOW: u32 = 64 << 10;

/// The files taken, each until the app closes it.
#[derive(Default)]
pub(super) struct Blobs {
    taken: BTreeMap<ResourceId, Blob>,
    /// The one whose bytes come now: S4's sessions send one at a time, and an app that did not could
    /// have the shell keep all but the last byte of each.
    coming: Option<Coming>,
}

struct Blob {
    picture: PictureRef,
    length: u32,
}

struct Coming {
    resource: ResourceId,
    flow: FlowId,
    length: u32,
    /// How many of its bytes the app may send so far.
    granted: u32,
    bytes: Vec<u8>,
}

impl Blobs {
    /// Whether to take what is offered: a picture of those `named`, a PNG of at most `longest`
    /// bytes and [`MAX_SIDE`], that has room in the view's [`VIEW_PIXELS`].
    ///
    /// Of two offers of one file the last counts: the app's document named it no longer, and then again,
    /// before the app was told that the first is taken, which it then closes.
    pub fn offered(&mut self, offer: &ResourceOffer, named: &[PictureRef], longest: u32) -> bool {
        let Some(&picture) = named.iter().find(|named| offer.digest == Some(named.digest)) else { return false };
        let Some(length) = offer.length.and_then(|length| u32::try_from(length).ok()) else { return false };
        self.taken.retain(|_, blob| blob.picture.digest != picture.digest);
        let pixels = |picture: PictureRef| u64::from(picture.width) * u64::from(picture.height);
        let held = self.taken.values().map(|blob| pixels(blob.picture)).sum::<u64>();
        let taken = offer.media_type == "image/png"
            && length <= longest
            && picture.width.max(picture.height) <= MAX_SIDE
            && held + pixels(picture) <= VIEW_PIXELS;
        if taken {
            self.taken.insert(offer.resource, Blob { picture, length });
        }
        taken
    }

    /// How many bytes the app may send at first over the flow `offer`, if it is that of a file taken,
    /// and no other comes.
    pub fn opened(&mut self, offer: &FlowOffer) -> Option<u32> {
        let Value::Map(parameters) = &offer.parameters else { return None };
        let Some(Value::Integer(resource)) = parameters.get("resource") else { return None };
        let resource = u64::try_from(i128::from(*resource)).ok()?;
        let length = self.taken.get(&resource).filter(|_| self.coming.is_none())?.length;
        let granted = length.min(WINDOW);
        self.coming = Some(Coming { resource, flow: offer.flow, length, granted, bytes: Vec::new() });
        Some(granted)
    }

    /// Whether `flow` is that of the file that comes.
    pub fn comes_over(&self, flow: FlowId) -> bool {
        self.coming.as_ref().is_some_and(|coming| coming.flow == flow)
    }

    /// Keeps `data`, of the file that comes, and says what more the app may send, once it is worth a
    /// message.
    pub fn sent(&mut self, data: &FlowData) -> Option<FlowCredit> {
        let coming = self.coming.as_mut()?;
        coming.bytes.extend_from_slice(&data.bytes);
        let came = coming.bytes.len() as u32;
        let bytes = coming.length.min(came + WINDOW).saturating_sub(coming.granted);
        if bytes == 0 || coming.granted > came + WINDOW / 2 {
            return None;
        }
        coming.granted += bytes;
        Some(FlowCredit { flow: data.flow, bytes })
    }

    /// The file that came, as the app closed its flow: whole, unless the app says that it failed.
    pub fn closed(&mut self, close: &Close) -> Option<Received> {
        let Coming { resource, bytes, .. } = self.coming.take()?;
        if close.code != 0 {
            self.taken.remove(&resource);
        }
        let picture = self.taken.get(&resource)?.picture;
        Some(Received::Picture { picture, bytes: Bytes(bytes) })
    }

    /// Forgets the file `resource`, which the app closed.
    pub fn gone(&mut self, resource: ResourceId) {
        self.taken.remove(&resource);
        self.coming.take_if(|coming| coming.resource == resource);
    }
}
