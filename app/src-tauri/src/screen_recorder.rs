//! The picture of a call: the window of the program that has the microphone, and nothing else of the screen. It is
//! recorded only after a press on the toolbar's button, or in every meeting when the user has switched that on, and never
//! in a practice.
//!
//! When it is not clear which window that is, macOS shows its own choice of windows. That is also the only way to a whole
//! screen, and this app is left out of its picture.
//!
//! The picture is written in parts, each with its place on the clock of the meeting (film.rs). A pause ends a part, and
//! Resume begins one with the same window. A window that closes ends the picture, and a line says so. What becomes of the
//! parts is in recordings/pictures.rs. The picture never goes to a model.
//!
//! Which window it is hangs on its title, so no title may come into the log.
//! Event: "state", when `state` or `problem` has changed.

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod screen_capture_kit;
#[cfg(test)]
mod tests;

use crate::calls::{self, Program};
use crate::events::Events;
use crate::i18n::t;
use crate::recordings::Recordings;
use crate::session::Heard;
use crate::settings::SettingsStore;
use serde_json::Value;
use std::any::Any;
use std::path::Path;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::sync::Notify;

/// How often is looked whether there is still room, and whether a call has begun whose window should be recorded.
const LOOK: Duration = Duration::from_secs(1);
/// A call's window gets its title only after a moment. Only when it is still unclear after so many looks, the app shows
/// the choice of windows by itself.
const PATIENCE: u32 = 10;

/// A window that was not there at so many looks was closed.
const GONE: u32 = 2;

/// So much of the meeting must have been heard. The parts are beside its sound, and another thread makes that folder.
const FIRST_MS: u64 = 500;

/// The longest side of a picture, in pixels.
const LONGEST: f64 = 1920.0;
/// A small window is made larger, up to this: it can grow during the call, and the picture keeps its size.
const AT_LEAST: f64 = 1280.0;
/// Smaller windows are controls, notices and previews, and no call. In points.
const SMALLEST: (f64, f64) = (320.0, 240.0);

/// Of a picture, in pixels. Both are even, as the encoder wants them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Size {
    pub width: u32,
    pub height: u32,
}

impl Size {
    /// For a window with so many pixels: its shape, within the limits.
    pub fn of(width: f64, height: f64) -> Size {
        let longest = width.max(height).max(1.0);
        let scale = (longest.clamp(AT_LEAST, LONGEST)) / longest;
        let even = |side: f64| ((side * scale / 2.0).round() as u32).max(1) * 2;
        Size { width: even(width), height: even(height) }
    }
}

/// Where the picture is now, in ms from the beginning of its part. None when its meeting is over.
pub type Clock = Arc<dyn Fn() -> Option<u64> + Send + Sync>;

#[derive(Clone, Debug, Default)]
pub struct WindowInfo {
    pub id: u32,
    /// The bundle id of its program.
    pub bundle: String,
    pub title: String,
    pub on_screen: bool,
    /// In points.
    pub width: f64,
    pub height: f64,
}

/// What is recorded.
#[derive(Clone)]
pub enum Source {
    Window(u32),
    /// What the user has chosen, in the form that macOS gave it.
    Chosen(Arc<dyn Any + Send + Sync>),
}

/// Why there is no picture, or no more of it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Why {
    /// macOS does not let the app record the screen.
    Denied,
    /// The window is no longer there.
    Closed,
    /// The user has ended it in macOS.
    ByUser,
    Failed,
}

/// Called once when a part gets no more pictures, on any thread.
pub type Stopped = Box<dyn Fn(Why) + Send + Sync>;

/// The screen of this computer, or a made-up one.
#[async_trait::async_trait]
pub trait Screen: Send + Sync {
    /// The windows of all programs. The first time macOS asks the user, and says no until the app was started again.
    async fn windows(&self) -> Result<Vec<WindowInfo>, Why>;
    /// The choice of windows that macOS has. None when the user leaves it. It goes when nobody waits for it any more.
    async fn choose(&self) -> Result<Option<Source>, Why>;
    /// Begins a part in this file. The first part of a meeting decides the `size` of all.
    async fn start(&self, source: &Source, size: Option<Size>, file: &Path, clock: Clock, stopped: Stopped) -> Result<Box<dyn Part>, Why>;
}

/// A part that is being recorded.
#[async_trait::async_trait]
pub trait Part: Send + Sync {
    fn size(&self) -> Size;
    /// Whether its window is still there. macOS does not always say when it has gone.
    fn is_there(&self) -> bool;
    /// Closes its file, and says how long it is, in ms. None when there was no picture, and then there is no file.
    /// `black`: no other part follows, so it ends in black.
    async fn end(self: Box<Self>, black: bool) -> Result<Option<u64>, String>;
}

