//! End-to-end self-check of the running app (the Electron app's smoke.ts, smaller): IGPT_SMOKE=1 starts the app on
//! the given profile, waits for both windows, plays a speech file through on-device transcription as the other side
//! of a call (no microphone), asks the AI once, takes a screenshot, prints SMOKE_REPORT {json} and quits.
//!   IGPT_SMOKE=1 IGPT_SMOKE_WAV=<16 kHz 16-bit wav> MEETINGLY_USER_DATA=<temp dir> meetingly.exe
//! In a stereo file the left side is the user, as in the capture. A mono file is the other side alone.
//! IGPT_SMOKE_LEAVE=menu, system or wait ends the run in the middle of the meeting (macOS; see `leave`), to look at what
//! the archive has at the next start.
//! The meeting is discarded, unless IGPT_SMOKE_FINISH=1: then the speech goes in as fast as it was spoken, the session
//! is finished with its last sample, and the report holds the stored meeting, how long Finish took (`finishMs`), how
//! long it took from there until its people were found (`peopleMs`), and where its `sound` is. There is no screenshot
//! then. The meeting's text file goes to the real Documents/Meetingly, unless the profile keeps meetings on this computer.
//! `lines` says when each finished sentence came, and `named` when a saved person was recognised in one, in ms since the
//! first sound. With IGPT_SMOKE_REMEMBER=<name>, only beside IGPT_SMOKE_FINISH=1, the first person on the other side then
//! gets that name and is remembered in the profile, for the next run to recognise. `remembered` says why that did not work.
//! Never the user's own profile for that: the app cannot open afterwards what a run has sealed.
//! IGPT_SMOKE_LOCALE=<tr, en-US, …> takes the place of the system's language, for the interface and for a new profile.
//! No run reads the user's calendar. IGPT_SMOKE_EVENT={"title": "…", "guests": [{"name": "…", "mail": "…"}]} is one with a
//! single event, which has begun five minutes before the app.
//! IGPT_SMOKE=play instead opens each stored meeting that has a sound or a picture, and prints SMOKE_PLAY {json} with what the page can do
//! with it (see `play`). Nothing is heard.
//! IGPT_SMOKE=pdf saves the report of each stored meeting as a PDF in IGPT_SMOKE_PDF, a new temporary folder without it, and
//! prints SMOKE_PDF {json}. No dialog appears. IGPT_SMOKE_PDF_KILL=<ms> ends the web view's process so long after the
//! printing has begun, as macOS may do at any time, and with IGPT_SMOKE_PDF_WAIT=<ms> the app waits only so long for the
//! PDF. Both cost PDFs, and never the app: a last line has `"ended": true`.
//! IGPT_SMOKE=shots takes a picture of the panel on each of its tabs, for which macOS can ask, puts them as PNGs into the
//! folder IGPT_SMOKE_SHOTS (`meetingly-shots` in the temporary one without it) and prints SMOKE_SHOTS and the folder. The
//! profile needs "stealth": false.

use crate::app::App;
use crate::archive;
use crate::calendar::{Access, Answer, CalendarInfo, Diary, Event};
use crate::llm::ai_ready;
use crate::meetings::{now_ms, MeetingEvent};
use crate::secret_box::Safe;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// How a run with IGPT_SMOKE_LEAVE ends, in the middle of the meeting: by the menu's Quit ("menu"), by the system
/// ("system"), or not at all, for a kill from outside ("wait").
fn leave() -> Option<String> {
    std::env::var("IGPT_SMOKE_LEAVE").ok()
}

fn finishes() -> bool {
    std::env::var("IGPT_SMOKE_FINISH").as_deref() == Ok("1")
}

/// Whether Quit throws the session away: a smoke run leaves nothing behind, unless it tries just that.
pub fn discards() -> bool {
    std::env::var("IGPT_SMOKE").is_ok() && leave().is_none()
}

