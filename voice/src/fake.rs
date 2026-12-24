//! For the tests: a model as small as can be, in files like the real ones, which takes
//! any sound and says what it is told to; and the clips.

use std::{collections::BTreeMap, fs, path::Path, time::Duration};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use speech::Language;

use crate::{
    RATE,
    engine::Model,
    pinned::{Pinned, hex},
    weights::Weights,
};

/// A tensor's shape and numbers, by its name.
pub type Tensors = BTreeMap<String, (Vec<usize>, Vec<f32>)>;

/// The model's width: the first tokens each stand on a column of their own.
pub const WIDTH: usize = 80;

/// A model whose every token is followed by `next[token]`. All else in it is what
/// `number` gives, which for the text to be right has to be 0.
pub fn tensors(next: &[usize], mut number: impl FnMut() -> f32) -> Tensors {
    let mut tensors = Tensors::new();
    let mut add = |name: String, shape: &[usize], number: &mut dyn FnMut() -> f32| {
        tensors.insert(name, (shape.to_vec(), (0..shape.iter().product()).map(|_| number()).collect()));
    };
    let (w, wide) = (WIDTH, 4 * WIDTH);
    let embedder = |part: &str| format!("model.encoder.embedder.{part}");
    add(embedder("comp.log_k"), &[], &mut number);
    add(embedder("linear.weight"), &[w, 80], &mut number);
    for (conv, outputs, inputs) in [("conv1", 2 * w, w), ("conv2", w, 2 * w)] {
        add(embedder(&format!("{conv}.weight")), &[outputs, inputs, 5], &mut number);
        add(embedder(&format!("{conv}.bias")), &[outputs], &mut number);
    }
    let attentions = ["self_attn", "encoder_attn"];
    let norms = ["input_layernorm", "post_attention_layernorm", "final_layernorm"];
    for (half, attentions, norms, norm, gates) in
        [("encoder", &attentions[..1], &norms[..2], "gamma", 0), ("decoder", &attentions, &norms, "weight", wide)]
    {
        for layer in (0..6).map(|i| format!("model.{half}.layers.{i}")) {
            for attention in attentions {
                for part in ["q", "k", "v", "o"] {
                    add(format!("{layer}.{attention}.{part}_proj.weight"), &[w, w], &mut number);
                }
            }
            norms.iter().for_each(|name| add(format!("{layer}.{name}.{norm}"), &[w], &mut number));
            add(format!("{layer}.mlp.fc1.weight"), &[wide + gates, w], &mut number);
            add(format!("{layer}.mlp.fc1.bias"), &[wide + gates], &mut number);
            add(format!("{layer}.mlp.fc2.weight"), &[w, wide], &mut number);
            add(format!("{layer}.mlp.fc2.bias"), &[w], &mut number);
        }
    }
    add("model.encoder.final_norm.gamma".into(), &[w], &mut number);
    add("model.decoder.pos_emb.weight".into(), &[1100, w], &mut number);
    add("model.decoder.norm.weight".into(), &[w], &mut || 1.0);
    let square = |on: fn(usize, usize, &[usize]) -> bool| {
        (0..next.len() * w).map(move |i| f32::from(u8::from(on(i / w, i % w, next))))
    };
    let mut token = square(|token, column, _| token == column);
    add("model.decoder.embed_tokens.weight".into(), &[next.len(), w], &mut || token.next().unwrap());
    let mut score = square(|token, before, next| next.get(before) == Some(&token));
    add("proj_out.weight".into(), &[next.len(), w], &mut || score.next().unwrap());
    tensors
}

/// The file of `tensors`.
pub fn safetensors(tensors: &Tensors) -> Vec<u8> {
    let (mut header, mut data) = (serde_json::Map::new(), Vec::new());
    for (name, (shape, numbers)) in tensors {
        let from = data.len();
        data.extend(numbers.iter().flat_map(|number| number.to_le_bytes()));
        header.insert(name.clone(), json!({ "dtype": "F32", "shape": shape, "data_offsets": [from, data.len()] }));
    }
    file(&Value::Object(header), &data)
}

/// The same, as read from such a file.
pub fn weights(tensors: &Tensors) -> Weights {
    Weights(tensors.clone().into_iter().collect())
}

/// A file with that header.
pub fn file(header: &Value, data: &[u8]) -> Vec<u8> {
    let header = header.to_string();
    [&(header.len() as u64).to_le_bytes(), header.as_bytes(), data].concat()
}

/// Writes a model for English into `folder/fake`, whose tokens from the third on are
/// `pieces`, said one after the other: once, or if `endless` over and over.
pub fn model(folder: &Path, pieces: &[&str], endless: bool) -> Model {
    // 1 begins a text, and 2 ends it.
    let last = pieces.len() + 2;
    let after = if endless { 3 } else { 2 };
    let next: Vec<usize> = (0..=last)
        .map(|token| match token {
            1 => 3,
            token if token == last => after,
            token => token + 1,
        })
        .collect();
    let mut all = vec!["<unk>", "<s>", "</s>"];
    all.extend(pieces);
    let vocab: BTreeMap<_, _> = all.iter().enumerate().map(|(token, piece)| (piece, token)).collect();
    fs::create_dir_all(folder.join("fake")).unwrap();
    let vocab = json!({ "model": { "vocab": vocab } }).to_string();
    Model {
        language: Language::ENGLISH,
        folder: "fake",
        quiet: Some(Duration::from_secs(1)),
        weights: pinned(&folder.join("fake/model.safetensors"), &safetensors(&tensors(&next, || 0.0))),
        tokenizer: pinned(&folder.join("fake/tokenizer.json"), vocab.as_bytes()),
    }
}

/// Writes the file `path`, which is then the one meant.
pub fn pinned(path: &Path, bytes: &[u8]) -> Pinned {
    fs::write(path, bytes).unwrap();
    Pinned { len: bytes.len(), sha256: hex(&Sha256::digest(bytes)).leak() }
}

/// The clip `clips/<name>.flac`.
pub fn clip(name: &str) -> Vec<f32> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("clips").join(format!("{name}.flac"));
    let mut flac = claxon::FlacReader::open(path).unwrap();
    let info = flac.streaminfo();
    assert_eq!((info.sample_rate as usize, info.channels, info.bits_per_sample), (RATE, 1, 16));
    flac.samples().map(|sample| sample.unwrap() as f32 / 32768.0).collect()
}

pub fn silence(seconds: f32) -> Vec<f32> {
    vec![0.0; (seconds * RATE as f32) as usize]
}

/// Numbers from −0.5 to 0.5, always the same ones.
pub fn numbers() -> impl FnMut() -> f32 {
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    move || {
        // xorshift64
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % 1000) as f32 / 1000.0 - 0.5
    }
}
