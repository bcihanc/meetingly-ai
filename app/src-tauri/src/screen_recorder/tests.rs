use super::*;
use crate::calls;
use crate::recordings::tests::{names, run_joining, sound, Desk};
use crate::recordings::{Stage, What};
use crate::session::tests::until;
use crate::test_dir::test_dir;
use serde_json::json;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::SeqCst};

const ZOOM: &str = "us.zoom.xos";
const CHROME: &str = "com.google.Chrome";
const WHATSAPP: &str = "net.whatsapp.WhatsApp";
const FACETIME: &str = "com.apple.FaceTime";

const COMES_BACK: &str = "The picture has stopped. It goes on by itself as soon as the call and its window are back. The sound goes on.";

fn window(id: u32, bundle: &str, title: &str) -> WindowInfo {
    WindowInfo { id, bundle: bundle.into(), title: title.into(), width: 1200.0, height: 800.0, is_on_screen: true }
}

#[test]
fn a_picture_has_the_shape_of_its_window_and_even_sides() {
    let of = |width: f64, height: f64| (Size::of(width, height).width, Size::of(width, height).height);
    assert_eq!(of(1920.0, 1080.0), (1920, 1080));
    assert_eq!(of(3600.0, 2338.0), (1920, 1246), "a whole screen with twice the pixels");
    assert_eq!(of(1501.0, 907.0), (1502, 908));
    assert_eq!(of(640.0, 480.0), (1280, 960), "it can grow during the call");
    assert_eq!(of(1000.0, 3000.0), (640, 1920));
    assert_eq!(of(0.0, 0.0), (2, 2), "never what the encoder refuses");
}

/// A part as it was asked for.
struct Begun {
    source: String,
    size: Option<Size>,
    file: PathBuf,
    clock: Clock,
    stopped: Stopped,
}

/// A screen on which nothing is recorded: a part is a file with its number in it.
#[derive(Default)]
struct MadeUp {
    windows: Mutex<Vec<WindowInfo>>,
    refused: Mutex<bool>,
    /// What the user will choose, and how many choices are on the screen now.
    chosen: Mutex<Option<Option<Source>>>,
    choices: AtomicU64,
    fails: Mutex<Option<Why>>,
    began: Mutex<Vec<Begun>>,
    /// The end of each part: its number, and whether in black.
    ended: Mutex<Vec<(usize, bool)>>,
    looks: AtomicUsize,
    /// The window was closed, and macOS says nothing about it.
    closed: AtomicBool,
    /// The stream runs, and no picture comes.
    is_blank: AtomicBool,
    /// macOS takes its time to begin a stream.
    is_slow: AtomicBool,
}

struct Choice<'a>(&'a MadeUp);

impl Drop for Choice<'_> {
    fn drop(&mut self) {
        self.0.choices.fetch_sub(1, SeqCst);
    }
}

struct MadeUpPart {
    screen: Arc<MadeUp>,
    number: usize,
    size: Size,
}

struct Shared(Arc<MadeUp>);