/// What seals the saved voices. A run must not make the keychain ask the user anything, so it has a key that is no secret,
/// and cannot open what the app itself has sealed.
pub fn safe() -> Safe {
    if std::env::var("IGPT_SMOKE").is_ok() { Safe::Key(*b"no secret, only for a smoke run!") } else { Safe::System }
}

/// The calendar of a smoke run. None in a run that is none.
pub fn diary() -> Option<Arc<dyn Diary>> {
    std::env::var("IGPT_SMOKE").ok()?;
    let event = std::env::var("IGPT_SMOKE_EVENT").ok().map(|event| serde_json::from_str::<MeetingEvent>(&event).expect("IGPT_SMOKE_EVENT must be the JSON of an event"));
    let start = now_ms() - 5.0 * 60_000.0;
    Some(Arc::new(MadeUp(event.map(|it| Event {
        id: "smoke".into(),
        title: it.title,
        start,
        end: start + 60.0 * 60_000.0,
        all_day: false,
        cancelled: false,
        answer: Answer::None,
        guests: it.guests,
        link: None,
        calendar: "smoke".into(),
    }))))
}

/// A calendar with this event, or none at all.
struct MadeUp(Option<Event>);

#[async_trait::async_trait]
impl Diary for MadeUp {
    fn access(&self) -> Access {
        if self.0.is_some() { Access::Connected } else { Access::Absent }
    }

    async fn connect(&self) -> Result<(), String> {
        Ok(())
    }

    async fn calendars(&self) -> Option<Vec<CalendarInfo>> {
        Some(self.0.iter().map(|_| CalendarInfo { id: "smoke".into(), title: "Smoke".into(), account: "Smoke".into(), color: None }).collect())
    }

    async fn events(&self, from: f64, to: f64) -> Option<Vec<Event>> {
        Some(self.0.iter().filter(|event| event.start <= to && event.end >= from).cloned().collect())
    }
}

/// What Cmd+Q, or a log out, sends to a Mac app. It arrives between two events, as theirs does.
#[cfg(target_os = "macos")]
fn end_by(way: &str) {
    use std::ffi::{c_char, c_void};
    type Id = *mut c_void;
    #[link(name = "objc")]
    extern "C" {
        fn objc_getClass(name: *const c_char) -> Id;
        fn sel_registerName(name: *const c_char) -> Id;
        fn objc_msgSend();
    }
    // Safety: AppKit's own methods with the arguments that they declare. The menu does not change while the app runs.
    unsafe {
        let send: unsafe extern "C" fn(Id, Id) -> Id = std::mem::transmute(objc_msgSend as *const ());
        let send_index: unsafe extern "C" fn(Id, Id, isize) -> Id = std::mem::transmute(objc_msgSend as *const ());
        let later: unsafe extern "C" fn(Id, Id, Id, Id, bool) = std::mem::transmute(objc_msgSend as *const ());
        let app = send(objc_getClass(c"NSApplication".as_ptr()), sel_registerName(c"sharedApplication".as_ptr()));
        let on_main = sel_registerName(c"performSelectorOnMainThread:withObject:waitUntilDone:".as_ptr());
        if way == "system" {
            return later(app, on_main, sel_registerName(c"terminate:".as_ptr()), std::ptr::null_mut(), false);
        }
        let bar = send(app, sel_registerName(c"mainMenu".as_ptr()));
        let menu = send(send_index(bar, sel_registerName(c"itemAtIndex:".as_ptr()), 0), sel_registerName(c"submenu".as_ptr()));
        let last = send(menu, sel_registerName(c"numberOfItems".as_ptr())) as isize - 1;
        let quit = send_index(menu, sel_registerName(c"itemAtIndex:".as_ptr()), last);
        let (target, action) = (send(quit, sel_registerName(c"target".as_ptr())), send(quit, sel_registerName(c"action".as_ptr())));
        later(target, on_main, action, quit, false);
    }
}

