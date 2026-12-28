//! Measures speech models on recordings, with the workers, segmenter and thread counts of a real meeting. Each file
//! (WAV, 16 kHz mono 16-bit) is played as the "them" channel, and the second pass writes each finished sentence again.
//!   meetingly --asr-bench <list.tsv> <libDir> <liveModel> <refineModel, app or -> <language>
//! `app` takes the app's own second model for the language, from the folder of the live one, on the backend that the
//! app gives it. The list holds `path<TAB>reference`; scripts/asr_wer.py scores the output against it. One JSON line
//! per file:
//!   { file, live, refined, audioMs, refineMs, sentences: [{ live, refined, clear, endedMs, audioMs, refineMs, waitMs, refused }] }
//! endedMs is when the sentence was finished, counted from the first sample, refineMs the model's work and waitMs the time
//! from the end of the sentence to its better text. Of a refused sentence the live text stays, as in the app.
//!   - as the live model gives the whole file to the second pass, also when nobody speaks in it.
//!   ASR_BENCH_REALTIME=1 plays at the speed of speech with a faint noise as the microphone, so that the live model
//!   works on both channels all the time: only then do the times mean anything.
//!   ASR_BENCH_GATE=0 or 1 cuts the sentences by the live model's words or by their sound, whatever the app does.
//!   ASR_BENCH_REFINE_BACKEND=2 runs the second pass on the graphics chip (numbers as in ffi.rs, BACKEND_*).

use crate::asr::{refine_payload, write_frame, FRAME_AUDIO, FRAME_REFINE, FRAME_START, FRAME_START_REFINE, FRAME_STOP};
use crate::asr_model::refine_model_for;
use crate::asr_spike::read_wav_mono16;
use crate::local_asr::uses_refined;
use base64::Engine as _;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

const CHUNK: usize = 1600; // 100 ms
const QUIET_AFTER: usize = 20; // chunks after the last word: longer than the segmenter waits

/// A line of a worker, or None when it has ended.
type Line = (Role, Option<Value>);

#[derive(Clone, Copy, PartialEq)]
enum Role {
    Live,
    Refine,
}

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn start_worker(role: Role, start: Value, to: &Sender<Line>) -> Result<(Child, ChildStdin), String> {
    let mut cmd = Command::new(std::env::current_exe().map_err(text)?);
    cmd.arg("--asr-worker").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    if let (Role::Refine, Ok(backend)) = (role, std::env::var("ASR_BENCH_REFINE_BACKEND")) {
        cmd.env("MEETINGLY_ASR_BACKEND", backend);
    }
    let mut child = cmd.spawn().map_err(text)?;
    let (mut stdin, stdout, to) = (child.stdin.take().unwrap(), child.stdout.take().unwrap(), to.clone());
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let _ = to.send((role, serde_json::from_str(&line).ok().or(Some(Value::Null))));
        }
        let _ = to.send((role, None));
    });
    let kind = if role == Role::Live { FRAME_START } else { FRAME_START_REFINE };
    write_frame(&mut stdin, kind, start.to_string().as_bytes()).map_err(text)?;
    stdin.flush().map_err(text)?;
    Ok((child, stdin))
}

/// Plays one file to the live worker, then goes on without speech until no sentence waits for the second pass.
fn play(mut stdin: ChildStdin, pcm: Vec<i16>, waiting: Arc<AtomicUsize>, realtime: bool) -> std::io::Result<()> {
    let started = Instant::now();
    let mut noise = 1u32;
    let speech = pcm.len().div_ceil(CHUNK);
    let mut n = 0;
    while n < speech + QUIET_AFTER || (realtime && waiting.load(Ordering::SeqCst) > 0) {
        let mut stereo = Vec::with_capacity(CHUNK * 4);
        for i in n * CHUNK..(n + 1) * CHUNK {
            noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let you = if realtime { (noise >> 16) as i16 % 20 } else { 0 };
            stereo.extend_from_slice(&you.to_le_bytes());
            stereo.extend_from_slice(&pcm.get(i).copied().unwrap_or(0).to_le_bytes());
        }
        write_frame(&mut stdin, FRAME_AUDIO, &stereo)?;
        n += 1;
        if realtime {
            std::thread::sleep((started + Duration::from_millis(100 * n as u64)).saturating_duration_since(Instant::now()));
        }
    }
    write_frame(&mut stdin, FRAME_STOP, &[])?;
    stdin.flush()
}

