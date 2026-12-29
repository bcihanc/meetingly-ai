//! The toolbar ("main") and the panel attached right under it ("chat") (port of electron/windows/WindowManager.ts).
//! Works in logical pixels like the Electron code. Events: "state" (WindowsState).
//!
//! The question (asks.rs) has a window of its own, "ask". It is there only while there is one, and no part of what the
//! user shows, hides and brings back.

use crate::events::Events;
use serde_json::{json, Value};
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

const KINDS: [&str; 2] = ["main", "chat"];
const ASK: &str = "ask";
pub const SUGGESTIONS_WIDTH: f64 = 200.0;
const PANEL_OVERLAP: f64 = 4.0;
const MAIN_TOP_MARGIN: f64 = 40.0;
const MOVE_STEP: f64 = 48.0;
/// Between the question and the edges of its screen.
const ASK_MARGIN: f64 = 8.0;

struct Spec {
    width: f64,
    height: f64,
    min_w: f64,
    min_h: f64,
    max_w: f64,
    max_h: f64,
    resizable: bool,
    focusable: bool,
}

fn spec(kind: &str) -> Spec {
    if kind == "main" {
        Spec { width: 360.0, height: 44.0, min_w: 200.0, min_h: 32.0, max_w: 900.0, max_h: 120.0, resizable: false, focusable: true }
    } else if kind == ASK {
        // As high as its text, see `fit`. It never gets the keyboard, which belongs to the call, see also `stay_inactive`.
        Spec { width: 380.0, height: 120.0, min_w: 380.0, min_h: 60.0, max_w: 380.0, max_h: 320.0, resizable: false, focusable: false }
    } else {
        Spec { width: 528.0, height: 380.0, min_w: 380.0, min_h: 220.0, max_w: 900.0, max_h: 800.0, resizable: true, focusable: true }
    }
}

/// The app's own page: tauri://localhost (macOS, Linux), http(s)://tauri.localhost (Windows), the dev server.
pub fn is_app_url(url: &tauri::Url) -> bool {
    match url.scheme() {
        "tauri" => url.host_str() == Some("localhost"),
        "http" | "https" => url.host_str() == Some("tauri.localhost") || (cfg!(debug_assertions) && url.host_str() == Some("localhost") && url.port() == Some(5176)),
        _ => false,
    }
}

fn clamp(v: f64, lo: f64, hi: f64) -> f64 {
    v.max(lo).min(hi.max(lo))
}

/// The work area of a display, in logical pixels.
fn area_of(m: &tauri::Monitor) -> Rect {
    let (scale, a) = (m.scale_factor(), m.work_area());
    (a.position.x as f64 / scale, a.position.y as f64 / scale, a.size.width as f64 / scale, a.size.height as f64 / scale)
}

/// Where the question goes: under the menu bar, at the right.
fn ask_place(area: Rect, width: f64) -> (f64, f64) {
    ((area.0 + area.2 - width - ASK_MARGIN).round(), area.1 + ASK_MARGIN)
}

/// The toolbar's place: where the user had it, and where `fit` has put it since.
#[derive(Clone, Copy)]
struct Place {
    home: Rect,
    set: (f64, f64),
}

/// Where the toolbar goes when it gets this size: around the middle of the place where the user had it, and completely
/// on its screen. At the size that it had there it goes back to that place.
fn refit(area: Rect, now: Rect, last: Option<Place>, (w, h): (f64, f64)) -> Place {
    let near = |a: f64, b: f64| (a - b).abs() < 2.0;
    // Not where the last fit put it: the user has moved it.
    let home = last.filter(|p| near(now.0, p.set.0) && near(now.1, p.set.1)).map_or(now, |p| p.home);
    let set = if near(w, home.2) && near(h, home.3) {
        (home.0, home.1)
    } else {
        (clamp(home.0 + (home.2 - w) / 2.0, area.0, area.0 + area.2 - w).round(), clamp(home.1, area.1, area.1 + area.3 - h).round())
    };
    Place { home, set }
}

