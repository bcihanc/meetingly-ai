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
//!   compares it with the voices of the other files: alone: { audioMs, ms, alike: [[file, voice, similarity]] }
//!   PEOPLE_BENCH_REMEMBER=1 also makes the voice of each person as "Remember this voice" does, and compares it with the
//!   voices of the other files: remembered: [[voice, { audioMs, ms, alike: as above }]]
//!   PEOPLE_BENCH_TEXT=tr also writes the sentences with the app's second model for that language and gives each its person,
//!   once whole and once cut where the person changes: lines: { whole: [[from, to, voice, text]], cut: [the same] }.
//!   There is no live text here, so a sentence that the app would leave as the live model wrote it is missing.
//! It writes no voice print: that is sensitive personal data.

use crate::asr::engine::OfflineModel;
use crate::asr::speech_gate::{GateEvent, SpeechGate, FRAME};
use crate::asr_model::{refine_model_for, SetModel, PEOPLE_MODEL};
use crate::asr_spike::read_wav_mono16;
use crate::cut_sentences;
use crate::local_asr::uses_refined;
use crate::meetings::{Meeting, Segment};
use crate::people::sound_of;
use crate::people_worker::{alike, is_possible, Ear, PeopleWorker, Voices};
use crate::who_spoke::{alone, tell_apart};
use serde_json::{json, Value};
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

const LONG_ENOUGH: usize = 16_000;

/// A sentence of one side, in samples.
struct Sentence {
    audio: Range<usize>,
    /// Without the sound around it.
    spoken: Range<usize>,
    clear: bool,
}

fn sentences(sound: &[f32]) -> Vec<Sentence> {
    let (mut gate, mut out) = (SpeechGate::default(), vec![]);
    for frame in sound.chunks(FRAME) {
        if let GateEvent::Ended { audio } = gate.push(frame) {
            out.push(Sentence { audio, spoken: gate.spoken(), clear: gate.was_clear() });
        }
    }
    if let GateEvent::Ended { audio } = gate.finish() {
        out.push(Sentence { audio, spoken: gate.spoken(), clear: gate.was_clear() });
    }
    out
}

/// The lines that the app makes of a recording, whole and cut.
fn written(model: &mut OfflineModel, language: &str, r: &Recording) -> Result<Value, String> {
    let ms = |samples: usize| samples as f64 / 16.0;
    let mut transcript = vec![];
    for s in sentences(&r.sound) {
        let sound = &r.sound[s.audio.start..s.audio.end.min(r.sound.len())];
        let text = model.run(sound, language)?;
        if model.was_guessing() || !uses_refined(language, "", &text, ms(sound.len()) as u32, s.clear) {
            continue;
        }
        transcript.push(Segment { text, channel: Some("them".into()), from: Some(ms(s.spoken.start)), to: Some(ms(s.spoken.end)), ..Default::default() });
    }
    let whole = Meeting { transcript, ..Default::default() };
    let mut cut = whole.clone();
    cut_sentences::cut(&mut cut, &r.voices.turns);
    let lines = |mut m: Meeting| {
        let numbers = tell_apart(&mut m, &r.voices);
        let voice = |s: &Segment| s.speaker.and_then(|number| numbers.iter().position(|n| *n == Some(number)));
        m.transcript.iter().map(|s| json!([s.from, s.to, voice(s), s.text])).collect::<Vec<_>>()
    };
    Ok(json!({ "whole": lines(whole), "cut": lines(cut) }))
}

/// The voices that the app would save of the people in a recording.
async fn remembered(ear: &dyn Ear, own: usize, recordings: &[Recording]) -> Value {
    let r = &recordings[own];
    let ms = |samples: usize| samples as f64 / 16.0;
    let sentence = |s: Sentence| Segment { text: "…".into(), channel: Some("them".into()), from: Some(ms(s.spoken.start)), to: Some(ms(s.spoken.end)), ..Default::default() };
    let mut m = Meeting { transcript: sentences(&r.sound).into_iter().map(sentence).collect(), ..Default::default() };
    let numbers = tell_apart(&mut m, &r.voices);
    let mut out = vec![];
    for (voice, number) in numbers.into_iter().enumerate().filter_map(|(voice, number)| Some((voice, number?))) {
        let sound = sound_of(&r.sound, &alone(&m, number));
        if !sound.is_empty() {
            out.push(json!([voice, by_itself(ear, &sound, own, recordings).await]));
        }
    }
    json!(out)
}

