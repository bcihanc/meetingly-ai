//! Startup wiring and the IPC surface (port of electron/main.ts and electron/ipc/index.ts): the services, the
//! renderer's invoke channels (shared/ipc.ts), and the events pushed to the windows.

use crate::after_meeting::AfterMeeting;
use crate::archive;
use crate::asks::{Answer, Asks, Order};
use crate::asr_model::{refine_model_for, AsrModel, Download, RefineModels, SetModel, ASR_MODEL, PEOPLE_MODEL};
use crate::audio_capture::{self, CurrentCapture, Listeners};
use crate::calendar::{self, Calendar, Event};
use crate::calls;
use crate::chat::{ChatDeps, ChatService};
use crate::deletion::Deletion;
use crate::disk;
use crate::documents::{self, DocumentStore};
use crate::cloud::CloudSync;
use crate::finished::Finished;
use crate::i18n::{self, t, tv};
use crate::live_names::LiveNames;
use crate::llm::{ai_ready, hosted_enabled, Llm};
use crate::logger::{self, Level, Logger};
use crate::meeting_questions::{Ask, MeetingQuestions};
use crate::meetings::{Meeting, MeetingStore};
use crate::notices::{Cause, Notices};
use crate::own_key::{OwnKeyInput, OwnKeyService, Saved};
use crate::people::People;
use crate::people_worker::{Ear, PeopleWorker};
use crate::private_model::{PrivateModelInput, PrivateModelService};
use crate::plan::PlanService;
use crate::practice::{PracticeDeps, PracticeInput, PracticeService};
use crate::recordings::{Files, Recordings, What};
use crate::screen_recorder::{self, ScreenRecorder};
use crate::reports::ReportGenerator;
use crate::saved_people::SavedPeople;
use crate::session::{RecordingSession, SessionDeps};
use crate::settings::{Meta, Origin, Settings, SettingsStore};
use crate::speech_out::SystemVoice;
use crate::suggestions::SuggestionService;
use crate::transcript_files::TranscriptAutosave;
use crate::unfinished::Unfinished;
use crate::which_event::WhichEvent;
use crate::who_spoke::To;
use crate::windows::{WindowManager, SUGGESTIONS_WIDTH};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_autostart::ManagerExt as _;
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};
use tauri_plugin_opener::OpenerExt;

pub struct App {
    pub handle: AppHandle,
    pub user_data: PathBuf,
    pub settings: Arc<SettingsStore>,
    pub meetings: Arc<MeetingStore>,
    pub chat: Arc<ChatService>,
    pub suggestions: Arc<SuggestionService>,
    pub session: Arc<RecordingSession>,
    pub cloud: Arc<CloudSync>,
    pub plan: Arc<PlanService>,
    pub own_key: Arc<OwnKeyService>,
    pub private_model: Arc<PrivateModelService>,
    pub reports: Arc<ReportGenerator>,
    pub meeting_questions: Arc<MeetingQuestions>,
    pub practice: Arc<PracticeService>,
    /// None where a report cannot leave the app.
    after_meeting: Option<Arc<AfterMeeting>>,
    documents: Arc<DocumentStore>,
    pub calendar: Arc<Calendar>,
    pub which_event: Arc<WhichEvent>,
    pub asks: Arc<Asks>,
    /// Held while the window of the question follows, so that it shows the newest one last.
    showing_ask: Mutex<()>,
    /// The event that the newest order to listen was about, see `listen`.
    begins_with: Mutex<Option<Event>>,
    pub windows: Arc<WindowManager>,
    pub asr_model: Arc<AsrModel>,
    pub refine: Arc<RefineModels>,
    pub people_worker: Arc<PeopleWorker>,
    pub people: Arc<People>,
    finished: Arc<Finished>,
    pub saved_people: Arc<SavedPeople>,
    damaged: disk::Told,
    pub autosave: Arc<TranscriptAutosave>,
    pub recordings: Arc<Recordings>,
    /// None where there is no picture to be had.
    screen: Option<Arc<ScreenRecorder>>,
    unfinished: Arc<Unfinished>,
    /// Why the last copy of it could not be written.
    unfinished_failed: Mutex<Option<String>>,
    /// Quit has said that a meeting is not on the disk. The next one goes through.
    asked_to_quit: AtomicBool,
    /// Held by a quit that is at work. An impatient second press on it is no answer to what it says at its end.
    quitting: Arc<tokio::sync::Mutex<()>>,
    notices: Arc<Notices>,
    audio: Arc<CurrentCapture>,
    follower: SessionFollower,
    /// The meeting that was finished last in this run.
    last_finished: Arc<Mutex<Option<String>>>,
    own_key_pending: AtomicBool,
    /// The meeting `meetings:show` asked for, until the panel takes it.
    meeting_pending: Mutex<Option<String>>,
    last_shortcuts: Mutex<String>,
    /// New keys are being recorded, so none of the present ones is registered.
    shortcuts_paused: Mutex<bool>,
}

/// The system waits about this long for an app that it ends.
const EXIT_LIMIT: Duration = Duration::from_secs(4);
/// What Finish leaves of that for the last sound on its way to the disk.
const SOUND_LIMIT: Duration = Duration::from_secs(1);
/// The menu bar's own Quit. The tray's item is "quit", and both handlers hear of every item.
const MENU_QUIT: &str = "menu-quit";

fn platform() -> &'static str {
    if cfg!(windows) {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    }
}

/// <userData>: the same folder the Electron app used (%APPDATA%\Meetingly, ~/Library/Application Support/Meetingly,
/// ~/.config/Meetingly), so an existing install keeps its settings, meetings, account link and speech model.
pub fn user_data_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("MEETINGLY_USER_DATA") {
        return PathBuf::from(dir);
    }
    dirs::config_dir().unwrap_or_else(std::env::temp_dir).join("Meetingly")
}

const EDITABLE: [&str; 22] = [
    "outputLanguage", "audioLanguage", "audioSource", "transcriptionEngine", "audioDeviceId", "autoAnswer", "answerLength", "answerMemoryMinutes",
    "suggestions", "userName",
    "keepMeetingsLocal", "removeEcho", "keepRecordings", "stealth", "autoLaunch", "prompts", "activePromptId", "shortcuts",
    "noticeCalls", "ignoredPrograms", "remindEvents", "recordScreen",
];

const CAN_REMOVE_ECHO: bool = cfg!(all(target_os = "macos", target_arch = "aarch64"));
/// Elsewhere no sound is written at all.
const CAN_RECORD: bool = CAN_REMOVE_ECHO;

/// What this app can do only on some computers. The interface shows the controls of these (`Feature` in shared/types.ts).
fn features(people: &PeopleWorker) -> Vec<&'static str> {
    [("echo", CAN_REMOVE_ECHO), ("recordings", CAN_RECORD), ("people", people.is_ready()), ("calendar", calendar::is_possible()), ("calls", calls::is_possible()), ("screen", CAN_RECORD && screen_recorder::of_this_computer().is_some())].into_iter().filter(|(_, can)| *can).map(|(feature, _)| feature).collect()
}

/// Invokes that reach the hosted account and plan services; refused unless IGPT_RELAY_URL is set.
const HOSTED_CHANNELS: [&str; 7] =
    ["cloud:link-start", "cloud:link-cancel", "cloud:unlink", "cloud:open-web", "cloud:sync-now", "plan:refresh", "plan:upgrade"];

/// Account identity and credentials only change through their own flows (port of ipc/guard.ts).
fn renderer_settings_patch(input: &Value) -> Result<Value, String> {
    let obj = input.as_object().ok_or("Invalid settings update")?;
    let mut out = Map::new();
    for (k, v) in obj {
        if !EDITABLE.contains(&k.as_str()) {
            continue;
        }
        if ["autoLaunch", "stealth", "suggestions", "keepMeetingsLocal", "removeEcho", "keepRecordings", "noticeCalls", "remindEvents", "recordScreen"].contains(&k.as_str()) && !v.is_boolean() {
            return Err(format!("Invalid {k}: expected a boolean"));
        }
        out.insert(k.clone(), v.clone());
    }
    Ok(Value::Object(out))
}

fn refuse_hosted(channel: &str, hosted: bool) -> Result<(), String> {
    if HOSTED_CHANNELS.contains(&channel) && !hosted {
        return Err(format!("{channel}: the hosted service is off"));
    }
    Ok(())
}

/// The shortcuts to register, as (action, keys). Empty keys are off. When two actions have the same keys only the first
/// gets them, and the settings name both: it is no other app that owns them.
fn active_shortcuts(saved: &BTreeMap<String, String>, hosted: bool) -> Vec<(String, String)> {
    let mut taken = HashSet::new();
    let given = saved.iter().map(|(action, keys)| (action.clone(), keys.trim().to_string()));
    given
        .filter(|(action, keys)| !keys.is_empty() && (action != "dashboard" || hosted))
        .filter(|(_, keys)| keys.parse::<Shortcut>().map_or(true, |shortcut| taken.insert(shortcut.id())))
        .collect()
}

/// What is registered now in the place of all shortcuts. None: nothing, while new keys are recorded and while the app
/// quits. The press on Quit can end a recording, and then this is asked again. `stay` asks once more.
fn shortcuts_now(saved: &BTreeMap<String, String>, hosted: bool, paused: bool, quitting: bool) -> Option<Vec<(String, String)>> {
    (!paused && !quitting).then(|| active_shortcuts(saved, hosted))
}

/// The keys as people know them (keysLabel in src/lib/shortcuts.ts): "⌃⌥Space" on a Mac, "Alt+Shift+Space" elsewhere.
fn keys_label(keys: &str, mac: bool) -> String {
    let name = |key: &str| match key {
        "CommandOrControl" => if mac { "⌘" } else { "Ctrl" }.into(),
        "Control" => if mac { "⌃" } else { "Ctrl" }.into(),
        "Alt" if mac => "⌥".into(),
        "Shift" if mac => "⇧".into(),
        "Super" => "Win".into(),
        "Space" => t("Space"),
        key => key.to_string(),
    };
    keys.split('+').map(name).collect::<Vec<_>>().join(if mac { "" } else { "+" })
}

fn tray_tooltip(shortcuts: &BTreeMap<String, String>, mac: bool) -> String {
    match shortcuts.get("showToolbar").map(|keys| keys.trim()).filter(|keys| !keys.is_empty()) {
        Some(keys) => tv("Meetingly ({key} shows the toolbar)", &[("key", keys_label(keys, mac))]),
        None => "Meetingly".into(),
    }
}