/// None where there is no picture to be had: before macOS 15, and without an Apple chip.
pub fn of_this_computer() -> Option<Arc<dyn Screen>> {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    return screen_capture_kit::is_possible().then(|| Arc::new(screen_capture_kit::MacScreen) as Arc<dyn Screen>);
    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    None
}

/// Words that the title of a call's window has, in English and in Turkish. Every ı is an i here.
const CALL_WORDS: [&str; 9] = ["meeting", "call", "webinar", "huddle", "toplanti", "toplantisi", "görüşme", "görüşmesi", "arama"];
/// In a browser anything can have such words, so there the title must name the service.
const CALL_PAGES: [&str; 7] = ["meet", "zoom", "teams", "webex", "whereby", "jitsi", "huddle"];
const BROWSERS: [&str; 10] = ["safari", "chrome", "arc", "edge", "brave", "firefox", "opera", "vivaldi", "comet", "ego"];

fn names_a_call(title: &str, program: Program) -> bool {
    let words = if BROWSERS.contains(&program.id) { &CALL_PAGES[..] } else { &CALL_WORDS[..] };
    // A lower case I is an i in one language and an ı in the other.
    let title = title.replace('İ', "i").to_lowercase().replace('ı', "i");
    title.split(|c: char| !c.is_alphanumeric()).any(|word| words.contains(&word))
}

/// The window in which this program has its call: the one whose title names a call, else its only one. None when that is
/// not clear.
pub fn call_window(windows: &[WindowInfo], program: Program) -> Option<&WindowInfo> {
    let large = |w: &WindowInfo| w.width >= SMALLEST.0 && w.height >= SMALLEST.1;
    let its: Vec<_> = windows.iter().filter(|w| w.on_screen && large(w) && calls::program(&w.bundle) == Some(program)).collect();
    let named: Vec<_> = its.iter().filter(|w| names_a_call(&w.title, program)).collect();
    match (&named[..], &its[..]) {
        ([one], _) => Some(one),
        ([], [one]) => Some(one),
        _ => None,
    }
}

/// The picture of one meeting.
#[derive(Default)]
struct State {
    /// The meeting's id. Everything below belongs to it.
    meeting: String,
    /// What is recorded, also while a pause lasts. None: nothing.
    source: Option<Source>,
    /// A window is being looked for, or the user is choosing one.
    looking: bool,
    /// Whoever looks for a window sees by it that nobody waits for that any more.
    turn: u64,
    /// The user has pressed the button in this meeting, or the app has tried by itself. It does that only once.
    decided: bool,
    /// How often it was unclear which window has the call.
    unclear: u32,
    part: Option<Box<dyn Part>>,
    /// At how many looks its window was not there.
    missed: u32,
    /// Counts the parts, so that a late word from an old one ends no new one.
    number: u64,
    /// A part of this source has begun.
    begun: bool,
    /// Where the last part ended, in ms. The next one begins there, and is black until its first picture comes.
    ended: u64,
    /// Of all parts.
    size: Option<Size>,
    /// A line for the user, until it is closed or the meeting is over.
    problem: Option<String>,
}

pub struct ScreenRecorder {
    screen: Arc<dyn Screen>,
    heard: Arc<dyn Fn() -> Option<Heard> + Send + Sync>,
    /// The program that has the microphone.
    program: Box<dyn Fn() -> Option<Program> + Send + Sync>,
    recordings: Arc<Recordings>,
    settings: Arc<SettingsStore>,
    state: Mutex<State>,
    /// Held while a part begins or ends. Whoever comes next looks again what is wanted now.
    work: tokio::sync::Mutex<()>,
    /// Nobody waits for the choice of windows any more.
    gives_up: Notify,
    me: Weak<ScreenRecorder>,
    pub events: Events,
}

impl ScreenRecorder {
    pub fn new(
        screen: Arc<dyn Screen>,
        heard: impl Fn() -> Option<Heard> + Send + Sync + 'static,
        program: impl Fn() -> Option<Program> + Send + Sync + 'static,
        recordings: Arc<Recordings>,
        settings: Arc<SettingsStore>,
    ) -> Arc<ScreenRecorder> {
        Arc::new_cyclic(|me| ScreenRecorder {
            screen,
            heard: Arc::new(heard),
            program: Box::new(program),
            recordings,
            settings,
            state: Default::default(),
            work: Default::default(),
            gives_up: Default::default(),
            me: me.clone(),
            events: Default::default(),
        })
    }

    /// Looks every second, as long as the app runs.
    pub fn begin(&self) {
        let me = self.me.clone();
        tauri::async_runtime::spawn(async move {
            loop {
                tokio::time::sleep(LOOK).await;
                let Some(me) = me.upgrade() else { return };
                me.look().await;
            }
        });
    }

