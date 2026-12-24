//! A model's numbers, read from its safetensors file straight to where they stay, so that
//! loading takes no more memory than the model.
//!
//! The file: the length of its header in eight bytes, the header, which is JSON and
//! gives each tensor's type, shape and place, and then the numbers.

use std::{collections::HashMap, io};

use serde::Deserialize;
use serde_json::{Map, Value};

use crate::{
    maths::{Attention, HEADS, Linear, Norm, Rows},
    pinned::{Reader, wrong},
};

/// The longest header read: those of the models have 20 KB.
const HEADER_MAX: u64 = 1 << 20;

/// The tensors that no part of the model has taken yet, each with its shape.
pub struct Weights(pub HashMap<String, (Vec<usize>, Vec<f32>)>);

#[derive(Deserialize)]
struct Entry {
    dtype: String,
    shape: Vec<usize>,
    data_offsets: [u64; 2],
}

impl Weights {
    pub fn read(mut file: Reader) -> io::Result<Self> {
        let mut len = [0; 8];
        file.fill(&mut len)?;
        let header = u64::from_le_bytes(len);
        if header > HEADER_MAX {
            return Err(file.wrong("its header is too long"));
        }
        let mut json = vec![0; header as usize];
        file.fill(&mut json)?;
        let entries = serde_json::from_slice(&json).and_then(|mut entries: Map<String, Value>| {
            entries.remove("__metadata__");
            entries.into_iter().map(|(name, entry)| Ok((name, Entry::deserialize(entry)?))).collect()
        });
        let mut entries: Vec<_> = entries.map_err(|_| file.wrong("its header is none"))?;
        entries.sort_by_key(|(_, entry)| entry.data_offsets);

        let mut tensors = HashMap::new();
        // Each tensor begins where the one before ended.
        let mut at = 0;
        let mut buf = vec![0; 64 << 10];
        for (i, (name, Entry { dtype, shape, data_offsets })) in entries.into_iter().enumerate() {
            let len = shape.iter().try_fold(1usize, |len, side| len.checked_mul(*side));
            let len = len.filter(|len| (1..=file.left() / 4).contains(len)).unwrap_or_default();
            // One of no numbers is no part of a model, and would have rows of no width.
            if dtype != "F32" || len == 0 || data_offsets != [at, at + 4 * len as u64] {
                return Err(file.wrong(&format!("its tensor {i} is not what its shape says")));
            }
            at += 4 * len as u64;
            let mut numbers = Vec::with_capacity(len);
            while numbers.len() < len {
                let (part, _) = buf.split_at_mut((4 * (len - numbers.len())).min(64 << 10));
                file.fill(part)?;
                numbers.extend(part.as_chunks().0.iter().map(|bytes| f32::from_le_bytes(*bytes)));
            }
            tensors.insert(name, (shape, numbers));
        }
        file.finish()?;
        Ok(Self(tensors))
    }

    /// A tensor's first side: its rows, or for one of a single row how wide that is.
    pub fn len(&self, name: &str) -> io::Result<usize> {
        let first = self.0.get(name).and_then(|(shape, _)| shape.first());
        first.copied().ok_or_else(|| wrong(format!("no tensor {name}")))
    }

    /// Takes a tensor, which must have that shape, as rows of its last dimension.
    pub fn rows(&mut self, name: &str, shape: &[usize]) -> io::Result<Rows> {
        match self.0.remove(name) {
            Some((is, numbers)) if is == shape => Ok(Rows::new(shape.last().copied().unwrap_or(1), numbers)),
            Some((is, _)) => Err(wrong(format!("{name} is {is:?} and not {shape:?}"))),
            None => Err(wrong(format!("no tensor {name}"))),
        }
    }

    /// The tensor, if the model has it.
    pub fn maybe(&mut self, name: &str, shape: &[usize]) -> io::Result<Option<Rows>> {
        self.0.contains_key(name).then(|| self.rows(name, shape)).transpose()
    }

    /// The linear layer `name`: its weights, and its constants if the model has them.
    pub fn linear(&mut self, name: &str, outputs: usize, inputs: usize) -> io::Result<Linear> {
        let weights = self.rows(&format!("{name}.weight"), &[outputs, inputs])?;
        Ok(Linear::new(weights, self.maybe(&format!("{name}.bias"), &[outputs])?))
    }

