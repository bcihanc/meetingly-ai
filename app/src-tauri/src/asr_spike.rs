//! Step 1 spike: the speech model from Rust, in its own process. Plays a WAV file (16 kHz mono 16-bit) as the
//! "them" channel through a worker started from this executable, and prints what comes back with timings.
//!   meetingly.exe --asr-spike <file.wav> <libDir> <modelPath> [language]

use crate::asr::{write_frame, FRAME_AUDIO, FRAME_START, FRAME_STOP};
use serde_json::json;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::time::Instant;

pub(crate) fn read_wav_mono16(path: &str) -> Result<Vec<i16>, String> {
    read_wav16(path, 1)
}

/// The samples of a WAV file with 16 kHz and 16 bits. With two channels they take turns.
pub(crate) fn read_wav16(path: &str, wanted: u16) -> Result<Vec<i16>, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    if &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("not a WAV file".into());
    }
    let mut at = 12;
    let (mut channels, mut rate, mut bits) = (0u16, 0u32, 0u16);
    while at + 8 <= bytes.len() {
        let id = &bytes[at..at + 4];
        let size = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
        let body = &bytes[at + 8..(at + 8 + size).min(bytes.len())];
        if id == b"fmt " {
            channels = u16::from_le_bytes([body[2], body[3]]);
            rate = u32::from_le_bytes(body[4..8].try_into().unwrap());
            bits = u16::from_le_bytes([body[14], body[15]]);
        } else if id == b"data" {
            if channels != wanted || rate != 16_000 || bits != 16 {
                return Err(format!("need 16 kHz {wanted} ch 16 bit, got {rate} Hz {channels} ch {bits} bit"));
            }
            return Ok(body.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect());
        }
        at += 8 + size + (size & 1);
    }
    Err("no data chunk".into())
}

pub(crate) fn write_wav_mono16(path: &str, samples: &[i16]) -> Result<(), String> {
    let size = samples.len() as u32 * 2;
    let mut bytes = Vec::with_capacity(44 + samples.len() * 2);
    bytes.extend(b"RIFF");
    bytes.extend((36 + size).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(16u32.to_le_bytes());
    for field in [1u16, 1] {
        bytes.extend(field.to_le_bytes()); // PCM, one channel
    }
    for field in [16_000u32, 32_000] {
        bytes.extend(field.to_le_bytes()); // samples and bytes per second
    }
    for field in [2u16, 16] {
        bytes.extend(field.to_le_bytes()); // bytes and bits per sample
    }
    bytes.extend(b"data");
    bytes.extend(size.to_le_bytes());
    bytes.extend(samples.iter().flat_map(|s| s.to_le_bytes()));
    std::fs::write(path, bytes).map_err(|e| e.to_string())
}

pub fn run(args: &[String]) -> Result<(), String> {
    let [wav, lib_dir, model_path] = [&args[0], &args[1], &args[2]];
    let language = args.get(3).cloned().unwrap_or_else(|| "en".into());
    let mut speech = read_wav_mono16(wav)?;
    speech.extend(std::iter::repeat(0i16).take(16_000 * 2)); // 2 s of quiet after the last word

    let started = Instant::now();
    let mut child = Command::new(std::env::current_exe().map_err(|e| e.to_string())?)
        .arg("--asr-worker")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut stdin = child.stdin.take().unwrap();
    let stdout = BufReader::new(child.stdout.take().unwrap());

    let start = json!({ "libDir": lib_dir, "modelPath": model_path, "language": language, "threads": 4 });
    write_frame(&mut stdin, FRAME_START, start.to_string().as_bytes()).map_err(|e| e.to_string())?;
    stdin.flush().map_err(|e| e.to_string())?;

    // Feed in 100 ms chunks, the microphone channel silent, as fast as the worker takes them.
    let feeder = std::thread::spawn(move || -> std::io::Result<()> {
        for chunk in speech.chunks(1600) {
            let mut stereo = Vec::with_capacity(chunk.len() * 4);
            for &s in chunk {
                stereo.extend_from_slice(&0i16.to_le_bytes());
                stereo.extend_from_slice(&s.to_le_bytes());
            }
            write_frame(&mut stdin, FRAME_AUDIO, &stereo)?;
        }
        write_frame(&mut stdin, FRAME_STOP, &[])?;
        stdin.flush()
    });

    let audio_secs = (read_wav_mono16(wav)?.len() as f64) / 16_000.0;
    for line in stdout.lines() {
        let line = line.map_err(|e| e.to_string())?;
        println!("{:>6} ms  {line}", started.elapsed().as_millis());
    }
    let _ = feeder.join();
    let status = child.wait().map_err(|e| e.to_string())?;
    println!("worker exited: {status}; {audio_secs:.1} s of speech in {:.1} s wall time", started.elapsed().as_secs_f64());
    Ok(())
}