/// The number of a person or of a line, as the page sends it.
fn number<N: TryFrom<i64>>(arg: &Value) -> Result<N, String> {
    arg.as_i64().and_then(|n| n.try_into().ok()).ok_or_else(|| "Expected a number".into())
}

/// SavedEndpoint in shared/types.ts.
fn saved_endpoint(saved: Saved, settings: Value) -> Value {
    let (confirm_host, unencrypted) = match saved {
        Saved::Done => (None, false),
        Saved::Confirm { host, unencrypted } => (Some(host), unencrypted),
    };
    json!({ "confirmHost": confirm_host, "unencrypted": unencrypted, "settings": settings })
}

/// suggestionsVisible in shared/types.ts.
fn suggestions_visible(settings: &Settings, status: &str, practice: bool) -> bool {
    settings.suggestions && status != "idle" && !practice
}

/// A new session has begun: nothing of the one before goes into its requests. Told by the session itself, because a
/// finish and a start can follow each other so fast that no listener sees "idle" in between.
pub fn session_started(chat: &ChatService, suggestions: &SuggestionService) {
    chat.begin_session();
    suggestions.reset();
}

/// Chat and suggestions follow the end of the recording session (`was` and `now` from RecordingSession::ended). After a
/// normal one its chat still goes along with new questions; after a private one nothing of it does, also when it turned
/// private while Finish waited for the last sentence.
pub fn session_changed(was: Option<bool>, now: Option<bool>, chat: &ChatService, suggestions: &SuggestionService) {
    let Some(private) = now.filter(|_| was != now) else { return };
    if private {
        chat.begin_session();
    } else {
        chat.reset_heard();
    }
    suggestions.reset();
}

/// What follows from a change of the session. An event can arrive late, when the next session has begun already, and
/// two can overtake each other. So this goes by the session as it is now, and never by the event.
pub struct SessionFollower {
    /// What `RecordingSession::ended` was at the last look.
    ended: Mutex<Option<bool>>,
    /// Held from the look at the session until the page has it, so that the page gets the newest state last.
    telling: Mutex<()>,
}

impl Default for SessionFollower {
    fn default() -> SessionFollower {
        SessionFollower { ended: Mutex::new(Some(false)), telling: Mutex::default() }
    }
}

impl SessionFollower {
    pub fn changed(&self, session: &RecordingSession, chat: &ChatService, suggestions: &SuggestionService, sound: &CurrentCapture) {
        {
            let mut was = self.ended.lock().unwrap();
            let now = session.ended();
            session_changed(*was, now, chat, suggestions);
            *was = now;
        }
        // The microphone is free as soon as Finish is pressed.
        if let (newest, true) = session.newest_is_over() {
            sound.session_over(newest);
        }
    }

    pub fn tell(&self, session: &RecordingSession, page: impl FnOnce(Value)) {
        let _in_order = self.telling.lock().unwrap();
        page(session.state());
    }
}

/// A finished utterance, on whichever thread the speech engine handed it on: the on-device one reads its worker on a
/// plain thread, where tokio::spawn panics. In a practice there is nobody to answer.
pub fn utterance_heard(utterance: &Value, session: &RecordingSession, chat: &Arc<ChatService>, suggestions: &Arc<SuggestionService>) {
    if session.is_practice() {
        return;
    }
    // Queued here and checked later: the end of the session drops what has not been checked yet.
    if serde_json::from_value(utterance.clone()).is_ok_and(|heard| chat.hear(&heard)) {
        tauri::async_runtime::spawn(chat.clone().drain());
    }
    suggestions.on_utterance();
    // In this order, so that the press on Finish cannot come in between unnoticed.
    if session.ended().is_some() {
        suggestions.reset();
    }
}

/// The lifecycle events that matter when diagnosing a session afterwards (main.ts instrument()).
pub fn log_lifecycle(session: &RecordingSession, chat: &ChatService, settings: &SettingsStore) {
    let last_status = Mutex::new(String::new());
    session.events.on("state", move |s| {
        let status = s["status"].as_str().unwrap_or("").to_string();
        let mut last = last_status.lock().unwrap();
        if *last != status {
            crate::info!("session", "status {status} connected={} source={} notice={}", s["connected"], s["audioSource"], s["notice"]);
            *last = status;
        }
    });
    session.events.on("utterance", |u| crate::info!("session", "utterance {} chars from {}", u["text"].as_str().map_or(0, |t| t.chars().count()), u["channel"]));
    chat.events.on("message", |m| crate::info!("chat", "{}/{} {} chars", m["role"].as_str().unwrap_or(""), m["kind"].as_str().unwrap_or(""), m["text"].as_str().map_or(0, |t| t.chars().count())));
    settings.on_change(|s, _| crate::info!("settings", "changed source={} autoAnswer={} answerLength={} audioLanguage={} outputLanguage={} stealth={}", s.audio_source, s.auto_answer, s.answer_length, s.audio_language, s.output_language, s.stealth));
}

/// The folder of the text files, which can be missing before the first one.
fn open_folder(app: &AppHandle, dir: &Path) {
    let _ = std::fs::create_dir_all(dir);
    let _ = app.opener().open_path(dir.to_string_lossy(), None::<&str>);
}

impl App {
    /// Builds every service and wires them together. Runs inside Tauri's setup.
    pub fn start(handle: &AppHandle, bridge: String) -> Result<Arc<App>, String> {
        let user_data = user_data_dir();
        // Before the log's folder is made in it.
        let closed = disk::close_dir(&user_data);
        let log_file = user_data.join("logs").join("meetingly.log");
        logger::delete_old_files(&log_file);
        Logger::new(log_file, Level::parse(&std::env::var("IGPT_LOG_LEVEL").unwrap_or_default())).install();
        logger::log_panics();
        let version = handle.package_info().version.to_string();
        crate::info!("app", "starting {version} {} (Rust)", platform());
        if let Err(e) = closed {
            crate::warn!("app", "the data folder cannot be closed to others: {e}");
        }
        let locale = std::env::var("IGPT_SMOKE_LOCALE").ok().or_else(sys_locale::get_locale).unwrap_or_else(|| "en".into());
        let settings = Arc::new(SettingsStore::new(user_data.join("settings.json"), Meta { version, platform: platform().into(), locale }));
        i18n::set_locale(&settings.ui_locale());
        crate::secret_box::init(user_data.clone());
        crate::secret_box::seal_legacy(&settings);

        let llm = Arc::new(Llm::new(settings.clone()));
        let meetings = Arc::new(MeetingStore::new(user_data.join("meetings.json")));
        let private_model = PrivateModelService::new(settings.clone());
        let reports = ReportGenerator::new(llm.clone(), private_model.clone(), meetings.clone(), settings.clone());
        let meeting_questions = MeetingQuestions::new(llm.clone(), private_model.clone(), meetings.clone(), settings.clone());
        let documents = Arc::new(DocumentStore::new(user_data.join("documents.json")));
        let model_dir = std::env::var("MEETINGLY_MODEL_DIR").map(PathBuf::from).unwrap_or_else(|_| user_data.join("models"));
        let asr_model = AsrModel::new(model_dir.clone(), &ASR_MODEL);
        let people_model = Arc::new(SetModel::new(&model_dir, &PEOPLE_MODEL));
        let people_worker = Arc::new(PeopleWorker::new(people_model.clone()));
        // Of its own, because the other one can still work on the meeting before.
        let live_ear = Arc::new(PeopleWorker::new(people_model));
        let refine = RefineModels::new(model_dir, Arc::new(crate::local_asr::warm_up));
        let lib_dir = handle.path().resource_dir().map(|d| d.join("transcribe")).ok().filter(|d| d.join(if cfg!(windows) { "transcribe.dll" } else if cfg!(target_os = "macos") { "libtranscribe.dylib" } else { "libtranscribe.so" }).exists());
        crate::local_asr::set_native_lib_dir(lib_dir.unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("vendor").join("transcribe").join(dev_platform_dir())));

        // Each session is also a .txt in Documents/Meetingly; a private one stays in the app's data folder.
        let transcripts = dirs::document_dir().unwrap_or_else(|| user_data.clone()).join("Meetingly");
        let autosave = TranscriptAutosave::new(transcripts, user_data.join("transcripts"));
        autosave.follow(&meetings);
        autosave.write_apart();
        let windows = Arc::new(WindowManager::new(handle.clone(), bridge));
        handle.manage(windows.clone());

        let recordings = Recordings::new(user_data.join("recordings"), settings.clone());
        recordings.follow(&reports, &meetings);
        let saved_people = Arc::new(SavedPeople::new(user_data.join("people.json"), crate::smoke::safe()));
        let people = People::new(people_worker.clone(), saved_people.clone(), recordings.clone(), meetings.clone(), autosave.clone());
        people.follow(&reports);
        let finished = Arc::new(Finished::new(people.clone(), recordings.clone(), reports.clone()));

