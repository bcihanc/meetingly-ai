//! The picture of a call: the window of the program that has the microphone, and nothing else of the screen. It is
//! recorded only after a press on the toolbar's button, or in every meeting when the user has switched that on, and never
//! in a practice.
//!
//! Which window that is must be certain (call_window.rs). Otherwise macOS shows its own choice of windows. That is also the
//! only way to a whole screen, and this app is left out of its picture.
//!
//! A press wants the picture of this meeting, as the setting wants that of every one, until the user presses again or the
//! meeting is over (`Wish`). It follows only the call that the session records (asks/recorded_call.rs), so a private call
//! after the meeting has no picture. A picture that stops with that call, or because its window was closed, comes back when
//! the call goes on, also in the program to which the page of a link hands it on. It comes back only with a certain window,
//! and never with the choice of macOS. For that window it waits as long as the call goes on: Zoom puts it away while the
//! user shares the screen. But when the call goes on in a program that never had a certain window, a line leads to the button
//! after a while, and the wish of a press ends. What the user has chosen belongs to no call. It stays until Finish, and when
//! it closes nothing takes its place.
//!
//! The picture is written in parts, each with its place on the clock of the meeting (film.rs). A pause ends a part, and
//! Resume begins one with the same window. What becomes of the parts is in recordings/pictures.rs. The picture never goes to
//! a model.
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
use call_window::{call_window, is_known_by_title};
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
/// When the call goes on in a program that never had a certain window, a line says after so many looks that it is unclear.
const TELLS: u32 = 20;
/// From then on macOS is asked for the windows only at every fifth look.
const NOW_AND_THEN: u32 = 5;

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
    /// Not on another space, and not minimized or put away.
    pub is_on_screen: bool,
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
    /// The call that it belongs to has ended, or has let go of the microphone for longer than a moment. Nobody knows which.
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
    /// The program with the call that the session records, while it has the microphone. One that has it only for a moment is
    /// in no call, and one that the user has told the app to ignore does not count.
    fn call(&self) -> Option<Program>;
    /// After a press also those two count, and a call that the session does not record: the user knows better. From now on
    /// this one is the call.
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

/// Whether a meeting is to have a picture.
#[derive(Clone, Copy, Default, PartialEq)]
enum Wish {
    /// It is as the setting says: nobody has pressed the button, or the user was told that it needs another press.
    #[default]
    AsSet,
    Yes,
    /// The user has pressed again, or has left the choice of windows. And what has failed would fail every second.
    No,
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
    /// The call that had the picture until it stopped. It comes back as soon as this one goes on and its window is there, or
    /// when the session's call goes on in another program with a certain window.
    back_with: Option<Program>,
    /// The window that was closed. A program can put it away and keep it, and then macOS still lists it.
    lost: Option<u32>,
    wish: Wish,
    /// A window is being looked for, or the user is choosing one.
    looking: bool,
    /// Whoever looks for a window sees by it that nobody waits for that any more.
    turn: u64,
    /// There was a picture in this meeting, or the choice of windows. So the app does not show that by itself any more.
    tried: bool,
    /// At how many looks in a row it was unclear which window has the call.
    unclear: u32,
    part: Option<Box<dyn Part>>,
    /// At how many looks its window was not there.
    missed: u32,
    /// At how many looks it had no picture yet.
    waited: u32,
    /// Counts the parts, so that a late word from an old one ends no new one.
    number: u64,
    /// The newest part is still wanted. What it says later is about its end.
    is_heard: bool,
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
    fn wants_picture(&self, by_setting: bool) -> bool {
        !self.meeting.is_empty() && (self.wish == Wish::Yes || (self.wish == Wish::AsSet && by_setting))
    }

    /// From now on this is recorded, and it is the window of this call. None when the user has chosen it.
    fn take(&mut self, source: Source, call: Option<Program>) {
        self.leave();
        (self.source, self.call, self.lost) = (Some(source), call, None);
        (self.tried, self.problem) = (true, None);
        (self.begun, self.shows) = (false, false);
    }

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

