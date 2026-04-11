//! Pluggable speech engine traits.
//!
//! Implementations can be local (Whisper.cpp, Piper) or API-based
//! (cloud STT/TTS). The system daemon holds a `Box<dyn SpeechToText>`
//! and `Box<dyn TextToSpeech>` and routes requests to them.

use std::io;

/// Speech-to-text engine.
#[allow(async_fn_in_trait)]
pub trait SpeechToText: Send + Sync {
    /// Transcribe a buffer of audio samples to text.
    /// `samples` are signed 16-bit PCM at `sample_rate` Hz, mono.
    async fn transcribe(&self, samples: &[i16], sample_rate: u32) -> io::Result<String>;
}

/// Text-to-speech engine.
#[allow(async_fn_in_trait)]
pub trait TextToSpeech: Send + Sync {
    /// Synthesize text to signed 16-bit PCM audio.
    /// Returns (samples, sample_rate).
    async fn synthesize(&self, text: &str) -> io::Result<(Vec<i16>, u32)>;
}