struct Sentence {
    live: String,
    clear: bool,
    refined: Option<String>,
    audio_ms: usize,
    refine_ms: u64,
    ended: Instant,
    wait_ms: u128,
}

struct Bench {
    lib_dir: String,
    live_model: String,
    language: &'static crate::shared::Language,
    refiner: Option<ChildStdin>,
    realtime: bool,
    by_sound: bool,
    to: Sender<Line>,
    lines: Receiver<Line>,
}

impl Bench {
    /// Hands a finished sentence to the second pass, when there is one.
    fn sentence(&mut self, sentences: &mut Vec<Sentence>, live: String, clear: bool, audio: &[i16], waiting: &AtomicUsize) -> Result<(), String> {
        let id = sentences.len() as u32;
        sentences.push(Sentence { live, clear, refined: None, audio_ms: audio.len() / 16, refine_ms: 0, ended: Instant::now(), wait_ms: 0 });
        if let Some(refiner) = self.refiner.as_mut() {
            waiting.fetch_add(1, Ordering::SeqCst);
            write_frame(refiner, FRAME_REFINE, &refine_payload(id, &self.language.code, audio)).map_err(text)?;
            refiner.flush().map_err(text)?;
        }
        Ok(())
    }

    fn file(&mut self, path: &str) -> Result<Value, String> {
        let pcm = read_wav_mono16(path)?;
        let audio_ms = pcm.len() / 16;
        let waiting = Arc::new(AtomicUsize::new(0));
        let mut sentences = vec![];
        let mut live_worker = None;
        let mut started = Instant::now();
        if self.live_model == "-" {
            self.sentence(&mut sentences, String::new(), true, &pcm, &waiting)?;
        } else {
            let threads = (cpus() / 2).clamp(2, 4); // as in local_asr.rs
            let start = json!({ "libDir": self.lib_dir, "modelPath": self.live_model, "language": self.language.asr, "threads": threads, "keepAudio": true, "bySound": self.by_sound });
            let (child, stdin) = start_worker(Role::Live, start, &self.to)?;
            let (waiting, realtime) = (waiting.clone(), self.realtime);
            started = Instant::now();
            std::thread::spawn(move || play(stdin, pcm, waiting, realtime));
            live_worker = Some(child);
        }
        while live_worker.is_some() || waiting.load(Ordering::SeqCst) > 0 {
            let (role, line) = self.lines.recv().map_err(text)?;
            let Some(line) = line else {
                let status = live_worker.take().filter(|_| role == Role::Live).ok_or("the second pass stopped")?.wait().map_err(text)?;
                if !status.success() {
                    return Err(format!("the live worker stopped: {status}"));
                }
                continue;
            };
            match line["type"].as_str().unwrap_or("") {
                "final" if line["channel"] == 1 => {
                    let bytes = base64::engine::general_purpose::STANDARD.decode(line["audio"].as_str().unwrap_or("")).map_err(text)?;
                    let audio: Vec<i16> = bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
                    self.sentence(&mut sentences, line["text"].as_str().unwrap_or("").into(), line["clear"] == true, &audio, &waiting)?;
                }
                "refined" => {
                    let s = &mut sentences[line["id"].as_u64().unwrap_or(0) as usize];
                    s.refined = line["text"].as_str().map(Into::into);
                    s.refine_ms = line["ms"].as_u64().unwrap_or(0);
                    s.wait_ms = s.ended.elapsed().as_millis();
                    waiting.fetch_sub(1, Ordering::SeqCst);
                }
                "error" => return Err(line["message"].to_string()),
                // As in the app, the live text stays then.
                "log" if line["message"].as_str().is_some_and(|m| m.contains("failed")) => eprintln!("{path}: {}", line["message"]),
                _ => {}
            }
        }
        let join = |texts: Vec<&str>| texts.into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" ");
        let better = |s: &Sentence| s.refined.clone().filter(|t| !t.is_empty() && uses_refined(&self.language.code, &s.live, t, s.audio_ms as u32, s.clear));
        let refined: Vec<Option<String>> = sentences.iter().map(better).collect();
        Ok(json!({
            "file": path,
            "live": join(sentences.iter().map(|s| s.live.as_str()).collect()),
            "refined": self.refiner.is_some().then(|| join(refined.iter().zip(&sentences).map(|(r, s)| r.as_deref().unwrap_or(&s.live)).collect())),
            "audioMs": audio_ms,
            "refineMs": sentences.iter().map(|s| s.refine_ms).sum::<u64>(),
            "sentences": sentences.iter().zip(&refined).map(|(s, r)| json!({
                "live": s.live,
                "refined": s.refined,
                "clear": s.clear,
                "endedMs": s.ended.duration_since(started).as_millis() as u64,
                "audioMs": s.audio_ms,
                "refineMs": s.refined.as_ref().map(|_| s.refine_ms),
                "waitMs": s.refined.as_ref().map(|_| s.wait_ms as u64),
                "refused": s.refined.is_some() && r.is_none(),
            })).collect::<Vec<_>>(),
        }))
    }
}