    /// What was recorded, or would come back, is not wanted any more.
    fn leave(&mut self) -> Option<Source> {
        (self.call, self.back_with, self.unclear) = (None, None, 0);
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

    /// For the page: "off", "starting" or "on". It stays "on" in a pause, and is "starting" while the picture is to come
    /// back. A press ends both.
    pub fn state(&self) -> &'static str {
        let state = self.state.lock().unwrap();
        match (&state.source, state.has_picture()) {
            (Some(_), true) => "on",
            (Some(_), false) => "starting",
            (None, _) if state.looking || state.back_with.is_some() => "starting",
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

    /// `by_itself`: nobody has pressed, and this is the call that goes on. That happens once in a meeting at most.
    async fn find(&self, by_itself: Option<Program>) {
        self.follow().await;
        let gives_up = self.gives_up.notified();
        let turn = {
            let mut state = self.state.lock().unwrap();
            // Pressed meanwhile, if it is by itself.
            if state.meeting.is_empty() || state.source.is_some() || state.looking || (by_itself.is_some() && state.tried) {
                return;
            }
            state.leave();
            (state.looking, state.tried, state.problem) = (true, true, None);
            // Not even the user's end of an old part in macOS counts after this press.
            state.number += 1;
            state.wish = if by_itself.is_some() { state.wish } else { Wish::Yes };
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
                Ok(Some((source, call))) => state.take(source, call),
                Ok(None) => state.wish = Wish::No,
                // There was no picture yet, so this needs no words. The next call may have one.
                Err(Why::CallOver) => {}
                Err(why) => (state.wish, state.problem) = (Wish::No, line(why, false)),
            }
        });
        self.follow().await;
    }

    /// What to record, and the call that it belongs to.
    async fn window(&self, by_itself: Option<Program>) -> Result<Option<(Source, Option<Program>)>, Why> {
        let windows = self.windows().await?;
        let call = by_itself.or_else(|| self.calls.call_after_press());
        match call.and_then(|call| call_window(&windows, call)) {
            Some(window) => Ok(Some((Source::Window(window.id), call))),
            None => Ok(self.screen.choose().await?.map(|source| (source, None))),
        }
    }

