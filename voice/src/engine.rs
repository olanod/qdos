//! The model that turns speech into text: Moonshine Streaming tiny, one for each language.
//! Another language's is another entry of [`MODELS`]. A larger one has more layers and other
//! windows, and is refused; another kind would take this module's place.

use std::{
    collections::HashMap,
    io,
    path::PathBuf,
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use serde::Deserialize;
use speech::Language;

use crate::{
    RATE,
    decoder::Decoder,
    encoder::Encoder,
    pinned::{Pinned, Reader},
    samples,
    weights::Weights,
};

/// How long a model stays in memory while nobody speaks: far longer than a sentence and its text take.
const REST: Duration = Duration::from_secs(120);

/// The sound is worked on in pieces of this length: shorter ones cost more in all.
const PIECE: Duration = Duration::from_millis(320);

/// A language's model: the files `model.safetensors` and `tokenizer.json` in `folder`, which is
/// named after the model and its revision, so that another can lie beside it.
pub struct Model {
    pub language: Language,
    pub folder: &'static str,
    /// The most quiet before the first words that the model stands, if there is a most: after more it
    /// gets only the last of it. It is counted up to where the finder is sure of speech, so with the
    /// beginning of that in it, 0.2 to 0.5 s.
    pub quiet_max: Option<Duration>,
    pub weights: Pinned,
    pub tokenizer: Pinned,
}

/// The models of <https://huggingface.co/moonshine-ai>, under the MIT licence. `models.toml` has
/// where `qdboot fetch` gets them, by the same pins.
pub const MODELS: &[Model] = &[
    Model {
        language: Language::ENGLISH,
        folder: "moonshine-streaming-tiny-f8e9dfd8",
        // For words that are said alone: of 200 with half a second of quiet before them it writes 168
        // right with this limit, and 154 with one of 1 s.
        quiet_max: Some(Duration::from_millis(700)),
        weights: Pinned {
            len: 176_237_308,
            sha256: "0ab3443dabd95a4afb35f0a26155428c03b7c3c450fa6923ffdac4510ba3d040",
        },
        tokenizer: Pinned {
            len: 1_676_069,
            sha256: "28bbc54a47dfa33673affa26010f23ac452685b18c76e81451d9b3ea25a54d54",
        },
    },
    Model {
        language: Language::SPANISH,
        folder: "moonshine-streaming-tiny-es-215dc49e",
        quiet_max: None,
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

/// The models there are, and the one in memory, or on its way there: a thread loads it, as
/// the microphone does not wait for it.
pub struct Engine {
    folder: PathBuf,
    models: &'static [Model],
    loading: Option<(Language, JoinHandle<io::Result<Moonshine>>)>,
    loaded: Option<(Language, Moonshine)>,
    used: Instant,
}

impl Engine {
    /// The models in `folder`, each in one named after it, and none loaded yet.
    pub fn new(folder: PathBuf) -> Self {
        Self { folder, models: MODELS, loading: None, loaded: None, used: Instant::now() }
    }

    /// With the `models` of a test.
    #[cfg(test)]
    pub fn of(folder: &std::path::Path, models: Vec<Model>) -> Self {
        Self { models: models.leak(), ..Self::new(folder.into()) }
    }

    /// With one.
    #[cfg(test)]
    pub fn with(folder: &std::path::Path, model: Model) -> Self {
        Self::of(folder, vec![model])
    }

    /// Has the next load go on until what this gives is dropped, as one from a slow card.
    #[cfg(test)]
    pub fn slow(&mut self) -> std::sync::mpsc::Sender<()> {
        let other = Language::try_from(*b"xx").unwrap();
        let (slow, until) = std::sync::mpsc::channel();
        let load = thread::spawn(move || {
            let _ = until.recv();
            Err(io::ErrorKind::Other.into())
        });
        (self.loading, self.loaded) = (Some((other, load)), None);
        slow
    }

    /// Whether the load that was begun has ended, well or not.
    #[cfg(test)]
    pub fn is_through(&self) -> bool {
        self.loading.as_ref().is_none_or(|(_, load)| load.is_finished())
    }

    /// As if two minutes had passed.
    #[cfg(test)]
    pub fn unused(&mut self) {
        self.used -= REST;
    }

    /// Begins to load the model for `language`, unless it was the last one asked for, and counts
    /// as its use, for [`rest`](Self::rest). The model then has heard nothing. Fails if there is
    /// none, or its files are not there.
    pub fn load(&mut self, language: Language) -> io::Result<()> {
        self.used = Instant::now();
        // One that failed is begun again, if nobody waited for it any more.
        let _ = self.model(false);
        if self.loading.as_ref().is_some_and(|(is, _)| *is == language) {
            return Ok(());
        }
        if self.loaded.as_ref().is_some_and(|(is, _)| *is == language) {
            self.forget();
            return Ok(());
        }
        let model = self.entry(language);
        let model = model.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no model for the language"))?;
        let folder = self.folder.join(model.folder);
        let tokenizer = model.tokenizer.open(&folder.join("tokenizer.json"))?;
        let weights = model.weights.open(&folder.join("model.safetensors"))?;
        // The other model's memory is free before this one takes its own.
        self.loaded = None;
        let before = self.loading.take();
        let load = thread::Builder::new().spawn(move || {
            drop(before.map(|(_, load)| load.join()));
            Moonshine::load(tokenizer, weights)
        })?;
        self.loading = Some((language, load));
        Ok(())
    }

    /// The entry for `language`, if there is one.
    pub fn entry(&self, language: Language) -> Option<&'static Model> {
        self.models.iter().find(|model| model.language == language)
    }

    /// Whether a model is there, for any language.
    pub fn has_any(&self) -> bool {
        self.models.iter().any(|model| self.folder.join(model.folder).is_dir())
    }

    /// The model asked for last, or `None` while it still loads, unless this is to `wait`
    /// for it. Fails once if it could not be loaded.
    pub fn model(&mut self, wait: bool) -> io::Result<Option<&mut Moonshine>> {
        if let Some((language, load)) = self.loading.take_if(|(_, load)| wait || load.is_finished()) {
            let model = load.join().map_err(|_| io::Error::other("the load broke off"))??;
            self.loaded = Some((language, model));
        }
        Ok(self.loaded.as_mut().map(|(_, model)| model))
    }

    /// Has the model in memory forget what it heard.
    pub fn forget(&mut self) {
        if let Some((_, model)) = &mut self.loaded {
            model.reset();
        }
    }

    /// Frees the model's memory if it was not asked for in two minutes; else gives how
    /// long that still takes, and `None` with no model in memory.
    pub fn rest(&mut self) -> Option<Duration> {
        if self.loading.is_none() && self.loaded.is_none() {
            return None;
        }
        let left = REST.checked_sub(self.used.elapsed()).filter(|left| !left.is_zero());
        if left.is_none() {
            (self.loading, self.loaded) = (None, None);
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
    fn load(tokenizer: Reader, weights: Reader) -> io::Result<Self> {
        #[derive(Deserialize)]
        struct Tokenizer {
            model: Pieces,
        }
        #[derive(Deserialize)]
        struct Pieces {
            vocab: HashMap<String, usize>,
        }
        let tokenizer: Tokenizer = serde_json::from_slice(&tokenizer.read()?)?;
        let mut weights = Weights::read(weights)?;
        let (encoder, decoder) = Self::halves(&mut weights)?;
        Ok(Self {
            encoder,
            decoder,
            pieces: tokenizer.model.vocab.into_iter().map(|(piece, token)| (token, piece)).collect(),
            rest: Vec::new(),
            heard: 0,
        })
    }

    /// What the weights are for: all their sizes follow from the width, one for both halves.
    fn halves(weights: &mut Weights) -> io::Result<(Encoder, Decoder)> {
        let width = weights.len("model.decoder.norm.weight")?;
        let halves = (Encoder::load(weights, width)?, Decoder::load(weights, width)?);
        weights.all_taken()?;
        Ok(halves)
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
    use std::{fs, path::Path};

    impl Engine {
        /// The model for `language`, once it is loaded.
        fn loads(&mut self, language: Language) -> io::Result<&mut Moonshine> {
            self.load(language)?;
            self.model(true).map(Option::unwrap)
        }
    }

    #[test]
    fn a_file_that_is_not_the_one_meant_is_not_read() {
        let folder = tempfile::tempdir().unwrap();
        let mut engine = Engine::with(folder.path(), fake::model(folder.path(), &["▁hello"], false));
        assert!(engine.load(Language::SPANISH).is_err());
        let mut hears = || {
            engine.loaded = None;
            engine.loads(Language::ENGLISH).map(|_| ())
        };
        assert!(hears().is_ok());
        for name in ["model.safetensors", "tokenizer.json"] {
            let path = folder.path().join("fake").join(name);
            let right = fs::read(&path).unwrap();
            let mut other = right.clone();
            *other.last_mut().unwrap() ^= 1;
            for wrong in [&other[..], &right[1..], &[], &[&right[..], &[0]].concat()] {
                fs::write(&path, wrong).unwrap();
                assert_eq!(hears().unwrap_err().kind(), io::ErrorKind::InvalidData, "{name}");
            }
            fs::remove_file(&path).unwrap();
            assert_eq!(hears().unwrap_err().kind(), io::ErrorKind::NotFound, "{name}");
            fs::write(&path, right).unwrap();
        }
        assert!(hears().is_ok());
    }

    /// Files that are the right ones by their hash, but of another kind of model: any tensor
    /// missing or of another size, or one layer more.
    #[test]
    fn a_model_of_other_sizes_is_refused() {
        let right = fake::tensors(&[2; 4], || 0.0);
        let loads = |tensors: &fake::Tensors| Moonshine::halves(&mut fake::weights(tensors)).map(|_| ());
        assert!(loads(&right).is_ok());
        // The layers after the first are read as it is.
        let first = right.iter().filter(|(name, _)| !name.contains("layers.") || name.contains("layers.0."));
        for (name, (shape, numbers)) in first {
            let mut other = right.clone();
            other.remove(name);
            // Without scores of its own a model takes the rows of its tokens for them, and a
            // linear layer can be without constants.
            if name != "proj_out.weight" && !name.ends_with("fc1.bias") && !name.ends_with("fc2.bias") {
                assert!(loads(&other).is_err(), "without {name}");
            }
            // It can know any number of places.
            for side in usize::from(name.contains("pos_emb"))..shape.len() {
                let mut shape = shape.clone();
                shape[side] /= 2;
                let len = shape.iter().product();
                other.insert(name.clone(), (shape, numbers[..len].to_vec()));
                assert!(loads(&other).is_err(), "{name} with half of side {side}");
            }
        }
        let smaller = right.clone().into_iter().filter(|(name, _)| !name.contains("layers.5."));
        assert!(loads(&smaller.collect()).is_err());
        let mut larger = right.clone();
        let layer = |name: &str| name.contains("layers.5.").then(|| name.replace("layers.5.", "layers.6."));
        larger.extend(right.iter().filter_map(|(name, tensor)| Some((layer(name)?, tensor.clone()))));
        assert!(loads(&larger).unwrap_err().to_string().contains("layers.6."));
    }

    #[test]
    fn tokens_are_written_as_their_pieces_say() {
        let folder = tempfile::tempdir().unwrap();
        let pieces = ["▁El", "▁a", "<0xC3>", "<0xB1>", "o", "<sign>", "."];
        let mut engine = Engine::with(folder.path(), fake::model(folder.path(), &pieces, false));
        let model = engine.loads(Language::ENGLISH).unwrap();
        model.push(&fake::silence(2.0));
        assert_eq!(model.words(|| true), None);
        assert_eq!(model.words(|| false).as_deref(), Some(" El año."));
        assert_eq!(model.text(|| false).as_deref(), Some(" El año."));
        assert_eq!(model.words(|| false).as_deref(), Some(""), "it is forgotten");
    }

    #[test]
    fn a_model_that_hears_anew_remembers_nothing() {
        let folder = tempfile::tempdir().unwrap();
        let mut engine = Engine::with(folder.path(), fake::model(folder.path(), &["▁hello"], false));
        assert!(engine.model(true).unwrap().is_none());
        engine.loads(Language::ENGLISH).unwrap().push(&fake::silence(2.0));
        assert_eq!(engine.model(false).unwrap().unwrap().words(|| false).as_deref(), Some(" hello"));
        assert_eq!(engine.loads(Language::ENGLISH).unwrap().words(|| false).as_deref(), Some(""));
    }

    /// A model that never ends its text is cut off, by the length of what it heard.
    #[test]
    fn a_text_has_an_end() {
        let folder = tempfile::tempdir().unwrap();
        let mut engine = Engine::with(folder.path(), fake::model(folder.path(), &["▁on"], true));
        let model = engine.loads(Language::ENGLISH).unwrap();
        model.push(&fake::silence(2.0));
        assert_eq!(model.text(|| false), Some(" on".repeat(15)));
    }

    /// What `qdboot` fetches is what is asked for here.
    #[test]
    fn the_list_has_the_models() {
        #[derive(serde::Deserialize)]
        struct List {
            file: Vec<Listed>,
        }
        #[derive(serde::Deserialize)]
        struct Listed {
            url: String,
            path: String,
            size: usize,
            sha256: String,
        }
        let list: List = toml::from_str(include_str!("../models.toml")).unwrap();
        let listed: Vec<_> = list.file.iter().map(|file| (file.path.clone(), file.size, &*file.sha256)).collect();
        let files = MODELS.iter().flat_map(|model| {
            [("model.safetensors", &model.weights), ("tokenizer.json", &model.tokenizer)]
                .map(|(name, pinned)| (format!("{}/{name}", model.folder), pinned.len, pinned.sha256))
        });
        assert_eq!(listed, files.collect::<Vec<_>>());
        for Listed { url, path, .. } in &list.file {
            let revision = path.split('/').next().unwrap().rsplit('-').next().unwrap();
            assert!(url.contains(&format!("/resolve/{revision}")), "{path} is not from {url}");
        }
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
            let model = engine.loads(language).unwrap();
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
        engine.loads(Language::ENGLISH).unwrap();
        assert!(engine.rest().is_some_and(|left| left <= REST) && engine.loaded.is_some());
        engine.unused();
        assert_eq!(engine.rest(), None);
        assert!(engine.loaded.is_none());
    }
}