        let plan = PlanService::new(settings.clone());
        let last_finished: Arc<Mutex<Option<String>>> = Default::default();
        let session = {
            let plan = plan.clone();
            let [files, files_f, files_d, files_s] = std::array::from_fn(|_| autosave.clone());
            let (last, settings_s) = (last_finished.clone(), settings.clone());
            let (on_sound, on_sound_end) = CAN_RECORD.then(|| recordings.hooks()).unzip();
            let (follows, windows) = (finished.clone(), windows.clone());
            RecordingSession::new(SessionDeps {
                settings: settings.clone(),
                meetings: meetings.clone(),
                asr_model: Some(asr_model.clone()),
                refine: Some(refine.clone()),
                cloud_transcription: Arc::new(move || plan.plan_name().as_deref() == Some("unlimited")),
                on_storing: Some(Arc::new(move |m| files.before_storing(m))),
                on_finished: Some(Arc::new(move |m| {
                    files_f.finish(m);
                    *last.lock().unwrap() = Some(m.id.clone());
                    follows.go_on(&m.id, windows.is_quitting());
                })),
                on_discarded: Some(Arc::new(move |id| files_d.discard(id))),
                on_started: Some(Arc::new(move || {
                    // A private one has nothing to do with Documents.
                    if !settings_s.get().keep_meetings_local {
                        files_s.ask_for_the_folder();
                    }
                })),
                on_sound,
                on_sound_end,
                names: Some(Arc::new(LiveNames::new(live_ear, saved_people.clone()))),
                create_socket: None,
            })
        };
        {
            let s = session.clone();
            autosave.set_draft(Arc::new(move || s.draft()));
        }
        let chat = {
            let w1 = windows.clone();
            let w2 = windows.clone();
            let settings_ready = settings.clone();
            let documents = documents.clone();
            let answers = settings.clone();
            ChatService::new(ChatDeps {
                settings: settings.clone(),
                llm: llm.clone(),
                session: session.clone(),
                capture: Arc::new(|| Box::pin(async { tokio::task::spawn_blocking(crate::screen_capture::capture_screen).await.map_err(|e| e.to_string())? })),
                hide_for_capture: Some(Arc::new(move || {
                    let visible = w1.hide_for_capture();
                    let w = w2.clone();
                    if !visible.is_empty() {
                        std::thread::sleep(Duration::from_millis(150));
                    }
                    Box::new(move || w.restore_after_capture(visible))
                })),
                can_auto_answer: Some(Arc::new(move || ai_ready(&settings_ready.get()))),
                documents: Some(Arc::new(move |question| documents.for_question(question, documents::ANSWER_CHARS, &answers.get().output_language))),
            })
        };
        let suggestions = SuggestionService::new(settings.clone(), llm.clone(), session.clone(), chat.clone());
        let audio: Arc<CurrentCapture> = Default::default();
        let captured = audio.clone();
        let practice = PracticeService::new(PracticeDeps {
            session: session.clone(),
            llm: llm.clone(),
            private: private_model.clone(),
            meetings: meetings.clone(),
            settings: settings.clone(),
            documents: documents.clone(),
            voice: Arc::new(SystemVoice::default()),
            hand_on_sound: Arc::new(move || {
                let out = captured.hand_on();
                Box::pin(async move {
                    if let Some(out) = out {
                        out.await;
                    }
                })
            }),
        });
        let unfinished = {
            let (session, practice, files) = (session.clone(), practice.clone(), autosave.clone());
            Unfinished::new(&user_data, Arc::new(move || session.draft().map(|m| files.with_file(m)).or_else(|| practice.draft())))
        };
        let copy = Arc::downgrade(&unfinished);
        autosave.before_a_change(move || {
            if let Some(Err(e)) = copy.upgrade().map(|copy| copy.save()) {
                crate::warn!("session", "could not save the unfinished meeting: {e}");
            }
        });
        // Before the reports that the last run left are looked for: this meeting can be one of them.
        unfinished.recover(&meetings, settings.get().keep_meetings_local);
        let opener = handle.clone();
        let cloud = CloudSync::new(
            settings.clone(),
            meetings.clone(),
            handle.package_info().version.to_string(),
            Arc::new(move |url: String| {
                if std::env::var("IGPT_SMOKE").is_err() {
                    let _ = opener.opener().open_url(url, None::<&str>);
                }
            }),
        );
        let own_key = Arc::new(OwnKeyService::new(settings.clone()));
        let opener = handle.clone();
        let calendar = Arc::new(Calendar::new(crate::smoke::diary().unwrap_or_else(calendar::of_this_computer), settings.clone(), move || {
            let _ = opener.opener().open_url(calendar::SYSTEM_SETTINGS, None::<&str>);
        }));
        let runs = session.clone();
        let asks = Asks::new(calls::of_this_computer(), calendar.clone(), settings.clone(), move || runs.going_on());

        let notices: Arc<Notices> = Default::default();
        let which_event = Arc::new(WhichEvent {
            calendar: calendar.clone(),
            session: session.clone(),
            meetings: meetings.clone(),
            autosave: autosave.clone(),
            settings: settings.clone(),
            notices: notices.clone(),
            told: Default::default(),
        });
        let after_meeting = AfterMeeting::of_this_computer(handle, &meetings, &settings, &reports);

