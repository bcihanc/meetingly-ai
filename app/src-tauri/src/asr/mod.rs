//! On-device transcription. The model runs in a child process (this same executable started with `--asr-worker`),
//! so inference never blocks the app and a native crash cannot take it down, as the Electron utility process did.
//! Port of electron/asr-worker.ts.
//!
//! Parent → worker, framed on stdin: one byte type, a little-endian u32 length, then the payload.
//!   1 start         JSON { libDir, modelPath, language, threads, keepAudio, bySound, voices? }
//!   2 audio         16 kHz stereo signed 16-bit, interleaved: left = microphone (you), right = system audio (them)
//!   3 stop
//!   4 start-refine  JSON { libDir, modelPath, threads, backend }   (the second pass, in a worker of its own)
//!   5 refine        u32 id, u8 language length, language, then 16 kHz mono 16-bit PCM
//!   6 finish        no more speech comes: the live worker ends the open sentences, and ignores audio from here on
//! Worker → parent: one JSON object per line on stdout:
//!   {"type":"ready"} | {"type":"partial","channel","text","heard"}
//!   {"type":"final","channel","text","speechFinal","from","to","audio"?,"clear"?}
//!   {"type":"speaking","channel","from"} only with bySound: somebody has begun to speak, and a final follows
//!   {"type":"finished"} after the finals that `finish` brought out
//!   {"type":"refined","id","text","ms","audioMs"} | {"type":"error","message"} | {"type":"log","message"}
//!   `from` and `to` say where the sentence begins and ends, in ms since the first sample of the first audio frame.
//!   `heard` says how much sound had been taken in when the words were there, counted from the same sample.
//!   `audio` is the utterance (16 kHz mono 16-bit PCM, base64) when keepAudio is on, and with `voices` that of the other side
//!   also without it. With bySound the text of a final is
//!   empty when the live model has heard nothing of it, and `clear` says whether its sound was surely speech. A refined text is empty when the
//!   model failed or was guessing.

pub mod engine;
pub mod ffi;
pub mod history;
pub mod loudness;
pub mod segmenter;
pub mod speech_gate;

use base64::Engine as _;
use segmenter::{Event, Segmenter};
use speech_gate::SpeechGate;
use serde_json::{json, Value};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const FRAME_START: u8 = 1;
pub const FRAME_AUDIO: u8 = 2;
pub const FRAME_STOP: u8 = 3;
pub const FRAME_START_REFINE: u8 = 4;
pub const FRAME_REFINE: u8 = 5;
pub const FRAME_FINISH: u8 = 6;

pub fn write_frame(w: &mut impl Write, kind: u8, payload: &[u8]) -> std::io::Result<()> {
    w.write_all(&[kind])?;
    w.write_all(&(payload.len() as u32).to_le_bytes())?;
    w.write_all(payload)
}