/// Where the PDFs of a smoke run go. None in a run that is none.
pub fn pdf_folder() -> Option<PathBuf> {
    std::env::var("IGPT_SMOKE").ok()?;
    Some(std::env::var("IGPT_SMOKE_PDF").map_or_else(|_| std::env::temp_dir().join(format!("meetingly-smoke-pdf-{}", std::process::id())), PathBuf::from))
}

/// So many milliseconds from the environment of a run with IGPT_SMOKE=pdf.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub fn pdf_ms(name: &str) -> Option<Duration> {
    if std::env::var("IGPT_SMOKE").as_deref() != Ok("pdf") {
        return None;
    }
    std::env::var(name).ok()?.parse().ok().map(Duration::from_millis)
}

/// The reports of the profile's stored meetings, as the button on the page saves them.
fn pdfs(app: Arc<App>) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(4)).await;
        for meeting in app.meetings.list().into_iter().filter(archive::has_report) {
            let t0 = Instant::now();
            let saved = app.invoke("main", "after:pdf", vec![json!(meeting.id)]).await;
            let file = pdf_folder().map(|folder| folder.join(crate::report_pdf::file_name(&meeting)));
            let bytes = file.as_ref().and_then(|file| std::fs::metadata(file).ok()).map(|found| found.len());
            println!("SMOKE_PDF {}", json!({ "id": meeting.id, "saved": saved, "ms": t0.elapsed().as_millis() as u64, "file": file, "bytes": bytes }));
        }
        // Something that was given up can still go wrong.
        tokio::time::sleep(Duration::from_secs(1)).await;
        println!("SMOKE_PDF {}", json!({ "ended": true }));
        app.quit();
    });
}

/// The samples of a file, each with the user's side and the other one.
fn read_wav(path: &str) -> Option<Vec<[i16; 2]>> {
    let bytes = std::fs::read(path).ok()?;
    let chunk = |name: &[u8]| bytes.windows(4).position(|w| w == name);
    let stereo = bytes.get(chunk(b"fmt ")? + 10) == Some(&2);
    let sound = bytes[chunk(b"data")? + 8..].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]));
    if stereo { Some(sound.collect::<Vec<_>>().chunks_exact(2).map(|both| [both[0], both[1]]).collect()) } else { Some(sound.map(|other| [0, other]).collect()) }
}

/// IGPT_SMOKE=shots: the panel on each tab, the toolbar and panel area saved as PNGs in IGPT_SMOKE_SHOTS (needs
/// "stealth": false in the profile's settings, or the windows are left out of the capture). Then quits.
fn shots(app: Arc<App>) {
    tauri::async_runtime::spawn(async move {
        let dir = std::path::PathBuf::from(std::env::var("IGPT_SMOKE_SHOTS").unwrap_or_else(|_| std::env::temp_dir().join("meetingly-shots").to_string_lossy().into_owned()));
        let _ = std::fs::create_dir_all(&dir);
        tokio::time::sleep(Duration::from_secs(4)).await;
        for tab in ["answers", "transcript", "meetings", "settings"] {
            app.windows.show_panel(tab, false);
            tokio::time::sleep(Duration::from_millis(1500)).await;
            let shot = tokio::task::spawn_blocking(|| -> Result<xcap::image::RgbaImage, String> {
                let m = xcap::Monitor::all().map_err(|e| e.to_string())?.into_iter().find(|m| m.is_primary().unwrap_or(false)).ok_or("no monitor")?;
                m.capture_image().map_err(|e| e.to_string())
            })
            .await;
            let (Some(main), Some(chat)) = (app.windows.get("main"), app.windows.get("chat")) else { continue };
            let scale = main.scale_factor().unwrap_or(1.0);
            let (mp, cp, cs) = (main.outer_position().unwrap(), chat.outer_position().unwrap(), chat.outer_size().unwrap());
            if let Ok(Ok(img)) = shot {
                let x = (cp.x.min(mp.x) - 10).max(0) as u32;
                let y = (mp.y - 10).max(0) as u32;
                let w = (cs.width + 20).min(img.width().saturating_sub(x));
                let h = ((cp.y + cs.height as i32 - mp.y) as u32 + 20).min(img.height().saturating_sub(y));
                let crop = xcap::image::imageops::crop_imm(&img, x, y, w, h).to_image();
                let _ = crop.save(dir.join(format!("{tab}.png")));
            }
            let _ = scale;
        }
        println!("SMOKE_SHOTS {}", dir.display());
        app.quit();
    });
}