    /// For the page: "off", "starting" or "on". It stays "on" in a pause, because the picture goes on after it.
    pub fn state(&self) -> &'static str {
        let state = self.state.lock().unwrap();
        match (&state.source, state.begun) {
            (Some(_), true) => "on",
            (Some(_), false) => "starting",
            (None, _) if state.looking => "starting",
            (None, _) => "off",
        }
    }

    pub fn problem(&self) -> Option<String> {
        self.state.lock().unwrap().problem.clone()
    }

    /// The user has closed the line.
    pub fn problem_seen(&self) {
        self.change(|state| state.problem = None);
    }

    fn change<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        let result = change(&mut self.state.lock().unwrap());
        self.events.emit("state", &Value::Null);
        result
    }

    /// The session has changed: it runs, stands still, or is over.
    pub fn session_changed(&self) {
        if let Some(me) = self.me.upgrade() {
            tauri::async_runtime::spawn(async move { me.follow().await });
        }
    }

    /// A press on the button: looks for the window of the call, or lets the user choose one.
    pub async fn start(&self) {
        self.follow().await;
        let gives_up = self.gives_up.notified();
        let turn = {
            let mut state = self.state.lock().unwrap();
            if state.meeting.is_empty() || state.source.is_some() || state.looking {
                return;
            }
            (state.looking, state.decided, state.begun, state.problem) = (true, true, false, None);
            state.turn += 1;
            state.turn
        };
        self.events.emit("state", &Value::Null);
        let found = tokio::select! {
            found = self.find() => found,
            _ = gives_up => Ok(None),
        };
        self.change(|state| {
            // Stopped meanwhile, or the meeting is over.
            if state.turn == turn {
                state.looking = false;
                match found {
                    Ok(source) => state.source = source,
                    Err(why) => state.problem = line(why, false),
                }
            }
        });
        self.follow().await;
    }

    async fn find(&self) -> Result<Option<Source>, Why> {
        let windows = self.screen.windows().await?;
        let its = (self.program)().and_then(|program| call_window(&windows, program));
        match its {
            Some(window) => Ok(Some(Source::Window(window.id))),
            None => self.screen.choose().await,
        }
    }

    /// Another press on the button. The rest of this meeting has no picture unless the user presses again.
    pub async fn stop(&self) {
        self.change(|state| {
            (state.source, state.looking, state.decided) = (None, false, true);
            state.turn += 1;
        });
        self.gives_up.notify_waiters();
        self.follow().await;
    }

    /// The picture has ended by itself. What the user has ended needs no words.
    fn ends(&self, why: Why) {
        self.change(|state| {
            if state.source.take().is_some() {
                // macOS says the same of a window that was closed and of a display that sleeps.
                let is_gone = why == Why::Failed && state.part.as_ref().is_some_and(|part| !part.is_there());
                let why = if is_gone { Why::Closed } else { why };
                state.problem = line(why, state.begun);
            }
        });
        self.session_changed();
    }

    /// Once a second: is the window still there, is there still room, and is there a call whose window should be recorded
    /// without a press?
    async fn look(&self) {
        let (is_recorded, is_wanted, is_gone) = {
            let mut state = self.state.lock().unwrap();
            state.missed = if state.part.as_ref().is_some_and(|part| !part.is_there()) { state.missed + 1 } else { 0 };
            (state.source.is_some(), !state.meeting.is_empty() && !state.decided && self.settings.get().record_screen, state.missed >= GONE)
        };
        if is_gone {
            self.ends(Why::Closed);
        }
        if is_recorded {
            // Also when the part could not begin before the first sound was there.
            return self.follow().await;
        }
        let runs = || (self.heard)().is_some_and(|heard| heard.runs);
        let Some(program) = Some(()).filter(|_| is_wanted && runs()).and_then(|_| (self.program)()) else { return };
        let is_unclear = self.screen.windows().await.is_ok_and(|windows| call_window(&windows, program).is_none());
        let waits = is_unclear && {
            let mut state = self.state.lock().unwrap();
            state.unclear += 1;
            state.unclear < PATIENCE
        };
        // The user may have pressed the button meanwhile.
        if !waits && !self.state.lock().unwrap().decided {
            self.start().await;
        }
    }

    /// Returns when the part has the end that the session has given it.
    pub async fn settled(&self) {
        self.follow().await;
    }

    /// Brings the part in line with what is wanted now: ends the one that is no longer wanted, and begins one that is.
    async fn follow(&self) {
        let _in_turn = self.work.lock().await;
        let heard = (self.heard)();
        let (runs, black, part, from) = {
            let mut state = self.state.lock().unwrap();
            let is_there = heard.as_ref().is_some_and(|heard| heard.meeting == state.meeting);
            let runs = is_there && state.source.is_some() && heard.as_ref().is_some_and(|heard| heard.runs);
            let part = state.part.take_if(|_| !runs);
            // What it still says is about its end.
            state.number += u64::from(part.is_some());
            (runs, is_there && state.source.is_none(), part, state.ended)
        };
        if let Some(part) = part {
            self.end(part, from, black).await;
        }
        self.meeting_is(heard.as_ref().map_or("", |heard| &heard.meeting));
        if let Some(heard) = heard.filter(|heard| runs && heard.ms >= FIRST_MS) {
            if !self.recordings.has_room_for_picture() {
                self.no_room().await;
            } else if self.state.lock().unwrap().part.is_none() {
                self.begin_part(heard).await;
            }
        }
    }

    /// Everything that was about another meeting goes.
    fn meeting_is(&self, meeting: &str) {
        let is_new = {
            let mut state = self.state.lock().unwrap();
            let is_new = state.meeting != meeting;
            if is_new {
                *state = State { meeting: meeting.into(), turn: state.turn + 1, number: state.number, ..Default::default() };
            }
            is_new
        };
        if is_new {
            self.gives_up.notify_waiters();
            self.events.emit("state", &Value::Null);
        }
    }

    async fn no_room(&self) {
        crate::warn!("screen", "the picture of a meeting ends: the disk is nearly full");
        let (part, from) = self.change(|state| {
            state.source = None;
            state.problem = Some(t("The picture is not being recorded any more, because less than 1 GB is free on the disk. The sound goes on."));
            (state.part.take(), state.ended)
        });
        if let Some(part) = part {
            self.end(part, from, true).await;
        }
    }

    async fn end(&self, part: Box<dyn Part>, from: u64, black: bool) {
        let meeting = self.state.lock().unwrap().meeting.clone();
        let length = part.end(black).await;
        if let Err(e) = &length {
            crate::warn!("screen", "a part of a picture could not be closed: {e}");
        }
        crate::info!("screen", "a part of a picture ends after {} s", length.as_ref().ok().copied().flatten().unwrap_or(0) / 1000);
        let now = (self.heard)().filter(|heard| heard.meeting == meeting).map_or(from, |heard| heard.ms);
        self.state.lock().unwrap().ended = match length {
            Ok(length) => from + length.unwrap_or(0),
            // Nobody knows how much of it can be read.
            Err(_) => now,
        };
        self.recordings.part_ended(&meeting);
    }

    async fn begin_part(&self, heard: Heard) {
        let (source, size, from, number) = {
            let mut state = self.state.lock().unwrap();
            state.number += 1;
            let Some(source) = state.source.clone() else { return };
            (source, state.size, state.ended, state.number)
        };
        let file = match self.recordings.new_part(&heard.meeting, from).await {
            Ok(file) => file,
            Err(e) => {
                crate::warn!("screen", "there is no place for a picture: {e}");
                return self.ends(Why::Failed);
            }
        };
        let (session, meeting) = (self.heard.clone(), heard.meeting.clone());
        let clock: Clock = Arc::new(move || session().filter(|heard| heard.meeting == meeting).map(|heard| heard.ms.saturating_sub(from)));
        let me = self.me.clone();
        let stopped: Stopped = Box::new(move |why| {
            if let Some(me) = me.upgrade().filter(|me| me.state.lock().unwrap().number == number) {
                crate::info!("screen", "the picture has stopped: {why:?}");
                me.ends(why);
            }
        });
        match self.screen.start(&source, size, &file, clock, stopped).await {
            Ok(part) => {
                let size = part.size();
                crate::info!("screen", "a part of a picture begins, {}x{}", size.width, size.height);
                self.change(|state| {
                    (state.part, state.size, state.begun) = (Some(part), Some(size), true);
                });
            }
            Err(why) => {
                crate::warn!("screen", "the picture could not begin: {why:?}");
                self.recordings.part_ended(&heard.meeting);
                self.ends(why);
            }
        }
    }
}

/// What the user is told. Nothing about what they did themselves.
fn line(why: Why, begun: bool) -> Option<String> {
    match why {
        Why::ByUser => None,
        Why::Denied => Some(t("macOS does not let Meetingly record the screen. Allow Meetingly in System Settings → Privacy & Security → Screen & System Audio Recording, then start Meetingly again.")),
        Why::Closed => Some(t("The recorded window was closed, so its picture has ended. The sound goes on. To go on with another window, press “Record the call’s window” on the toolbar.")),
        Why::Failed if begun => Some(t("The picture is not being recorded any more. The sound goes on.")),
        Why::Failed => Some(t("The picture could not be recorded. The sound goes on.")),
    }
}
