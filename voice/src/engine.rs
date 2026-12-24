//! The model that turns speech into text: Moonshine Streaming tiny, one for each language.
//! Another language's is another entry of [`MODELS`]. A larger one has more layers and other
//! windows, and is refused; another kind would take this module's place.

use std::{
    collections::HashMap,
    fs::File,
    io::{self, Read},
    os::unix::fs::FileExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use serde::Deserialize;
use sha2::{Digest, Sha256};
use speech::Language;

use crate::{RATE, decoder::Decoder, encoder::Encoder, samples, weights::Weights};

/// How long a model stays in memory once nothing is heard any more.
const REST: Duration = Duration::from_secs(120);

/// The sound is worked on in pieces of this length: shorter ones cost more in all.
const PIECE: Duration = Duration::from_millis(320);

/// A language's model: the files `model.safetensors` and `tokenizer.json` in `folder`.
pub struct Model {
    pub language: Language,
    pub folder: &'static str,
    pub weights: Pinned,
    pub tokenizer: Pinned,
}

/// What a file has to be, before anything in it is read.
pub struct Pinned {
    pub len: u64,
    /// In small hexadecimal digits.
    pub sha256: &'static str,
}

/// The models of <https://huggingface.co/moonshine-ai>, under the MIT licence.
pub const MODELS: &[Model] = &[
    // Revision f8e9dfd8c562c257c151a907b7b7f2fe8ff8511a.
    Model {
        language: Language::ENGLISH,
        folder: "moonshine-streaming-tiny",
        weights: Pinned {
            len: 176_237_308,
            sha256: "0ab3443dabd95a4afb35f0a26155428c03b7c3c450fa6923ffdac4510ba3d040",
        },
        tokenizer: Pinned {
            len: 1_676_069,
            sha256: "28bbc54a47dfa33673affa26010f23ac452685b18c76e81451d9b3ea25a54d54",
        },
    },
    // Revision 215dc49e20d2efcfc438cd788b02920639bd85a0.
    Model {
        language: Language::SPANISH,
        folder: "moonshine-streaming-tiny-es",
        weights: Pinned {
            len: 108_079_716,
            sha256: "27b02469b6de2f2ba2f7c6fb6712061a59f00ad1ea3d807d26f60d82bb701ccf",
        },
        tokenizer: Pinned {
            len: 476_245,
            sha256: "e8dae7af9c2b6e5a1f413819db1eb70837ff4cf53b5a482a37f2ffc608b8b977",
        },
    },
];

impl Pinned {
    /// Opens the file, and fails unless it is the one meant.
    fn open(&self, path: &Path) -> io::Result<File> {
        let wrong = || io::Error::new(io::ErrorKind::InvalidData, format!("{} is not the file meant", path.display()));
        let mut file = File::open(path)?;
        if file.metadata()?.len() != self.len {
            return Err(wrong());
        }
        let (mut hash, mut buf) = (Sha256::new(), vec![0; 1 << 20]);
        loop {
            let read = file.read(&mut buf)?;
            match buf.get(..read) {
                None | Some([]) => break,
                Some(bytes) => hash.update(bytes),
            }
        }
        if hex(&hash.finalize()) == self.sha256 { Ok(file) } else { Err(wrong()) }
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The models there are, and the one in memory.
pub struct Engine {
    folder: PathBuf,
    models: &'static [Model],
    loaded: Option<(Language, Moonshine)>,
    used: Instant,
}

impl Engine {
    /// The models in `folder`, each in one named after it, and none loaded yet.
    pub fn new(folder: PathBuf) -> Self {
        Self { folder, models: MODELS, loaded: None, used: Instant::now() }
    }

    /// With one model, of the tests.
    #[cfg(test)]
    pub fn with(folder: &Path, model: Model) -> Self {
        Self { models: vec![model].leak(), ..Self::new(folder.into()) }
    }

    /// The model for `language`, loaded unless it was the last one used.
    pub fn hears(&mut self, language: Language) -> io::Result<&mut Moonshine> {
        self.used = Instant::now();
        let loaded = match self.loaded.take() {
            Some(loaded) if loaded.0 == language => loaded,
            // The other model's memory is free before this one takes its own.
            other => {
                drop(other);
                let model = self.models.iter().find(|model| model.language == language);
                let model = model.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no model for the language"))?;
                (language, Moonshine::load(&self.folder.join(model.folder), model)?)
            }
        };
        Ok(&mut self.loaded.insert(loaded).1)
    }

    /// Has the model in memory forget what it heard.
    pub fn forget(&mut self) {
        if let Some((_, model)) = &mut self.loaded {
            model.reset();
        }
    }

    /// Frees the model's memory if it had nothing to do for two minutes; else gives how
    /// long that still takes, and `None` with no model in memory.
    pub fn rest(&mut self) -> Option<Duration> {
        self.loaded.as_ref()?;
        let left = REST.checked_sub(self.used.elapsed()).filter(|left| !left.is_zero());
        if left.is_none() {
            self.loaded = None;
        }
        left
    }
}

/// A model in memory, and what it heard.
pub struct Moonshine {
    encoder: Encoder,
    decoder: Decoder,
    /// The text of each token.
    pieces: HashMap<usize, String>,
    /// Samples that do not fill a piece yet, and how many there were in all.
    rest: Vec<f32>,
    heard: usize,
}

impl Moonshine {
    fn load(folder: &Path, model: &Model) -> io::Result<Self> {
        #[derive(Deserialize)]
        struct Tokenizer {
            model: Pieces,
        }
        #[derive(Deserialize)]
        struct Pieces {
            vocab: HashMap<String, usize>,
        }
        let mut json = vec![0; model.tokenizer.len as usize];
        model.tokenizer.open(&folder.join("tokenizer.json"))?.read_exact_at(&mut json, 0)?;
        let tokenizer: Tokenizer = serde_json::from_slice(&json)?;
        let mut weights = Weights::read(model.weights.open(&folder.join("model.safetensors"))?)?;
        let (encoder, decoder) = (Encoder::load(&mut weights)?, Decoder::load(&mut weights)?);
        weights.all_read()?;
        Ok(Self {
            encoder,
            decoder,
            pieces: tokenizer.model.vocab.into_iter().map(|(piece, token)| (token, piece)).collect(),
            rest: Vec::new(),
            heard: 0,
        })
    }

    /// Forgets what was heard.
    fn reset(&mut self) {
        self.encoder.reset();
        self.decoder.reset();
        self.rest.clear();
        self.heard = 0;
    }

    /// Whether it has heard nothing.
    #[cfg(test)]
    pub fn is_fresh(&self) -> bool {
        self.heard == 0 && self.rest.is_empty()
    }

    /// Hears `sound`, [`RATE`] samples a second from −1 to 1.
    pub fn push(&mut self, sound: &[f32]) {
        self.rest.extend(sound);
        if self.rest.len() >= samples(PIECE) {
            self.encode(false);
        }
    }

    fn encode(&mut self, last: bool) {
        self.heard += self.rest.len();
        self.decoder.listen(self.encoder.push(&self.rest, last));
        self.rest.clear();
    }

    /// The words so far, unless `stop` says so between two tokens.
    pub fn words(&mut self, stop: impl FnMut() -> bool) -> Option<String> {
        // As the model's authors advise, so that it cannot go on for ever.
        let most = self.heard * 13 / 2 / RATE + 2;
        self.decoder.decode(most, stop).map(|tokens| self.written(&tokens))
    }

    /// All that was said, unless `stop` says so between two tokens. It is then forgotten:
    /// what is pushed next begins anew.
    pub fn text(&mut self, stop: impl FnMut() -> bool) -> Option<String> {
        self.encode(true);
        let text = self.words(stop);
        self.reset();
        text
    }

    /// The tokens' text: in their pieces `▁` is a space, `<0x0A>` a byte, and any other
    /// name in brackets a sign to the model.
    fn written(&self, tokens: &[usize]) -> String {
        let mut bytes = Vec::new();
        for piece in tokens.iter().filter_map(|token| self.pieces.get(token)) {
            match piece.strip_prefix('<').and_then(|piece| piece.strip_suffix('>')) {
                Some(name) => bytes.extend(name.strip_prefix("0x").and_then(|hex| u8::from_str_radix(hex, 16).ok())),
                None => bytes.extend(piece.replace('▁', " ").bytes()),
            }
        }
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake;
    use std::fs;

    #[test]
    fn a_file_that_is_not_the_one_meant_is_not_read() {
        let folder = tempfile::tempdir().unwrap();
        let mut engine = Engine::with(folder.path(), fake::model(folder.path(), &["▁hello"], false));
        assert!(engine.hears(Language::SPANISH).is_err());
        let mut hears = || {
            engine.loaded = None;
            engine.hears(Language::ENGLISH).map(|_| ())
        };
        assert!(hears().is_ok());
        for name in ["model.safetensors", "tokenizer.json"] {
            let path = folder.path().join("fake").join(name);
            let right = fs::read(&path).unwrap();
            let mut other = right.clone();
            *other.last_mut().unwrap() ^= 1;
            for wrong in [&other[..], &right[1..], &[]] {
                fs::write(&path, wrong).unwrap();
                assert_eq!(hears().unwrap_err().kind(), io::ErrorKind::InvalidData, "{name}");
            }
            fs::remove_file(&path).unwrap();
            assert_eq!(hears().unwrap_err().kind(), io::ErrorKind::NotFound, "{name}");
            fs::write(&path, right).unwrap();
        }
        assert!(hears().is_ok());
    }

    /// A file with one layer more is the right one by its hash, and still not this kind of model.
    #[test]
    fn a_larger_model_is_refused() {
        let folder = tempfile::tempdir().unwrap();
        let mut model = fake::model(folder.path(), &["▁hello"], false);
        let mut tensors = fake::tensors(&[2; 4], || 0.0);
        let layer = |name: &str| name.contains("layers.5.").then(|| name.replace("layers.5.", "layers.6."));
        let more: Vec<_> = tensors.iter().filter_map(|(name, tensor)| Some((layer(name)?, tensor.clone()))).collect();
        tensors.extend(more);
        model.weights = fake::pinned(&folder.path().join("fake/model.safetensors"), &fake::safetensors(&tensors));
        let error = Engine::with(folder.path(), model).hears(Language::ENGLISH).map(|_| ()).unwrap_err();
        assert!(error.to_string().contains("layers.6."), "{error}");
    }

    #[test]
    fn tokens_are_written_as_their_pieces_say() {
        let folder = tempfile::tempdir().unwrap();
        let pieces = ["▁El", "▁a", "<0xC3>", "<0xB1>", "o", "<sign>", "."];
        let mut engine = Engine::with(folder.path(), fake::model(folder.path(), &pieces, false));
        let model = engine.hears(Language::ENGLISH).unwrap();
        model.push(&fake::silence(2.0));
        assert_eq!(model.words(|| true), None);
        assert_eq!(model.words(|| false).as_deref(), Some(" El año."));
        assert_eq!(model.text(|| false).as_deref(), Some(" El año."));
        assert_eq!(model.words(|| false).as_deref(), Some(""), "it is forgotten");
    }

    /// A model that never ends its text is cut off, by the length of what it heard.
    #[test]
    fn a_text_has_an_end() {
        let folder = tempfile::tempdir().unwrap();
        let mut engine = Engine::with(folder.path(), fake::model(folder.path(), &["▁on"], true));
        let model = engine.hears(Language::ENGLISH).unwrap();
        model.push(&fake::silence(2.0));
        assert_eq!(model.text(|| false), Some(" on".repeat(15)));
    }

    /// The real models, which `just hears` fetches.
    #[test]
    #[ignore = "it needs the models: `just hears`"]
    fn the_models_hear_what_is_said() {
        let mut engine = Engine::new(Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/models"));
        for (language, clip, said) in [
            (Language::ENGLISH, "en", " He clasped his hands on the desk and said."),
            (Language::SPANISH, "es", " Imagínese la pista de esquí como una ruta de senderismo."),
        ] {
            let model = engine.hears(language).unwrap();
            // With the pause that ends it, without which the full stop may be a comma.
            let sound = [fake::clip(clip), fake::silence(1.2)].concat();
            sound.chunks(RATE / 20).for_each(|piece| model.push(piece));
            assert_eq!(model.text(|| false).as_deref(), Some(said));
        }
    }

    #[test]
    fn a_model_at_rest_is_freed() {
        let folder = tempfile::tempdir().unwrap();
        let mut engine = Engine::with(folder.path(), fake::model(folder.path(), &["▁on"], false));
        assert_eq!(engine.rest(), None);
        engine.hears(Language::ENGLISH).unwrap();
        assert!(engine.rest().is_some_and(|left| left <= REST) && engine.loaded.is_some());
        engine.used -= REST;
        assert_eq!(engine.rest(), None);
        assert!(engine.loaded.is_none());
    }
}