/// What the page does with the sound of the opened meeting, always muted. In seconds: its `length`, where a jump to nine
/// tenths of it `lands`, how far it `runs` in one second, and the place `at` which it is after a click on a `line` of the
/// transcript. Or the `error` alone, when the page cannot load it. While the screen is locked, the page is "hidden" and no
/// sound runs: `runs` is 0 then.
const PLAY: &str = r#"
window.smokePlay = null;
(async () => {
  const wait = (ms) => new Promise((done) => setTimeout(done, ms));
  const until = async (found) => {
    for (let i = 0; i < 200; i++) {
      if (found()) return found();
      await wait(50);
    }
  };
  const sound = await until(() => [...document.querySelectorAll("video")].find((a) => a.src.includes(ID)));
  // As a text: a number that JSON does not have would end the app.
  const tell = (out) => (window.smokePlay = JSON.stringify({ page: document.visibilityState, ...out }));
  if (!sound) return tell({ error: "nothing plays it" });
  sound.muted = true;
  await until(() => sound.readyState || sound.error);
  if (!sound.readyState) return tell({ error: sound.error?.code ?? "not loaded" });
  const { width, height } = sound.getBoundingClientRect();
  const out = { length: sound.duration, picture: sound.videoWidth ? [sound.videoWidth, sound.videoHeight] : null, shown: [width, height], panel: [innerWidth, innerHeight] };
  const jumped = performance.now();
  sound.currentTime = sound.duration * 0.9;
  await until(() => !sound.seeking && sound.readyState >= 2);
  out.lands = sound.currentTime;
  out.jumpMs = Math.round(performance.now() - jumped);
  out.refused = await sound.play().then(() => undefined, String);
  await wait(1000);
  out.runs = sound.currentTime - out.lands;
  sound.pause();
  const lines = document.querySelectorAll("[data-line][tabindex]");
  const line = lines[Math.floor(lines.length / 2)];
  line?.dispatchEvent(new MouseEvent("click", { bubbles: true, detail: 1 }));
  await wait(1500);
  sound.pause();
  Object.assign(out, { lines: lines.length, line: line?.dataset.line, at: sound.currentTime, heard: document.querySelector("[aria-current]")?.dataset.line });
  tell(out);
})();
"#;

/// Whether the page loads the recordings of the profile's stored meetings, knows their length and can jump in them. A film
/// that is muted only `runs` when its `page` is visible: with a locked screen WebKit keeps it paused.
fn play(app: Arc<App>) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(4)).await;
        // The start puts the pictures together that are still in parts.
        let in_parts = || app.meetings.list().iter().any(|m| app.recordings.of(&m.id).is_some_and(|it| it.parts));
        let deadline = Instant::now() + Duration::from_secs(60);
        while in_parts() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        for id in app.meetings.list().into_iter().map(|m| m.id).filter(|id| app.recordings.of(id).is_some_and(|it| it.sound || it.video)) {
            app.show_meeting(id.clone());
            let Some(page) = app.windows.get("chat") else { break };
            let _ = page.eval(PLAY.replace("ID", &json!(id).to_string()));
            let result = Arc::new(Mutex::new(String::new()));
            let deadline = Instant::now() + Duration::from_secs(30);
            while !result.lock().unwrap().contains('{') && Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(250)).await;
                let result = result.clone();
                let _ = page.eval_with_callback("window.smokePlay", move |value| *result.lock().unwrap() = value);
            }
            let page = serde_json::from_str::<String>(&result.lock().unwrap()).ok().and_then(|text| serde_json::from_str::<Value>(&text).ok());
            let bytes = app.recordings.of(&id).map(|r| r.bytes);
            println!("SMOKE_PLAY {}", json!({ "id": id, "bytes": bytes, "page": page }));
        }
        app.quit();
    });
}