#[async_trait::async_trait]
impl Screen for Shared {
    async fn windows(&self) -> Result<Vec<WindowInfo>, Why> {
        self.0.looks.fetch_add(1, SeqCst);
        if *self.0.refused.lock().unwrap() { Err(Why::Denied) } else { Ok(self.0.windows.lock().unwrap().clone()) }
    }
    async fn choose(&self) -> Result<Option<Source>, Why> {
        self.0.choices.fetch_add(1, SeqCst);
        let _choice = Choice(&self.0);
        loop {
            let chosen = self.0.chosen.lock().unwrap().take();
            if let Some(chosen) = chosen {
                return Ok(chosen);
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
    async fn start(&self, source: &Source, size: Option<Size>, file: &Path, clock: Clock, stopped: Stopped) -> Result<Box<dyn Part>, Why> {
        while self.0.is_slow.load(SeqCst) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        if let Some(why) = *self.0.fails.lock().unwrap() {
            return Err(why);
        }
        let source = match source {
            Source::Window(id) => format!("window {id}"),
            Source::Chosen(what) => format!("chosen {}", what.downcast_ref::<&str>().unwrap()),
        };
        let mut began = self.0.began.lock().unwrap();
        std::fs::write(file, began.len().to_string()).unwrap();
        began.push(Begun { source, size, file: file.into(), clock, stopped });
        Ok(Box::new(MadeUpPart { screen: self.0.clone(), number: began.len() - 1, size: size.unwrap_or(Size { width: 1280, height: 800 }) }))
    }
}

#[async_trait::async_trait]
impl Part for MadeUpPart {
    fn size(&self) -> Size {
        self.size
    }
    fn is_there(&self) -> bool {
        !self.screen.closed.load(SeqCst)
    }
    fn has_picture(&self) -> bool {
        !self.screen.is_blank.load(SeqCst)
    }
    async fn end(self: Box<Self>, black: bool) -> Option<u64> {
        self.screen.ended.lock().unwrap().push((self.number, black));
        let clock = self.screen.began.lock().unwrap()[self.number].clock.clone();
        if !self.has_picture() {
            std::fs::remove_file(&self.screen.began.lock().unwrap()[self.number].file).unwrap();
            return None;
        }
        clock()
    }
}

/// Who is in a call, as the test says.
#[derive(Default)]
struct MadeUpCalls {
    call: Mutex<Option<&'static str>>,
    /// It has had the microphone only for a moment, or is ignored.
    other: Mutex<Option<&'static str>>,
}

impl MadeUpCalls {
    fn is(&self, bundle: Option<&'static str>) {
        *self.call.lock().unwrap() = bundle;
    }
}

impl InCall for MadeUpCalls {
    fn call(&self) -> Option<Program> {
        self.call.lock().unwrap().and_then(calls::program)
    }
    fn call_after_press(&self) -> Option<Program> {
        self.call().or_else(|| self.other.lock().unwrap().and_then(calls::program))
    }
    fn goes_on(&self, program: Program) -> bool {
        self.call_after_press() == Some(program)
    }
}

/// The app around the recorder, with its own session and recordings, and nothing of the real screen.
struct World {
    dir: PathBuf,
    d: Desk,
    screen: Arc<MadeUp>,
    recorder: Arc<ScreenRecorder>,
    calls: Arc<MadeUpCalls>,
    free: Arc<AtomicU64>,
    settings: Arc<SettingsStore>,
}

fn world() -> World {
    let calls = Arc::new(MadeUpCalls::default());
    calls.is(Some(ZOOM));
    world_with(calls.clone(), calls)
}

/// `calls` is what the recorder hears of them, and `made_up` what a test can change.
fn world_with(calls: Arc<dyn InCall>, made_up: Arc<MadeUpCalls>) -> World {
    let dir = test_dir("screen");
    let free = Arc::new(AtomicU64::new(u64::MAX));
    let disk = free.clone();
    // The film is what the parts have in them.
    let join = Arc::new(|parts: Vec<(u64, PathBuf)>, _: Option<PathBuf>, out: PathBuf| {
        let all: Vec<_> = parts.iter().map(|(from, file)| format!("{from}: {}", std::fs::read_to_string(file).unwrap())).collect();
        std::fs::write(out, all.join(", ")).unwrap();
        Box::pin(async { Ok(true) }) as futures_util::future::BoxFuture<'static, Result<bool, String>>
    });
    let d = run_joining(&dir, Arc::new(move |_| Some(disk.load(SeqCst))), join);
    let screen = Arc::new(MadeUp { windows: Mutex::new(vec![window(7, ZOOM, "Zoom Meeting"), window(8, ZOOM, "Zoom")]), ..Default::default() });
    let (session, settings) = (d.session.clone(), d.settings());
    let recorder = ScreenRecorder::new(Arc::new(Shared(screen.clone())), move || session.heard(), calls, d.recordings.clone(), settings.clone());
    let follows = recorder.clone();
    d.session.events.on("state", move |_| follows.session_changed());
    World { dir, d, screen, recorder, calls: made_up, free, settings }
}

impl World {
    /// A session that has heard this many seconds.
    async fn session(&self, seconds: usize) {
        self.d.session.start().await.unwrap();
        self.hear(seconds).await;
    }
    async fn hear(&self, seconds: usize) {
        self.d.session.send_audio(&sound(seconds));
        self.d.recordings.written().await;
    }
    /// The parts so far: what was recorded, and the name of its file.
    fn parts(&self) -> Vec<(String, String)> {
        self.screen.began.lock().unwrap().iter().map(|part| (part.source.clone(), part.file.file_name().unwrap().to_string_lossy().into_owned())).collect()
    }
    fn ended(&self) -> Vec<(usize, bool)> {
        self.screen.ended.lock().unwrap().clone()
    }
    fn stops(&self, part: usize, why: Why) {
        (self.screen.began.lock().unwrap()[part].stopped)(why);
    }
    async fn is(&self, state: &str) {
        until(state, || self.recorder.state() == state).await;
        self.recorder.settled().await;
    }
    /// A press on the button, while the user has not chosen yet.
    fn pressing(&self) -> tokio::task::JoinHandle<()> {
        let recorder = self.recorder.clone();
        tokio::spawn(async move { recorder.start().await })
    }
    /// The app looks this often, which is once a second.
    async fn look(&self, times: u32) {
        let looks = async {
            for _ in 0..times {
                self.recorder.look().await;
            }
        };
        tokio::time::timeout(Duration::from_secs(20), looks).await.expect("a choice of windows that no test has asked for");
    }
    fn records_by_itself(&self, on: bool) {
        self.settings.update(&json!({ "recordScreen": on }), crate::settings::Origin::Local);
    }
    fn problem(&self) -> String {
        self.recorder.problem().unwrap_or_default()
    }
    fn has_windows(&self, windows: &[WindowInfo]) {
        *self.screen.windows.lock().unwrap() = windows.to_vec();
    }
    /// The next choice of the user.
    fn chooses(&self, what: &'static str) {
        *self.screen.chosen.lock().unwrap() = Some(Some(Source::Chosen(Arc::new(what))));
    }
    /// The picture has begun by a press, or by itself because of the setting.
    async fn begins(&self, by_itself: bool) {
        self.records_by_itself(by_itself);
        self.recorder.settled().await;
        if by_itself { self.look(1).await } else { self.recorder.start().await }
    }
    /// The picture has stopped and comes back by itself. Until then a press leaves it, as while a window is looked for.
    #[track_caller]
    fn waits(&self) {
        assert_eq!((self.recorder.state(), self.problem().as_str()), ("starting", COMES_BACK));
    }
    /// The newest part is a picture of this, and no line speaks of an older one.
    #[track_caller]
    fn records(&self, source: &str) {
        let newest = self.parts().last().map(|part| part.0.clone()).unwrap_or_default();
        assert_eq!((self.recorder.state(), newest.as_str(), self.problem()), ("on", source, String::new()));
    }
}

fn part(source: &str, file: &str) -> (String, String) {
    (source.into(), file.into())
}

#[tokio::test]
async fn a_press_records_the_window_of_the_call_and_another_one_ends_that() {
    let w = world();
    // Without a meeting there is nothing to record.
    w.recorder.start().await;
    assert_eq!((w.recorder.state(), w.screen.looks.load(SeqCst)), ("off", 0));
    w.session(3).await;
    for _ in 0..3 {
        w.recorder.look().await;
    }
    assert_eq!((w.recorder.state(), w.parts().len(), w.screen.looks.load(SeqCst)), ("off", 0, 0), "nothing without a press");

    let told = Arc::new(Mutex::new(vec![]));
    let (log, recorder) = (told.clone(), Arc::downgrade(&w.recorder));
    w.recorder.events.on("state", move |_| log.lock().unwrap().push(recorder.upgrade().unwrap().state()));
    w.recorder.start().await;
    assert_eq!((w.recorder.state(), w.parts()), ("on", vec![part("window 7", "picture-000000000.mp4")]));
    told.lock().unwrap().dedup();
    assert_eq!(*told.lock().unwrap(), ["starting", "on"]);
    // It begins at the beginning of the meeting, and is black until its first picture. The clock says where that is.
    let clock = w.screen.began.lock().unwrap()[0].clock.clone();
    assert_eq!(clock(), Some(3000));
    w.hear(2).await;
    assert_eq!(clock(), Some(5000));
    w.recorder.start().await;
    assert_eq!(w.parts().len(), 1, "it is on already");

    w.recorder.stop().await;
    assert_eq!((w.recorder.state(), w.ended(), w.problem()), ("off", vec![(0, true)], String::new()));
    // Once more in the same meeting: where the last part has ended, and as large.
    w.hear(60).await;
    w.recorder.start().await;
    assert_eq!(w.parts()[1], part("window 7", "picture-000005000.mp4"));
    let second = w.screen.began.lock().unwrap()[1].clock.clone();
    assert_eq!((second(), w.screen.began.lock().unwrap()[1].size), (Some(60_000), Some(Size { width: 1280, height: 800 })));
    w.d.finish().await;
    w.is("off").await;
    assert_eq!((clock(), second()), (None, None));
}

#[tokio::test]
async fn a_pause_ends_a_part_and_resume_goes_on_with_the_same_window() {
    let w = world();
    w.session(2).await;
    w.recorder.start().await;
    w.hear(3).await;
    w.d.session.pause();
    until("the end of the part", || w.ended().len() == 1).await;
    assert_eq!((w.ended(), w.recorder.state()), (vec![(0, false)], "on"), "it goes on after the pause");
    // The call has another window by now, and what stands still looks for none.
    *w.screen.windows.lock().unwrap() = vec![window(9, ZOOM, "Zoom Meeting")];
    w.recorder.look().await;
    assert_eq!(w.parts().len(), 1);
    w.d.session.resume();
    until("the next part", || w.parts().len() == 2).await;
    assert_eq!(w.parts()[1], part("window 7", "picture-000005000.mp4"));

    // Ended in a pause, it does not begin again.
    w.hear(1).await;
    w.d.session.pause();
    until("the end of the part", || w.ended().len() == 2).await;
    w.recorder.stop().await;
    w.d.session.resume();
    w.is("off").await;
    assert_eq!(w.parts().len(), 2);
    // A press in a pause waits for its end.
    w.d.session.pause();
    w.recorder.start().await;
    assert_eq!((w.recorder.state(), w.parts().len()), ("starting", 2));
    w.d.session.resume();
    w.is("on").await;
    assert_eq!(w.parts()[2], part("window 9", "picture-000006000.mp4"));
}

#[tokio::test]
async fn a_chosen_window_that_closes_ends_the_picture_and_only_the_button_chooses_again() {
    for records_all in [false, true] {
        let w = world();
        w.records_by_itself(records_all);
        w.calls.is(Some(WHATSAPP));
        w.session(2).await;
        w.chooses("window 3");
        w.recorder.start().await;
        w.records("chosen window 3");
        w.hear(2).await;
        // The call goes on, and by now there is a window that would do. The user wanted another one.
        w.calls.is(Some(ZOOM));
        w.stops(0, Why::Closed);
        assert_eq!(w.recorder.state(), "off");
        until("the end of the part", || w.ended() == [(0, true)]).await;
        w.look(PATIENCE * 2).await;
        assert_eq!((w.recorder.state(), w.parts().len(), w.screen.choices.load(SeqCst)), ("off", 1, 0));
        assert!(w.problem().starts_with("The recorded window was closed") && w.problem().contains("“Record the call’s window”"), "{}", w.problem());
        // The meeting goes on, and so does its sound.
        w.hear(1).await;
        w.recorder.start().await;
        w.records("window 7");
        // A late word from the first part is not about this one.
        w.stops(0, Why::Closed);
        w.records("window 7");
        // Ended by the user in macOS: that needs no words, and it is the same as a press.
        w.hear(1).await;
        w.stops(1, Why::ByUser);
        w.recorder.settled().await;
        w.look(3).await;
        assert_eq!((w.recorder.state(), w.problem(), w.parts().len()), ("off", String::new(), 2));
        // Ended by itself does, and it is not tried again and again.
        w.recorder.start().await;
        w.hear(1).await;
        w.stops(2, Why::Failed);
        w.recorder.settled().await;
        w.look(3).await;
        assert_eq!((w.recorder.state(), w.problem().as_str(), w.parts().len()), ("off", "The picture is not being recorded any more. The sound goes on.", 3));
        w.recorder.problem_seen();
        assert_eq!(w.problem(), "");
        // After the user's own press nothing that the stream still says is a problem.
        w.recorder.start().await;
        w.recorder.stop().await;
        w.stops(3, Why::Failed);
        assert_eq!(w.problem(), "");
    }
}

/// As for a breakout room, or while the screen is shared.
#[tokio::test]
async fn the_window_that_a_call_opens_anew_is_found_again() {
    for by_itself in [false, true] {
        let w = world();
        w.session(2).await;
        w.begins(by_itself).await;
        w.records("window 7");
        w.hear(1).await;
        // The only window that is left has the chats.
        w.has_windows(&[window(8, ZOOM, "Zoom Workplace")]);
        w.stops(0, Why::Closed);
        w.recorder.settled().await;
        w.waits();
        w.look(5).await;
        w.waits();
        assert_eq!((w.parts().len(), w.ended()), (1, vec![(0, true)]));
        w.has_windows(&[window(8, ZOOM, "Zoom Workplace"), window(9, ZOOM, "Zoom Meeting")]);
        w.look(1).await;
        w.records("window 9");
        assert_eq!(w.parts()[1].1, "picture-000003000.mp4", "where the last part has ended");
        // It closes in a pause, and its follower is there when the meeting goes on.
        w.hear(1).await;
        w.d.session.pause();
        until("the end of the part", || w.ended().len() == 2).await;
        w.has_windows(&[window(10, ZOOM, "Zoom Meeting")]);
        *w.screen.fails.lock().unwrap() = Some(Why::Closed);
        w.d.session.resume();
        until("the end of the picture", || w.problem() == COMES_BACK).await;
        w.recorder.settled().await;
        *w.screen.fails.lock().unwrap() = None;
        w.look(1).await;
        w.records("window 10");
        assert_eq!(w.screen.choices.load(SeqCst), 0);
    }
}

/// Zoom puts its window away while the user shares the screen, and that can be the whole meeting.
#[tokio::test]
async fn a_picture_waits_for_its_window_as_long_as_the_call_goes_on() {
    for by_itself in [false, true] {
        let w = world();
        w.session(2).await;
        w.begins(by_itself).await;
        w.records("window 7");
        w.has_windows(&[window(8, ZOOM, "Zoom Workplace")]);
        w.stops(0, Why::Closed);
        w.recorder.settled().await;
        let looks = w.screen.looks.load(SeqCst);
        for _ in 0..600 {
            w.look(1).await;
            w.waits();
        }
        let looks = w.screen.looks.load(SeqCst) - looks;
        assert!((100..=150).contains(&looks), "macOS is not asked every second: {looks}");
        w.has_windows(&[window(7, ZOOM, "Zoom Meeting"), window(8, ZOOM, "Zoom Workplace")]);
        w.look(NOW_AND_THEN).await;
        w.records("window 7");

        // A mute in the middle of it changes nothing, and after that the window is found at once.
        w.hear(1).await;
        w.has_windows(&[]);
        w.stops(1, Why::Closed);
        w.look(TELLS * 2).await;
        w.calls.is(None);
        w.look(TELLS * 2).await;
        w.calls.is(Some(ZOOM));
        w.look(1).await;
        w.waits();
        w.has_windows(&[window(9, ZOOM, "Zoom Meeting")]);
        w.look(1).await;
        w.records("window 9");

        // A press while it waits ends that.
        w.hear(1).await;
        w.has_windows(&[]);
        w.stops(2, Why::Closed);
        w.look(TELLS * 2).await;
        w.waits();
        w.recorder.stop().await;
        assert_eq!((w.recorder.state(), w.problem()), ("off", String::new()));
        w.has_windows(&[window(9, ZOOM, "Zoom Meeting")]);
        w.look(TELLS * 2).await;
        assert_eq!((w.recorder.state(), w.parts().len(), w.screen.choices.load(SeqCst)), ("off", 3, 0));
    }
}

/// A program can put a window away and keep it. Then macOS says that it was closed, and lists it all the same.
#[tokio::test]
async fn a_window_that_was_closed_is_not_taken_again_before_it_is_back_on_the_screen() {
    let w = world();
    let hidden = WindowInfo { is_on_screen: false, ..window(7, ZOOM, "Zoom Meeting") };
    w.session(2).await;
    w.recorder.start().await;
    w.has_windows(&[hidden.clone(), window(8, ZOOM, "Zoom")]);
    w.stops(0, Why::Closed);
    w.recorder.settled().await;
    w.look(5).await;
    w.waits();
    assert_eq!(w.parts().len(), 1);
    w.has_windows(&[window(7, ZOOM, "Zoom Meeting")]);
    w.look(1).await;
    w.records("window 7");
    // And it does not stand in the way of a new one.
    w.hear(1).await;
    w.has_windows(&[hidden.clone(), window(9, ZOOM, "Zoom Meeting")]);
    w.stops(1, Why::Closed);
    w.recorder.settled().await;
    w.look(1).await;
    w.records("window 9");
    // One that nobody has closed is taken wherever it is, on another space or minimized.
    w.hear(1).await;
    w.recorder.stop().await;
    w.has_windows(&[hidden]);
    w.recorder.start().await;
    w.records("window 7");
}

/// macOS can say twice that a window was closed, in its own words each time, and the second one can come at any moment.
#[tokio::test]
async fn a_second_word_about_the_same_end_changes_nothing_unless_the_user_has_ended_it() {
    for second in [Why::Closed, Why::Failed, Why::ByUser] {
        for is_late in [false, true] {
            let w = world();
            w.session(2).await;
            w.recorder.start().await;
            w.has_windows(&[]);
            w.stops(0, Why::Closed);
            if is_late {
                w.recorder.settled().await;
            }
            w.stops(0, second);
            w.recorder.settled().await;
            if second != Why::ByUser {
                w.waits();
            } else {
                assert_eq!((w.recorder.state(), w.problem()), ("off", String::new()), "late: {is_late}");
            }
            w.hear(1).await;
            w.has_windows(&[window(9, ZOOM, "Zoom Meeting")]);
            w.look(3).await;
            assert_eq!(w.parts().len(), if second == Why::ByUser { 1 } else { 2 }, "{second:?}, late: {is_late}");
            // What the first part says now is about nothing that is wanted now.
            w.recorder.start().await;
            w.stops(0, second);
            w.records("window 9");
        }
    }
    // In a pause there is no stream that the user could end, so that can only be an echo of the app's own end.
    let w = world();
    w.session(2).await;
    w.recorder.start().await;
    w.d.session.pause();
    until("the end of the part", || w.ended().len() == 1).await;
    w.stops(0, Why::ByUser);
    w.d.session.resume();
    until("the next part", || w.parts().len() == 2).await;
    // Nor does it take away what the user chooses after another press.
    let w = world();
    w.session(2).await;
    w.recorder.start().await;
    w.has_windows(&[]);
    w.stops(0, Why::Closed);
    let start = w.pressing();
    until("the choice", || w.screen.choices.load(SeqCst) == 1).await;
    w.stops(0, Why::ByUser);
    w.hear(1).await;
    w.chooses("window 3");
    start.await.unwrap();
    w.look(2).await;
    w.records("chosen window 3");
    // Nor does it end the picture of the next meeting.
    let w = world();
    w.records_by_itself(true);
    w.session(2).await;
    w.recorder.start().await;
    w.d.finish().await;
    w.is("off").await;
    w.session(1).await;
    w.recorder.settled().await;
    w.stops(0, Why::ByUser);
    w.look(1).await;
    w.records("window 7");
}

/// The window closes while macOS still begins its stream. The part that comes of it must not pass for one of the next window.
#[tokio::test]
async fn a_part_that_begins_too_late_gives_way_to_the_next_window() {
    let w = world();
    w.screen.is_slow.store(true, SeqCst);
    w.session(2).await;
    let start = w.pressing();
    until("the window", || w.screen.looks.load(SeqCst) == 1 && w.recorder.state.lock().unwrap().source.is_some()).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    w.has_windows(&[window(9, ZOOM, "Zoom Meeting")]);
    w.recorder.ends(Why::Closed);
    let look = tokio::spawn({ let r = w.recorder.clone(); async move { r.look().await } });
    tokio::time::sleep(Duration::from_millis(50)).await;
    w.screen.is_slow.store(false, SeqCst);
    look.await.unwrap();
    start.await.unwrap();
    w.recorder.settled().await;
    w.look(1).await;
    w.records("window 9");
}

/// FaceTime's window is known only because there is no other. What is left when it closes has the list of the last calls.
#[tokio::test]
async fn a_window_that_was_known_only_as_the_last_one_is_not_replaced() {
    for by_itself in [false, true] {
        let w = world();
        w.calls.is(Some(FACETIME));
        w.has_windows(&[window(1, FACETIME, "Ann")]);
        w.session(2).await;
        w.begins(by_itself).await;
        w.records("window 1");
        w.has_windows(&[window(2, FACETIME, "FaceTime")]);
        w.stops(0, Why::Closed);
        w.recorder.settled().await;
        w.look(PATIENCE * 2).await;
        assert_eq!((w.recorder.state(), w.parts().len(), w.screen.choices.load(SeqCst)), ("off", 1, 0));
        assert!(w.problem().starts_with("The recorded window was closed"), "{}", w.problem());
    }
}

#[tokio::test]
async fn a_window_that_goes_without_a_word_of_macos_is_missed() {
    let w = world();
    w.session(2).await;
    w.recorder.start().await;
    w.recorder.look().await;
    // One look can be wrong, as when a window goes to a screen of its own.
    w.screen.closed.store(true, SeqCst);
    w.recorder.look().await;
    w.screen.closed.store(false, SeqCst);
    w.recorder.look().await;
    w.screen.closed.store(true, SeqCst);
    w.recorder.look().await;
    w.records("window 7");
    w.has_windows(&[]);
    w.recorder.look().await;
    w.waits();
    assert_eq!(w.ended(), [(0, true)]);

    // macOS ends the stream because of it, or because the display sleeps. It uses the same words for both.
    for (closed, line) in [(true, "The recorded window was closed"), (false, "The picture is not being recorded any more.")] {
        w.hear(1).await;
        w.recorder.stop().await;
        w.screen.closed.store(false, SeqCst);
        w.chooses("window 3");
        w.recorder.start().await;
        w.screen.closed.store(closed, SeqCst);
        w.stops(w.parts().len() - 1, Why::Failed);
        assert!(w.problem().starts_with(line), "{}", w.problem());
    }
}

#[tokio::test]
async fn a_press_before_the_first_sound_waits_for_it() {
    let w = world();
    w.d.session.start().await.unwrap();
    w.recorder.start().await;
    w.recorder.look().await;
    assert_eq!((w.recorder.state(), w.parts().len(), w.problem()), ("starting", 0, String::new()));
    // The folder of the meeting is made with its first sound, on another thread.
    w.d.session.send_audio(&sound(1)[..64_000 / 5]);
    w.recorder.look().await;
    assert_eq!((w.recorder.state(), w.problem()), ("starting", String::new()));
    w.hear(1).await;
    w.recorder.look().await;
    assert_eq!((w.recorder.state(), w.parts()), ("on", vec![part("window 7", "picture-000000000.mp4")]));
}

#[tokio::test]
async fn when_the_window_is_not_clear_the_user_chooses() {
    let w = world();
    *w.screen.windows.lock().unwrap() = vec![window(1, ZOOM, "Zoom"), window(2, ZOOM, "Ann")];
    w.session(2).await;
    let choosing = || w.screen.choices.load(SeqCst) == 1;
    for chosen in [None, Some(Source::Chosen(Arc::new("display 1")))] {
        let is_none = chosen.is_none();
        let start = w.pressing();
        until("the choice", choosing).await;
        assert_eq!(w.recorder.state(), "starting");
        *w.screen.chosen.lock().unwrap() = Some(chosen);
        start.await.unwrap();
        assert_eq!((w.recorder.state(), w.problem()), (if is_none { "off" } else { "on" }, String::new()));
    }
    assert_eq!(w.parts(), [part("chosen display 1", "picture-000000000.mp4")]);
    w.recorder.stop().await;

    // Nobody in a call, as far as the app knows.
    w.calls.is(None);
    *w.screen.windows.lock().unwrap() = vec![window(7, ZOOM, "Zoom Meeting")];
    // Another press takes the choice away, and so does the end of the meeting.
    for ends in [false, true] {
        let start = w.pressing();
        until("the choice", choosing).await;
        if ends { drop(w.d.finish().await) } else { w.recorder.stop().await }
        start.await.unwrap();
        w.is("off").await;
        assert_eq!((w.screen.choices.load(SeqCst), w.parts().len()), (0, 1));
    }
}

#[tokio::test]
async fn when_macos_refuses_a_line_says_what_to_do() {
    let w = world();
    *w.screen.refused.lock().unwrap() = true;
    w.session(2).await;
    w.recorder.start().await;
    assert_eq!((w.recorder.state(), w.parts().len(), w.screen.choices.load(SeqCst)), ("off", 0, 0));
    assert!(w.problem().contains("System Settings → Privacy & Security → Screen & System Audio Recording"), "{}", w.problem());
    // Also when it comes only with the first picture, as after a month.
    *w.screen.refused.lock().unwrap() = false;
    for (why, line) in [(Why::Denied, "macOS does not let"), (Why::Failed, "The picture could not be recorded.")] {
        *w.screen.fails.lock().unwrap() = Some(why);
        w.recorder.start().await;
        assert_eq!((w.recorder.state(), w.problem().starts_with(line)), ("off", true), "{why:?}: {}", w.problem());
        // It would be the same every second.
        let looks = w.screen.looks.load(SeqCst);
        w.look(3).await;
        assert_eq!(w.screen.looks.load(SeqCst), looks);
    }
    // It is about this meeting only.
    w.d.finish().await;
    until("the end of the line", || w.recorder.problem().is_none()).await;
}

#[tokio::test]
async fn every_meeting_has_a_picture_when_the_user_wants_that() {
    let w = world();
    w.settings.update(&json!({ "recordScreen": true }), crate::settings::Origin::Local);
    w.calls.is(None);
    w.session(2).await;
    w.recorder.settled().await;
    // A meeting in a room has no call and no window.
    for _ in 0..PATIENCE * 2 {
        w.recorder.look().await;
    }
    assert_eq!((w.screen.looks.load(SeqCst), w.screen.choices.load(SeqCst)), (0, 0), "nobody is asked for a permission or a window");
    w.calls.is(Some(ZOOM));
    w.recorder.look().await;
    assert_eq!((w.recorder.state(), w.parts().len()), ("on", 1));
    // Once: what the user has ended stays ended.
    w.recorder.stop().await;
    w.recorder.look().await;
    assert_eq!((w.recorder.state(), w.parts().len()), ("off", 1));
    w.d.finish().await;

    // The next one. Its window has no title yet, and gets it a moment later.
    *w.screen.windows.lock().unwrap() = vec![window(1, ZOOM, "Zoom"), window(2, ZOOM, "")];
    w.session(1).await;
    w.recorder.settled().await;
    w.recorder.look().await;
    assert_eq!((w.recorder.state(), w.screen.choices.load(SeqCst)), ("off", 0));
    w.screen.windows.lock().unwrap()[1].title = "Zoom Meeting".into();
    w.recorder.look().await;
    assert_eq!((w.recorder.state(), &w.parts()[1]), ("on", &part("window 2", "picture-000000000.mp4")));
    w.d.finish().await;

    // It stays unclear, so the user chooses, and is asked only once.
    w.screen.windows.lock().unwrap()[1].title = "Ann".into();
    w.session(1).await;
    w.recorder.settled().await;
    for _ in 1..PATIENCE {
        w.recorder.look().await;
    }
    assert_eq!(w.screen.choices.load(SeqCst), 0);
    let look = tokio::spawn({ let r = w.recorder.clone(); async move { r.look().await } });
    until("the choice", || w.screen.choices.load(SeqCst) == 1).await;
    *w.screen.chosen.lock().unwrap() = Some(None);
    look.await.unwrap();
    let looks = w.screen.looks.load(SeqCst);
    w.recorder.look().await;
    assert_eq!((w.recorder.state(), w.screen.looks.load(SeqCst)), ("off", looks));
    w.d.finish().await;

    // And refused, it says so once.
    *w.screen.refused.lock().unwrap() = true;
    w.session(1).await;
    w.recorder.settled().await;
    w.recorder.look().await;
    assert!(w.problem().starts_with("macOS does not let"));
    w.recorder.problem_seen();
    w.recorder.look().await;
    assert_eq!(w.problem(), "");
}

#[tokio::test]
async fn the_mark_is_red_only_while_there_is_a_picture() {
    let w = world();
    w.screen.is_blank.store(true, SeqCst);
    w.session(2).await;
    let told = Arc::new(Mutex::new(vec![]));
    let (log, recorder) = (told.clone(), Arc::downgrade(&w.recorder));
    w.recorder.events.on("state", move |_| log.lock().unwrap().push(recorder.upgrade().unwrap().state()));
    w.recorder.start().await;
    w.look(FIRST_WITHIN - 1).await;
    assert_eq!((w.recorder.state(), w.parts().len()), ("starting", 1), "macOS has begun, and nothing has come yet");
    w.screen.is_blank.store(false, SeqCst);
    w.look(1).await;
    // What the recorder has said about the beginning of the session can come late.
    let mut heard: Vec<_> = told.lock().unwrap().iter().copied().skip_while(|state| *state == "off").collect();
    heard.dedup();
    assert_eq!((w.recorder.state(), &heard[..]), ("on", &["starting", "on"][..]), "the page hears of it");

    // The same after a pause.
    w.hear(1).await;
    w.d.session.pause();
    until("the end of the part", || w.ended().len() == 1).await;
    assert_eq!(w.recorder.state(), "on", "it goes on after the pause");
    w.screen.is_blank.store(true, SeqCst);
    w.screen.is_slow.store(true, SeqCst);
    w.d.session.resume();
    until("the end of the red mark", || w.recorder.state() == "starting").await;
    w.screen.is_slow.store(false, SeqCst);
    until("the next part", || w.parts().len() == 2).await;
    // Until the recorder has it, a look does not count for it.
    w.recorder.settled().await;
    w.look(1).await;
    assert_eq!((w.recorder.state(), *told.lock().unwrap().last().unwrap()), ("starting", "starting"));
    w.look(FIRST_WITHIN - 1).await;
    assert_eq!((w.recorder.state(), w.problem().as_str()), ("off", "The picture is not being recorded any more. The sound goes on."));
}

#[tokio::test]
async fn without_a_picture_it_ends_and_a_line_says_so() {
    let w = world();
    w.screen.is_blank.store(true, SeqCst);
    w.session(2).await;
    w.recorder.start().await;
    w.look(FIRST_WITHIN).await;
    assert_eq!((w.recorder.state(), w.ended().len(), w.problem().as_str()), ("off", 1, "The picture could not be recorded. The sound goes on."));
    // One that comes in time is one, however long the window stands still afterwards. The next part begins at the beginning,
    // because the one before has left nothing.
    w.screen.is_blank.store(false, SeqCst);
    w.hear(8).await;
    w.recorder.start().await;
    w.look(FIRST_WITHIN * 3).await;
    assert_eq!((w.recorder.state(), &w.parts()[1]), ("on", &part("window 7", "picture-000000000.mp4")));
}

/// A press wants the picture of this meeting, and the setting that of every one. Once it has begun, both are the same.
#[tokio::test]
async fn the_picture_stops_with_its_call_and_comes_back_when_a_call_goes_on() {
    for by_itself in [false, true] {
        let w = world();
        w.has_windows(&[window(1, CHROME, "Meet - abc-defg-hij"), window(7, ZOOM, "Zoom Meeting")]);
        w.session(2).await;
        w.begins(by_itself).await;
        w.hear(1).await;
        w.look(3).await;
        w.records("window 7");
        // Somebody mutes, and the program lets go of the microphone. Nobody knows whether the call has ended.
        w.calls.is(None);
        w.look(1).await;
        w.waits();
        assert_eq!(w.ended(), [(0, true)]);
        let looks = w.screen.looks.load(SeqCst);
        w.look(60).await;
        w.waits();
        assert_eq!(w.screen.looks.load(SeqCst), looks, "without a call macOS is not asked for windows");
        w.calls.is(Some(ZOOM));
        w.look(1).await;
        w.records("window 7");
        assert_eq!(w.parts()[1].1, "picture-000003000.mp4");
        // The call goes on in another program, and in a pause nothing begins.
        w.hear(1).await;
        w.calls.is(None);
        w.look(1).await;
        w.d.session.pause();
        w.calls.is(Some(CHROME));
        w.look(3).await;
        w.waits();
        w.d.session.resume();
        w.look(1).await;
        w.records("window 1");

        // Until the user presses again, also while there is no picture.
        w.hear(1).await;
        w.calls.is(None);
        w.look(1).await;
        w.waits();
        w.recorder.stop().await;
        assert_eq!((w.recorder.state(), w.problem()), ("off", String::new()));
        w.calls.is(Some(ZOOM));
        w.look(PATIENCE * 2).await;
        assert_eq!((w.recorder.state(), w.parts().len(), w.screen.choices.load(SeqCst)), ("off", 3, 0));
        // Or until the meeting ends. The next one has a picture only because of the setting.
        w.recorder.start().await;
        w.records("window 7");
        w.d.finish().await;
        w.session(1).await;
        w.recorder.settled().await;
        w.look(3).await;
        assert_eq!((w.recorder.state(), w.parts().len()), if by_itself { ("on", 5) } else { ("off", 4) });
    }
}

#[tokio::test]
async fn what_the_user_has_chosen_belongs_to_no_call_and_stays_until_finish() {
    let w = world();
    w.calls.is(Some(WHATSAPP));
    w.session(2).await;
    w.chooses("window 3");
    w.recorder.start().await;
    w.calls.is(None);
    w.look(60).await;
    w.records("chosen window 3");
    w.calls.is(Some(ZOOM));
    w.look(3).await;
    assert_eq!(w.parts().len(), 1, "a certain window does not take its place");
    w.d.finish().await;
    w.is("off").await;
}

/// The choice of macOS in the middle of a call would be in the user's way, so a line leads to the button.
#[tokio::test]
async fn a_picture_that_comes_back_never_brings_up_the_choice() {
    for (by_itself, away) in [(false, false), (false, true), (true, false), (true, true)] {
        let w = world();
        w.session(2).await;
        w.begins(by_itself).await;
        if away {
            w.has_windows(&[]);
            w.stops(0, Why::Closed);
            w.look(TELLS * 2).await;
        }
        w.calls.is(None);
        w.look(1).await;
        // The call goes on in a program whose windows say nothing. No window was ever certain for that one.
        w.has_windows(&[window(1, WHATSAPP, "WhatsApp"), window(7, ZOOM, "Zoom Meeting")]);
        w.calls.is(Some(WHATSAPP));
        w.look(TELLS - 1).await;
        w.waits();
        w.look(1).await;
        let line = "It is not certain which window has the call, so there is no picture. The sound goes on. To choose the window, press “Record the call’s window” on the toolbar.";
        assert_eq!((w.recorder.state(), w.problem().as_str()), ("off", line), "so that a press on the button chooses");
        w.recorder.problem_seen();
        // An hour of it: said once, and macOS is not asked every second, or after a press not at all.
        let looks = w.screen.looks.load(SeqCst);
        w.look(3600).await;
        assert_eq!((w.problem(), w.screen.choices.load(SeqCst), w.parts().len()), (String::new(), 0, 1));
        let looks = w.screen.looks.load(SeqCst) - looks;
        assert!(if by_itself { (300..=900).contains(&looks) } else { looks == 0 }, "{looks}");
        // "Off" is off. Only who wants a picture of every meeting still gets one of a certain window, some seconds later.
        w.calls.is(Some(ZOOM));
        w.look(NOW_AND_THEN).await;
        if by_itself {
            w.records("window 7");
            w.hear(1).await;
            w.calls.is(Some(WHATSAPP));
            w.look(TELLS + 1).await;
        }
        assert_eq!((w.recorder.state(), w.parts().len()), ("off", if by_itself { 2 } else { 1 }));
        // And the button chooses.
        w.calls.is(Some(WHATSAPP));
        w.chooses("window 1");
        w.recorder.start().await;
        w.records("chosen window 1");
    }
}

/// The page behind a link has the microphone first, and then the program. The choice for the page goes with it, and does not
/// come a second time in this meeting.
#[tokio::test]
async fn in_every_meeting_the_choice_comes_by_itself_only_once() {
    let w = world();
    w.records_by_itself(true);
    w.has_windows(&[window(1, CHROME, "Join - Zoom"), window(2, ZOOM, "Zoom Workplace"), window(3, ZOOM, "Zoom Meeting")]);
    w.calls.is(Some(CHROME));
    let choice = || async {
        w.session(1).await;
        w.recorder.settled().await;
        w.look(PATIENCE - 1).await;
        let look = tokio::spawn({ let r = w.recorder.clone(); async move { r.look().await } });
        until("the choice", || w.screen.choices.load(SeqCst) == 1).await;
        look
    };
    let look = choice().await;
    w.calls.is(None);
    look.await.unwrap();
    assert_eq!((w.recorder.state(), w.problem(), w.screen.choices.load(SeqCst)), ("off", String::new(), 0));
    w.calls.is(Some(ZOOM));
    w.look(1).await;
    w.records("window 3");
    w.calls.is(None);
    w.look(1).await;
    w.calls.is(Some(CHROME));
    w.look(TELLS + 5).await;
    assert_eq!((w.recorder.state(), w.screen.choices.load(SeqCst)), ("off", 0));
    assert!(w.problem().starts_with("It is not certain which window has the call"));
    w.d.finish().await;

    // The next meeting is another one. Whoever leaves the choice wants no picture of it.
    let look = choice().await;
    *w.screen.chosen.lock().unwrap() = Some(None);
    look.await.unwrap();
    w.calls.is(Some(ZOOM));
    w.look(3).await;
    assert_eq!((w.recorder.state(), w.parts().len()), ("off", 1));
}

#[tokio::test]
async fn without_a_press_only_a_call_has_a_picture() {
    let w = world();
    w.records_by_itself(true);
    w.calls.is(None);
    *w.calls.other.lock().unwrap() = Some(ZOOM);
    w.session(2).await;
    w.recorder.settled().await;
    w.look(PATIENCE * 2).await;
    assert_eq!((w.parts().len(), w.screen.looks.load(SeqCst), w.screen.choices.load(SeqCst)), (0, 0, 0));
    w.recorder.start().await;
    assert_eq!(w.parts(), [part("window 7", "picture-000000000.mp4")]);
}

/// With the questions about calls as they are in the app.
#[tokio::test]
async fn a_voice_message_during_a_meeting_in_a_room_has_no_picture() {
    let talk = crate::asks::tests::world();
    let w = world_with(talk.asks.clone(), Arc::default());
    w.records_by_itself(true);
    *w.screen.windows.lock().unwrap() = vec![window(1, WHATSAPP, "WhatsApp"), window(2, CHROME, "Meet - abc-defg-hij")];
    w.session(2).await;
    w.recorder.settled().await;
    talk.begins(0);
    for (from, holder) in [(0, WHATSAPP), (20, CHROME)] {
        for second in [from, from + 2, from + 4] {
            talk.look(second, &[holder]);
            w.look(1).await;
        }
        talk.look(from + 6, &[]);
        w.look(PATIENCE).await;
    }
    assert_eq!((w.parts().len(), w.screen.looks.load(SeqCst), w.screen.choices.load(SeqCst)), (0, 0, 0));
    // And this is a call, until ten seconds after it has let go of the microphone.
    talk.pass(40..48, &[CHROME]);
    w.look(1).await;
    assert_eq!((w.recorder.state(), w.parts()), ("on", vec![part("window 2", "picture-000000000.mp4")]));
    talk.pass(48..56, &[]);
    w.look(1).await;
    assert_eq!(w.recorder.state(), "on");
    talk.look(56, &[]);
    w.look(1).await;
    w.waits();
}

/// Nobody has pressed Finish after the meeting, and this app has to know that the next call is a private one.
#[tokio::test]
async fn a_private_call_after_the_meeting_is_never_filmed() {
    for by_itself in [false, true] {
        for notices in [false, true] {
            let talk = crate::asks::tests::world();
            talk.settings.update(&json!({ "noticeCalls": notices }), crate::settings::Origin::Local);
            let w = world_with(talk.asks.clone(), Arc::default());
            w.has_windows(&[window(7, ZOOM, "Zoom Meeting"), window(1, FACETIME, "Ann")]);
            w.session(2).await;
            talk.begins(0);
            talk.pass(0..600, &[ZOOM]);
            w.begins(by_itself).await;
            w.records("window 7");
            // Its window goes first, as at the end of every call.
            w.has_windows(&[window(1, FACETIME, "Ann")]);
            w.stops(0, Why::Closed);
            w.look(5).await;
            talk.pass(600..3600, &[]);
            w.look(1).await;
            talk.pass(3600..3700, &[FACETIME]);
            w.look(TELLS * 2).await;
            w.waits();
            assert_eq!((w.parts().len(), w.screen.choices.load(SeqCst)), (1, 0));
            w.has_windows(&[window(7, ZOOM, "Zoom Meeting"), window(1, FACETIME, "Ann")]);
            talk.pass(3700..3720, &[ZOOM]);
            w.look(1).await;
            w.records("window 7");
        }
    }
}

/// The same also with a program that the user has told the app to ignore: whoever presses knows better.
#[tokio::test]
async fn after_a_press_the_picture_comes_back_after_a_long_mute() {
    for ignored in [json!([]), json!(["zoom"])] {
        let talk = crate::asks::tests::world();
        talk.settings.update(&json!({ "ignoredPrograms": ignored }), crate::settings::Origin::Local);
        let w = world_with(talk.asks.clone(), Arc::default());
        w.session(2).await;
        talk.begins(0);
        talk.pass(0..20, &[ZOOM]);
        w.look(3).await;
        assert_eq!(w.parts().len(), 0);
        w.recorder.start().await;
        w.records("window 7");
        talk.pass(20..34, &[]);
        w.look(3).await;
        w.waits();
        // A moment with the microphone is no call.
        talk.pass(34..38, &[ZOOM]);
        w.look(1).await;
        w.waits();
        talk.pass(38..44, &[ZOOM]);
        w.look(1).await;
        w.records("window 7");
    }
}

#[tokio::test]
async fn switching_the_setting_off_ends_what_has_begun_because_of_it() {
    let w = world();
    w.records_by_itself(true);
    w.session(2).await;
    w.recorder.settled().await;
    w.look(1).await;
    assert_eq!(w.recorder.state(), "on");
    w.records_by_itself(false);
    w.look(1).await;
    assert_eq!((w.recorder.state(), w.ended(), w.problem()), ("off", vec![(0, true)], String::new()));
    // It is the same with a picture that would come back. Switched on again, it is as before.
    w.hear(1).await;
    w.records_by_itself(true);
    w.look(1).await;
    w.records("window 7");
    w.calls.is(None);
    w.look(1).await;
    w.waits();
    w.records_by_itself(false);
    w.look(1).await;
    assert_eq!((w.recorder.state(), w.problem()), ("off", String::new()));
    w.calls.is(Some(ZOOM));
    w.look(3).await;
    assert_eq!((w.recorder.state(), w.parts().len()), ("off", 2));
    // The press on the button is another matter.
    w.recorder.start().await;
    w.look(2).await;
    assert_eq!(w.recorder.state(), "on");
    w.recorder.stop().await;

    // The choice that the app has shown by itself goes too, and also with the call that it was about.
    w.d.finish().await;
    *w.screen.windows.lock().unwrap() = vec![window(1, WHATSAPP, "WhatsApp")];
    for ends in ["the setting", "the call"] {
        w.records_by_itself(true);
        w.calls.is(Some(WHATSAPP));
        w.session(1).await;
        w.recorder.settled().await;
        w.look(PATIENCE - 1).await;
        let look = tokio::spawn({ let r = w.recorder.clone(); async move { r.look().await } });
        until("the choice", || w.screen.choices.load(SeqCst) == 1).await;
        if ends == "the setting" { w.records_by_itself(false) } else { w.calls.is(None) }
        look.await.unwrap();
        assert_eq!((w.recorder.state(), w.screen.choices.load(SeqCst), w.problem()), ("off", 0, String::new()), "{ends}");
        w.d.finish().await;
    }
}

/// People paste the log into bug reports, and a title can name a customer or a friend.
#[tokio::test]
async fn no_title_of_a_window_comes_into_the_log() {
    let w = world();
    w.calls.is(Some(FACETIME));
    *w.screen.windows.lock().unwrap() = vec![window(7, FACETIME, "WALNUTSON")];
    w.session(2).await;
    w.recorder.start().await;
    w.hear(1).await;
    w.stops(0, Why::Failed);
    until("the end of the part", || w.ended().len() == 1).await;
    *w.screen.fails.lock().unwrap() = Some(Why::Failed);
    w.recorder.start().await;
    let lines = crate::logger::lines();
    for about in ["a part of a picture begins", "the picture has stopped", "the picture could not begin"] {
        assert!(lines.iter().any(|line| line.contains("[screen]") && line.contains(about)), "nothing was logged about: {about}");
    }
    assert!(!lines.iter().any(|line| line.contains("WALNUTSON")));
}

#[tokio::test]
async fn a_practice_never_has_a_picture() {
    let w = world();
    w.settings.update(&json!({ "recordScreen": true }), crate::settings::Origin::Local);
    w.d.session.start_practice().await.unwrap();
    w.d.session.send_audio(&sound(2));
    w.recorder.settled().await;
    w.recorder.start().await;
    w.recorder.look().await;
    assert_eq!((w.recorder.state(), w.parts().len(), w.screen.looks.load(SeqCst)), ("off", 0, 0));
}

#[tokio::test]
async fn a_disk_that_is_nearly_full_ends_the_picture_and_not_the_sound() {
    const GB: u64 = 1024 * 1024 * 1024;
    let w = world();
    w.session(2).await;
    w.recorder.start().await;
    w.free.store(GB, SeqCst);
    w.recorder.look().await;
    assert_eq!(w.recorder.state(), "on");
    w.free.store(GB - 1, SeqCst);
    w.recorder.look().await;
    assert_eq!((w.recorder.state(), w.ended()), ("off", vec![(0, true)]));
    assert!(w.problem().contains("less than 1 GB is free"), "{}", w.problem());
    w.recorder.start().await;
    assert_eq!((w.recorder.state(), w.parts().len(), w.problem().contains("less than 1 GB is free")), ("off", 1, true));
    // It does not come and go with every file that somebody deletes. The button begins it again.
    let looks = w.screen.looks.load(SeqCst);
    w.look(3).await;
    w.free.store(GB, SeqCst);
    w.look(3).await;
    assert_eq!((w.recorder.state(), w.screen.looks.load(SeqCst)), ("off", looks));
    w.hear(3).await;
    let id = w.d.finish().await;
    assert_eq!((w.d.recordings.problem(), std::fs::metadata(w.d.recordings.files(&id).sound.unwrap()).unwrap().len()), (None, 44 + 5 * 64_000));
}

#[tokio::test]
async fn finish_ends_the_part_where_the_meeting_ends_and_the_film_follows() {
    for private in [false, true] {
        let w = world();
        w.settings.update(&json!({ "keepMeetingsLocal": private }), crate::settings::Origin::Local);
        w.session(2).await;
        w.recorder.start().await;
        w.hear(2).await;
        w.d.session.pause();
        until("the end of the part", || w.ended().len() == 1).await;
        w.d.session.resume();
        until("the next part", || w.parts().len() == 2).await;
        w.hear(1).await;
        let id = w.d.finish().await;
        w.is("off").await;
        assert_eq!(w.ended(), [(0, false), (1, false)]);
        w.d.recordings.ended(&id, Stage::People);
        until("the film", || w.d.recordings.files(&id).video.is_some()).await;
        assert_eq!(std::fs::read_to_string(w.d.recordings.files(&id).video.unwrap()).unwrap(), "0: 0, 4000: 1");
        until("no parts", || w.d.recordings.files(&id).parts.is_empty()).await;
        w.d.recordings.delete(&id, What::All).await.unwrap();
        assert_eq!(names(&w.dir.join("recordings")), [""; 0]);
    }
}

#[tokio::test]
async fn a_discarded_meeting_leaves_no_picture() {
    let w = world();
    w.session(2).await;
    w.recorder.start().await;
    w.hear(1).await;
    w.d.session.cancel();
    w.is("off").await;
    w.d.recordings.written().await;
    assert_eq!((names(&w.dir.join("recordings")), w.ended().len()), (vec![], 1));
}