#[derive(Default)]
struct State {
    stealth: bool,
    restore_set: Option<Vec<String>>,
    panel_tab: String,
    panel_extra: f64,
    drag_origin: Option<(f64, f64)>,
    /// There is a question to show.
    asking: bool,
    /// Its screen. It stays there when the pointer goes elsewhere.
    ask_area: Rect,
    place: Option<Place>,
    quitting: bool,
    /// Windows whose page hasn't loaded yet, and the reveal that waits for it (Electron's ready-to-show).
    loading: std::collections::HashMap<String, Option<Keyboard>>,
}

/// Whether the panel takes the keyboard when it comes.
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd, Eq, Ord)]
enum Keyboard {
    Leaves,
    Takes,
}

impl Keyboard {
    /// What the app shows by itself never takes it: the user is perhaps typing in the call.
    fn of(background: bool) -> Keyboard {
        if background { Keyboard::Leaves } else { Keyboard::Takes }
    }

    /// Of two requests that wait for the same page, the one of the user counts.
    fn and(self, waiting: Option<Keyboard>) -> Keyboard {
        waiting.map_or(self, |waiting| waiting.max(self))
    }
}

pub struct WindowManager {
    app: AppHandle,
    bridge: String,
    state: Mutex<State>,
    pub events: Events,
}

/// (x, y, width, height) in logical pixels.
type Rect = (f64, f64, f64, f64);

impl WindowManager {
    pub fn new(app: AppHandle, bridge: String) -> WindowManager {
        WindowManager { app, bridge, state: Mutex::new(State { stealth: true, panel_tab: "answers".into(), ..Default::default() }), events: Events::default() }
    }

    pub fn get(&self, kind: &str) -> Option<WebviewWindow> {
        self.app.get_webview_window(kind)
    }

