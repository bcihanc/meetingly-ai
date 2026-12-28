//! Measures how well people are told apart (people_worker.rs) in recordings, WAV with 16 kHz mono 16-bit. The results are
//! in docs/turkish-speakers.md, and scripts/turkish-speech/speakers.py makes the recordings and scores the output.
//!   MEETINGLY_MODEL_DIR=<folder> meetingly --people-bench <wav>...
//! The models are downloaded into that folder when they are not in it. Each recording is cut into sentences by the app's
//! own gate (asr/speech_gate.rs). In a meeting live words that rest can end a sentence a little sooner. One JSON line per
//! file, times in ms:
//!   { file, audioMs, ms, turns: [[from, to, voice]], sentences: [{ from, to, clear, voices: [[voice, ms, share]] }] }
//! and one with how alike the voices of any two files are, which are numbered as in the command:
//!   { alike: [[file, voice, file, voice, similarity]] }
//!   PEOPLE_BENCH_ALONE=1 also listens to each sentence of at least 1 s by itself, as in a meeting with saved people, and
//!   compares it with the voices of the other files: alone: { ms, alike: [[file, voice, similarity]] }
//! It writes no voice print: that is sensitive personal data.

use crate::asr::speech_gate::{GateEvent, SpeechGate, FRAME};
use crate::asr_model::{SetModel, PEOPLE_MODEL};
use crate::asr_spike::read_wav_mono16;
use crate::people_worker::{alike, is_possible, Ear, PeopleWorker, Voices};
use serde_json::{json, Value};
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

const LONG_ENOUGH: usize = 16_000;

/// The sentences of one side, and whether their speech is clear.
fn sentences(sound: &[f32]) -> Vec<(Range<usize>, bool)> {
    let (mut gate, mut out) = (SpeechGate::default(), vec![]);
    for frame in sound.chunks(FRAME) {
        if let GateEvent::Ended { audio } = gate.push(frame) {
            out.push((audio, gate.was_clear()));
        }
    }
    if let GateEvent::Ended { audio } = gate.finish() {
        out.push((audio, gate.was_clear()));
    }
    out
}

struct Recording {
    path: String,
    sound: Vec<f32>,
    voices: Voices,
    ms: u64,
}

async fn listen(ear: &dyn Ear, path: &str) -> Result<Recording, String> {
    let sound: Vec<f32> = read_wav_mono16(path)?.into_iter().map(|x| x as f32 / 32768.0).collect();
    let started = Instant::now();
    let voices = ear.people(sound.clone()).await?;
    Ok(Recording { path: path.into(), sound, voices, ms: started.elapsed().as_millis() as u64 })
}

/// A sentence by itself against the voices of all recordings but its own.
async fn alone(ear: &dyn Ear, sound: &[f32], own: usize, recordings: &[Recording]) -> Value {
    let started = Instant::now();
    let Ok(print) = ear.print(sound.to_vec()).await else { return Value::Null };
    let ms = started.elapsed().as_millis() as u64;
    let others = recordings.iter().enumerate().filter(|(file, _)| *file != own);
    let alike: Vec<Value> = others.flat_map(|(file, r)| r.voices.prints.iter().enumerate().map(move |(voice, p)| (file, voice, p))).map(|(file, voice, p)| json!([file, voice, alike(&print, p)])).collect();
    json!({ "ms": ms, "alike": alike })
}

async fn measure(models: &Path, paths: &[String]) -> Result<(), String> {
    let model = Arc::new(SetModel::new(models, &PEOPLE_MODEL));
    model.ensure(|percent| eprintln!("model {percent}%")).await?;
    let ear = PeopleWorker::new(model);
    let mut recordings = vec![];
    for path in paths {
        recordings.push(listen(&ear, path).await.map_err(|e| format!("{path}: {e}"))?);
    }
    let each_alone = std::env::var("PEOPLE_BENCH_ALONE").as_deref() == Ok("1");
    for (file, r) in recordings.iter().enumerate() {
        let mut lines = vec![];
        for (audio, clear) in sentences(&r.sound) {
            let (from, to) = (audio.start as f64 / 16.0, audio.end as f64 / 16.0);
            let speaking = r.voices.speaking(from, to);
            let speech: f64 = speaking.iter().map(|(_, ms)| ms).sum();
            let voices: Vec<Value> = speaking.iter().map(|(voice, ms)| json!([voice, ms.round(), (ms / speech * 1000.0).round() / 1000.0])).collect();
            let mut line = json!({ "from": from, "to": to, "clear": clear, "voices": voices });
            if each_alone && audio.len() >= LONG_ENOUGH {
                line["alone"] = alone(&ear, &r.sound[audio.start..audio.end.min(r.sound.len())], file, &recordings).await;
            }
            lines.push(line);
        }
        let turns: Vec<Value> = r.voices.turns.iter().map(|t| json!([t.from.round(), t.to.round(), t.voice])).collect();
        println!("{}", json!({ "file": r.path, "audioMs": r.sound.len() / 16, "ms": r.ms, "turns": turns, "sentences": lines }));
    }
    let mut pairs = vec![];
    for (a, first) in recordings.iter().enumerate() {
        for (b, second) in recordings.iter().enumerate().skip(a + 1) {
            for (v, one) in first.voices.prints.iter().enumerate() {
                pairs.extend(second.voices.prints.iter().enumerate().map(|(w, other)| json!([a, v, b, w, alike(one, other)])));
            }
        }
    }
    println!("{}", json!({ "alike": pairs }));
    Ok(())
}

pub fn run(paths: &[String]) -> Result<(), String> {
    if paths.is_empty() {
        return Err("usage: --people-bench <wav>...".into());
    }
    if !is_possible() {
        return Err("it needs a Mac with an Apple chip and macOS 15".into());
    }
    // Never the real profile without being asked.
    let models = std::env::var("MEETINGLY_MODEL_DIR").map_err(|_| "MEETINGLY_MODEL_DIR names no folder for the models")?;
    tauri::async_runtime::block_on(measure(Path::new(&models), paths))
}
