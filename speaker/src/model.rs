//! The model that turns phonemes into speech: KittenTTS 2 nano for English, which has 17 million numbers
//! and says 24 000 samples a second.

use std::{collections::HashMap, io, sync::Arc};

use rten::{ModelOptions, NodeId, RunOptions, ThreadPool, Value, ValueOrView};
use rten_tensor::{AsView, Layout, NdTensor, Tensor};

use crate::body::Body;

/// The faster two of the board's cores: more are none faster.
const THREADS: usize = 2;
/// Where the model has its pitch, in Hz.
const PITCH: &str = "/F0_proj/Conv_output_0";

/// The numbers of a style, and how many styles a voice has: one for each length of what is said.
const STYLE: usize = 256;
const LENGTHS: usize = 510;

/// What the model reads around the phonemes.
const EDGE: i32 = 0;
const END: i32 = 10;

pub struct Model {
    model: rten::Model,
    options: RunOptions,
    /// All of the model that does not depend on what is said, computed once.
    fixed: Vec<(NodeId, Value)>,
    pitch: NodeId,
    /// The number of each phoneme.
    sounds: HashMap<char, i32>,
    /// The styles of each voice, one after the other.
    voices: HashMap<String, Vec<f32>>,
}

impl Model {
    /// From its files: the network, the numbers of the phonemes, and the voices.
    pub fn new(network: Vec<u8>, sounds: &[u8], voices: &[u8]) -> io::Result<Self> {
        let mut options = ModelOptions::with_all_ops();
        // With its optimisation the engine makes an operator of the network that it then refuses to run. It
        // could pack the weights ahead, too, but on threads of its own, one for each core, which then stay;
        // and this model is no faster by that.
        let model = options.enable_optimization(false).load(network).map_err(io::Error::other)?;
        let options = RunOptions::default().with_thread_pool(Some(Arc::new(ThreadPool::with_num_threads(THREADS))));
        let fixed = model.partial_run(vec![], model.output_ids(), Some(options.clone())).map_err(io::Error::other)?;
        let pitch = model.node_id(PITCH).map_err(io::Error::other)?;
        let sounds = serde_json::from_slice(sounds)?;
        let voices = self::voices(voices).ok_or_else(|| wrong("no file of voices"))?;
        Ok(Self { model, options, fixed, pitch, sounds, voices })
    }

    /// The sound of these phonemes with that body.
    pub fn say(&self, phonemes: &str, body: &Body) -> io::Result<Vec<i16>> {
        let sounds = phonemes.chars().filter_map(|phoneme| self.sounds.get(&phoneme).copied());
        let sounds: Vec<_> = [EDGE].into_iter().chain(sounds).chain([END, EDGE]).collect();
        let styles = self.voices.get(body.voice).ok_or_else(|| wrong("a file of voices without one of ours"))?;
        let style = styles.chunks_exact(STYLE).take(sounds.len()).next_back().unwrap_or_default().to_vec();
        let sounds = NdTensor::from_data([1, sounds.len()], sounds);
        let style = NdTensor::from_data([1, STYLE], style);
        // It is played faster in the end, by the size.
        let pace = NdTensor::from_data([1], vec![body.pace / body.size]);
        let run = |more: Option<(NodeId, ValueOrView)>, wants: NodeId| {
            let own: [ValueOrView; 3] = [sounds.view().into(), style.view().into(), pace.view().into()];
            let fixed = self.fixed.iter().map(|(id, value)| (*id, value.as_view().into()));
            let inputs = self.model.input_ids().iter().copied().zip(own).chain(fixed).chain(more).collect();
            let [value] = self.model.run_n(inputs, [wants], Some(self.options.clone())).map_err(io::Error::other)?;
            Tensor::<f32>::try_from(value).map_err(io::Error::other)
        };
        let wave = *self.model.output_ids().first().ok_or_else(|| wrong("a model without a sound"))?;
        if !body.needs_pitch() {
            return Ok(body.sounds(run(None, wave)?.to_vec(), &[]));
        }
        let pitch = run(None, self.pitch)?;
        let mut moved = pitch.to_vec();
        body.moves(&mut moved);
        let pitch = Tensor::from_data(pitch.shape(), moved);
        let sound = run(Some((self.pitch, pitch.view().into())), wave)?;
        Ok(body.sounds(sound.to_vec(), &pitch.to_vec()))
    }
}

/// The voices in a `.npz`, which is a ZIP archive, here without compression, of one array each.
fn voices(mut file: &[u8]) -> Option<HashMap<String, Vec<f32>>> {
    let mut voices = HashMap::new();
    let number = |bytes: &[u8], at: usize| Some(usize::from(u16::from_le_bytes(*bytes.get(at..)?.first_chunk()?)));
    while file.starts_with(b"PK\x03\x04") {
        let (name, extra) = (number(file, 26)?, number(file, 28)?);
        let (name, array) = file.get(30..)?.split_at_checked(name)?;
        let array = array.get(extra..)?;
        let numbers = array.strip_prefix(b"\x93NUMPY\x01\x00")?.get(2 + number(array, 8)?..)?;
        let (numbers, rest) = numbers.split_at_checked(LENGTHS * STYLE * size_of::<f32>())?;
        let name = str::from_utf8(name).ok()?.strip_suffix(".npy")?;
        voices.insert(name.into(), numbers.as_chunks().0.iter().map(|bytes| f32::from_le_bytes(*bytes)).collect());
        file = rest;
    }
    Some(voices)
}

fn wrong(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}
