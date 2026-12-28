//! What the app hears on this computer, without the app: its own capture for a few seconds. It reports only how much came
//! in, how loud it was, and what the user would be told. Nothing is kept.
//!   meetingly --audio-spike [seconds] [microphone | system | both]
//! On a Mac the program that starts it needs the permission for system audio, and macOS asks the first time.

use crate::audio_capture::{self, Listeners};
use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub fn run(args: &[String]) -> Result<(), String> {
    let seconds: f64 = args.first().and_then(|s| s.parse().ok()).unwrap_or(5.0);
    let source = args.get(1).map_or("both", String::as_str);
    // The loudest sample of the microphone and of the other side, and how many there were of each.
    let heard = Arc::new(Mutex::new(([0i16; 2], 0usize)));
    let notices = Arc::new(Mutex::new(vec![]));
    let (h, n) = (heard.clone(), notices.clone());
    let listeners = Listeners {
        on_chunk: Arc::new(move |pcm| {
            let mut heard = h.lock().unwrap();
            for frame in pcm.chunks_exact(4) {
                for (side, sample) in [[frame[0], frame[1]], [frame[2], frame[3]]].into_iter().enumerate() {
                    heard.0[side] = heard.0[side].max(i16::from_le_bytes(sample).saturating_abs());
                }
                heard.1 += 1;
            }
        }),
        on_levels: Arc::new(|_, _| {}),
        on_hears: Arc::new(|_| {}),
        on_notice: Arc::new(move |notice| n.lock().unwrap().extend(notice)),
        removes_echo: Arc::new(|| false),
    };
    let capture = audio_capture::start(source, "", Default::default(), listeners)?;
    std::thread::sleep(Duration::from_secs_f64(seconds));
    capture.stop();
    #[cfg(target_os = "macos")]
    crate::system_tap::wait_until_gone(Duration::from_secs(2));
    let ([microphone, system], samples) = *heard.lock().unwrap();
    let peak = |sample: i16| (f64::from(sample) / 32_767.0 * 1000.0).round() / 1000.0;
    let out = json!({
        "source": source, "seconds": seconds, "secondsHeard": (samples as f64 / 1600.0).round() / 10.0,
        "microphonePeak": peak(microphone), "systemPeak": peak(system), "notices": *notices.lock().unwrap()
    });
    println!("AUDIO_REPORT {out}");
    Ok(())
}