        let app = Arc::new(App {
            handle: handle.clone(),
            user_data,
            screen: screen_recorder::of_this_computer().filter(|_| CAN_RECORD).map(|screen| {
                let session = session.clone();
                ScreenRecorder::new(screen, move || session.heard(), asks.clone(), recordings.clone(), settings.clone())
            }),
            settings,
            meetings,
            chat,
            suggestions,
            session,
            cloud,
            plan,
            own_key,
            private_model,
            reports,
            meeting_questions,
            practice,
            after_meeting,
            documents,
            calendar,
            which_event,
            asks,
            showing_ask: Default::default(),
            begins_with: Default::default(),
            windows,
            asr_model,
            refine,
            people_worker,
            people,
            finished,
            saved_people,
            damaged: Default::default(),
            autosave,
            recordings,
            unfinished,
            unfinished_failed: Default::default(),
            asked_to_quit: AtomicBool::new(false),
            quitting: Default::default(),
            notices,
            audio,
            follower: Default::default(),
            last_finished,
            own_key_pending: AtomicBool::new(false),
            meeting_pending: Mutex::new(None),
            last_shortcuts: Mutex::new(String::new()),
            shortcuts_paused: Mutex::new(false),
        });
        app.wire_events();
        app.apply_settings();
        {
            let a = Arc::downgrade(&app);
            app.settings.on_change(move |_, _| {
                if let Some(a) = a.upgrade() {
                    a.autosave.follow_privacy(&a.session);
                    // The copy for the next start must know at once that it is private.
                    a.save_unfinished();
                    a.check_storage();
                    a.apply_settings();
                    // A new meeting language applies at once, mid-session too.
                    a.session.sync_engine();
                    a.forget_old_model();
                    a.prefetch_refine();
                }
            });
        }
        app.background_start();
        Ok(app)
    }

    fn features(&self) -> Vec<&'static str> {
        [features(&self.people_worker), self.after_meeting.as_ref().map(|after| after.features()).unwrap_or_default()].concat()
    }

    fn background_start(self: &Arc<Self>) {
        let smoke = std::env::var("IGPT_SMOKE").is_ok();
        // A meeting left mid-report by a crash or a quit would sit on "processing" forever.
        let me = self.clone();
        tauri::async_runtime::spawn(async move {
            // Reads the whole archive, so not on the way to the first window.
            me.tell_damaged();
            if me.saved_people.is_anybody() {
                // Now, so that the keychain does not ask the user in the middle of a meeting. Nothing here waits for the answer.
                let me = me.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    me.people.tidy_voices();
                    me.voices_changed();
                });
            }
            // First, because those reports wait for the people.
            me.people.resume();
            me.reports.resume_unfinished().await;
        });
        self.autosave.resume();
        let me = self.clone();
        tauri::async_runtime::spawn(async move { me.recordings.tidy(&me.meetings, &me.unfinished).await });
        if !smoke && (calls::is_possible() || calendar::is_possible()) {
            self.asks.start();
        }
        if let (Some(screen), false) = (&self.screen, smoke) {
            screen.begin();
        }
        if hosted_enabled() {
            // Reconnect to the linked account, if any. Never blocks startup.
            let cloud = self.cloud.clone();
            tauri::async_runtime::spawn(async move { cloud.start().await });
            if !smoke {
                self.plan.start();
            }
        }
        // While listening, the transcript so far is saved every minute.
        let me = self.clone();
        tauri::async_runtime::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(60)).await;
                // The disk can take its time, and the threads of the runtime have the timers.
                let me = me.clone();
                let _ = tauri::async_runtime::spawn_blocking(move || me.save_all()).await;
            }
        });
        let me = Arc::downgrade(self);
        self.refine.on_download(Arc::new(move |file, download| {
            if let Some(a) = me.upgrade() {
                a.second_model(file, download);
            }
        }));
        // Fetch the on-device speech model in the background so the first Listen does not wait for it.
        let settings = self.settings.get();
        let on_device = settings.transcription_engine == "local" || settings.keep_meetings_local || !hosted_enabled();
        if on_device && !self.asr_model.is_ready() && !smoke {
            let me = self.clone();
            tauri::async_runtime::spawn(async move {
                let logged = Arc::new(Mutex::new(-10i32));
                let l = logged.clone();
                let notices = me.notices.clone();
                let id = me.asr_model.on_progress(move |p| {
                    notices.set(Cause::Model, Some(tv("Downloading the speech model, {percent}%. This happens once.", &[("percent", p.to_string())])));
                    let mut last = l.lock().unwrap();
                    if p as i32 >= *last + 10 {
                        *last = p as i32;
                        crate::info!("asr", "model download {p}%");
                    }
                });
                let result = me.asr_model.ensure().await;
                me.asr_model.off_progress(id);
                me.notices.set(Cause::Model, result.as_ref().err().cloned());
                match result {
                    Ok(_) => {
                        crate::info!("asr", "model ready");
                        me.prefetch_refine();
                    }
                    Err(e) => crate::warn!("asr", "the model is not here: {e}"),
                }
            });
        } else {
            self.prefetch_refine();
        }
    }

    /// The second model of a meeting language is on its way. Until it is there the transcript is the live model's, which
    /// makes far more mistakes in some languages, so the Transcript tab says so.
    fn second_model(self: &Arc<Self>, file: &str, download: Download) {
        if !matches!(download, Download::Percent(_)) {
            self.prefetch_people();
        }
        if refine_model_for(&self.settings.get().audio_language).is_none_or(|refine| refine.model.file != file) {
            return; // for a language that is not spoken any more
        }
        let line = match &download {
            Download::Percent(p) => Some(tv("Downloading the second speech model, {percent}%. Until it is here, the transcript has more mistakes.", &[("percent", p.to_string())])),
            Download::Ready => None,
            Download::Failed(why) => Some(format!("{why} {}", t("Without the second model the transcript has more mistakes."))),
        };
        self.notices.set(Cause::Model, line);
        if download == Download::Ready {
            let session = self.session.clone();
            tauri::async_runtime::spawn(async move { session.second_model_arrived().await });
        }
    }

    /// What is going on, for the next start in case this run does not get to the end of it.
    fn save_unfinished(&self) {
        let failed = self.unfinished.save().err();
        if let Some(e) = &failed {
            crate::warn!("session", "could not save the unfinished meeting: {e}");
        }
        *self.unfinished_failed.lock().unwrap() = failed.map(|e| disk::why(&e));
    }

    /// Every minute: what is going on, and everything that the disk did not take before.
    fn save_all(&self) {
        self.meetings.retry();
        self.recordings.settle(&self.meetings);
        self.unfinished.tidy(&self.meetings);
        self.settings.retry();
        self.save_unfinished();
        // It writes that copy once more before the text file is another one, so that the next start finds it.
        self.autosave.save();
        self.check_storage();
    }

    /// Everything of a stored meeting, see deletion.rs.
    async fn delete_meeting(&self, id: &str) -> Result<Option<String>, String> {
        let deletion = Deletion {
            meetings: &self.meetings,
            autosave: &self.autosave,
            recordings: &self.recordings,
            unfinished: &self.unfinished,
            reports: &self.reports,
            people: &self.people,
            practice: &self.practice,
            questions: &self.meeting_questions,
            session: &self.session,
            chat: &self.chat,
            suggestions: &self.suggestions,
            in_account: &|m| hosted_enabled() && self.cloud.has(m),
        };
        deletion.delete(id).await
    }

    /// Tells the user what is not on the disk, until it is.
    fn check_storage(&self) {
        let meetings = || self.meetings.unsaved().map(|why| format!("{} {why}", t("Your meetings could not be saved.")));
        let so_far = || self.unfinished_failed.lock().unwrap().clone().map(|why| format!("{} {why}", t("The meeting so far could not be saved.")));
        let settings = || self.settings.unsaved().map(|why| format!("{} {why}", t("Your settings could not be saved.")));
        let line = meetings().or_else(so_far).or_else(settings);
        if line.is_none() {
            self.asked_to_quit.store(false, Ordering::SeqCst);
        }
        for (cause, line) in [(Cause::Storage, line), (Cause::TextFile, self.autosave.problem())] {
            self.notices.set(cause, line.map(|line| format!("{line} {}", t("Meetingly tries again every minute."))));
        }
        self.notices.set(Cause::Recording, self.recordings.problem());
    }

    /// Something was done with the saved voices, or tried. That they cannot be opened is a line for as long as it is so. An old
    /// file about which there is a line can have gone with a voice.
    fn voices_changed(&self) {
        self.notices.set(Cause::Voices, self.saved_people.problem());
        self.notices.set(Cause::Damaged, self.damaged.line());
    }

    /// Damaged files are told at every start until the user has closed the line.
    fn tell_damaged(&self) {
        let line = |file: Option<PathBuf>, line: fn(&[(&str, String)]) -> String| file.map(|file| {
            let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
            (file, line(&[("file", name)]))
        });
        let lines = [
            line(self.settings.take_set_aside(), |file| tv("Your settings could not be read, so all of them are at their defaults, “Keep meetings on this computer” too. The old file is kept in the app's own folder: {file}", file)),
            line(self.meetings.take_set_aside(), |file| tv("Your meetings could not be read, so the list is empty. The old file is kept in the app's own folder: {file}", file)),
            line(self.unfinished.damaged(), |file| tv("A meeting that was cut short could not be read. The old file is kept in the app's own folder: {file}", file)),
            line(self.documents.take_set_aside(), |file| tv("Your documents could not be read. The old file is kept in the app's own folder: {file}", file)),
            line(self.saved_people.take_set_aside(), |file| tv("The saved voices could not be read. The old file is kept in the app's own folder: {file}", file)),
        ];
        self.damaged.set(lines.into_iter().flatten().collect());
        self.notices.set(Cause::Damaged, self.damaged.line());
    }

    /// The line about a model goes when everything is here that the meeting language needs.
    fn forget_old_model(&self) {
        let code = self.settings.get().audio_language;
        if self.asr_model.is_ready() && (refine_model_for(&code).is_none() || self.refine.is_ready(&code)) {
            self.notices.set(Cause::Model, None);
        }
    }

    /// The meeting language's second-pass model comes after the live one, and again when the language changes.
    fn prefetch_refine(&self) {
        let s = self.settings.get();
        let on_device = s.transcription_engine == "local" || s.keep_meetings_local || self.plan.plan_name().as_deref() != Some("unlimited");
        if on_device && self.asr_model.is_ready() && std::env::var("IGPT_SMOKE").is_err() {
            let on_its_way = self.refine.prefetch(&s.audio_language);
            if !on_its_way {
                self.prefetch_people();
            }
        }
    }

    /// The model that tells people apart comes after the speech models. Without those there is nothing to tell apart.
    fn prefetch_people(&self) {
        if std::env::var("IGPT_SMOKE").is_ok() {
            return;
        }
        let notices = self.notices.clone();
        self.people_worker.prefetch(move |download| {
            let line = match download {
                Download::Percent(p) => Some(tv("Downloading the model that tells people apart, {percent}%. This happens once.", &[("percent", p.to_string())])),
                Download::Ready => None,
                Download::Failed(why) => Some(format!("{why} {}", t("Without it the transcript does not say which person on the other side spoke. Meetingly tries again at its next start."))),
            };
            notices.set(Cause::People, line);
        });
    }

    fn apply_settings(self: &Arc<Self>) {
        let s = self.settings.get();
        i18n::set_locale(&self.settings.ui_locale());
        self.windows.set_stealth(s.stealth);
        if let Some(after) = &self.after_meeting {
            after.set_stealth(s.stealth);
        }
        if !cfg!(debug_assertions) {
            let auto = self.handle.autolaunch();
            let _ = if s.auto_launch { auto.enable() } else { auto.disable() };
        }
        let serialized = serde_json::to_string(&s.shortcuts).unwrap_or_default();
        let changed = {
            let mut last = self.last_shortcuts.lock().unwrap();
            let changed = *last != serialized;
            *last = serialized;
            changed
        };
        if changed {
            self.register_shortcuts(None);
        }
    }

    /// Global shortcuts from the settings. The ones that the system refuses are reported to the Settings tab; a Mac
    /// refuses none because of another app. `pause` turns them off while new keys are recorded, or on again. Only one
    /// change at a time, and never on the main thread once the app runs: registering waits for that thread.
    fn register_shortcuts(self: &Arc<Self>, pause: Option<bool>) {
        let mut paused = self.shortcuts_paused.lock().unwrap();
        *paused = pause.unwrap_or(*paused);
        let gs = self.handle.global_shortcut();
        let _ = gs.unregister_all();
        let shortcuts = self.settings.get().shortcuts;
        let Some(active) = shortcuts_now(&shortcuts, hosted_enabled(), *paused, self.windows.is_quitting()) else { return };
        let mut failed = vec![];
        if let Some(tray) = self.handle.tray_by_id("main") {
            let _ = tray.set_tooltip(Some(tray_tooltip(&shortcuts, cfg!(target_os = "macos"))));
        }
        for (action, accelerator) in active {
            let me = Arc::downgrade(self);
            let act = action.clone();
            let ok = gs.on_shortcut(accelerator.as_str(), move |_app, _sc, event| {
                if event.state == ShortcutState::Pressed {
                    if let Some(me) = me.upgrade() {
                        me.run_shortcut(&act);
                    }
                }
            });
            if ok.is_err() {
                crate::warn!("shortcuts", "could not register {action} = {accelerator}");
                failed.push(action);
            }
        }
        self.settings.set_shortcut_conflicts(failed);
        self.windows.broadcast("settings:changed", self.settings.view());
    }

    fn run_shortcut(self: &Arc<Self>, action: &str) {
        let w = &self.windows;
        match action {
            "showToolbar" => w.center_main(),
            "toggleAll" => w.toggle_all(),
            "chat" => w.toggle_panel("answers"),
            "dashboard" => {
                let cloud = self.cloud.clone();
                tauri::async_runtime::spawn(async move { cloud.open_web("").await });
            }
            "screenshot" => {
                w.show_panel("answers", false);
                let chat = self.chat.clone();
                tauri::async_runtime::spawn(async move {
                    let _ = chat.screenshot(None).await;
                });
            }
            "listen" if self.session.state()["finishing"] == true => {
                self.tell_for_a_moment(t("The last meeting is still being saved. Try again in a moment."));
            }
            "listen" => match self.session.status().as_str() {
                "idle" => {
                    w.show_panel("transcript", false);
                    let me = self.clone();
                    tauri::async_runtime::spawn(async move {
                        let _ = me.listen(None).await;
                    });
                }
                "recording" => {
                    self.session.pause();
                }
                "paused" => {
                    self.session.resume();
                }
                _ => {}
            },
            "moveLeft" => w.move_main(-1.0, 0.0),
            "moveRight" => w.move_main(1.0, 0.0),
            "moveUp" => w.move_main(0.0, -1.0),
            "moveDown" => w.move_main(0.0, 1.0),
            _ => {}
        }
    }

    fn tell_for_a_moment(&self, line: String) {
        self.notices.set(Cause::Shortcut, Some(line));
        let notices = self.notices.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_secs(4)).await;
            notices.set(Cause::Shortcut, None);
        });
    }

    /// The one way to begin a meeting: the Listen button, the shortcut and the answer to a question all come here. The
    /// panel then opens the devices, as soon as it hears of the session. `event` is the one of the calendar that the
    /// question was about. Whoever hears "started" finds it in `begins_with`, and gives it to the meeting (which_event.rs).
    async fn listen(&self, event: Option<Event>) -> Result<Value, String> {
        // A start while a session goes on changes nothing.
        if self.session.going_on().is_none() {
            *self.begins_with.lock().unwrap() = event;
        }
        let started = self.session.start().await;
        // Neither a practice nor the next meeting has to do with it.
        *self.begins_with.lock().unwrap() = None;
        started
    }

    async fn finish(&self) -> Option<Meeting> {
        self.audio.finish().await;
        let meeting = self.session.finish().await;
        self.check_storage();
        meeting
    }

    /// Does what the user has answered to a question, like the buttons of the toolbar.
    async fn carry_out(&self, order: Order) {
        match order {
            Order::Listen { event, join } => {
                self.windows.show_panel_quietly("transcript");
                if let Some(link) = join {
                    let _ = self.handle.opener().open_url(link, None::<&str>);
                }
                // The toolbar says why when it fails.
                let _ = self.listen(event).await;
            }
            Order::Finish => match self.finish().await {
                Some(meeting) => {
                    self.open_meeting(meeting.id);
                    self.windows.show_panel_quietly("meetings");
                }
                None if self.session.state()["heard"] == false => self.tell_for_a_moment(t("Nothing was heard, so no meeting was saved.")),
                None => {}
            },
        }
    }

    /// The window of the question follows the question that there is now.
    fn show_question(&self) {
        let _in_order = self.showing_ask.lock().unwrap();
        if self.windows.is_quitting() {
            return;
        }
        let ask = self.asks.state();
        self.windows.send("ask", "ask:changed", ask.clone());
        self.windows.show_ask(!ask.is_null());
    }

    /// Lets go of its page when there has been no question for a while.
    fn close_question(&self) {
        let _in_order = self.showing_ask.lock().unwrap();
        if self.asks.state().is_null() {
            self.windows.close_ask();
        }
    }

    /// The panel is wider while the suggestions rail shows (during a meeting, setting on).
    fn fit_panel(&self) {
        let extra = if suggestions_visible(&self.settings.get(), &self.session.status(), self.session.is_practice()) { SUGGESTIONS_WIDTH } else { 0.0 };
        self.windows.set_panel_extra(extra);
    }

    /// Pushes events from the services to the windows (registerIpc's second half).
    fn wire_events(self: &Arc<Self>) {
        log_lifecycle(&self.session, &self.chat, &self.settings);
        let (chat, suggestions) = (self.chat.clone(), self.suggestions.clone());
        self.session.events.on("started", move |_| session_started(&chat, &suggestions));
        let me = Arc::downgrade(self);
        self.session.events.on("started", move |_| {
            let Some(a) = me.upgrade() else { return };
            let event = a.begins_with.lock().unwrap().take();
            a.which_event.begins(event);
        });
        let w = self.windows.clone();
        let me = Arc::downgrade(self);
        self.session.events.on("state", move |_| {
            let Some(a) = me.upgrade() else { return };
            a.follower.changed(&a.session, &a.chat, &a.suggestions, &a.audio);
            if !a.windows.is_quitting() {
                a.fit_panel();
                if a.session.ended().is_none() {
                    a.windows.ensure("chat");
                }
            }
            a.forget_old_model();
            a.notices.set(Cause::Late, a.session.is_late().then(|| t("The computer is busy, so the transcript is late. Finish the meeting when this line is gone, or its last minutes will be missing.")));
            a.tell_session();
        });
        if let Some(screen) = &self.screen {
            let follows = screen.clone();
            self.session.events.on("state", move |_| follows.session_changed());
            let me = Arc::downgrade(self);
            screen.events.on("state", move |_| {
                let Some(a) = me.upgrade() else { return };
                a.notices.set(Cause::Screen, a.screen.as_ref().and_then(|screen| screen.problem()));
                a.tell_session();
            });
        }
        let asks = self.asks.clone();
        self.session.events.on("state", move |_| asks.session_changed());
        let me = Arc::downgrade(self);
        self.asks.events.on("changed", move |_| {
            let Some(a) = me.upgrade() else { return };
            // Whoever told it can be the thread of the windows, which must not wait for itself.
            tauri::async_runtime::spawn(async move {
                a.show_question();
                tokio::time::sleep(Duration::from_secs(30)).await;
                a.close_question();
            });
        });
        let w1 = w.clone();
        self.session.events.on("transcript", move |e| w1.broadcast("session:transcript", e.clone()));
        let w15 = w.clone();
        self.session.events.on("named", move |e| w15.broadcast("transcript:named", e.clone()));
        let me = Arc::downgrade(self);
        self.session.events.on("utterance", move |u| {
            let Some(a) = me.upgrade() else { return };
            a.windows.broadcast("session:utterance", u.clone());
            utterance_heard(u, &a.session, &a.chat, &a.suggestions);
        });
        let w11 = w.clone();
        self.practice.events.on("state", move |s| w11.broadcast("practice:state", s.clone()));
        let w2 = w.clone();
        self.suggestions.events.on("state", move |s| w2.broadcast("suggestions:state", s.clone()));
        let w3 = w.clone();
        let plan = self.plan.clone();
        self.chat.events.on("message", move |m| {
            w3.broadcast("chat:message", m.clone());
            // Usage moves with every answer and every limit error.
            if m["role"] == "assistant" {
                plan.refresh_soon(Duration::from_secs(2));
            }
        });
        // A hands-free answer is useless if the panel is hidden; never un-hides the app on its own, nor takes the keyboard.
        let w4 = w.clone();
        self.chat.events.on("auto-answer", move |_| w4.show_panel("answers", true));
        let w5 = w.clone();
        self.chat.events.on("chunk", move |c| w5.send("chat", "chat:chunk", c.clone()));
        let w6 = w.clone();
        self.chat.events.on("busy", move |b| w6.broadcast("chat:busy", b.clone()));
        let w7 = w.clone();
        self.chat.events.on("cleared", move |_| w7.broadcast("chat:cleared", Value::Null));
        let handle = self.handle.clone();
        self.meetings.on_changed(move |_| {
            let _ = handle.emit("meetings:changed", Value::Null);
        });
        self.unfinished.follow(&self.session, &self.practice, &self.meetings);
        let me = Arc::downgrade(self);
        self.meetings.on_changed(move |_| {
            if let Some(a) = me.upgrade() {
                a.check_storage();
            }
        });
        let me = Arc::downgrade(self);
        self.autosave.events.on("worked", move |_| {
            if let Some(a) = me.upgrade() {
                a.check_storage();
            }
        });
        let me = Arc::downgrade(self);
        self.recordings.events.on("problem", move |_| {
            if let Some(a) = me.upgrade() {
                a.notices.set(Cause::Recording, a.recordings.problem());
            }
        });
        let me = Arc::downgrade(self);
        self.session.events.on("state", move |state| {
            if let Some(a) = me.upgrade().filter(|_| state["status"] == "idle") {
                // From here on the archive says whether the meeting is on the disk.
                *a.unfinished_failed.lock().unwrap() = None;
                a.check_storage();
            }
        });
        let w13 = w.clone();
        // An opened meeting plays the file that is there now.
        self.recordings.events.on("changed", move |_| w13.broadcast("meetings:changed", Value::Null));
        let recordings = self.recordings.clone();
        self.cloud.events.on("deleted", move |id| drop(recordings.delete(id.as_str().unwrap_or_default(), What::All)));
        let w8 = w.clone();
        self.cloud.events.on("state", move |s| {
            crate::info!("cloud", "status {}", s["status"].as_str().unwrap_or(""));
            w8.broadcast("cloud:state", s.clone());
        });
        let w12 = w.clone();
        self.notices.events.on("state", move |s| w12.broadcast("app:notices", s.clone()));
        let me = Arc::downgrade(self);
        self.people_worker.events.on("ready", move |_| {
            let Some(a) = me.upgrade() else { return };
            a.windows.broadcast("app:features", json!(a.features()));
            a.people.model_has_come();
        });
        let w14 = w.clone();
        self.people.events.on("changed", move |_| w14.broadcast("meetings:changed", Value::Null));
        let w9 = w.clone();
        self.plan.events.on("state", move |s| w9.broadcast("plan:state", s.clone()));
        let w10 = w.clone();
        self.windows.events.on("state", move |s| w10.broadcast("windows:state", s.clone()));
        // Linking or unlinking, or an own key, changes the plan itself.
        let identity = |s: &Settings| format!("{}|{}", s.cloud.as_ref().map(|c| c.token.clone()).unwrap_or_default(), if s.own_key.is_some() { "own" } else { "" });
        let last_identity = Mutex::new(identity(&self.settings.get()));
        let me = Arc::downgrade(self);
        self.settings.on_change(move |s, _| {
            let Some(a) = me.upgrade() else { return };
            let id = identity(s);
            {
                let mut last = last_identity.lock().unwrap();
                if *last != id {
                    *last = id;
                    a.plan.refresh_soon(Duration::from_millis(500));
                }
            }
            a.asks.settings_changed();
            a.fit_panel();
            // Turned on mid-session: start from what was said so far.
            if suggestions_visible(s, &a.session.status(), a.session.is_practice()) {
                a.suggestions.on_utterance();
            }
            a.windows.broadcast("settings:changed", a.settings.view());
            // Session state carries the audio source, so the capture restarts when it changes mid-session.
            a.tell_session();
        });
    }

    fn tell_session(&self) {
        self.follower.tell(&self.session, |state| self.windows.broadcast("session:state", self.with_picture(state)));
    }

    /// The state of the session, and whether its picture is recorded.
    fn with_picture(&self, mut session: Value) -> Value {
        if let Some(screen) = &self.screen {
            session["screen"] = json!(screen.state());
        }
        session
    }

    /// The menu that a Mac app has even when it shows none: Cmd+C and Cmd+V come from it, and Cmd+Q. The system's own
    /// Quit ends the app without a word to it, so this one takes its place.
    #[cfg(target_os = "macos")]
    pub fn create_menu(self: &Arc<Self>) -> tauri::Result<()> {
        let menu = Menu::default(&self.handle)?;
        let items = menu.items()?;
        let app_menu = items.first().and_then(|item| item.as_submenu()).ok_or_else(|| std::io::Error::other("no app menu"))?;
        if let Some(quit) = app_menu.items()?.last() {
            app_menu.remove(quit)?;
        }
        app_menu.append(&MenuItem::with_id(&self.handle, MENU_QUIT, t("Quit Meetingly"), true, Some("CmdOrCtrl+Q"))?)?;
        self.handle.set_menu(menu)?;
        let me = Arc::downgrade(self);
        self.handle.on_menu_event(move |_, event| {
            if let Some(a) = me.upgrade().filter(|_| event.id().as_ref() == MENU_QUIT) {
                a.quit();
            }
        });
        Ok(())
    }

    pub fn create_tray(self: &Arc<Self>) -> tauri::Result<()> {
        let h = &self.handle;
        let item = |id: &str, label: &str| MenuItem::with_id(h, id, t(label), true, None::<&str>);
        let menu = Menu::with_items(
            h,
            &[
                &item("show", "Show toolbar")?,
                &item("toggle", "Show / hide all windows")?,
                &item("transcript", "Live transcript")?,
                &item("transcripts", "Open saved transcripts")?,
                &PredefinedMenuItem::separator(h)?,
                &item("ownkey", "Use your own API key…")?,
                &item("logs", "Open the log folder")?,
                &PredefinedMenuItem::separator(h)?,
                &item("quit", "Quit Meetingly")?,
            ],
        )?;
        if hosted_enabled() {
            // After the separator that follows "Open saved transcripts".
            menu.insert_items(&[&item("web", "Open web dashboard")?, &item("guide", "Guide")?], 5)?;
        }
        let me = Arc::downgrade(self);
        let icon = h.default_window_icon().cloned();
        let mut builder = TrayIconBuilder::with_id("main").menu(&menu).tooltip(tray_tooltip(&self.settings.get().shortcuts, cfg!(target_os = "macos"))).on_menu_event(move |app, event| {
            let Some(a) = me.upgrade() else { return };
            match event.id().as_ref() {
                "show" => a.windows.center_main(),
                "toggle" => a.windows.toggle_all(),
                "transcript" => a.windows.show_panel("transcript", false),
                "transcripts" => {
                    // Apart, because this is the thread of the windows, and macOS can ask about the folder first.
                    let (app, dir) = (app.clone(), a.autosave.dir.clone());
                    tauri::async_runtime::spawn_blocking(move || open_folder(&app, &dir));
                }
                "web" | "guide" => {
                    let cloud = a.cloud.clone();
                    let page = if event.id().as_ref() == "guide" { "guide" } else { "" };
                    tauri::async_runtime::spawn(async move { cloud.open_web(page).await });
                }
                "ownkey" => a.open_own_key_form(),
                "logs" => {
                    if let Some(f) = crate::logger::log_file() {
                        let _ = app.opener().reveal_item_in_dir(f);
                    }
                }
                "quit" => a.quit(),
                _ => {}
            }
        });
        if let Some(icon) = icon {
            builder = builder.icon(icon);
        }
        builder.build(h)?;
        Ok(())
    }

    /// The tray's "Use your own API key…": the panel on Answers with the own-key form open.
    fn open_own_key_form(&self) {
        self.own_key_pending.store(true, Ordering::SeqCst);
        self.windows.show_panel("answers", false);
        self.windows.send("chat", "ownkey:open", Value::Null);
    }

    /// The panel on the Meetings tab with this meeting open.
    pub fn show_meeting(&self, id: String) {
        self.open_meeting(id);
        self.windows.show_panel("meetings", false);
    }

    fn open_meeting(&self, id: String) {
        *self.meeting_pending.lock().unwrap() = Some(id.clone());
        self.windows.send("chat", "meetings:open", json!(id));
    }

    /// Quitting mid-session saves it, see `end_session`. When Finish is already at it, this waits until the meeting is
    /// stored.
    pub fn quit(self: &Arc<Self>) {
        let Ok(alone) = self.quitting.clone().try_lock_owned() else { return };
        crate::info!("app", "quitting");
        self.windows.set_quitting(true);
        let _ = self.handle.global_shortcut().unregister_all();
        let me = self.clone();
        tauri::async_runtime::spawn(async move {
            let _alone = alone;
            me.end_session().await;
            me.meetings.retry();
            if me.meetings.unsaved().is_some() && !me.asked_to_quit.swap(true, Ordering::SeqCst) {
                return me.stay();
            }
            // A downloaded update goes in now; its installer restarts the app.
            crate::updater::install_pending();
            me.handle.exit(0);
        });
    }

    /// Quit would lose a meeting that the disk did not take.
    fn stay(self: &Arc<Self>) {
        crate::warn!("app", "not quitting: the archive is not on the disk");
        self.windows.set_quitting(false);
        self.finished.stay();
        self.register_shortcuts(None);
        let why = self.meetings.unsaved().unwrap_or_default();
        let what_now = if why == disk::full() { t("Free some space and quit again. If you quit now, the last meeting is lost.") } else { t("Quit again if you want to leave anyway. The last meeting is then lost.") };
        self.notices.set(Cause::Storage, Some(format!("{} {why} {what_now}", t("Your meetings could not be saved."))));
        self.windows.center_main();
    }

    /// Like Finish, within the same 3 seconds: the meeting and its .txt now, the report on the next start. A practice
    /// stops speaking, and is stored with the answers so far, without feedback.
    async fn end_session(&self) {
        self.audio.finish().await;
        self.practice.stop().await;
        if crate::smoke::discards() {
            self.session.cancel();
        } else {
            self.session.finish().await;
        }
        let _ = tokio::time::timeout(SOUND_LIMIT, async {
            if let Some(screen) = &self.screen {
                screen.settled().await;
            }
            self.recordings.written().await;
            // Last, because it can wait for the user. The archive says what is left of it.
            self.autosave.settled().await;
        })
        .await;
        self.recordings.leaving();
    }

    /// The app ends now, whoever wanted that: after `quit` there is nothing left to do, but a log out or a restart of
    /// the computer comes without a word, and gives a few seconds. What is not done by then waits for the next start.
    /// Runs on the thread of the windows, so nothing in here may wait for a window.
    pub fn save_at_exit(&self) {
        self.windows.set_quitting(true);
        self.save_unfinished();
        let ended = tauri::async_runtime::block_on(async { tokio::time::timeout(EXIT_LIMIT, self.end_session()).await });
        // What it listened to the other side with is taken back, so that nothing of it stays in the system.
        #[cfg(target_os = "macos")]
        crate::system_tap::wait_until_gone(Duration::from_secs(1));
        crate::info!("app", "{}", if ended.is_ok() { "ended" } else { "ended before everything was saved" });
    }

    /// The renderer's `window.api.invoke(channel, ...args)`.
    pub async fn invoke(self: &Arc<Self>, label: &str, channel: &str, args: Vec<Value>) -> Result<Value, String> {
        if let Some(kind) = WindowManager::kind_of(label) {
            self.windows.page_loaded(kind);
        }
        let arg = |i: usize| args.get(i).cloned().unwrap_or(Value::Null);
        let s = |i: usize| arg(i).as_str().unwrap_or("").to_string();
        let ok = Ok(Value::Null);
        refuse_hosted(channel, hosted_enabled())?;
        match channel {
            "settings:get" => Ok(self.settings.view()),
            "settings:update" => {
                let patch = renderer_settings_patch(&arg(0))?;
                self.settings.update(&patch, Origin::Local);
                match self.settings.unsaved() {
                    Some(why) => Err(format!("{} {why}", t("Your settings could not be saved."))),
                    None => Ok(self.settings.view()),
                }
            }
            "shortcuts:pause" => {
                self.register_shortcuts(Some(arg(0) == true));
                ok
            }
            "windows:state" => Ok(self.windows.state()),
            "windows:show" => {
                self.windows.show(&s(0), false);
                ok
            }
            "windows:hide" => {
                self.windows.hide(&s(0));
                ok
            }
            "windows:toggle" => Ok(json!(self.windows.toggle(&s(0)))),
            "windows:toggle-all" => {
                self.windows.toggle_all();
                ok
            }
            "panel:show" => {
                self.windows.show_panel(&s(0), false);
                ok
            }
            "panel:toggle" => {
                self.windows.toggle_panel(&s(0));
                ok
            }
            "panel:set-tab" => {
                self.windows.set_panel_tab(&s(0));
                ok
            }
            "windows:fit" => {
                if let Some(kind) = WindowManager::kind_of(label) {
                    let v = arg(0);
                    self.windows.fit(kind, v["width"].as_f64().unwrap_or(0.0), v["height"].as_f64().unwrap_or(0.0));
                }
                ok
            }
            "windows:drag" => {
                let v = arg(0);
                let fine = |n: &Value| n.as_f64().map_or(false, |x| x.is_finite() && x.abs() < 20_000.0);
                let phase = v["phase"].as_str().unwrap_or("");
                if ["start", "move", "end"].contains(&phase) && fine(&v["dx"]) && fine(&v["dy"]) {
                    self.windows.drag_main(phase, v["dx"].as_f64().unwrap(), v["dy"].as_f64().unwrap());
                }
                ok
            }
            "transcripts:reveal" => {
                let last = self.last_finished.lock().unwrap().clone().and_then(|id| self.meetings.get(&id)?.text_file);
                let (app, dir) = (self.handle.clone(), self.autosave.dir.clone());
                // Apart, because macOS can ask about the folder first.
                tauri::async_runtime::spawn_blocking(move || match last.and_then(|file| file.places().map(PathBuf::from).find(|place| place.exists())) {
                    Some(file) => drop(app.opener().reveal_item_in_dir(file)),
                    None => open_folder(&app, &dir),
                });
                ok
            }
            "app:features" => Ok(json!(self.features())),
            "calendar:state" => {
                self.which_event.look_at_the_permission();
                Ok(self.calendar.state().await)
            }
            "calendar:connect" => {
                let connected = self.calendar.connect().await;
                self.which_event.look_at_the_permission();
                connected
            }
            "calendar:set" => self.calendar.choose(&s(0), arg(1) == true),
            "ask:state" => Ok(self.asks.state()),
            "ask:answer" => {
                let answer: Answer = serde_json::from_value(arg(0)).map_err(|e| e.to_string())?;
                if let Some(order) = self.asks.answer(answer) {
                    self.carry_out(order).await;
                }
                ok
            }
            "app:notices" => Ok(self.notices.state()),
            "app:notice-seen" => {
                match s(0).as_str() {
                    "sound" => self.notices.set(Cause::Sound, None),
                    "calendar" => self.notices.set(Cause::Calendar, None),
                    "recording" => self.recordings.problem_seen(),
                    "screen" => {
                        if let Some(screen) = &self.screen {
                            screen.problem_seen();
                        }
                    }
                    _ => {
                        self.damaged.set(vec![]);
                        self.notices.set(Cause::Damaged, None);
                        if let Err(e) = disk::damaged_seen(&self.user_data) {
                            crate::warn!("app", "the line about a damaged file comes again: {e}");
                        }
                    }
                }
                ok
            }
            "app:quit" => {
                self.quit();
                ok
            }
            "app:open-logs" => {
                if let Some(f) = crate::logger::log_file() {
                    let _ = self.handle.opener().reveal_item_in_dir(f);
                }
                ok
            }
            "app:log" => {
                let e = arg(0);
                let level = Level::parse(e["level"].as_str().unwrap_or("info"));
                let data = e["data"].as_str().map(String::from).or(e.get("data").filter(|d| !d.is_null()).map(Value::to_string)).map(|d| json!(logger::without_quotes(&d)));
                logger::log(level, &format!("ui:{}", e["scope"].as_str().unwrap_or("")), &logger::without_quotes(e["message"].as_str().unwrap_or("")), data.as_ref());
                ok
            }
            "session:state" => Ok(self.with_picture(self.session.state())),
            "session:start" => self.listen(None).await,
            "session:pause" => Ok(self.with_picture(self.session.pause())),
            "session:resume" => Ok(self.with_picture(self.session.resume())),
            "session:finish" => Ok(serde_json::to_value(self.finish().await).unwrap_or(Value::Null)),
            "session:cancel" => Ok(self.with_picture(self.session.cancel())),
            "screen:start" | "screen:stop" => {
                let screen = self.screen.clone().ok_or_else(|| format!("{channel} is not possible on this computer"))?;
                let starts = channel == "screen:start";
                // Not waited for: the user can take a while to choose a window.
                tauri::async_runtime::spawn(async move { if starts { screen.start().await } else { screen.stop().await } });
                ok
            }
            "session:audio" => ok, // the Rust app captures audio itself (audio:start)
            "session:transcript" => Ok(json!(self.session.transcript())),
            "session:last-utterance" => Ok(serde_json::to_value(self.session.last_to_answer()).unwrap_or(Value::Null)),
            "audio:start" => {
                let v = arg(0);
                // What is wrong with the sound can change at any time, so it comes as a notice and not as a warning.
                let started = Ok(json!({ "warnings": [] }));
                let number = v["number"].as_f64().unwrap_or(0.0);
                // Smoke runs feed a speech file instead: never the real microphone or system sound.
                if !self.audio.begin(number) || std::env::var("IGPT_SMOKE").is_ok() {
                    return started;
                }
                let (of, _) = self.session.newest_is_over();
                let session = self.session.clone();
                let handle = self.handle.clone();
                let target = label.to_string();
                let (hears, notices) = (session.clone(), self.notices.clone());
                let settings = self.settings.clone();
                let listeners = Listeners {
                    on_chunk: Arc::new(move |pcm| session.send_audio(&pcm)),
                    on_levels: Arc::new(move |mic, sys| {
                        let _ = handle.emit_to(target.as_str(), "audio:levels", json!({ "microphone": mic, "system": sys }));
                    }),
                    on_hears: Arc::new(move |other_side| hears.set_hears_other_side(other_side)),
                    on_notice: Arc::new(move |line| notices.set(Cause::Sound, line)),
                    removes_echo: Arc::new(move || CAN_REMOVE_ECHO && settings.remove_echo()),
                };
                let capture = audio_capture::start(v["source"].as_str().unwrap_or("both"), v["deviceId"].as_str().unwrap_or(""), self.audio.heard(of), listeners)
                    .inspect_err(|why| self.practice.microphone_failed(why))?;
                self.audio.set(number, of, capture);
                // It may have ended while the devices opened.
                if let (newest, true) = self.session.newest_is_over() {
                    self.audio.session_over(newest);
                }
                started
            }
            "audio:stop" => {
                self.audio.stop(arg(0).as_f64().unwrap_or(0.0));
                ok
            }
            "audio:devices" => Ok(serde_json::to_value(audio_capture::list_inputs()).unwrap_or(json!([]))),
            "chat:history" => Ok(serde_json::to_value(self.chat.history()).unwrap_or(json!([]))),
            // The reply streams back through events.
            "chat:send" => Ok(json!(self.chat.send_typed(&s(0)))),
            "chat:answer-last" => Ok(json!(self.chat.clone().answer_last().await)),
            "chat:clear" => {
                self.chat.clear();
                ok
            }
            "chat:screenshot" => self.chat.clone().screenshot(arg(0).as_str().map(String::from)).await,
            "suggestions:state" => Ok(self.suggestions.state()),
            "suggestions:refresh" => {
                tauri::async_runtime::spawn(self.suggestions.clone().refresh());
                ok
            }
            "suggestions:use" => {
                // The answer lands in the Answers tab: show it, even when the transcript tab was open.
                if self.suggestions.use_item(&s(0)) {
                    self.windows.show_panel("answers", false);
                }
                ok
            }
            "cloud:state" => Ok(self.cloud.state()),
            "cloud:link-start" => self.cloud.link_start().await,
            "cloud:link-cancel" => Ok(self.cloud.link_cancel()),
            "cloud:unlink" => Ok(self.cloud.unlink().await),
            "cloud:open-web" => {
                self.cloud.open_web(&s(0)).await;
                ok
            }
            "cloud:sync-now" => Ok(self.cloud.sync_now().await),
            "plan:state" => Ok(self.plan.state()),
            "plan:refresh" => Ok(self.plan.refresh().await),
            "plan:upgrade" => {
                self.cloud.open_web("billing").await;
                ok
            }
            "ownkey:models" => {
                let input: OwnKeyInput = serde_json::from_value(arg(0)).map_err(|e| e.to_string())?;
                Ok(json!(self.own_key.models(input).await?))
            }
            "ownkey:save" => {
                let input: OwnKeyInput = serde_json::from_value(arg(0)).map_err(|e| e.to_string())?;
                Ok(saved_endpoint(self.own_key.save(input).await?, self.settings.view()))
            }
            "ownkey:clear" => {
                self.own_key.clear();
                Ok(self.settings.view())
            }
            "private:models" => {
                let input: OwnKeyInput = serde_json::from_value(arg(0)).map_err(|e| e.to_string())?;
                Ok(json!(self.private_model.models(input).await?))
            }
            "private:save" => {
                let input: PrivateModelInput = serde_json::from_value(arg(0)).map_err(|e| e.to_string())?;
                Ok(saved_endpoint(self.private_model.save(input).await?, self.settings.view()))
            }
            "private:clear" => {
                self.private_model.clear();
                Ok(self.settings.view())
            }
            "ownkey:pending" => Ok(json!(self.own_key_pending.swap(false, Ordering::SeqCst))),
            "meetings:list" => Ok(self.meetings.read(|all| {
                let mut newest: Vec<_> = all.iter().collect();
                newest.sort_by(|a, b| b.start_time.total_cmp(&a.start_time));
                json!(newest.into_iter().map(archive::item).collect::<Vec<_>>())
            })),
            "meetings:search" => Ok(self.meetings.read(|all| json!(archive::find(all, &s(0))))),
            "meetings:get" => {
                let mut view = self.meetings.read(|all| all.iter().find(|m| m.id == s(0)).map(archive::view).unwrap_or(Value::Null));
                if !view.is_null() {
                    view["recording"] = json!(self.recordings.of(&s(0)));
                    view["findingPeople"] = json!(self.people.is_finding(&s(0)));
                    self.people.add_saved(&s(0), &mut view);
                    self.which_event.add_event(&s(0), &mut view);
                }
                Ok(view)
            }
            "meetings:events-near" => self.which_event.near(&s(0)).await,
            "meetings:event" => {
                self.which_event.choose(&s(0), arg(1).as_str()).await?;
                ok
            }
            // Deleting came with the recordings, and so did the people. Both were tried only where sound is recorded, and the
            // page does not show them elsewhere.
            "meetings:text-file" | "meetings:delete" | "meetings:delete-recording" | "recordings:delete-all" | "meetings:name" | "meetings:confirm" | "meetings:assign" | "meetings:remember" | "people:rename" if !CAN_RECORD => {
                Err(format!("{channel} is not possible on this computer"))
            }
            "meetings:text-file" => {
                let Some(m) = self.meetings.get(&s(0)) else { return Err(t("This meeting could not be found.")) };
                let (autosave, meetings) = (self.autosave.clone(), self.meetings.clone());
                // Apart, because it can wait for the user's answer to macOS.
                let fate = tauri::async_runtime::spawn_blocking(move || autosave.fate_of(&m, &meetings)).await.map_err(|e| e.to_string())??;
                Ok(json!({ "goes": fate.goes(), "stays": fate.stays }))
            }
            "meetings:delete" => Ok(json!(self.delete_meeting(&s(0)).await?)),
            "meetings:delete-recording" => {
                let what = match s(1).as_str() {
                    "picture" => What::Picture,
                    "all" => What::All,
                    other => return Err(format!("Invalid part of a recording: {other}")),
                };
                self.recordings.delete(&s(0), what).await?;
                ok
            }
            "recordings:reveal" => {
                let Files { video, parts, .. } = self.recordings.files(&s(0));
                match video.or_else(|| parts.into_iter().next()) {
                    Some(picture) => self.handle.opener().reveal_item_in_dir(picture).map_err(|_| t("The file could not be shown."))?,
                    None => return Err(t("The picture is not there any more.")),
                }
                ok
            }
            "recordings:size" => Ok(json!(self.recordings.bytes())),
            "recordings:delete-all" => Ok(json!(self.recordings.delete_all().await?)),
            "meetings:report" => {
                if self.meetings.read(|all| all.iter().any(|m| m.id == s(0) && m.is_practice())) {
                    self.practice.write_feedback(&s(0))?;
                } else {
                    self.reports.make(&s(0), arg(1) == true)?;
                }
                ok
            }
            "after:pdf" | "after:mail" | "after:open-mail" | "after:reminders" => {
                let after = self.after_meeting.as_ref().ok_or_else(|| format!("{channel} is not possible on this computer"))?;
                match channel {
                    "after:pdf" => Ok(json!(after.save_pdf(&s(0)).await?)),
                    "after:mail" => after.write_mail(&s(0)).await,
                    "after:open-mail" => Ok(json!(after.open_mail(&s(0), arg(1)["subject"].as_str().unwrap_or(""), arg(1)["body"].as_str().unwrap_or("")).await?)),
                    _ => {
                        let tasks: Vec<String> = arg(1).as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect();
                        Ok(json!(after.add_reminders(&s(0), &tasks).await?))
                    }
                }
            }
            "meetings:name" => {
                let named = self.people.name(&s(0), number(&arg(1))?, &s(2));
                self.voices_changed();
                named?;
                ok
            }
            "meetings:confirm" => {
                let confirmed = self.people.confirm(&s(0), number(&arg(1))?, arg(2) == true);
                self.voices_changed();
                confirmed?;
                ok
            }
            "meetings:assign" => {
                let to = if arg(3) == "new" { To::New } else { To::Person(number(&arg(3))?) };
                let assigned = self.people.assign(&s(0), number(&arg(1))?, number(&arg(2))?, to);
                self.voices_changed();
                assigned?;
                ok
            }
            "meetings:remember" => {
                let (id, speaker) = (s(0), number(&arg(1))?);
                let same = if arg(2) == true { self.people.remember(&id, speaker, arg(3) == true).await } else { self.people.take_back(&id, speaker).map(|_| None) };
                self.voices_changed();
                Ok(same?.map_or(Value::Null, |same| json!({ "same": same })))
            }
            "people:rename" => {
                let id = s(2);
                let heard = if id.is_empty() { None } else { Some((id.as_str(), number(&arg(3))?)) };
                let renamed = self.people.rename(&s(0), &s(1), heard).await;
                self.voices_changed();
                renamed?;
                ok
            }
            "people:list" => {
                let people = self.people.clone();
                // Apart, because it can wait for the user, whom the keychain asks.
                let listed = tauri::async_runtime::spawn_blocking(move || people.list()).await.map_err(|e| e.to_string())?;
                self.voices_changed();
                listed
            }
            "people:names" => Ok(self.meetings.read(|all| json!(archive::names_given(all)))),
            "people:forget" | "people:forget-all" => {
                let who = s(0);
                let forgotten = self.people.forget((channel == "people:forget").then_some(&*who));
                self.voices_changed();
                forgotten?;
                ok
            }
            "meetings:show" => {
                self.show_meeting(s(0));
                ok
            }
            "meetings:pending" => Ok(json!(self.meeting_pending.lock().unwrap().take())),
            "meetings:ask" => {
                let ask: Ask = serde_json::from_value(arg(0)).map_err(|e| e.to_string())?;
                self.meeting_questions.ask(ask).await
            }
            "meetings:ask-cancel" => {
                self.meeting_questions.cancel();
                ok
            }
            "meetings:ask-clear" => {
                self.meeting_questions.clear();
                ok
            }
            "practice:start" => {
                let input: PracticeInput = serde_json::from_value(arg(0)).map_err(|e| e.to_string())?;
                self.practice.start(input).await?;
                ok
            }
            "practice:next" => {
                self.practice.next();
                ok
            }
            "practice:finish" => {
                self.practice.finish();
                ok
            }
            "practice:cancel" => {
                self.practice.cancel();
                ok
            }
            "practice:state" => Ok(self.practice.state()),
            "documents:list" => Ok(json!(self.documents.list())),
            "documents:extract" => {
                let bytes = documents::from_base64(arg(1).as_str().unwrap_or(""))?;
                Ok(json!({ "text": documents::extract_apart(s(0), bytes).await? }))
            }
            "documents:add" => {
                self.documents.add(&s(0), &s(1))?;
                Ok(json!(self.documents.list()))
            }
            "documents:toggle" => {
                self.documents.set_enabled(&s(0), arg(1).as_bool().unwrap_or(false))?;
                Ok(json!(self.documents.list()))
            }
            "documents:remove" => {
                self.documents.remove(&s(0))?;
                Ok(json!(self.documents.list()))
            }
            other => Err(format!("Unknown IPC channel: {other}")),
        }
    }
}

