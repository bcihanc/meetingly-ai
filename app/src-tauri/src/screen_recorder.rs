//! The picture of a call: the window of the program that has the microphone, and nothing else of the screen. It is
//! recorded only after a press on the toolbar's button, or in every meeting when the user has switched that on, and never
//! in a practice.
//!
//! Which window that is must be certain (call_window.rs). Otherwise macOS shows its own choice of windows. That is also the
//! only way to a whole screen, and this app is left out of its picture.
//!
//! The picture is written in parts, each with its place on the clock of the meeting (film.rs). A pause ends a part, and
//! Resume begins one with the same window. The picture ends with the call that it belongs to, and when its window closes,
//! and a line says so. What the user has chosen belongs to no call, and stays until Finish. What becomes of the parts is in
//! recordings/pictures.rs. The picture never goes to a model.
//!
//! "on", the red mark, is only said while there is a picture. A stream can run without ever sending one.
//!
//! Which window it is hangs on its title, so no title may come into the log.
//! Event: "state", when `state` or `problem` has changed.

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod screen_capture_kit;
mod call_window;
#[cfg(test)]
mod tests;

use crate::calls::Program;
use crate::events::Events;
use crate::i18n::t;
use crate::recordings::Recordings;
use crate::session::Heard;
use crate::settings::SettingsStore;
use call_window::call_window;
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
/// The first picture comes within a moment, on a busy computer within some seconds. After so many looks without one there
/// will be none.
const FIRST_WITHIN: u32 = 10;

/// So much of the meeting must have been heard. The parts are beside its sound, and another thread makes that folder.
const FIRST_MS: u64 = 500;

/// The longest side of a picture, in pixels.
const LONGEST: f64 = 1920.0;
/// A small window is made larger, up to this: it can grow during the call, and the picture keeps its size.
const AT_LEAST: f64 = 1280.0;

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
    /// The call that it belongs to has ended.
    CallOver,
    Failed,
}

/// Called once when a part gets no more pictures, on any thread.
pub type Stopped = Box<dyn Fn(Why) + Send + Sync>;

/// The screen of this computer, or a made-up one.
#[async_trait::async_trait]
pub trait Screen: Send + Sync {
    /// The windows of all programs, also those off the screen. The first time macOS asks the user, and says no until the app
    /// was started again.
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
    /// Whether a picture has come and is written.
    fn has_picture(&self) -> bool;
    /// Closes its file, and says how long it is, in ms. None when there was no picture, and then there is no file.
    /// `black`: no other part follows, so it ends in black.
    async fn end(self: Box<Self>, black: bool) -> Option<u64>;
}

/// Who is in a call, as far as the picture is concerned (asks.rs).
pub trait InCall: Send + Sync {
    /// The program with the call that is recorded without a press. One that has the microphone only for a moment is in no
    /// call, and one that the user has told the app to ignore does not count.
    fn call(&self) -> Option<Program>;
    /// After a press also those two count: the user knows better. From now on this one is in a call.
    fn call_after_press(&self) -> Option<Program>;
    /// Whether the call of this program goes on. It does until the moment when the app asks whether to finish.
    fn goes_on(&self, program: Program) -> bool;
}

/// None where there is no picture to be had: before macOS 15.2, and without an Apple chip.
pub fn of_this_computer() -> Option<Arc<dyn Screen>> {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    return screen_capture_kit::is_possible().then(|| Arc::new(screen_capture_kit::MacScreen) as Arc<dyn Screen>);
    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    None
}

/// The picture of one meeting.
#[derive(Default)]
struct State {
    /// The meeting's id. Everything below belongs to it.
    meeting: String,
    /// What is recorded, also while a pause lasts. None: nothing.
    source: Option<Source>,
    /// The call whose window that is. None when the user has chosen.
    call: Option<Program>,
    /// Nobody has pressed the button: it is recorded because of the setting.
    by_itself: bool,
    /// A window is being looked for, or the user is choosing one.
    looking: bool,
    /// Whoever looks for a window sees by it that nobody waits for that any more.
    turn: u64,
    /// The user has pressed the button in this meeting, or the app has tried by itself. It does that once for each call.
    decided: bool,
    /// At how many looks in a row it was unclear which window has the call.
    unclear: u32,
    part: Option<Box<dyn Part>>,
    /// At how many looks its window was not there.
    missed: u32,
    /// At how many looks it had no picture yet.
    waited: u32,
    /// Counts the parts, so that a late word from an old one ends no new one.
    number: u64,
    /// There was a picture of this source.
    begun: bool,
    /// The page sees that there is one: at the last look, or until the pause.
    shows: bool,
    /// Where the last part ended, in ms. The next one begins there, and is black until its first picture comes.
    ended: u64,
    /// Of all parts.
    size: Option<Size>,
    /// A line for the user, until it is closed or the meeting is over.
    problem: Option<String>,
}