/// Finish while somebody is still speaking. The stored meeting as the Meetings tab gets it, with its report when one
/// is made.
async fn finish_meeting(app: &App, report: &mut Value) -> Value {
    let t0 = Instant::now();
    let saved = app.session.finish().await;
    report["finishMs"] = json!(t0.elapsed().as_millis() as u64);
    let Some(saved) = saved else { return Value::Null };
    while app.people.is_finding(&saved.id) && t0.elapsed() < Duration::from_secs(300) {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    report["peopleMs"] = json!(t0.elapsed().as_millis() as u64);
    if let Ok(name) = std::env::var("IGPT_SMOKE_REMEMBER") {
        let t0 = Instant::now();
        let remembered = match app.people.name(&saved.id, 0, &name) {
            Ok(()) => app.people.remember(&saved.id, 0, false).await,
            Err(e) => Err(e),
        };
        report["remembered"] = remembered.map_or_else(|e| json!(e), |same| json!(same));
        report["rememberMs"] = json!(t0.elapsed().as_millis() as u64);
    }
    // The app packs it by itself. When it does not, the report names the unpacked one.
    let sound = || app.recordings.files(&saved.id).sound;
    let deadline = Instant::now() + Duration::from_secs(30);
    while sound().is_some_and(|file| file.extension().is_some_and(|kind| kind == "wav")) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    report["sound"] = json!(sound());
    let settings = app.settings.get();
    let gets_report = if saved.is_local_only() { settings.private_model.is_some() } else { ai_ready(&settings) };
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let Some(stored) = app.meetings.get(&saved.id) else { return Value::Null };
        if !gets_report || stored.summary.is_some() || stored.status == "failed" || Instant::now() >= deadline {
            let mut view = archive::view(&stored);
            app.people.add_saved(&saved.id, &mut view);
            app.which_event.add_event(&saved.id, &mut view);
            return view;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

pub fn start(app: Arc<App>) {
    if std::env::var("IGPT_SMOKE").as_deref() == Ok("shots") {
        return shots(app);
    }
    if std::env::var("IGPT_SMOKE").as_deref() == Ok("play") {
        return play(app);
    }
    if std::env::var("IGPT_SMOKE").as_deref() == Ok("pdf") {
        return pdfs(app);
    }
    tauri::async_runtime::spawn(async move {
        let started = Instant::now();
        let mut report = json!({});
        tokio::time::sleep(Duration::from_secs(4)).await;
        app.windows.show_panel("transcript", false);
        // A new window shows once its page has loaded (up to 3 s).
        tokio::time::sleep(Duration::from_secs(4)).await;
        report["windows"] = json!({ "main": app.windows.is_visible("main"), "chat": app.windows.is_visible("chat") });

        // Transcription: a speech file, fed through the real session and speech worker.
        let heard = Arc::new(Mutex::new(vec![]));
        let h = heard.clone();
        app.session.events.on("utterance", move |u| h.lock().unwrap().push(u["text"].as_str().unwrap_or("").to_string()));
        // The finished sentences and the names of saved people, with the ms since the first sound at which each one came.
        let first_sound = Arc::new(OnceLock::<Instant>::new());
        let came = |event: &str| {
            let (list, first) = (Arc::new(Mutex::new(vec![])), first_sound.clone());
            let all = list.clone();
            app.session.events.on(event, move |e| {
                if e["isFinal"] != false {
                    let at = first.get().map(|first| first.elapsed().as_millis() as u64);
                    list.lock().unwrap().push(json!({ "at": at, "from": e["from"], "to": e["to"], "name": e["name"] }));
                }
            });
            all
        };
        let (lines, named) = (came("transcript"), came("named"));
        match std::env::var("IGPT_SMOKE_WAV").ok().and_then(|p| read_wav(&p)) {
            Some(speech) => {
                let t0 = Instant::now();
                match app.session.start().await {
                    Ok(_) => {
                        report["listenStartMs"] = json!(t0.elapsed().as_millis() as u64);
                        let finish = finishes();
                        let mut samples = speech;
                        if !finish {
                            samples.extend(std::iter::repeat([0, 0]).take(16_000 * 2));
                        }
                        // A chunk is 100 ms long. Faster, the engine would still be behind when the session is finished.
                        let pace = Duration::from_millis(if finish { 100 } else { 20 });
                        let _ = first_sound.set(Instant::now());
                        for chunk in samples.chunks(1600) {
                            let stereo: Vec<u8> = chunk.iter().flatten().flat_map(|side| side.to_le_bytes()).collect();
                            app.session.send_audio(&stereo);
                            tokio::time::sleep(pace).await;
                        }
                        if let Some(way) = leave() {
                            println!("SMOKE_LEAVES {}", json!({ "way": way, "transcript": app.session.transcript() }));
                            #[cfg(target_os = "macos")]
                            if way != "wait" {
                                end_by(&way);
                            }
                            return;
                        }
                        if finish {
                            report["meeting"] = finish_meeting(&app, &mut report).await;
                            report["lines"] = json!(*lines.lock().unwrap());
                            report["named"] = json!(*named.lock().unwrap());
                            report["utterances"] = json!(heard.lock().unwrap().clone());
                        } else {
                            let deadline = Instant::now() + Duration::from_secs(20);
                            while heard.lock().unwrap().is_empty() && Instant::now() < deadline {
                                tokio::time::sleep(Duration::from_millis(200)).await;
                            }
                            report["utterances"] = json!(heard.lock().unwrap().clone());
                            report["transcript"] = json!(app.session.transcript());
                            // Discard: the smoke run leaves no meeting and no transcript file behind.
                            app.session.cancel();
                        }
                    }
                    Err(e) => report["listenError"] = json!(e),
                }
            }
            None => report["listen"] = json!("skipped (no IGPT_SMOKE_WAV)"),
        }

        // One AI request, to the profile's own endpoint; without one the answer says what is missing.
        let t0 = Instant::now();
        app.chat.clone().send("Reply with the word OK.".into(), None).await;
        let last = app.chat.history().last().cloned();
        report["chat"] = json!({ "ms": t0.elapsed().as_millis() as u64, "kind": last.as_ref().map(|m| m.kind.clone()), "text": last.map(|m| m.text.chars().take(160).collect::<String>()) });
        report["plan"] = app.plan.state();
        report["cloud"] = app.cloud.state();

        // A run that is about the stored meeting does not look at the screen, which a Mac would ask about. Also when nothing
        // was heard and there is no meeting.
        if !finishes() {
            let t0 = Instant::now();
            report["screenshot"] = match tokio::task::spawn_blocking(crate::screen_capture::capture_screen).await {
                Ok(Ok(c)) => json!({ "ms": t0.elapsed().as_millis() as u64, "size": format!("{}x{}", c.width, c.height), "jpegBytes": c.base64.len() * 3 / 4 }),
                Ok(Err(e)) => json!({ "error": e }),
                Err(e) => json!({ "error": e.to_string() }),
            };
        }
        report["settingsVersion"] = app.settings.view()["version"].clone();
        report["totalMs"] = json!(started.elapsed().as_millis() as u64);
        let ok = report["windows"]["main"] == true && report["windows"]["chat"] == true && report["chat"]["kind"].is_string();
        report["ok"] = Value::Bool(ok);
        println!("SMOKE_REPORT {report}");
        crate::info!("smoke", "ok={ok}");
        app.quit();
    });
}
