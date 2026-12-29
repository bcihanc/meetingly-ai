//! What the recording session needs from a transcription engine (on-device or cloud), and the event it gets back.

use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::Duration;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptEvent {
    pub text: String,
    pub is_final: bool,
    /// The engine detected the end of an utterance (a pause).
    pub speech_final: bool,
    pub confidence: f64,
    pub speaker: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    /// Where a finished sentence begins and ends, in ms of sound. The engine counts from the first sound that it was
    /// given, and the session hands the event on with the times of its own clock. None when the engine does not tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<f64>,
}

/// What a finished sentence of the other side sounds like, as 16 kHz mono from -1 to 1. Its times are those of the sentence
/// in `TranscriptEvent`, which can come later or, when nobody has said anything, never.
pub struct Voice {
    pub from: f64,
    pub to: f64,
    pub sound: Vec<f32>,
}

pub enum SocketEvent {
    Transcript(TranscriptEvent),
    /// Only from an engine that was asked for it.
    Voice(Voice),
    Error(String),
    /// Percent of the speech model downloaded (first use only).
    Progress(u8),
    /// The engine is far behind the sound, because the computer is busy, or it has caught up.
    Late(bool),
    Close { code: i32, reason: String, by_us: bool },
}

pub type SocketSink = Arc<dyn Fn(SocketEvent) + Send + Sync>;

#[async_trait::async_trait]
pub trait TranscriptionSocket: Send + Sync {
    fn is_open(&self) -> bool;
    /// Takes the capture's stereo stream (left = microphone, right = system audio) and transcribes each side.
    fn stereo(&self) -> bool;
    async fn connect(&self) -> Result<(), String>;
    fn send_audio(&self, pcm16: &[u8]);
    /// No more speech comes: the engine finishes the sentences it is in the middle of, and writes again what waits for
    /// that. Returns when nothing is left, when it is closed, or after `limit`. Audio sent after this call is ignored.
    /// By default an engine has nothing to finish.
    async fn finish_speech(&self, _limit: Duration) {}
    /// Somebody is speaking, or a sentence is still being written, for which there are no words yet. Only an engine that
    /// finds speech by its sound can tell.
    fn hears_speech(&self) -> bool {
        false
    }
    /// Hands on at once anything finished but still being worked on (on-device: utterances in their second pass).
    fn flush(&self) {}
    /// Hands on the words of each side's unfinished sentence as final text, which ends where the sound that the engine was
    /// given does, and forgets them. Only right before `close`, after `flush`: what the engine still says about these
    /// words is ignored.
    fn hand_on_live(&self) {}
    fn close(&self);
}