impl State {
    /// In a pause there is no part, and the picture goes on after it.
    fn has_picture(&self) -> bool {
        self.part.as_ref().map_or(self.shows, |part| part.has_picture())
    }

    /// Whether it is another answer than before.
    fn look_at_picture(&mut self) -> bool {
        let has_picture = self.has_picture();
        self.begun |= has_picture;
        std::mem::replace(&mut self.shows, has_picture) != has_picture
    }

    /// While it is being closed, and in the pause after it, the page sees the same as before.
    fn take_part(&mut self) -> Option<Box<dyn Part>> {
        self.look_at_picture();
        self.part.take()
    }

    /// What was recorded is not wanted any more.
    fn leave(&mut self) -> Option<Source> {
        (self.call, self.by_itself) = (None, false);
        self.source.take()
    }
}

pub struct ScreenRecorder {
    screen: Arc<dyn Screen>,
    heard: Arc<dyn Fn() -> Option<Heard> + Send + Sync>,
    calls: Arc<dyn InCall>,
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
        calls: Arc<dyn InCall>,
        recordings: Arc<Recordings>,
        settings: Arc<SettingsStore>,
    ) -> Arc<ScreenRecorder> {
        Arc::new_cyclic(|me| ScreenRecorder {
            screen,
            heard: Arc::new(heard),
            calls,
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

    /// For the page: "off", "starting" or "on". It stays "on" in a pause.
    pub fn state(&self) -> &'static str {
        let state = self.state.lock().unwrap();
        match (&state.source, state.has_picture()) {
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
        self.find(None).await;
    }

    /// `by_itself`: nobody has pressed, and this is the call that goes on.
    async fn find(&self, by_itself: Option<Program>) {
        self.follow().await;
        let gives_up = self.gives_up.notified();
        let turn = {
            let mut state = self.state.lock().unwrap();
            if state.meeting.is_empty() || state.source.is_some() || state.looking {
                return;
            }
            (state.looking, state.decided, state.problem) = (true, true, None);
            (state.begun, state.shows) = (false, false);
            state.turn += 1;
            state.turn
        };
        self.events.emit("state", &Value::Null);
        let found = tokio::select! {
            found = self.window(by_itself) => found,
            _ = gives_up => Ok(None),
            why = self.no_longer_wanted(by_itself) => Err(why),
        };
        self.change(|state| {
            // Stopped meanwhile, or the meeting is over.
            if state.turn != turn {
                return;
            }
            state.looking = false;
            match found {
                Ok(Some((source, call))) => (state.source, state.call, state.by_itself) = (Some(source), call, by_itself.is_some()),
                Ok(None) => {}
                // There was no picture yet, so its end needs no words. The next call may have one.
                Err(Why::CallOver) => state.decided = false,
                Err(why) => state.problem = line(why, false),
            }
        });
        self.follow().await;
    }

    /// What to record, and the call that it belongs to.
    async fn window(&self, by_itself: Option<Program>) -> Result<Option<(Source, Option<Program>)>, Why> {
        let windows = self.screen.windows().await?;
        let call = by_itself.or_else(|| self.calls.call_after_press());
        match call.and_then(|call| call_window(&windows, call)) {
            Some(window) => Ok(Some((Source::Window(window.id), call))),
            None => Ok(self.screen.choose().await?.map(|source| (source, None))),
        }
    }

    /// Returns when a call that nobody has pressed the button for has ended, or the setting was switched off.
    async fn no_longer_wanted(&self, by_itself: Option<Program>) -> Why {
        let Some(call) = by_itself else { return std::future::pending().await };
        while self.calls.goes_on(call) && self.settings.get().record_screen {
            tokio::time::sleep(LOOK / 5).await;
        }
        Why::CallOver
    }

    /// Another press on the button. The rest of this meeting has no picture unless the user presses again.
    pub async fn stop(&self) {
        self.change(|state| {
            state.leave();
            (state.looking, state.decided) = (false, true);
            state.turn += 1;
        });
        self.gives_up.notify_waiters();
        self.follow().await;
    }

    /// The picture has ended by itself. What the user has ended needs no words.
    fn ends(&self, why: Why) {
        self.change(|state| {
            state.look_at_picture();
            if state.leave().is_some() {
                // macOS says the same of a window that was closed and of a display that sleeps.
                let is_gone = why == Why::Failed && state.part.as_ref().is_some_and(|part| !part.is_there());
                let why = if is_gone { Why::Closed } else { why };
                state.problem = line(why, state.begun);
                // The next call in the same meeting may have a picture too.
                (state.decided, state.unclear) = (state.decided && why != Why::CallOver, 0);
            }
        });
        self.session_changed();
    }

    /// Once a second: whether the picture that is recorded still is what is wanted, and whether there is a call whose window
    /// should be recorded without a press.
    async fn look(&self) {
        let wants_all = self.settings.get().record_screen;
        let its_call = self.state.lock().unwrap().call;
        let is_over = its_call.is_some_and(|call| !self.calls.goes_on(call));
        let (is_recorded, is_wanted, ends, is_news) = {
            let mut state = self.state.lock().unwrap();
            let is_news = state.look_at_picture();
            state.missed = if state.part.as_ref().is_some_and(|part| !part.is_there()) { state.missed + 1 } else { 0 };
            state.waited = if state.shows || state.part.is_none() { 0 } else { state.waited + 1 };
            let ends = match () {
                _ if state.missed >= GONE => Some(Why::Closed),
                _ if is_over && state.call == its_call => Some(Why::CallOver),
                _ if state.waited >= FIRST_WITHIN => Some(Why::Failed),
                _ if state.by_itself && !wants_all => Some(Why::ByUser),
                _ => None,
            };
            (state.source.is_some(), !state.meeting.is_empty() && !state.decided && wants_all, ends, is_news)
        };
        if let Some(why) = ends {
            crate::info!("screen", "the picture ends: {}", if why == Why::Failed { "none has come".into() } else { format!("{why:?}") });
            self.ends(why);
        } else if is_news {
            self.events.emit("state", &Value::Null);
        }
        if is_recorded {
            // Also when the part could not begin before the first sound was there.
            return self.follow().await;
        }
        let runs = || (self.heard)().is_some_and(|heard| heard.runs);
        let Some(call) = Some(()).filter(|_| is_wanted && runs()).and_then(|_| self.calls.call()) else {
            self.state.lock().unwrap().unclear = 0;
            return;
        };
        let is_unclear = self.screen.windows().await.is_ok_and(|windows| call_window(&windows, call).is_none());
        let waits = is_unclear && {
            let mut state = self.state.lock().unwrap();
            state.unclear += 1;
            state.unclear < PATIENCE
        };
        // The user may have pressed the button meanwhile.
        if !waits && !self.state.lock().unwrap().decided {
            self.find(Some(call)).await;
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
            let part = if runs { None } else { state.take_part() };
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
            state.leave();
            state.problem = Some(t("The picture is not being recorded any more, because less than 1 GB is free on the disk. The sound goes on."));
            (state.take_part(), state.ended)
        });
        if let Some(part) = part {
            self.end(part, from, true).await;
        }
    }

    async fn end(&self, part: Box<dyn Part>, from: u64, black: bool) {
        let meeting = self.state.lock().unwrap().meeting.clone();
        let length = part.end(black).await;
        crate::info!("screen", "a part of a picture ends after {} s", length.unwrap_or(0) / 1000);
        self.state.lock().unwrap().ended = from + length.unwrap_or(0);
        self.recordings.part_ended(&meeting);
    }

    async fn begin_part(&self, heard: Heard) {
        let wanted = self.change(|state| {
            state.number += 1;
            // After a pause it has none again until the first one comes.
            state.shows = false;
            Some((state.source.clone()?, state.size, state.ended, state.number))
        });
        let Some((source, size, from, number)) = wanted else { return };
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
                    (state.part, state.size, state.waited) = (Some(part), Some(size), 0);
                    state.look_at_picture();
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
        Why::CallOver => Some(t("The call has ended, and with it the recording of its window. The sound goes on.")),
        Why::Denied => Some(t("macOS does not let Meetingly record the screen. Allow Meetingly in System Settings → Privacy & Security → Screen & System Audio Recording, then start Meetingly again.")),
        Why::Closed => Some(t("The recorded window was closed, so its picture has ended. The sound goes on. To go on with another window, press “Record the call’s window” on the toolbar.")),
        Why::Failed if begun => Some(t("The picture is not being recorded any more. The sound goes on.")),
        Why::Failed => Some(t("The picture could not be recorded. The sound goes on.")),
    }
}
