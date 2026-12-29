//! Meetingly desktop app, Rust/Tauri port of the Electron app (app/electron). bridge.js gives the React interface
//! (app/src) the same `window.api` the Electron preload did, over Tauri commands and events. Many of its channels have
//! no handler in Electron.

pub mod after_meeting;
pub mod app;
pub mod archive;
pub mod asks;
pub mod asr;
pub mod asr_model;
pub mod audio_capture;
pub mod calendar;
pub mod calls;
pub mod chat;
mod chat_sim;
pub mod cloud;
pub mod cut_sentences;
pub mod deepgram;
pub mod deletion;
pub mod desktop;
pub mod disk;
pub mod documents;
pub mod echo;
pub mod events;
pub mod evidence;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub mod film;
pub mod finished;
pub mod fit;
pub mod i18n;
pub mod llm;
pub mod local_asr;
pub mod live_names;
#[macro_use]
pub mod logger;
pub mod mail_draft;
pub mod meeting_event;
pub mod meeting_questions;
pub mod meetings;
pub mod notices;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub mod objc;
pub mod own_key;
pub mod owners;
pub mod people;
pub mod people_worker;
pub mod plan;
pub mod practice;
pub mod practice_text;
#[cfg(test)]
mod model_tests;
#[cfg(test)]
mod privacy_tests;
pub mod private_model;
pub mod recording_address;
pub mod recordings;
pub mod refine_queue;
pub mod reminders;
pub mod report_pdf;
pub mod reports;
pub mod request_text;
pub mod saved_people;
pub mod screen_capture;
pub mod screen_recorder;
pub mod search;
pub mod secret_box;
pub mod session;
pub mod settings;
pub mod shared;
pub mod smoke;
pub mod sound_file;
pub mod speakers;
pub mod speech_out;
pub mod suggestions;
#[cfg(target_os = "macos")]
pub mod system_tap;
#[cfg(test)]
mod test_dir;
#[cfg(test)]
pub mod test_server;
pub(crate) mod thinking;
pub mod title;
pub mod transcript_files;
pub mod transcription;
pub mod unfinished;
pub mod updater;
pub mod which_event;
pub mod who_spoke;
pub mod windows;
mod asr_bench;
mod asr_spike;
mod audio_spike;
mod people_bench;

use serde_json::Value;
use std::sync::Arc;
use tauri::{Manager, WebviewWindow};

const BRIDGE: &str = include_str!("bridge.js");

fn platform() -> &'static str {
    if cfg!(windows) {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    }
}

/// The renderer's `window.api.invoke(channel, ...args)` arrives here (bridge.js).
#[tauri::command]
async fn ipc_invoke(window: WebviewWindow, channel: String, args: Vec<Value>) -> Result<Value, String> {
    // Only the app's own page may call in (Electron's trustedFrame).
    match window.url() {
        Ok(u) if windows::is_app_url(&u) => {}
        other => {
            crate::warn!("ipc", "refused {channel} from {:?}", other.map(|u| u.to_string()));
            return Err("Untrusted IPC sender".into());
        }
    }
    let app = window.app_handle().state::<Arc<app::App>>().inner().clone();
    let label = window.label().to_string();
    let result = app.invoke(&label, &channel, args).await;
    if let Err(e) = &result {
        log_failure(&channel, e);
    }
    result
}

/// The page shows the error. Its words are logged only when they are about the computer's sound: any other can repeat
/// what was asked, and what failed has written its own line.
fn log_failure(channel: &str, error: &str) {
    if ["session:start", "audio:start"].contains(&channel) {
        crate::error!("ipc", "{channel}: {error}");
    } else if error != meeting_questions::cancelled() {
        // The user stopping a question is no failure.
        crate::error!("ipc", "{channel} failed, with a message of {} characters", error.chars().count());
    }
}

fn dev_tool(args: &[String]) -> bool {
    let run = |r: Result<(), String>, what: &str| {
        if let Err(e) = r {
            eprintln!("{what} failed: {e}");
            std::process::exit(1);
        }
    };
    match args.get(1).map(String::as_str) {
        // The same executable is also the speech worker (asr/mod.rs).
        Some("--asr-worker") => asr::worker_main(),
        // The one that tells people apart (people_worker.rs).
        Some("--people-worker") => people_worker::worker_main(),
        // And the one that reads a document, so that a broken file cannot close the app (documents.rs).
        Some("--extract-text") => documents::worker(args.get(2).map_or("", String::as_str)),
        // And the one that prints a report, because a crash of WebKit there would end the app (report_pdf/web_view.rs).
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        Some("--print-pdf") => report_pdf::web_view::worker(args.get(2).map_or("", String::as_str)),
        Some("--audio-spike") => run(audio_spike::run(&args[2..]), "audio spike"),
        Some("--asr-spike") => run(asr_spike::run(&args[2..]), "asr spike"),
        Some("--asr-bench") => run(asr_bench::run(&args[2..]), "asr bench"),
        Some("--people-bench") => run(people_bench::run(&args[2..]), "people bench"),
        Some("--clean-echo") => run(echo::clean_file(&args[2..]), "echo remover"),
        Some("--chat-sim") => run(chat_sim::run(&args[2..]), "chat simulator"),
        _ => return false,
    }
    true
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let args: Vec<String> = std::env::args().collect();
    if dev_tool(&args) {
        return;
    }
    let bridge = BRIDGE.replace("__PLATFORM__", platform())
        + "\nwindow.addEventListener('error', (e) => window.api.invoke('app:log', { level: 'error', scope: 'page', message: String(e.message) }));";
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(a) = app.try_state::<Arc<app::App>>() {
                a.windows.center_main();
            }
        }))
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_autostart::init(tauri_plugin_autostart::MacosLauncher::LaunchAgent, None))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(tauri::generate_handler![ipc_invoke])
        .register_asynchronous_uri_scheme_protocol(recording_address::SCHEME, recording_address::serve)
        .setup(move |tauri_app| {
            let handle = tauri_app.handle().clone();
            let app = app::App::start(&handle, bridge.clone())?;
            tauri_app.manage(app.clone());
            #[cfg(target_os = "macos")]
            tauri_app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            #[cfg(target_os = "macos")]
            if let Err(e) = app.create_menu() {
                crate::warn!("app", "menu: {e}");
            }
            app.windows.create_main();
            if let Err(e) = app.create_tray() {
                crate::warn!("app", "tray: {e}");
            }
            if std::env::var("IGPT_SMOKE").is_ok() {
                smoke::start(app.clone());
            }
            updater::start(app.clone());
            // MEETINGLY_AUTOSTART=listen opens the live transcript and starts listening once the windows are up (manual
            // testing; the user stops it from the toolbar).
            if std::env::var("MEETINGLY_AUTOSTART").as_deref() == Ok("listen") && std::env::var("IGPT_SMOKE").is_err() {
                let a = app.clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
                    a.windows.show_panel("transcript", false);
                    match a.session.start().await {
                        Ok(_) => crate::info!("app", "autostart: recording"),
                        Err(e) => crate::warn!("app", "autostart failed: {e}"),
                    }
                });
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building Meetingly")
        .run(|handle, event| match event {
            // Closing the last window hides everything (the tray stays); only Quit exits.
            tauri::RunEvent::ExitRequested { api, code: None, .. } => api.prevent_exit(),
            tauri::RunEvent::Exit => {
                if let Some(a) = handle.try_state::<Arc<app::App>>() {
                    a.save_at_exit();
                }
            }
            _ => {}
        });
}