/// The payload of a refine frame.
pub fn refine_payload(id: u32, language: &str, pcm: &[i16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(5 + language.len() + pcm.len() * 2);
    out.extend_from_slice(&id.to_le_bytes());
    out.push(language.len() as u8);
    out.extend_from_slice(language.as_bytes());
    for s in pcm {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

pub(crate) fn read_frame(r: &mut impl Read) -> std::io::Result<Option<(u8, Vec<u8>)>> {
    let mut head = [0u8; 5];
    match r.read_exact(&mut head) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = u32::from_le_bytes([head[1], head[2], head[3], head[4]]) as usize;
    let mut payload = vec![0u8; len];
    r.read_exact(&mut payload)?;
    Ok(Some((head[0], payload)))
}

/// What the app asked for in the start frame, or the processor. MEETINGLY_ASR_BACKEND overrides it for both workers.
fn backend(start: &Value) -> i32 {
    backend_from(std::env::var("MEETINGLY_ASR_BACKEND").ok(), start)
}

fn backend_from(forced: Option<String>, start: &Value) -> i32 {
    forced.and_then(|v| v.parse().ok()).or(start["backend"].as_i64().map(|b| b as i32)).unwrap_or(ffi::BACKEND_CPU)
}

fn cpus() -> i64 {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4) as i64
}

/// The live model works on the processor. The library starts the graphics chip of a Mac for it all the same, and every now
/// and then macOS compiles the code for that chip, which takes 16 s. So the live worker is told that there is none.
fn without_chip(live: bool, forced_backend: Option<String>) -> bool {
    cfg!(target_os = "macos") && live && backend_from(forced_backend, &Value::Null) == ffi::BACKEND_CPU
}

/// The command that starts a worker, `live` for the live model.
pub fn worker_command(exe: &Path, live: bool) -> Command {
    let mut cmd = Command::new(exe);
    cmd.arg("--asr-worker").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    if without_chip(live, std::env::var("MEETINGLY_ASR_BACKEND").ok()) {
        cmd.env("GGML_METAL_DEVICES", "0");
    }
    cmd
}

/// Ends the open sentence of each side, the one that began first before the other. A side that fails does not keep the
/// other from its last words; the first error comes back.
fn finish_sides<E: engine::Engine>(segmenters: &mut [Segmenter<E>], events: &mut Vec<Event>) -> Result<(), String> {
    let mut sides: Vec<_> = segmenters.iter_mut().collect();
    sides.sort_by(|a, b| a.began_ms().total_cmp(&b.began_ms()));
    let results: Vec<_> = sides.into_iter().map(|s| s.finish(events)).collect();
    results.into_iter().collect()
}

/// The next sound of both sides. Here too a side that fails does not cost the other one its sound.
fn hear_sides<E: engine::Engine>(segmenters: &mut [Segmenter<E>], sides: [&[i16]; 2], events: &mut Vec<Event>) -> Result<(), String> {
    let results: Vec<_> = segmenters.iter_mut().zip(sides).map(|(s, pcm)| s.push(pcm, events)).collect();
    results.into_iter().collect()
}

/// Whether the finals of this side have their sound: for the second model, or to recognise a voice of the other side.
fn keeps_audio(start: &Value, channel: u8) -> bool {
    start["keepAudio"] == true || (start["voices"] == true && channel == 1)
}

/// What the parent is told, after so much sound.
fn line(event: Event, heard_ms: usize) -> Value {
    match event {
        Event::Partial { channel, text } => json!({ "type": "partial", "channel": channel, "text": text, "heard": heard_ms }),
        Event::Speaking { channel, from_ms } => json!({ "type": "speaking", "channel": channel, "from": from_ms }),
        Event::Final { channel, text, speech_final, audio, clear, from_ms, to_ms } => {
            let mut v = json!({ "type": "final", "channel": channel, "text": text, "speechFinal": speech_final, "from": from_ms, "to": to_ms });
            if let Some(a) = audio {
                let bytes: Vec<u8> = a.iter().flat_map(|s| s.to_le_bytes()).collect();
                v["audio"] = json!(base64::engine::general_purpose::STANDARD.encode(bytes));
            }
            if let Some(clear) = clear {
                v["clear"] = json!(clear);
            }
            v
        }
    }
}

/// The worker's main loop. Returns when told to stop or when the parent goes away.
pub fn worker_main() {
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let mut out = BufWriter::new(std::io::stdout().lock());
    let post = |out: &mut BufWriter<std::io::StdoutLock>, msg: Value| {
        let _ = writeln!(out, "{msg}");
        let _ = out.flush();
    };
    let mut segmenters: Vec<Segmenter<engine::Stream>> = Vec::new();
    // The model must outlive its streams; kept here, dropped last.
    let mut model: Option<engine::Model> = None;
    let mut offline: Option<engine::OfflineModel> = None;
    let mut events = Vec::new();
    let mut heard = 0;
    let mut finished = false;

    loop {
        let frame = match read_frame(&mut input) {
            Ok(Some(f)) => f,
            _ => break, // parent closed the pipe
        };
        let result: Result<(), String> = (|| {
            match frame.0 {
                FRAME_START => {
                    let started = std::time::Instant::now();
                    let msg: Value = serde_json::from_slice(&frame.1).map_err(|e| e.to_string())?;
                    let threads = msg["threads"].as_i64().unwrap_or(cpus() / 2).clamp(2, 4) as i32;
                    let language = msg["language"].as_str().unwrap_or("en-US").to_string();
                    let keep = msg["keepAudio"] == true;
                    let m = engine::Model::load(&PathBuf::from(msg["libDir"].as_str().unwrap_or_default()), &PathBuf::from(msg["modelPath"].as_str().unwrap_or_default()), &language, threads, backend(&msg))?;
                    let by_sound = msg["bySound"] == true;
                    let side = |channel| -> Result<_, String> {
                        let stream = m.open_stream()?;
                        Ok(if by_sound { Segmenter::by_sound(stream, channel, SpeechGate::default()) } else { Segmenter::with_audio(stream, channel, keeps_audio(&msg, channel)) })
                    };
                    segmenters = vec![side(0)?, side(1)?];
                    model = Some(m);
                    post(&mut out, json!({ "type": "log", "message": format!("model ready in {} ms, {threads} threads, {language}, 2 channels{}{}", started.elapsed().as_millis(), if keep { ", second pass on" } else { "" }, if by_sound { ", sentences cut by sound" } else { "" }) }));
                    post(&mut out, json!({ "type": "ready" }));
                }
                FRAME_START_REFINE => {
                    let started = std::time::Instant::now();
                    let msg: Value = serde_json::from_slice(&frame.1).map_err(|e| e.to_string())?;
                    let threads = msg["threads"].as_i64().unwrap_or(2).clamp(1, 4) as i32;
                    let path = PathBuf::from(msg["modelPath"].as_str().unwrap_or_default());
                    offline = Some(engine::OfflineModel::load(&PathBuf::from(msg["libDir"].as_str().unwrap_or_default()), &path, threads, backend(&msg))?);
                    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    post(&mut out, json!({ "type": "log", "message": format!("second pass ready in {} ms, {threads} threads, {name}", started.elapsed().as_millis()) }));
                    post(&mut out, json!({ "type": "ready" }));
                }
                FRAME_REFINE => {
                    let started = std::time::Instant::now();
                    let p = &frame.1;
                    if p.len() < 5 {
                        return Ok(());
                    }
                    let id = u32::from_le_bytes([p[0], p[1], p[2], p[3]]);
                    let lang_len = p[4] as usize;
                    let language = String::from_utf8_lossy(&p[5..(5 + lang_len).min(p.len())]).into_owned();
                    let pcm: Vec<f32> = p[(5 + lang_len).min(p.len())..].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0).collect();
                    let mut text = match offline.as_mut() {
                        Some(m) if !pcm.is_empty() => m.run(&pcm, &language).unwrap_or_else(|e| {
                            post(&mut out, json!({ "type": "log", "message": format!("second pass failed: {e}") }));
                            String::new()
                        }),
                        _ => String::new(),
                    };
                    if !text.is_empty() && offline.as_ref().is_some_and(|m| m.was_guessing()) {
                        post(&mut out, json!({ "type": "log", "message": "second pass: the model was guessing, so its text is refused" }));
                        text = String::new();
                    }
                    let ms = started.elapsed().as_millis() as u64;
                    post(&mut out, json!({ "type": "refined", "id": id, "text": text, "ms": ms, "audioMs": pcm.len() * 1000 / segmenter::SAMPLE_RATE as usize }));
                }
                FRAME_AUDIO if segmenters.len() == 2 && !finished => {
                    let samples: Vec<i16> = frame.1.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
                    let frames = samples.len() / 2;
                    heard += frames;
                    let left: Vec<i16> = (0..frames).map(|i| samples[2 * i]).collect();
                    let right: Vec<i16> = (0..frames).map(|i| samples[2 * i + 1]).collect();
                    hear_sides(&mut segmenters, [&left, &right], &mut events)?;
                }
                FRAME_FINISH => {
                    finished = true;
                    finish_sides(&mut segmenters, &mut events)?;
                }
                FRAME_STOP => {
                    for s in segmenters.iter_mut() {
                        s.end_utterance(true, &mut events)?;
                    }
                }
                _ => {}
            }
            Ok(())
        })();
        for e in events.drain(..) {
            post(&mut out, line(e, heard / history::SAMPLES_PER_MS));
        }
        if let Err(message) = result {
            post(&mut out, json!({ "type": "error", "message": message }));
        }
        if frame.0 == FRAME_FINISH {
            post(&mut out, json!({ "type": "finished" }));
        }
        if frame.0 == FRAME_STOP {
            if !segmenters.is_empty() {
                let stats: Vec<_> = segmenters.iter().map(|s| s.stats.clone()).collect();
                post(&mut out, json!({ "type": "log", "message": format!("stats {}", serde_json::to_string(&stats).unwrap_or_default()) }));
            }
            break;
        }
    }
    drop(segmenters);
    drop(model);
    drop(offline);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (words, breaks when the sentence ends, has heard something)
    struct Side(&'static str, bool, bool);

    impl engine::Engine for Side {
        fn feed(&mut self, _pcm: &[f32]) -> Result<(), String> {
            self.2 = true;
            Ok(())
        }
        fn finalize(&mut self) -> Result<String, String> {
            if self.1 { Err(format!("{} broke", self.0)) } else { self.text().inspect(|_| self.2 = false) }
        }
        fn text(&mut self) -> Result<String, String> {
            Ok(if self.2 { self.0.into() } else { String::new() })
        }
        fn begin(&mut self) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn a_side_that_breaks_does_not_silence_the_other() {
        /// Hears until it breaks.
        struct Ear(bool, usize);
        impl engine::Engine for Ear {
            fn feed(&mut self, _pcm: &[f32]) -> Result<(), String> {
                self.1 += 1;
                if self.0 { Err("broke".into()) } else { Ok(()) }
            }
            fn finalize(&mut self) -> Result<String, String> {
                self.text()
            }
            fn text(&mut self) -> Result<String, String> {
                Ok(if self.1 > 0 { "Yes.".into() } else { String::new() })
            }
            fn begin(&mut self) -> Result<(), String> {
                Ok(())
            }
        }
        for broken in [0, 1] {
            let mut sides = vec![Segmenter::new(Ear(broken == 0, 0), 0), Segmenter::new(Ear(broken == 1, 0), 1)];
            let (mut events, loud) = (vec![], vec![3000i16; 2560]);
            assert_eq!(hear_sides(&mut sides, [&loud, &loud], &mut events), Err("broke".into()));
            let heard: Vec<u8> = events.iter().filter_map(|e| if let Event::Partial { channel, .. } = e { Some(*channel) } else { None }).collect();
            assert_eq!(heard, [1 - broken as u8]);
        }
    }

    #[test]
    fn at_the_end_both_sides_finish_in_the_order_they_began_also_when_one_breaks() {
        let loud = vec![3000i16; 2560];
        for (first, broken) in [(0, None), (1, None), (0, Some(0)), (0, Some(1)), (1, Some(1))] {
            let mut sides = vec![Segmenter::new(Side("you", broken == Some(0), false), 0), Segmenter::new(Side("them", broken == Some(1), false), 1)];
            let mut events = vec![];
            for n in [first, 1 - first] {
                for (i, side) in sides.iter_mut().enumerate() {
                    side.push(&if i == n { loud.clone() } else { vec![0; 2560] }, &mut events).unwrap();
                }
            }
            events.clear();
            let result = finish_sides(&mut sides, &mut events);
            let finals: Vec<u8> = events.iter().filter_map(|e| if let Event::Final { channel, .. } = e { Some(*channel) } else { None }).collect();
            let expected: Vec<u8> = [first as u8, 1 - first as u8].into_iter().filter(|c| broken != Some(*c)).collect();
            assert_eq!(finals, expected, "{first} began, {broken:?} broke");
            assert_eq!(result.err(), broken.map(|b| format!("{} broke", ["you", "them"][b as usize])), "the reason still goes to the log");
        }
    }

    #[test]
    fn only_the_live_worker_of_a_mac_starts_without_the_graphics_chip() {
        let chip = |live| {
            let cmd = worker_command(Path::new("meetingly"), live);
            assert_eq!(cmd.get_args().collect::<Vec<_>>(), ["--asr-worker"]);
            let vars: Vec<_> = cmd.get_envs().map(|(name, value)| (name.to_owned(), value.map(ToOwned::to_owned))).collect();
            vars
        };
        let none = if cfg!(target_os = "macos") { vec![("GGML_METAL_DEVICES".into(), Some("0".into()))] } else { vec![] };
        assert_eq!((chip(true), chip(false)), (none, vec![]), "Whisper needs it");
        assert!(std::env::var_os("GGML_METAL_DEVICES").is_none(), "nor has the app itself lost it");
        // Unless somebody wants to try the live model on it.
        let mac = cfg!(target_os = "macos");
        assert_eq!([None, Some("1"), Some("2"), Some("metal")].map(|forced| without_chip(true, forced.map(String::from))), [mac, mac, false, mac]);
    }

    #[test]
    fn only_a_sentence_that_was_cut_by_sound_says_whether_it_is_clear() {
        let sentence = |clear| Event::Final { channel: 1, text: "Yes.".into(), speech_final: true, audio: Some(vec![1, -1]), clear, from_ms: 1200, to_ms: 1680 };
        assert_eq!(line(sentence(None), 2000), json!({ "type": "final", "channel": 1, "text": "Yes.", "speechFinal": true, "from": 1200, "to": 1680, "audio": "AQD//w==" }));
        assert_eq!(line(sentence(Some(false)), 2000)["clear"], false);
        assert_eq!(line(Event::Speaking { channel: 0, from_ms: 960 }, 2000), json!({ "type": "speaking", "channel": 0, "from": 960 }));
    }

    #[test]
    fn only_the_other_side_is_heard_again_to_recognise_a_voice() {
        let sides = |start: Value| [keeps_audio(&start, 0), keeps_audio(&start, 1)];
        assert_eq!([sides(json!({ "keepAudio": false })), sides(json!({ "keepAudio": false, "voices": true }))], [[false, false], [false, true]]);
        assert_eq!([sides(json!({ "keepAudio": true })), sides(json!({ "keepAudio": true, "voices": true }))], [[true, true], [true, true]]);
    }

    #[test]
    fn live_words_say_how_much_was_heard_when_they_were_written() {
        assert_eq!(line(Event::Partial { channel: 1, text: "Yes".into() }, 2000), json!({ "type": "partial", "channel": 1, "text": "Yes", "heard": 2000 }));
    }

    #[test]
    fn the_app_chooses_where_a_model_runs_unless_the_environment_does() {
        let (none, metal) = (json!({}), json!({ "backend": ffi::BACKEND_METAL }));
        assert_eq!([backend_from(None, &none), backend_from(None, &metal)], [ffi::BACKEND_CPU, ffi::BACKEND_METAL]);
        assert_eq!([backend_from(Some("3".into()), &none), backend_from(Some("3".into()), &metal)], [3, 3]);
        assert_eq!(backend_from(Some("metal".into()), &metal), ffi::BACKEND_METAL, "not a number");
    }
}