pub(crate) fn dev_platform_dir() -> String {
    let os = if cfg!(windows) { "win" } else if cfg!(target_os = "macos") { "mac" } else { "linux" };
    let arch = if cfg!(target_arch = "aarch64") { "arm64" } else { "x64" };
    format!("{os}-{arch}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::people_worker::tests::{with_its_model, without_its_model};
    use tauri_plugin_global_shortcut::Modifiers;

    #[test]
    fn the_renderer_cannot_change_identity_or_credentials() {
        let patch = renderer_settings_patch(&json!({ "answerLength": "short", "cloud": { "token": "x" }, "ownKey": {}, "privateModel": {}, "deviceId": "abc" })).unwrap();
        assert_eq!(patch, json!({ "answerLength": "short" }));
        assert!(renderer_settings_patch(&json!({ "stealth": "yes" })).is_err());
        for ours in ["removeEcho", "keepRecordings", "noticeCalls", "remindEvents", "recordScreen"] {
            assert_eq!(renderer_settings_patch(&json!({ ours: false })).unwrap(), json!({ ours: false }));
            assert!(renderer_settings_patch(&json!({ ours: "no" })).is_err());
        }
        assert_eq!(renderer_settings_patch(&json!({ "userName": "Ayşe" })).unwrap(), json!({ "userName": "Ayşe" }));
        assert!(renderer_settings_patch(&json!([1])).is_err());
    }

    #[tokio::test]
    async fn the_interface_hears_what_this_computer_can_do_and_again_when_a_model_has_come() {
        let (mut without, mut and_people) = if cfg!(all(target_os = "macos", target_arch = "aarch64")) { (vec!["echo", "recordings", "calendar", "calls"], vec!["echo", "recordings", "people", "calendar", "calls"]) } else { (vec![], vec!["people"]) };
        // Only since macOS 15.2.
        if screen_recorder::of_this_computer().is_some() {
            [&mut without, &mut and_people].into_iter().for_each(|all| all.push("screen"));
        }
        // On a computer that cannot run the model it does not count that the files are there.
        assert_eq!(features(&with_its_model(false)), without);
        assert_eq!(features(&with_its_model(true)), and_people);

        let (people, _) = without_its_model();
        assert_eq!(features(&people), without);
        let (tell, mut told) = tokio::sync::mpsc::unbounded_channel();
        let this = Arc::downgrade(&people);
        people.events.on("ready", move |_| drop(tell.send(features(&this.upgrade().unwrap()))));
        people.prefetch(|_| {});
        let told = tokio::time::timeout(std::time::Duration::from_secs(60), told.recv()).await.expect("the page is not told");
        assert_eq!(told, Some(and_people));
    }

    #[test]
    fn what_is_no_number_is_refused() {
        assert_eq!((number::<i64>(&json!(-3)), number::<usize>(&json!(7))), (Ok(-3), Ok(7)));
        for wrong in [json!(null), json!("1"), json!(1.5), json!(-1)] {
            assert!(number::<usize>(&wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn the_hosted_account_and_plan_are_refused_unless_a_relay_is_set() {
        let channels = &crate::shared::SHARED.invoke_channels;
        let of_the_service = |c: &&String| (c.starts_with("cloud:") || c.starts_with("plan:")) && !c.ends_with(":state");
        let hosted: Vec<&String> = channels.iter().filter(of_the_service).collect();
        assert!(hosted.len() >= 7);
        for channel in channels {
            assert_eq!(refuse_hosted(channel, false).is_err(), hosted.contains(&channel), "{channel}");
            assert!(refuse_hosted(channel, true).is_ok());
        }
    }

    #[test]
    fn a_shortcut_is_registered_when_it_has_keys_of_its_own_and_its_action_exists() {
        let given = |list: &[(&str, &str)]| list.iter().map(|(a, k)| (a.to_string(), k.to_string())).collect::<BTreeMap<_, _>>();
        let saved = given(&[("chat", "Alt+CommandOrControl+J"), ("dashboard", "CommandOrControl+D"), ("listen", " CommandOrControl+Alt+J "), ("moveUp", ""), ("showToolbar", "F9"), ("toggleAll", "no such key")]);
        let names = |hosted| active_shortcuts(&saved, hosted).into_iter().map(|(action, _)| action).collect::<Vec<_>>();
        // Keys that cannot be read are tried, so that the settings hear of them.
        assert_eq!(names(false), ["chat", "showToolbar", "toggleAll"]);
        assert_eq!(names(true), ["chat", "dashboard", "showToolbar", "toggleAll"]);
    }

    #[test]
    fn no_shortcut_works_while_keys_are_recorded_or_the_app_quits() {
        let saved = BTreeMap::from([("listen".to_string(), "Control+Alt+L".to_string())]);
        for (paused, quitting) in [(true, false), (false, true), (true, true)] {
            assert_eq!(shortcuts_now(&saved, false, paused, quitting), None, "paused {paused}, quitting {quitting}");
        }
        assert_eq!(shortcuts_now(&saved, false, false, false), Some(active_shortcuts(&saved, false)));
    }

    #[test]
    fn the_defaults_leave_the_keys_of_other_apps_and_of_the_keyboard_alone() {
        for mac in [true, false] {
            let defaults = crate::shared::SHARED.default_shortcuts_on(mac);
            let active = active_shortcuts(defaults, true);
            // Moving the toolbar is off. An empty value is no shortcut, so nothing tries to register it.
            let off: Vec<_> = defaults.keys().filter(|action| !active.iter().any(|(on, _)| on == *action)).collect();
            assert_eq!(off, ["moveDown", "moveLeft", "moveRight", "moveUp"]);
            for (action, keys) in active {
                let held = keys.parse::<Shortcut>().unwrap().mods;
                // Ctrl and Option on a Mac, and never ⌘. Elsewhere never Ctrl with Alt, which is AltGr on Windows.
                assert_eq!(held, if mac { Modifiers::CONTROL | Modifiers::ALT } else { Modifiers::ALT | Modifiers::SHIFT }, "{action}: {keys}");
            }
        }
    }

    #[test]
    fn the_tray_names_the_toolbar_s_keys_when_it_has_some() {
        let tooltip = |keys: &str, mac| tray_tooltip(&BTreeMap::from([("showToolbar".to_string(), keys.to_string())]), mac);
        assert_eq!(tooltip("Control+Alt+Space", true), "Meetingly (⌃⌥Space shows the toolbar)");
        assert_eq!(tooltip("Alt+Shift+Space", false), "Meetingly (Alt+Shift+Space shows the toolbar)");
        assert_eq!(tooltip("CommandOrControl+Shift+K", true), "Meetingly (⌘⇧K shows the toolbar)");
        i18n::in_language("tr", || assert_eq!(tooltip("Control+Alt+Space", true), "Meetingly (⌃⌥Boşluk araç çubuğunu gösterir)"));
        assert_eq!((tooltip("", true), tray_tooltip(&BTreeMap::new(), true)), ("Meetingly".into(), "Meetingly".into()));
    }

    #[test]
    fn the_suggestions_rail_is_for_meetings() {
        let file = crate::test_dir::test_dir("rail").join("settings.json");
        let store = SettingsStore::new(file, Meta { version: "1".into(), platform: "darwin".into(), locale: "en".into() });
        assert!(!suggestions_visible(&store.get(), "recording", false), "off until it is turned on");
        store.update(&json!({ "suggestions": true }), Origin::Local);
        let visible = |status: &str, practice: bool| suggestions_visible(&store.get(), status, practice);
        assert_eq!([visible("recording", false), visible("idle", false), visible("recording", true)], [true, false, false]);
    }
}