    /// The norm whose scales are the tensor `name`, with `plus` added to each: the encoder's
    /// are kept less 1.
    pub fn norm(&mut self, name: &str, width: usize, plus: f32) -> io::Result<Norm> {
        Ok(Norm::new(self.rows(name, &[width])?.map(|scale| scale + plus)))
    }

    pub fn attention(&mut self, name: &str, width: usize) -> io::Result<Attention> {
        if !width.is_multiple_of(HEADS) {
            return Err(wrong(format!("{name} does not divide into its parts")));
        }
        let mut linear = |part| self.linear(&format!("{name}.{part}_proj"), width, width);
        Ok(Attention { query: linear("q")?, key: linear("k")?, value: linear("v")?, output: linear("o")? })
    }

    /// Fails if a tensor was not taken: it is then of a model with more in it than is computed
    /// here, such as more layers.
    pub fn all_taken(&self) -> io::Result<()> {
        match self.0.keys().next() {
            Some(name) => Err(wrong(format!("a tensor of another kind of model, {name}"))),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake;
    use serde_json::json;

    fn read(bytes: &[u8]) -> io::Result<Weights> {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("model");
        Weights::read(fake::pinned(&path, bytes).open(&path)?)
    }

    #[test]
    fn a_tensor_comes_as_rows_of_its_last_dimension() {
        let numbers: Vec<f32> = (0..40_000).map(|n| n as f32).collect();
        let tensors = [("one", vec![]), ("many", vec![100, 4, 100])].map(|(name, shape): (_, Vec<usize>)| {
            let len = shape.iter().product();
            (name.to_owned(), (shape, numbers[..len].to_vec()))
        });
        let mut weights = read(&fake::safetensors(&tensors.into())).unwrap();
        assert_eq!(weights.len("many").unwrap(), 100);
        let many = weights.rows("many", &[100, 4, 100]).unwrap();
        assert_eq!((many.len(), many.width()), (400, 100));
        assert!(many.iter().flatten().eq(&numbers));
        assert!(weights.all_taken().is_err());
        assert_eq!(weights.rows("one", &[]).unwrap().len(), 1);
        assert!(weights.all_taken().is_ok());
        assert!(weights.rows("none", &[]).is_err());
        assert!(weights.maybe("none", &[]).unwrap().is_none());
    }

    #[test]
    fn a_file_that_contradicts_itself_is_refused() {
        assert!(read(&[1, 2, 3]).is_err());
        assert!(read(&u64::MAX.to_le_bytes()).is_err());
        assert!(read(&(HEADER_MAX + 1).to_le_bytes()).is_err());
        assert!(read(&[9, 0, 0, 0, 0, 0, 0, 0, b'{', b'}']).is_err(), "shorter than its header");
        assert!(read(&[2, 0, 0, 0, 0, 0, 0, 0, b'{', b'{']).is_err());
        let entry = |dtype, shape: &[u64], offsets: &[u64]| {
            let entry = json!({ "dtype": dtype, "shape": shape, "data_offsets": offsets });
            read(&fake::file(&json!({ "x": entry, "__metadata__": {} }), &[0; 16])).is_ok()
        };
        assert!(entry("F32", &[2, 2], &[0, 16]));
        assert!(!entry("F16", &[2, 2], &[0, 16]));
        assert!(!entry("F32", &[2, 3], &[0, 16]));
        assert!(!entry("F32", &[2, 3], &[0, 24]), "past the end");
        assert!(!entry("F32", &[2, 2], &[16, 0]));
        assert!(!entry("F32", &[4, 0], &[0, 0]));
        for sides in [[1 << 62, 4], [1 << 62, 1], [u64::MAX, u64::MAX]] {
            assert!(!entry("F32", &sides, &[0, 16]), "more than there are numbers for");
            assert!(!entry("F32", &sides, &[16, 0]), "and backwards");
        }
        assert!(!entry("F32", &[2, 2], &[0]));
        assert!(!entry("F32", &[1, 2], &[8, 16]), "a gap before it");
        assert!(!entry("F32", &[1, 2], &[0, 8]), "a rest behind it, which is not hashed");
    }
}
