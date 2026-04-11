//! Speech-to-text and text-to-speech wire types.

use rkyv::{Archive, Deserialize, Serialize};

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Request {
    /// Start listening for speech on the default capture device.
    Listen,
    /// Stop listening.
    StopListening,
    /// Speak the given text through the default playback device.
    Speak { text: String },
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Response {
    Ok,
    Error(String),
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Event {
    /// Speech was transcribed to text.
    Transcribed { text: String },
    /// TTS finished speaking.
    SpeakingDone,
    /// Listening started.
    Listening,
    /// Listening stopped.
    Stopped,
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Msg {
    Request(Request),
    Response(Response),
    Event(Event),
}
