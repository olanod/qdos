//! Tests for Source and Sink trait implementations using in-memory types.

use conduits::{Result, Sink, Source};

/// An in-memory source that yields frames from a pre-filled buffer.
/// Useful for testing pipelines without hardware.
struct MemSource {
    data: Vec<i16>,
    cursor: usize,
    block: usize,
}

impl MemSource {
    fn new(data: Vec<i16>, block_size: usize) -> Self {
        MemSource {
            data,
            cursor: 0,
            block: block_size,
        }
    }
}

impl Source for MemSource {
    type Frame = i16;

    async fn read(&mut self, buf: &mut [i16]) -> Result<usize> {
        let remaining = &self.data[self.cursor..];
        let n = buf.len().min(remaining.len());
        buf[..n].copy_from_slice(&remaining[..n]);
        self.cursor += n;
        Ok(n)
    }

    fn block_size(&self) -> usize {
        self.block
    }
}

/// An in-memory sink that collects written frames.
struct MemSink {
    collected: Vec<f32>,
}

impl MemSink {
    fn new() -> Self {
        MemSink {
            collected: Vec::new(),
        }
    }
}

impl Sink for MemSink {
    type Frame = f32;

    async fn write(&mut self, buf: &[f32]) -> Result<usize> {
        self.collected.extend_from_slice(buf);
        Ok(buf.len())
    }
}

#[tokio::test]
async fn source_read_all() {
    let data: Vec<i16> = (0..100).collect();
    let mut src = MemSource::new(data.clone(), 10);
    let mut out = Vec::new();

    loop {
        let mut buf = [0i16; 10];
        let n = src.read(&mut buf).await.unwrap();
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
    }

    assert_eq!(out, data);
}

#[tokio::test]
async fn sink_collects_all() {
    let mut sink = MemSink::new();
    let frames: Vec<f32> = (0..50).map(|i| i as f32 * 0.1).collect();

    for chunk in frames.chunks(10) {
        let n = sink.write(chunk).await.unwrap();
        assert_eq!(n, chunk.len());
    }

    assert_eq!(sink.collected.len(), 50);
    assert!((sink.collected[10] - 1.0).abs() < f32::EPSILON);
}

#[tokio::test]
async fn source_block_size() {
    let src = MemSource::new(vec![0; 100], 25);
    assert_eq!(src.block_size(), 25);
}

/// Pipe a source into a ring buffer, consume from the other side.
/// Tests the full Source → RingProducer → RingConsumer flow.
#[tokio::test]
async fn source_to_ring_buffer() {
    use conduits::stream::ring::{RingConsumer, RingProducer};

    let data: Vec<i16> = (0..40).collect();
    let mut src = MemSource::new(data, 10);

    // 10 frames × 2 bytes each = 20 bytes per slot
    let frame_bytes = 10 * core::mem::size_of::<i16>();
    let producer = RingProducer::new(4, frame_bytes).unwrap();
    let mut consumer = RingConsumer::from_fd(producer.fd(), 4, frame_bytes).unwrap();

    // Read blocks from source, push as bytes into ring buffer
    let mut buf = [0i16; 10];
    for _ in 0..4 {
        let n = src.read(&mut buf).await.unwrap();
        assert_eq!(n, 10);
        let bytes: &[u8] = unsafe {
            core::slice::from_raw_parts(buf.as_ptr() as *const u8, n * core::mem::size_of::<i16>())
        };
        producer.push(bytes);
    }

    // Consumer gets the latest frame (the 4th block: values 30..40)
    let (frame_data, seq) = consumer.latest().unwrap();
    assert_eq!(seq, 4);
    let samples: &[i16] =
        unsafe { core::slice::from_raw_parts(frame_data.as_ptr() as *const i16, 10) };
    assert_eq!(samples[0], 30);
    assert_eq!(samples[9], 39);
}
