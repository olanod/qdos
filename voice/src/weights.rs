//! A model's numbers, read from its safetensors file one tensor at a time, so that no
//! more than one is in memory twice.
//!
//! The file: the length of its header in eight bytes, the header, which is JSON and
//! gives each tensor's type, shape and place, and then the numbers.

use std::{fs::File, io, os::unix::fs::FileExt};

use serde::Deserialize;
use serde_json::{Map, Value};

use crate::maths::{Attention, Linear, Norm, Rows};

/// The longest header read: those of the models have 20 KB.
const HEADER_MAX: u64 = 1 << 20;

pub struct Weights {
    file: File,
    /// Where the numbers begin, and their length, in bytes.
    data: u64,
    len: u64,
    /// The header's entries that are not read yet. Not all are tensors: `__metadata__`, in some
    /// files, is made of other fields.
    tensors: Map<String, Value>,
}

#[derive(Deserialize)]
struct Entry {
    dtype: String,
    shape: Vec<usize>,
    data_offsets: [u64; 2],
}

fn wrong(what: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.into())
}

impl Weights {
    pub fn read(file: File) -> io::Result<Self> {
        let mut len = [0; 8];
        file.read_exact_at(&mut len, 0)?;
        let header = u64::from_le_bytes(len);
        if header > HEADER_MAX {
            return Err(wrong(format!("a header of {header} bytes")));
        }
        let mut json = vec![0; header as usize];
        file.read_exact_at(&mut json, 8)?;
        let data = 8 + header;
        let len = file.metadata()?.len().saturating_sub(data);
        Ok(Self { file, data, len, tensors: serde_json::from_slice(&json)? })
    }

    /// A tensor as rows, of its last dimension. Each can be read once.
    pub fn rows(&mut self, name: &str) -> io::Result<Rows> {
        let entry = self.tensors.remove(name).ok_or_else(|| wrong(format!("no tensor {name}")))?;
        let Entry { dtype, shape, data_offsets: [from, to] } = Entry::deserialize(entry)?;
        let bytes = shape.iter().try_fold(4u64, |n, side| n.checked_mul(*side as u64));
        // An empty one is no part of a model, and would have rows of no width.
        if dtype != "F32" || from == to || to > self.len || to.checked_sub(from) != bytes {
            return Err(wrong(format!("{name} is not what its shape says")));
        }
        let mut floats = Vec::with_capacity((to - from) as usize / 4);
        let mut buf = [0; 64 << 10];
        for at in (from..to).step_by(buf.len()) {
            let (chunk, _) = buf.split_at_mut((to - at).min(64 << 10) as usize);
            self.file.read_exact_at(chunk, self.data + at)?;
            floats.extend(chunk.as_chunks().0.iter().map(|bytes| f32::from_le_bytes(*bytes)));
        }
        Ok(Rows::new(shape.last().copied().unwrap_or(1), floats))
    }

    /// The tensor, if the model has it.
    pub fn maybe(&mut self, name: &str) -> io::Result<Option<Rows>> {
        self.tensors.contains_key(name).then(|| self.rows(name)).transpose()
    }

    /// The linear layer `name`: its weights, and its constants if the model has them.
    pub fn linear(&mut self, name: &str) -> io::Result<Linear> {
        Ok(Linear::new(self.rows(&format!("{name}.weight"))?, self.maybe(&format!("{name}.bias"))?))
    }

    /// The norm whose scales are the tensor `name`, with `plus` added to each: the encoder's
    /// are kept less 1.
    pub fn norm(&mut self, name: &str, plus: f32) -> io::Result<Norm> {
        Ok(Norm::new(self.rows(name)?.map(|scale| scale + plus)))
    }

    pub fn attention(&mut self, name: &str) -> io::Result<Attention> {
        let mut linear = |part| self.linear(&format!("{name}.{part}_proj"));
        Ok(Attention { query: linear("q")?, key: linear("k")?, value: linear("v")?, output: linear("o")? })
    }

    /// Fails if a tensor was not read: it is then of a model with more in it than is computed
    /// here, such as more layers.
    pub fn all_read(&self) -> io::Result<()> {
        match self.tensors.keys().find(|name| *name != "__metadata__") {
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
    use std::io::Write;

    fn read(bytes: &[u8]) -> io::Result<Weights> {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(bytes).unwrap();
        Weights::read(file)
    }

    #[test]
    fn a_tensor_comes_as_rows_of_its_last_dimension() {
        let numbers: Vec<f32> = (0..40_000).map(|n| n as f32).collect();
        let tensors = [("one", vec![]), ("many", vec![100, 4, 100])].map(|(name, shape): (_, Vec<usize>)| {
            let len = shape.iter().product();
            (name.to_owned(), (shape, numbers[..len].to_vec()))
        });
        let mut weights = read(&fake::safetensors(&tensors.into())).unwrap();
        let many = weights.rows("many").unwrap();
        assert_eq!((many.len(), many.width()), (400, 100));
        assert!(many.iter().flatten().eq(&numbers));
        assert!(weights.all_read().is_err());
        assert_eq!(weights.rows("one").unwrap().len(), 1);
        assert!(weights.all_read().is_ok());
        assert!(weights.rows("none").is_err());
        assert!(weights.maybe("none").unwrap().is_none());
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
            let header = json!({ "x": entry, "__metadata__": {} });
            read(&fake::file(&header, &[0; 16])).unwrap().rows("x").is_ok()
        };
        assert!(entry("F32", &[2, 2], &[0, 16]));
        assert!(!entry("F16", &[2, 2], &[0, 16]));
        assert!(!entry("F32", &[2, 3], &[0, 16]));
        assert!(!entry("F32", &[2, 3], &[0, 24]), "past the end");
        assert!(!entry("F32", &[2, 2], &[16, 0]));
        assert!(!entry("F32", &[4, 0], &[0, 0]));
        assert!(!entry("F32", &[1 << 62, 4], &[0, 16]), "more than there are numbers for");
        assert!(!entry("F32", &[2, 2], &[0]));
    }
}