    pub fn kind_of(label: &str) -> Option<&'static str> {
        KINDS.into_iter().chain([ASK]).find(|k| *k == label)
    }

    pub fn is_visible(&self, kind: &str) -> bool {
        self.get(kind).and_then(|w| w.is_visible().ok()).unwrap_or(false)
    }

    pub fn state(&self) -> Value {
        json!({ "chat": self.is_visible("chat"), "panelTab": self.state.lock().unwrap().panel_tab })
    }

    pub fn set_quitting(&self, quitting: bool) {
        self.state.lock().unwrap().quitting = quitting;
    }

    pub fn is_quitting(&self) -> bool {
        self.state.lock().unwrap().quitting
    }

    /// Asks the system to leave the windows out of what others see of this screen. It is no promise: macOS 15 and later are
    /// reported to show them all the same to whoever captures with ScreenCaptureKit, as programs for calls do (issue 14200 of
    /// Tauri, 48258 of Electron). Nobody has tried it with this app yet, and the hint of the setting says so.
    pub fn set_stealth(&self, enabled: bool) {
        self.state.lock().unwrap().stealth = enabled;
        for k in KINDS.into_iter().chain([ASK]) {
            if let Some(w) = self.get(k) {
                let _ = w.set_content_protected(enabled);
                #[cfg(target_os = "macos")]
                let _ = w.set_visible_on_all_workspaces(true);
            }
        }
    }

    fn rect(w: &WebviewWindow) -> Rect {
        let scale = w.scale_factor().unwrap_or(1.0);
        let p = w.outer_position().map(|p| p.to_logical::<f64>(scale)).unwrap_or(LogicalPosition::new(0.0, 0.0));
        let s = w.outer_size().map(|s| s.to_logical::<f64>(scale)).unwrap_or(LogicalSize::new(0.0, 0.0));
        (p.x, p.y, s.width, s.height)
    }

    /// The work area (logical) of the display the toolbar is on, else the primary display.
    fn work_area(&self) -> Rect {
        let monitor = self.get("main").and_then(|w| w.current_monitor().ok().flatten()).or_else(|| self.app.primary_monitor().ok().flatten());
        monitor.map_or((0.0, 0.0, 1920.0, 1080.0), |m| area_of(&m))
    }

    /// The work area (logical) of the display with the pointer: that is where the user is.
    fn pointer_area(&self) -> Rect {
        let find = || {
            // The pointer comes in the pixels of the primary display, and each display in its own.
            let at: LogicalPosition<f64> = self.app.cursor_position().ok()?.to_logical(self.app.primary_monitor().ok()??.scale_factor());
            self.app.available_monitors().ok()?.into_iter().find_map(|m| {
                let (p, s) = (m.position().to_logical::<f64>(m.scale_factor()), m.size().to_logical::<f64>(m.scale_factor()));
                let is_here = (p.x..p.x + s.width).contains(&at.x) && (p.y..p.y + s.height).contains(&at.y);
                is_here.then(|| area_of(&m))
            })
        };
        find().unwrap_or_else(|| self.work_area())
    }

    /// Shows the question, or takes it away. Its window is made for the first one, so that a computer on which nobody is
    /// asked has no page for it, and goes with `close_ask`.
    pub fn show_ask(&self, shown: bool) {
        self.state.lock().unwrap().asking = shown;
        if !shown {
            // It may still wait for its page.
            self.state.lock().unwrap().loading.entry(ASK.into()).and_modify(|waiting| *waiting = None);
            if let Some(w) = self.get(ASK) {
                let _ = w.hide();
            }
            return;
        }
        let area = self.pointer_area();
        self.state.lock().unwrap().ask_area = area;
        if self.get(ASK).is_none() {
            if let Err(e) = self.create(ASK, ask_place(area, spec(ASK).width)) {
                return crate::error!("windows", "creating the question failed: {e}");
            }
        }
        self.reveal(ASK, Keyboard::Leaves);
    }

    /// Not on the thread of the windows, because this waits for it.
    pub fn close_ask(&self) {
        let Some(w) = self.get(ASK) else { return };
        let _ = w.destroy();
        // It goes with a later turn of the event loop. The next question must not find it: it would show nothing.
        for _ in 0..100 {
            if self.get(ASK).is_none() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// `background`: the app shows it by itself, see `show`.
    pub fn show_panel(&self, tab: &str, background: bool) {
        self.show_tab(tab, background, Keyboard::of(background));
    }

    /// After an answer to a question: the user is in a call, and goes on typing there.
    pub fn show_panel_quietly(&self, tab: &str) {
        self.show_tab(tab, false, Keyboard::Leaves);
    }

    fn show_tab(&self, tab: &str, background: bool, keyboard: Keyboard) {
        self.state.lock().unwrap().panel_tab = tab.into();
        self.send("chat", "panel:tab", json!(tab));
        self.bring("chat", background, keyboard);
        self.emit_state();
    }

    /// Toolbar buttons: open the panel on a tab, or close it when that tab is already showing.
    pub fn toggle_panel(&self, tab: &str) {
        let (restoring, current) = {
            let s = self.state.lock().unwrap();
            (s.restore_set.is_some(), s.panel_tab.clone())
        };
        if !restoring && self.is_visible("chat") && current == tab {
            self.hide("chat");
        } else {
            self.show_panel(tab, false);
        }
    }

    pub fn set_panel_tab(&self, tab: &str) {
        self.state.lock().unwrap().panel_tab = tab.into();
        self.emit_state();
    }

    /// Widens or narrows the panel for the suggestions rail, keeping it centered under the toolbar.
    pub fn set_panel_extra(&self, px: f64) {
        let delta = {
            let mut s = self.state.lock().unwrap();
            let d = px - s.panel_extra;
            s.panel_extra = px;
            d
        };
        if delta == 0.0 {
            return;
        }
        let Some(w) = self.get("chat") else { return };
        let sp = spec("chat");
        let _ = w.set_min_size(Some(LogicalSize::new(sp.min_w + px, sp.min_h)));
        let _ = w.set_max_size(Some(LogicalSize::new(sp.max_w + px, sp.max_h)));
        let (x, y, width, height) = Self::rect(&w);
        let _ = w.set_size(LogicalSize::new(width + delta, height));
        let _ = w.set_position(LogicalPosition::new(x - (delta / 2.0).round(), y));
        if self.is_visible("chat") {
            self.layout_children();
        }
    }

    /// Creates a window without showing it.
    pub fn ensure(&self, kind: &str) {
        if self.get(kind).is_none() {
            let pos = self.position_for(kind);
            let _ = self.create(kind, pos);
        }
    }

    /// Creates and shows the toolbar, centered near the top of the primary display.
    pub fn create_main(&self) {
        if self.get("main").is_some() {
            return;
        }
        let sp = spec("main");
        let a = self.work_area();
        match self.create("main", ((a.0 + (a.2 - sp.width) / 2.0).round(), a.1 + MAIN_TOP_MARGIN)) {
            Ok(_) => self.reveal("main", Keyboard::Leaves),
            Err(e) => crate::error!("windows", "creating the toolbar failed: {e}"),
        }
    }

    /// While everything is hidden, a background request (an auto-answer) never pops a lone window back: it is
    /// queued for when the user unhides. An explicit request brings the whole set back first. Only that one takes the
    /// keyboard.
    pub fn show(&self, kind: &str, background: bool) {
        self.bring(kind, background, Keyboard::of(background));
    }

    fn bring(&self, kind: &str, background: bool, keyboard: Keyboard) {
        if kind != "main" {
            let restoring = {
                let mut s = self.state.lock().unwrap();
                match s.restore_set.as_mut() {
                    Some(set) if background => {
                        if !set.iter().any(|k| k == kind) {
                            set.push(kind.into());
                        }
                        return;
                    }
                    Some(_) => true,
                    None => false,
                }
            };
            if restoring {
                self.show_all(keyboard);
            }
        }
        if self.get(kind).is_none() {
            let pos = self.position_for(kind);
            if let Err(e) = self.create(kind, pos) {
                crate::error!("windows", "creating {kind} failed: {e}");
            }
        }
        self.reveal(kind, keyboard);
    }

    pub fn hide(&self, kind: &str) {
        if let Some(w) = self.get(kind) {
            let _ = w.hide();
        }
        if kind != "main" {
            self.layout_children();
        }
        self.emit_state();
    }

    pub fn toggle(&self, kind: &str) -> bool {
        if self.state.lock().unwrap().restore_set.is_none() && self.is_visible(kind) {
            self.hide(kind);
            false
        } else {
            self.show(kind, false);
            true
        }
    }

    pub fn toggle_all(&self) {
        if self.is_visible("main") {
            self.hide_all()
        } else {
            self.show_all(Keyboard::Takes)
        }
    }

    pub fn hide_all(&self) {
        let visible: Vec<String> = KINDS.iter().filter(|k| **k != "main" && self.is_visible(k)).map(|k| k.to_string()).collect();
        self.state.lock().unwrap().restore_set = Some(visible);
        for k in KINDS {
            if let Some(w) = self.get(k) {
                let _ = w.hide();
            }
        }
        self.emit_state();
    }

    fn show_all(&self, keyboard: Keyboard) {
        let restore = self.state.lock().unwrap().restore_set.take().unwrap_or_default();
        self.bring("main", false, keyboard);
        for k in restore {
            self.bring(&k, false, keyboard);
        }
    }

    pub fn move_main(&self, dx: f64, dy: f64) {
        let Some(w) = self.get("main") else { return };
        let (x, y, width, height) = Self::rect(&w);
        let a = self.work_area();
        let _ = w.set_position(LogicalPosition::new(clamp(x + dx * MOVE_STEP, a.0, a.0 + a.2 - width), clamp(y + dy * MOVE_STEP, a.1, a.1 + a.3 - height)));
        self.layout_children();
    }

    /// Dragging the panel's header moves the toolbar (the panel follows): offsets from where the drag started.
    pub fn drag_main(&self, phase: &str, dx: f64, dy: f64) {
        let Some(w) = self.get("main") else { return };
        match phase {
            "start" => {
                let (x, y, _, _) = Self::rect(&w);
                self.state.lock().unwrap().drag_origin = Some((x, y));
            }
            "move" => {
                let Some((x, y)) = self.state.lock().unwrap().drag_origin else { return };
                let _ = w.set_position(LogicalPosition::new((x + dx).round(), (y + dy).round()));
                self.layout_children();
            }
            _ => self.state.lock().unwrap().drag_origin = None,
        }
    }

    pub fn center_main(&self) {
        self.create_main();
        if let Some(w) = self.get("main") {
            let (_, _, width, _) = Self::rect(&w);
            let a = self.work_area();
            let _ = w.set_position(LogicalPosition::new((a.0 + (a.2 - width) / 2.0).round(), a.1 + MAIN_TOP_MARGIN));
        }
        if self.state.lock().unwrap().restore_set.is_some() {
            self.show_all(Keyboard::Takes);
        } else {
            self.show("main", false);
        }
        self.layout_children();
    }

    /// Resizes a window to its content, within its bounds.
    pub fn fit(&self, kind: &str, width: f64, height: f64) {
        let Some(w) = self.get(kind) else { return };
        let sp = spec(kind);
        let extra = if kind == "chat" { self.state.lock().unwrap().panel_extra } else { 0.0 };
        let nw = clamp(width.ceil(), sp.min_w + extra, sp.max_w + extra);
        let nh = clamp(height.ceil(), sp.min_h, sp.max_h);
        let now = Self::rect(&w);
        if (now.2 - nw).abs() < 2.0 && (now.3 - nh).abs() < 2.0 {
            return;
        }
        let area = self.work_area();
        let _ = w.set_size(LogicalSize::new(nw, nh));
        if kind == ASK {
            // macOS keeps the lower edge of a window that gets another height.
            self.place_ask(&w);
        }
        if kind == "main" {
            let place = {
                let mut s = self.state.lock().unwrap();
                let place = refit(area, now, s.place, (nw, nh));
                s.place = Some(place);
                place
            };
            let _ = w.set_position(LogicalPosition::new(place.set.0, place.set.1));
            self.layout_children();
        }
    }

    fn place_ask(&self, w: &WebviewWindow) {
        let (x, y) = ask_place(self.state.lock().unwrap().ask_area, spec(ASK).width);
        let _ = w.set_position(LogicalPosition::new(x, y));
    }

    /// Hides every window for a screen capture when they are not protected; returns how to bring them back.
    pub fn hide_for_capture(&self) -> Vec<String> {
        if self.state.lock().unwrap().stealth {
            return vec![];
        }
        let visible: Vec<String> = KINDS.into_iter().chain([ASK]).filter(|k| self.is_visible(k)).map(String::from).collect();
        for k in &visible {
            if let Some(w) = self.get(k) {
                let _ = w.hide();
            }
        }
        visible
    }

    pub fn restore_after_capture(&self, visible: Vec<String>) {
        for k in visible {
            // The question can have been answered or taken back in the meantime.
            if k == ASK && !self.state.lock().unwrap().asking {
                continue;
            }
            if let Some(w) = self.get(&k) {
                let _ = w.show();
            }
        }
    }

    pub fn broadcast(&self, channel: &str, payload: Value) {
        let _ = self.app.emit(channel, payload);
    }

    pub fn send(&self, kind: &str, channel: &str, payload: Value) {
        let _ = self.app.emit_to(kind, channel, payload);
    }

    fn create(&self, kind: &str, at: (f64, f64)) -> tauri::Result<WebviewWindow> {
        let sp = spec(kind);
        let (extra, stealth) = {
            let s = self.state.lock().unwrap();
            (if kind == "chat" { s.panel_extra } else { 0.0 }, s.stealth)
        };
        let mut init = format!("if (!location.hash) history.replaceState(null, '', '#{kind}');\n{}", self.bridge);
        // macOS' web view doesn't run CSS transitions in a window that isn't the key window (the overlay rarely is):
        // a tab highlight stayed on the old tab. The colour fades are dropped there; the change itself is instant.
        if cfg!(target_os = "macos") {
            init.push_str("\ndocument.addEventListener('DOMContentLoaded', () => { const s = document.createElement('style'); s.textContent = '*, *::before, *::after { transition: none !important; }'; document.head.appendChild(s) });");
        }
        let w = WebviewWindowBuilder::new(&self.app, kind, WebviewUrl::App("index.html".into()))
            .title("Meetingly")
            .inner_size(sp.width + extra, sp.height)
            .min_inner_size(sp.min_w + extra, sp.min_h)
            .max_inner_size(sp.max_w + extra, sp.max_h)
            .position(at.0, at.1)
            .decorations(false)
            .transparent(true)
            .shadow(false)
            .resizable(sp.resizable)
            .always_on_top(true)
            .visible_on_all_workspaces(true)
            .skip_taskbar(true)
            .content_protected(stealth) // no promise, see `set_stealth`
            .focused(false)
            .focusable(sp.focusable)
            // A window that never gets the keyboard would else keep every click to itself.
            .accept_first_mouse(!sp.focusable)
            .visible(false)
            .initialization_script(init)
            // Electron's backgroundThrottling: false. The overlay never becomes the key window, and macOS' web view
            // then paused CSS transitions in it (the tab highlight stayed on the old tab). Also keeps timers running.
            .background_throttling(tauri::utils::config::BackgroundThrottlingPolicy::Disabled)
            // Never navigate away from the app's own page or open other windows (Electron: will-navigate and
            // setWindowOpenHandler denied): a remote page must never get the app's window.api.
            .on_navigation(|url| is_app_url(url))
            .on_new_window(|_url, _features| tauri::webview::NewWindowResponse::Deny)
            .build()?;
        self.state.lock().unwrap().loading.insert(kind.to_string(), None);
        if kind == ASK {
            stay_inactive(&w);
        }
        if kind == "main" {
            let app = self.app.clone();
            w.on_window_event(move |e| match e {
                tauri::WindowEvent::CloseRequested { api, .. } => {
                    let wm = app.state::<std::sync::Arc<WindowManager>>();
                    if !wm.state.lock().unwrap().quitting {
                        api.prevent_close();
                        wm.hide_all();
                    }
                }
                tauri::WindowEvent::Moved(_) | tauri::WindowEvent::Resized(_) => {
                    if let Some(wm) = app.try_state::<std::sync::Arc<WindowManager>>() {
                        wm.layout_children();
                    }
                }
                _ => {}
            });
        }
        Ok(w)
    }

    /// The window's page asked for something: it has loaded. A reveal that waited for it happens now.
    pub fn page_loaded(&self, kind: &str) {
        let waiting = self.state.lock().unwrap().loading.remove(kind).flatten();
        if let Some(keyboard) = waiting {
            self.reveal(kind, keyboard);
        }
    }

    fn reveal(&self, kind: &str, keyboard: Keyboard) {
        // Shown once its page has loaded (as Electron's ready-to-show): shown earlier, a new window could end up
        // hidden again by its own creation finishing after the show. At most 3 s of waiting.
        {
            let mut st = self.state.lock().unwrap();
            if let Some(waiting) = st.loading.get_mut(kind) {
                if waiting.replace(keyboard.and(*waiting)).is_none() {
                    let app = self.app.clone();
                    let k = kind.to_string();
                    std::thread::spawn(move || {
                        std::thread::sleep(std::time::Duration::from_secs(3));
                        if let Some(wm) = app.try_state::<std::sync::Arc<WindowManager>>() {
                            wm.page_loaded(&k);
                        }
                    });
                }
                return;
            }
        }
        let Some(w) = self.get(kind) else { return };
        if kind == ASK {
            self.place_ask(&w);
            let _ = w.show();
            return;
        }
        if kind != "main" {
            let (x, y) = self.position_for(kind);
            let _ = w.set_position(LogicalPosition::new(x, y));
        }
        let _ = w.show();
        // The toolbar never takes the keyboard: it must not take it from the meeting app.
        if kind != "main" && keyboard == Keyboard::Takes {
            let _ = w.set_focus();
        }
        if kind != "main" {
            self.layout_children();
        }
        self.emit_state();
    }

    /// Where a child window belongs relative to the toolbar, clamped to the screen.
    fn position_for(&self, kind: &str) -> (f64, f64) {
        let sp = spec(kind);
        let a = self.work_area();
        let main = self.get("main");
        if kind == "main" || main.is_none() {
            return ((a.0 + (a.2 - sp.width) / 2.0).round(), a.1 + MAIN_TOP_MARGIN);
        }
        let m = Self::rect(&main.unwrap());
        let extra = self.state.lock().unwrap().panel_extra;
        let (w, h) = match self.get(kind) {
            Some(win) => {
                let r = Self::rect(&win);
                (r.2, r.3)
            }
            None => (sp.width + extra, sp.height),
        };
        // The panel: attached, centered under the toolbar with only a hairline seam.
        let x = m.0 + (m.2 - w) / 2.0;
        let y = m.1 + m.3 - PANEL_OVERLAP;
        (clamp(x, a.0, a.0 + a.2 - w).round(), clamp(y, a.1, a.1 + a.3 - h).round())
    }

    fn layout_children(&self) {
        if let Some(w) = self.get("chat") {
            if w.is_visible().unwrap_or(false) {
                let (x, y) = self.position_for("chat");
                let r = Self::rect(&w);
                if (r.0 - x).abs() >= 1.0 || (r.1 - y).abs() >= 1.0 {
                    let _ = w.set_position(LogicalPosition::new(x, y));
                }
            }
        }
    }

    fn emit_state(&self) {
        self.events.emit("state", &self.state());
    }
}

/// A click on this window leaves the program active that is active, so the call keeps the keyboard and its shortcuts.
///
/// AppKit has this only for an NSPanel that was made with `NSWindowStyleMaskNonactivatingPanel`, and tao makes an
/// NSWindow. What counts is one mark that the window server has for the window. The style mask sets it when the panel is
/// made and never later, so to change the class of tao's window afterwards is not enough, and WebKit's observers of the
/// window do not survive it. This method of AppKit sets the mark for a window of any class.
#[cfg(target_os = "macos")]
fn stay_inactive(w: &WebviewWindow) {
    use objc2::runtime::AnyObject;
    use objc2::{msg_send, sel};
    let w2 = w.clone();
    let _ = w.run_on_main_thread(move || {
        let Ok(window) = w2.ns_window() else { return };
        // SAFETY: tauri's NSWindow, which `w2` keeps, on the main thread.
        let window = unsafe { &*window.cast::<AnyObject>() };
        // It is not public, so another macOS can be without it.
        if unsafe { msg_send![window, respondsToSelector: sel!(_setPreventsActivation:)] } {
            let () = unsafe { msg_send![window, _setPreventsActivation: true] };
        } else {
            crate::warn!("windows", "a click on the question makes this app the active one");
        }
    });
}

#[cfg(not(target_os = "macos"))]
fn stay_inactive(_: &WebviewWindow) {}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Rect = (0.0, 25.0, 1440.0, 875.0);

    #[test]
    fn what_the_app_shows_by_itself_leaves_the_keyboard_with_the_call() {
        assert_eq!((Keyboard::of(true), Keyboard::of(false)), (Keyboard::Leaves, Keyboard::Takes));
        // An automatic answer comes while the panel that the user has just opened still loads, or the other way round.
        assert_eq!(Keyboard::Leaves.and(Some(Keyboard::Takes)), Keyboard::Takes);
        assert_eq!(Keyboard::Takes.and(Some(Keyboard::Leaves)), Keyboard::Takes);
        assert_eq!(Keyboard::Leaves.and(None), Keyboard::Leaves);
    }

    /// The toolbar on a screen: (x, y, width, height), and what `fit` remembers.
    struct Bar(Rect, Option<Place>, Rect);

    impl Bar {
        fn at(x: f64, y: f64, width: f64) -> Bar {
            Bar((x, y, width, 44.0), None, SCREEN)
        }
        fn fits(&mut self, width: f64, height: f64) -> Rect {
            let place = refit(self.2, self.0, self.1, (width, height));
            self.1 = Some(place);
            self.0 = (place.set.0, place.set.1, width, height);
            self.0
        }
    }

    #[test]
    fn the_toolbar_grows_around_its_middle_and_comes_back() {
        let mut bar = Bar::at(500.0, 40.0, 283.0);
        for _ in 0..50 {
            assert_eq!(bar.fits(424.0, 44.0), (430.0, 40.0, 424.0, 44.0));
            assert_eq!(bar.fits(283.0, 44.0), (500.0, 40.0, 283.0, 44.0), "an odd width does not make it wander");
        }
    }

    #[test]
    fn at_the_edge_the_toolbar_grows_into_the_screen_and_goes_back_to_where_the_user_had_it() {
        for (x, wide) in [(1440.0 - 283.0, 1440.0 - 424.0), (0.0, 0.0), (1440.0 - 100.0, 1440.0 - 424.0), (-60.0, 0.0)] {
            let mut bar = Bar::at(x, 40.0, 283.0);
            assert_eq!(bar.fits(424.0, 44.0).0, wide);
            assert_eq!(bar.fits(448.0, 44.0).0, if x > 700.0 { 1440.0 - 448.0 } else { 0.0 }, "wider still");
            assert_eq!(bar.fits(283.0, 44.0).0, x);
        }
        // At the bottom a line of text appears under the buttons.
        let mut bar = Bar::at(500.0, 900.0 - 44.0, 283.0);
        assert_eq!(bar.fits(283.0, 72.0), (500.0, 900.0 - 72.0, 283.0, 72.0));
        assert_eq!(bar.fits(283.0, 44.0), (500.0, 900.0 - 44.0, 283.0, 44.0));
    }

    #[test]
    fn a_toolbar_that_the_user_moves_meanwhile_stays_there() {
        let mut bar = Bar::at(1440.0 - 283.0, 40.0, 283.0);
        bar.fits(424.0, 44.0);
        bar.0 .0 = 300.0;
        assert_eq!(bar.fits(283.0, 44.0).0, 371.0, "around the middle of the new place");
        // On another screen, left of the first.
        let mut bar = Bar((-300.0, 40.0, 283.0, 44.0), None, (-1920.0, 0.0, 1920.0, 1080.0));
        assert_eq!(bar.fits(424.0, 44.0).0, -424.0);
        assert_eq!(bar.fits(283.0, 44.0).0, -300.0);
    }

    #[test]
    fn the_question_is_under_the_menu_bar_at_the_right_of_its_screen() {
        assert_eq!(ask_place(SCREEN, 340.0), (1440.0 - 340.0 - 8.0, 25.0 + 8.0));
        // A screen left of the first one, a little lower.
        assert_eq!(ask_place((-1920.0, 120.0, 1920.0, 1055.0), 340.0), (-348.0, 128.0));
    }

    #[test]
    fn only_the_question_never_takes_the_keyboard() {
        assert_eq!(["main", "chat", ASK].map(|kind| spec(kind).focusable), [true, true, false]);
        // It loads and sizes its page like the others, and the shortcut that hides and shows them leaves it alone.
        assert_eq!((WindowManager::kind_of("ask"), KINDS.contains(&ASK)), (Some(ASK), false));
    }

    #[test]
    fn only_the_apps_own_page_may_load() {
        let ok = |u: &str| is_app_url(&u.parse().unwrap());
        assert!(ok("http://tauri.localhost/index.html#chat"));
        assert!(ok("tauri://localhost/index.html"));
        assert!(!ok("https://example.com/"));
        assert!(!ok("http://tauri.localhost.evil.com/"));
        assert!(!ok("file:///C:/Windows/"));
    }
}