    /// The windows of all programs, but not one that was closed, unless it is on the screen again.
    async fn windows(&self) -> Result<Vec<WindowInfo>, Why> {
        let mut windows = self.screen.windows().await?;
        let lost = self.state.lock().unwrap().lost;
        windows.retain(|window| window.is_on_screen || Some(window.id) != lost);
        Ok(windows)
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
            (state.wish, state.looking, state.problem) = (Wish::No, false, None);
            state.turn += 1;
        });
        self.gives_up.notify_waiters();
        self.follow().await;
    }

    /// The picture has ended by itself, for good or until the call goes on. What the user has ended needs no words, and does
    /// not come back. Any other word after the first one changes nothing.
    fn ends(&self, why: Why) {
        self.change(|state| {
            if why == Why::ByUser {
                state.look_at_picture();
                state.leave();
                (state.wish, state.problem) = (Wish::No, None);
                return;
            }
            let Some(source) = state.source.take() else { return };
            state.look_at_picture();
            let call = state.call;
            state.leave();
            // macOS says the same of a window that was closed and of a display that sleeps.
            let is_gone = why == Why::Failed && state.part.as_ref().is_some_and(|part| !part.is_there());
            let why = if is_gone { Why::Closed } else { why };
            state.lost = match source {
                Source::Window(id) if why == Why::Closed => Some(id),
                _ => None,
            };
            state.back_with = call.filter(|call| why == Why::CallOver || (why == Why::Closed && is_known_by_title(*call)));
            if state.back_with.is_some() {
                state.problem = Some(t("The picture has stopped. It goes on by itself as soon as the call and its window are back. The sound goes on."));
            } else {
                (state.wish, state.problem) = (Wish::No, line(why, state.begun));
            }
        });
        self.session_changed();
    }

    /// Once a second: whether the picture that is recorded still is what is wanted, or else whether there is a call whose
    /// window should be recorded.
    async fn look(&self) {
        let by_setting = self.settings.get().record_screen;
        let its_call = self.state.lock().unwrap().call;
        let is_over = its_call.is_some_and(|call| !self.calls.goes_on(call));
        let (is_recorded, is_switched_off, ends, is_news) = {
            let mut state = self.state.lock().unwrap();
            let is_news = state.look_at_picture();
            state.missed = if state.part.as_ref().is_some_and(|part| !part.is_there()) { state.missed + 1 } else { 0 };
            state.waited = if state.shows || state.part.is_none() { 0 } else { state.waited + 1 };
            let ends = match () {
                _ if state.missed >= GONE => Some(Why::Closed),
                _ if is_over && state.call == its_call => Some(Why::CallOver),
                _ if state.waited >= FIRST_WITHIN => Some(Why::Failed),
                _ => None,
            };
            let is_there = state.source.is_some() || state.back_with.is_some();
            (state.source.is_some(), is_there && !state.wants_picture(by_setting), ends, is_news)
        };
        if is_switched_off {
            // It was only there because of the setting. Switched on again, that counts again.
            self.change(|state| {
                state.leave();
                state.problem = None;
            });
        } else if let Some(why) = ends {
            crate::info!("screen", "the picture ends: {}", if why == Why::Failed { "none has come".into() } else { format!("{why:?}") });
            self.ends(why);
        } else if is_news {
            self.events.emit("state", &Value::Null);
        }
        if is_recorded {
            // Also when the part could not begin before the first sound was there.
            return self.follow().await;
        }
        self.look_for_window(by_setting).await;
    }

    /// Takes the window of the call that goes on, if there is one and its picture is wanted. When it stays unclear which
    /// window that is, the user chooses, but only the first time in a meeting. Later that would come in the middle of a
    /// call, so a line leads to the button.
    async fn look_for_window(&self, by_setting: bool) {
        // A part that ends, or that begins too late, must not pass for one of the next window.
        self.follow().await;
        let runs = (self.heard)().is_some_and(|heard| heard.runs);
        let (is_wanted, turn) = {
            let state = self.state.lock().unwrap();
            (runs && state.wants_picture(by_setting) && state.source.is_none() && !state.looking, state.turn)
        };
        let Some(call) = Some(()).filter(|_| is_wanted).and_then(|_| self.calls.call()) else {
            let mut state = self.state.lock().unwrap();
            // What the user was told holds until there is a window.
            state.unclear = if state.unclear < TELLS || state.back_with.is_some() { 0 } else { TELLS };
            return;
        };
        let unclear = {
            let mut state = self.state.lock().unwrap();
            state.unclear += 1;
            state.unclear
        };
        if unclear > TELLS && unclear % NOW_AND_THEN != 0 {
            return;
        }
        let found = self.windows().await.map(|windows| call_window(&windows, call).map(|window| Source::Window(window.id)));
        let asks = {
            let mut state = self.state.lock().unwrap();
            // The user has pressed the button meanwhile, or the meeting is over.
            if state.turn != turn {
                return;
            }
            match found {
                Ok(Some(source)) => {
                    state.take(source, Some(call));
                    false
                }
                Err(Why::Denied) => {
                    state.leave();
                    (state.wish, state.problem) = (Wish::No, line(Why::Denied, false));
                    false
                }
                _ if !state.tried && unclear >= PATIENCE => true,
                _ if state.tried && unclear == TELLS && state.back_with != Some(call) => {
                    crate::info!("screen", "the picture does not come back: no window is certain");
                    // The setting still gets a certain window. After a press the button is off, and that is what it says.
                    (state.wish, state.back_with) = (Wish::AsSet, None);
                    state.problem = Some(t("It is not certain which window has the call, so there is no picture. The sound goes on. To choose the window, press “Record the call’s window” on the toolbar."));
                    false
                }
                _ => return,
            }
        };
        if asks {
            return self.find(Some(call)).await;
        }
        self.events.emit("state", &Value::Null);
        self.follow().await;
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
            state.is_heard &= part.is_none();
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
                *state = State { meeting: meeting.into(), turn: state.turn + 1, number: state.number + 1, ..Default::default() };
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
            state.wish = Wish::No;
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
            (state.is_heard, state.shows) = (true, false);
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
            // The user can still have ended it when the picture has just stopped, but not in a pause, when nothing is recorded.
            let is_heard = |state: &State| state.number == number && (state.is_heard || (why == Why::ByUser && state.source.is_none()));
            if let Some(me) = me.upgrade().filter(|me| is_heard(&me.state.lock().unwrap())) {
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

/// What the user is told when there is no more picture. Nothing about what they did themselves.
fn line(why: Why, begun: bool) -> Option<String> {
    match why {
        // After a call the picture comes back, which is said where it stops (`ends`).
        Why::ByUser | Why::CallOver => None,
        Why::Denied => Some(t("macOS does not let Meetingly record the screen. Allow Meetingly in System Settings → Privacy & Security → Screen & System Audio Recording, then start Meetingly again.")),
        Why::Closed => Some(t("The recorded window was closed, so its picture has ended. The sound goes on. To go on with another window, press “Record the call’s window” on the toolbar.")),
        Why::Failed if begun => Some(t("The picture is not being recorded any more. The sound goes on.")),
        Why::Failed => Some(t("The picture could not be recorded. The sound goes on.")),
    }
}