/// The app's second model for this language, on the part of the computer that the app takes.
fn second_model(models: &Path, language: &str) -> Result<OfflineModel, String> {
    let refine = refine_model_for(language).ok_or("the app has no second model for this language")?;
    let lib = Path::new(env!("CARGO_MANIFEST_DIR")).join("../vendor/transcribe").join(crate::app::dev_platform_dir());
    OfflineModel::load(&lib, &models.join(refine.model.file), 3, refine.backend)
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

/// One sound against the voices of all recordings but its own.
async fn by_itself(ear: &dyn Ear, sound: &[f32], own: usize, recordings: &[Recording]) -> Value {
    let started = Instant::now();
    let Ok(Some(print)) = ear.print(sound.to_vec()).await else { return Value::Null };
    let ms = started.elapsed().as_millis() as u64;
    let others = recordings.iter().enumerate().filter(|(file, _)| *file != own);
    let alike: Vec<Value> = others.flat_map(|(file, r)| r.voices.prints.iter().enumerate().map(move |(voice, p)| (file, voice, p))).map(|(file, voice, p)| json!([file, voice, alike(&print, p)])).collect();
    json!({ "audioMs": sound.len() / 16, "ms": ms, "alike": alike })
}

async fn measure(models: &Path, paths: &[String]) -> Result<(), String> {
    let model = Arc::new(SetModel::new(models, &PEOPLE_MODEL));
    model.ensure(|percent| eprintln!("model {percent}%")).await?;
    let ear = PeopleWorker::new(model);
    let mut recordings = vec![];
    for path in paths {
        recordings.push(listen(&ear, path).await.map_err(|e| format!("{path}: {e}"))?);
    }
    let language = std::env::var("PEOPLE_BENCH_TEXT").ok();
    let mut writer = language.as_deref().map(|language| second_model(models, language)).transpose()?;
    let each_alone = std::env::var("PEOPLE_BENCH_ALONE").as_deref() == Ok("1");
    for (file, r) in recordings.iter().enumerate() {
        let mut lines = vec![];
        for Sentence { audio, clear, .. } in sentences(&r.sound) {
            let (from, to) = (audio.start as f64 / 16.0, audio.end as f64 / 16.0);
            let speaking = r.voices.speaking(from, to);
            let speech: f64 = speaking.iter().map(|(_, ms)| ms).sum();
            let voices: Vec<Value> = speaking.iter().map(|(voice, ms)| json!([voice, ms.round(), (ms / speech * 1000.0).round() / 1000.0])).collect();
            let mut line = json!({ "from": from, "to": to, "clear": clear, "voices": voices });
            if each_alone && audio.len() >= LONG_ENOUGH {
                line["alone"] = by_itself(&ear, &r.sound[audio.start..audio.end.min(r.sound.len())], file, &recordings).await;
            }
            lines.push(line);
        }
        let turns: Vec<Value> = r.voices.turns.iter().map(|t| json!([t.from.round(), t.to.round(), t.voice])).collect();
        let mut line = json!({ "file": r.path, "audioMs": r.sound.len() / 16, "ms": r.ms, "turns": turns, "sentences": lines });
        if std::env::var("PEOPLE_BENCH_REMEMBER").as_deref() == Ok("1") {
            line["remembered"] = remembered(&ear, file, &recordings).await;
        }
        if let (Some(writer), Some(language)) = (writer.as_mut(), &language) {
            line["lines"] = written(writer, language, r)?;
        }
        println!("{line}");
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
