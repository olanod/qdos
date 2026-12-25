//! The files an app sends the shell, as S4's blobs: the pictures that its document names, and the
//! files of the things in its world. S4 has
//! checked each message before, and a file's bytes against its length and hash as its flow closes.

use std::collections::BTreeMap;

use models::Name;
use s4_protocol::{Close, FlowCredit, FlowData, FlowId, FlowOffer, PictureRef, ResourceId, ResourceOffer, Value};

use super::{Bytes, Received};
use crate::{AHEAD_BYTES, AHEAD_FILES, MAX_SIDE, VIEW_PIXELS, WORLD_BYTES};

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
    is: Is,
    length: u32,
}

#[derive(Clone, Copy, PartialEq)]
enum Is {
    Picture(PictureRef),
    /// Of a thing in the world.
    File(Name),
}

impl Is {
    fn name(self) -> Name {
        match self {
            Is::Picture(picture) => picture.digest,
            Is::File(name) => name,
        }
    }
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
    /// Whether to take what is offered, of at most `longest` bytes: one of these
    /// `pictures`, a PNG of at most [`MAX_SIDE`] that has room in the view's [`VIEW_PIXELS`]; or one of
    /// these `files` of the things in its world, or of those that it only names `ahead`, as far as there is room for
    /// them. What a file is isn't looked at.
    ///
    /// Of two offers of one file the last counts: the app's document named it no longer, and then again,
    /// before the app was told that the first is taken, which it then closes.
    pub fn offered(
        &mut self,
        offer: &ResourceOffer,
        pictures: &[PictureRef],
        [files, ahead]: [&[Name]; 2],
        longest: u32,
    ) -> bool {
        let Some(name) = offer.digest else { return false };
        let picture = pictures.iter().find(|picture| picture.digest == name).copied().map(Is::Picture);
        let is_file = files.contains(&name) || ahead.contains(&name);
        let Some(is) = picture.or(is_file.then_some(Is::File(name))) else { return false };
        let Some(offered) = offer.length.and_then(|length| u32::try_from(length).ok()) else { return false };
        self.taken.retain(|_, blob| blob.is.name() != name);
        let fits = match is {
            Is::Picture(picture) => {
                let pixels = |is| match is {
                    Is::Picture(of) => u64::from(of.width) * u64::from(of.height),
                    Is::File(_) => 0,
                };
                let held = self.taken.values().map(|blob| pixels(blob.is)).sum::<u64>();
                offer.media_type == "image/png"
                    && picture.width.max(picture.height) <= MAX_SIDE
                    && held + pixels(is) <= VIEW_PIXELS
            }
            Is::File(_) if files.contains(&name) => true,
            Is::File(_) => {
                let length = |blob: &Blob| u64::from(blob.length);
                let all = self.taken.values().filter(|blob| matches!(blob.is, Is::File(_)));
                let ahead = all.clone().filter(|blob| !files.contains(&blob.is.name()));
                ahead.clone().count() < AHEAD_FILES.into()
                    && ahead.map(length).sum::<u64>() + u64::from(offered) <= AHEAD_BYTES
                    && all.map(length).sum::<u64>() + u64::from(offered) <= WORLD_BYTES + AHEAD_BYTES
            }
        };
        let taken = fits && offered <= longest;
        if taken {
            self.taken.insert(offer.resource, Blob { is, length: offered });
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
        let bytes = Bytes(bytes);
        Some(match self.taken.get(&resource)?.is {
            Is::Picture(picture) => Received::Picture { picture, bytes },
            Is::File(name) => Received::File { name, bytes },
        })
    }

    /// Forgets the file `resource`, which the app closed.
    pub fn gone(&mut self, resource: ResourceId) {
        self.taken.remove(&resource);
        self.coming.take_if(|coming| coming.resource == resource);
    }
}