fn cpus() -> usize {
    std::thread::available_parallelism().map_or(8, |n| n.get())
}

pub fn run(args: &[String]) -> Result<(), String> {
    let [list, lib_dir, live_model, refine_model, language] = args else {
        return Err("usage: --asr-bench <list.tsv> <libDir> <liveModel> <refineModel, app or -> <language>".into());
    };
    let list = std::fs::read_to_string(list).map_err(|e| format!("{list}: {e}"))?;
    let (to, lines) = channel();
    let mut bench = Bench {
        lib_dir: lib_dir.clone(),
        live_model: live_model.clone(),
        language: crate::shared::language(language),
        refiner: None,
        realtime: std::env::var("ASR_BENCH_REALTIME").as_deref() == Ok("1"),
        by_sound: std::env::var("ASR_BENCH_GATE").map_or_else(|_| refine_model_for(&crate::shared::language(language).code).is_some_and(|r| r.by_sound), |gate| gate == "1"),
        to,
        lines,
    };
    let mut refine_worker = None;
    if refine_model != "-" {
        let threads = (cpus() / 4).clamp(2, 4); // as in local_asr.rs
        let (model, backend) = if refine_model == "app" {
            let refine = refine_model_for(&bench.language.code).ok_or("the app has no second model for this language")?;
            (Path::new(live_model).with_file_name(refine.model.file), Some(refine.backend))
        } else {
            (refine_model.into(), None)
        };
        let (child, stdin) = start_worker(Role::Refine, json!({ "libDir": lib_dir, "modelPath": model, "threads": threads, "backend": backend }), &bench.to)?;
        loop {
            match bench.lines.recv().map_err(text)?.1 {
                Some(line) if line["type"] == "ready" => break,
                Some(line) if line["type"] == "log" => eprintln!("{}", line["message"].as_str().unwrap_or("")),
                line => return Err(format!("the second pass did not start: {}", line.unwrap_or_default()["message"])),
            }
        }
        bench.refiner = Some(stdin);
        refine_worker = Some(child);
    }
    for path in list.lines().filter_map(|l| l.split('\t').next()).filter(|p| !p.is_empty()) {
        println!("{}", bench.file(path)?);
    }
    drop(bench);
    refine_worker.map_or(Ok(()), |mut w| w.wait().map(|_| ()).map_err(text))
}
