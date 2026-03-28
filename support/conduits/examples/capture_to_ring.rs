//! Example: capture audio from ALSA and push into a shared ring buffer.
//!
//! Demonstrates the end-to-end flow:
//! 1. Open an audio capture device (card 0, device 0)
//! 2. Create a shared ring buffer
//! 3. Read audio frames and push them into the ring
//! 4. A consumer reads the latest frames (simulating an aipe)
//!
//! Requires a real audio capture device. Run with:
//!   cargo run -p conduits --example capture_to_ring
//!
//! Press Ctrl+C to stop.

use conduits::{
    audio::{AudioConfig, AudioSource},
    buffer::{RingConsumer, RingProducer},
    Source,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cfg = AudioConfig::speech(); // 16kHz mono i16
    let mut source: AudioSource<i16> = AudioSource::open(0, 0, cfg)?;

    let block = source.block_size(); // samples per period
    let frame_bytes = block * std::mem::size_of::<i16>();

    // Ring buffer: 8 slots, each holding one period of audio
    let producer = RingProducer::new(8, frame_bytes)?;
    let mut consumer = RingConsumer::from_fd(producer.fd(), 8, frame_bytes)?;

    println!("Capturing audio: 16kHz mono, block_size={block} samples ({frame_bytes} bytes)");
    println!("Ring buffer: 8 slots × {frame_bytes} bytes");
    println!("Press Ctrl+C to stop.\n");

    let mut buf = vec![0i16; block];
    let mut total_frames = 0u64;

    // Simple blocking loop — in production this would be
    // a tokio task with AsyncFd for readiness.
    loop {
        let n = pollster::block_on(source.read(&mut buf))?;
        total_frames += n as u64;

        // Push raw bytes into ring buffer
        let bytes = unsafe {
            std::slice::from_raw_parts(
                buf.as_ptr() as *const u8,
                n * std::mem::size_of::<i16>(),
            )
        };
        let seq = producer.push(bytes);

        // Consumer reads (simulating an aipe on the other side)
        if let Some((data, consumer_seq)) = consumer.latest() {
            let peak = data
                .chunks_exact(2)
                .map(|c| i16::from_ne_bytes([c[0], c[1]]).unsigned_abs())
                .max()
                .unwrap_or(0);

            let bar_len = (peak as usize * 40) / i16::MAX as usize;
            let bar: String = "█".repeat(bar_len);

            if seq % 30 == 0 {
                println!(
                    "seq={consumer_seq:>6} frames={total_frames:>8} peak={peak:>5} |{bar}"
                );
            }
        }

        let dropped = consumer.dropped();
        if dropped > 0 {
            eprintln!("  warning: consumer dropped {dropped} frames");
        }
    }
}
