use super::*;
use crate::calls;
use crate::calendar::tests::{event, MadeUp, NOW};
use crate::settings::Meta;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::SeqCst};

/// The programs that hold a microphone, and how often somebody has looked.
#[derive(Default)]
struct MadeUpMicrophones {
    holders: Mutex<Vec<String>>,
    looks: AtomicUsize,
}

impl Microphones for MadeUpMicrophones {
    fn holders(&self) -> Vec<String> {
        self.looks.fetch_add(1, SeqCst);
        self.holders.lock().unwrap().clone()
    }
}

/// The app around the questions. Its clock is a number of seconds, and the calendar's time is NOW at 0.
pub(crate) struct World {
    pub asks: Arc<Asks>,
    microphones: Arc<MadeUpMicrophones>,
    diary: Arc<MadeUp>,
    pub settings: Arc<SettingsStore>,
    session: Arc<Mutex<Option<GoingOn>>>,
    sessions: AtomicU64,
    start: Instant,
    second: AtomicU64,
    /// How often the window was told.
    told: Arc<AtomicUsize>,
}

const ZOOM: &str = "us.zoom.xos";
const DISCORD: &str = "com.hnc.Discord";
const CHROME: &str = "com.google.Chrome.helper";
const TEAMS: &str = "com.microsoft.teams2";

fn with_calendar(diary: MadeUp) -> World {
    let settings = Arc::new(SettingsStore::new(crate::test_dir::test_dir("asks").join("settings.json"), Meta { version: "1".into(), platform: "darwin".into(), locale: "en".into() }));
    let (diary, microphones, session) = (Arc::new(diary), Arc::new(MadeUpMicrophones::default()), Arc::new(Mutex::new(None)));
    let calendar = Arc::new(Calendar::new(diary.clone(), settings.clone(), || {}));
    let going_on = session.clone();
    let asks = Asks::new(microphones.clone(), calendar, settings.clone(), move || *going_on.lock().unwrap());
    let told = Arc::new(AtomicUsize::new(0));
    let count = told.clone();
    asks.events.on("changed", move |_| {
        count.fetch_add(1, SeqCst);
    });
    World { asks, microphones, diary, settings, session, sessions: AtomicU64::new(0), start: Instant::now(), second: AtomicU64::new(0), told }
}

pub(crate) fn world() -> World {
    with_calendar(MadeUp::with(Access::NotAsked))
}

async fn with_events(events: Vec<Event>) -> World {
    let w = with_calendar(MadeUp { events: Mutex::new(Some(events)), ..MadeUp::with(Access::Connected) });
    w.read(0).await;
    w
}

fn with_link(event: Event) -> Event {
    Event { link: Some(format!("https://zoom.us/j/{}", event.id)), ..event }
}

impl World {
    fn time(&self, second: u64) -> (Instant, f64) {
        self.second.store(second, SeqCst);
        (self.start + Duration::from_secs(second), NOW + second as f64 * 1000.0)
    }

    /// One look while these hold the microphone, and the question after it.
    pub fn look(&self, second: u64, holders: &[&str]) -> String {
        *self.microphones.holders.lock().unwrap() = holders.iter().map(|id| id.to_string()).collect();
        let (now, wall) = self.time(second);
        self.asks.look_at_the_microphones(now, wall);
        self.asks.look_at_the_clock(now, wall);
        self.question()
    }

    /// A look every two seconds in this time, and the question at its end.
    pub fn pass(&self, seconds: std::ops::Range<u64>, holders: &[&str]) -> String {
        seconds.step_by(2).map(|second| self.look(second, holders)).last().unwrap()
    }

    /// The same, and no question at any look.
    fn quiet(&self, seconds: std::ops::Range<u64>, holders: &[&str]) {
        for second in seconds.step_by(2) {
            assert_eq!(self.look(second, holders), "", "at {second}");
        }
    }

    /// "call zoom Weekly", "over zoom", "event Weekly" or "".
    fn question(&self) -> String {
        let ask = self.asks.state();
        ["kind", "program", "title"].iter().filter_map(|key| ask[key].as_str()).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ")
    }

    fn say(&self, say: Say) -> Option<Order> {
        let id = self.asks.state()["id"].as_u64().expect("a question");
        let (now, wall) = self.time(self.second.load(SeqCst));
        self.asks.answer_at(Answer { id, say }, now, wall)
    }

    fn session(&self, second: u64, going_on: Option<GoingOn>) {
        *self.session.lock().unwrap() = going_on;
        let (now, wall) = self.time(second);
        self.asks.session_changed_at(now, wall);
    }

    pub fn begins(&self, second: u64) {
        let number = self.sessions.fetch_add(1, SeqCst) + 1;
        self.session(second, Some(GoingOn { number, practice: false, ending: false }));
    }

    /// Finish was pressed, wherever that was, and it is still being saved.
    fn is_ending(&self, second: u64) {
        let number = self.sessions.load(SeqCst);
        self.session(second, Some(GoingOn { number, practice: false, ending: true }));
    }

    fn ends(&self, second: u64) {
        self.is_ending(second);
        self.session(second, None);
    }

    async fn read(&self, second: u64) {
        self.asks.read_calendar(self.time(second).1).await;
    }
}

#[test]
fn a_call_is_asked_about_once_and_nothing_is_recorded_without_the_yes() {
    let w = world();
    assert_eq!(w.look(0, &[ZOOM]), "");
    assert_eq!(w.look(5, &[ZOOM]), "call zoom");
    assert_eq!(w.say(Say::No), None);
    w.quiet(7..600, &[ZOOM]); // the same call
    w.pass(600..620, &[]);
    assert_eq!(w.pass(620..628, &[ZOOM]), "call zoom", "another one");
    assert_eq!(w.told.load(SeqCst), 3);
    assert_eq!(w.diary.read.load(SeqCst), 0);
}

#[test]
fn yes_starts_exactly_one_session() {
    let w = world();
    w.pass(0..8, &[ZOOM]);
    let id = w.asks.state()["id"].as_u64().unwrap();
    let yes = Answer { id, say: Say::Yes };
    assert_eq!(w.asks.answer(yes), Some(Order::Listen { event: None, join: None }));
    assert_eq!(w.asks.answer(yes), None, "a double click");
    w.begins(9);
    w.quiet(10..600, &[ZOOM]);
}

#[test]
fn a_question_goes_away_after_thirty_seconds_and_with_its_call() {
    let w = world();
    w.look(0, &[ZOOM]);
    assert_eq!(w.look(5, &[ZOOM]), "call zoom");
    assert_eq!(w.look(34, &[ZOOM]), "call zoom");
    assert_eq!(w.look(35, &[ZOOM]), "");
    w.pass(36..60, &[]);
    assert_eq!(w.pass(60..68, &[ZOOM]), "call zoom");
    assert_eq!(w.pass(68..76, &[]), "call zoom", "nobody knows yet whether it is over");
    assert_eq!(w.look(77, &[]), "");
}

#[test]
fn an_answer_to_a_question_that_is_gone_does_nothing() {
    let w = world();
    w.pass(0..8, &[ZOOM]);
    let id = w.asks.state()["id"].as_u64().unwrap();
    w.pass(8..20, &[]);
    assert_eq!(w.question(), "");
    for say in [Say::Yes, Say::No, Say::Never] {
        assert_eq!(w.asks.answer(Answer { id, say }), None);
    }
    assert_eq!(w.settings.get().ignored_programs, [""; 0]);
    // Nor does it answer the next one.
    assert_eq!(w.pass(20..28, &[DISCORD]), "call discord");
    assert_eq!(w.asks.answer(Answer { id, say: Say::Yes }), None);
    assert_eq!(w.question(), "call discord");
}

#[test]
fn never_is_for_this_program_until_the_user_takes_it_back_in_the_settings() {
    let w = world();
    w.pass(0..8, &[ZOOM]);
    assert_eq!(w.say(Say::Never), None);
    assert_eq!(w.settings.get().ignored_programs, ["zoom"]);
    w.pass(8..30, &[]);
    w.quiet(30..60, &[ZOOM]);
    w.pass(60..80, &[]);
    assert_eq!(w.pass(80..88, &[DISCORD]), "call discord");
    w.say(Say::No);
    w.settings.update(&json!({ "ignoredPrograms": [] }), Origin::Local);
    assert_eq!(w.pass(100..108, &[ZOOM]), "call zoom");
}

#[test]
fn a_program_that_is_ignored_is_not_asked_about_at_the_end_either() {
    let w = world();
    w.settings.update(&json!({ "ignoredPrograms": ["zoom"] }), Origin::Local);
    w.pass(0..8, &[ZOOM]);
    w.begins(9);
    w.look(10, &[ZOOM]);
    w.quiet(12..60, &[]);
}

#[test]
fn while_a_session_runs_only_the_end_of_its_own_call_is_asked_about() {
    let w = world();
    w.pass(0..8, &[ZOOM]);
    w.say(Say::Yes);
    w.begins(9);
    w.quiet(10..30, &[ZOOM, DISCORD]);
    assert_eq!(w.asks.call().map(|program| program.id), Some("zoom"));
    w.quiet(30..46, &[ZOOM]); // the call of the other program is over
    assert_eq!(w.look(53, &[]), "", "nine seconds without the microphone are not the end");
    assert_eq!(w.look(54, &[]), "over zoom");
    assert_eq!(w.say(Say::Yes), Some(Order::Finish));
}

#[test]
fn a_session_never_ends_by_itself_when_nobody_answers() {
    let w = world();
    w.pass(0..8, &[ZOOM]);
    w.say(Say::Yes);
    w.begins(9);
    w.look(10, &[ZOOM]);
    assert_eq!(w.look(20, &[]), "over zoom");
    // The question goes away, and nobody was told to do anything: an order only comes with an answer.
    w.quiet(50..600, &[]);
    // The program comes back and leaves again, for example after a long mute.
    w.quiet(600..700, &[ZOOM]);
    assert_eq!(w.pass(700..712, &[]), "over zoom");
    // It is still the session's own call, so nobody asks whether to record it when the session is over.
    w.quiet(742..800, &[ZOOM]);
    w.ends(800);
    w.quiet(800..900, &[ZOOM]);
}

#[test]
fn after_go_on_the_end_is_not_asked_about_again() {
    let w = world();
    w.pass(0..8, &[ZOOM]);
    w.say(Say::Yes);
    w.begins(9);
    w.quiet(10..400, &[ZOOM]);
    assert_eq!(w.pass(400..412, &[]), "over zoom");
    assert_eq!(w.say(Say::No), None);
    w.quiet(412..500, &[ZOOM]);
    w.quiet(500..600, &[]);
    // The next session is another matter.
    w.ends(600);
    w.pass(602..610, &[ZOOM]);
    w.begins(610);
    w.look(612, &[ZOOM]);
    assert_eq!(w.look(622, &[]), "over zoom");
}

#[test]
fn a_long_call_with_a_long_mute_near_its_end_is_not_a_short_one() {
    // Another call goes on since minute 10. A short call would hand the session on to it without a question.
    for answers in [false, true] {
        let w = world();
        w.pass(0..8, &[ZOOM]);
        w.say(Say::Yes);
        w.begins(9);
        w.quiet(10..600, &[ZOOM]);
        w.quiet(600..2400, &[ZOOM, DISCORD]);
        assert_eq!(w.pass(2400..2412, &[DISCORD]), "over zoom");
        w.pass(2412..2420, &[ZOOM, DISCORD]);
        if answers {
            w.say(Say::No);
        }
        w.pass(2420..2442, &[ZOOM, DISCORD]);
        w.quiet(2442..2640, &[ZOOM, DISCORD]);
        assert_eq!(w.pass(2640..2652, &[DISCORD]), "over zoom", "answers: {answers}");
    }
}

#[test]
fn go_on_does_not_silence_the_call_that_the_session_takes_in_its_first_five_minutes() {
    // The first one was the wrong one: a page that had the microphone, a short call in the same room, a trial.
    for next in [ZOOM, CHROME] {
        let w = world();
        w.begins(0);
        w.quiet(2..22, &[CHROME]);
        assert_eq!(w.pass(22..34, &[]), "over chrome");
        w.say(Say::No);
        w.quiet(34..120, &[]);
        w.quiet(120..1000, &[next]);
        assert_ne!(w.pass(1000..1012, &[]), "", "{next}");
    }
    // The call that the user goes on into is there already.
    let w = world();
    w.pass(0..8, &[CHROME]);
    w.begins(9);
    w.quiet(10..400, &[CHROME]);
    w.quiet(400..410, &[CHROME, ZOOM]);
    assert_eq!(w.pass(410..422, &[ZOOM]), "over chrome");
    w.say(Say::No);
    w.quiet(422..1000, &[ZOOM]);
    assert_eq!(w.pass(1000..1012, &[]), "over zoom");
    w.say(Say::No);
    w.ends(1012);
    w.quiet(1012..1100, &[]);
    // One that was there all the time, and that the user did not want, is not what they go on into.
    let w = world();
    assert_eq!(w.pass(0..8, &[DISCORD]), "call discord");
    w.say(Say::No);
    assert_eq!(w.pass(8..16, &[DISCORD, CHROME]), "call chrome");
    w.say(Say::Yes);
    w.begins(16);
    assert_eq!(w.pass(16..34, &[DISCORD]), "over chrome");
    w.say(Say::No);
    w.quiet(34..100, &[DISCORD]);
    w.quiet(100..200, &[]);
}

#[test]
fn a_session_belongs_to_the_call_that_it_was_begun_in_also_by_the_listen_button() {
    // The user presses Listen instead of answering, or before the question has come.
    for pressed in [9, 3] {
        let w = world();
        for second in 0..12 {
            if second == pressed {
                w.begins(second);
                assert_eq!(w.question(), "", "the question has gone with the press");
            }
            w.look(second, &[ZOOM]);
        }
        assert_eq!(w.question(), "");
        assert_eq!(w.look(21, &[]), "over zoom", "pressed at {pressed}");
    }
    // It was begun when the microphone was free again.
    let w = world();
    w.pass(0..10, &[ZOOM]);
    w.say(Say::No);
    w.look(10, &[]);
    w.begins(11);
    w.quiet(12..60, &[]);
}

#[test]
fn a_call_that_follows_at_once_is_asked_about_when_the_one_before_is_saved() {
    // The user goes from one meeting into the next, and answers the question about the end only there.
    let recorded = || {
        let w = world();
        w.pass(0..8, &[ZOOM]);
        w.say(Say::Yes);
        w.begins(9);
        w.quiet(10..400, &[ZOOM]);
        w
    };
    let w = recorded();
    w.pass(400..412, &[]);
    assert_eq!(w.pass(412..420, &[ZOOM]), "over zoom", "it stays");
    assert_eq!(w.say(Say::Yes), Some(Order::Finish));
    w.is_ending(420);
    assert_eq!(w.look(421, &[ZOOM]), "", "a start would not be heard yet");
    w.session(422, None);
    assert_eq!(w.question(), "call zoom");
    // It begins while the other one is being saved.
    let w = recorded();
    w.pass(400..420, &[]);
    w.pass(420..424, &[ZOOM]);
    w.is_ending(424);
    w.quiet(424..428, &[ZOOM]);
    w.session(428, None);
    assert_eq!(w.question(), "call zoom");
    // Not when that call is over as well, and not when the session has gone on into it.
    for (answered, holders) in [(true, &[][..]), (false, &[ZOOM][..])] {
        let w = recorded();
        w.pass(400..412, &[]);
        assert_eq!(w.pass(412..420, &[ZOOM]), "over zoom");
        if answered {
            w.say(Say::Yes);
            w.is_ending(420);
        }
        w.pass(420..450, holders);
        w.session(450, None);
        assert_eq!(w.question(), "", "answered: {answered}");
    }
    let w = recorded();
    w.pass(400..412, &[]);
    assert_eq!(w.pass(412..420, &[ZOOM]), "over zoom");
    w.say(Say::No);
    w.ends(422);
    assert_eq!(w.question(), "", "the user went on into it");
}

#[tokio::test]
async fn a_short_call_minutes_before_an_event_leaves_its_reminder_alone() {
    // Nine minutes before, eight seconds of WhatsApp: a voice message, or a call that nobody took.
    for says in [None, Some(Say::No), Some(Say::Never)] {
        let weekly = with_link(event("weekly", 9.0));
        let w = with_events(vec![weekly]).await;
        assert_eq!(w.pass(0..8, &["net.whatsapp.WhatsApp"]), "call whatsapp weekly");
        if let Some(says) = says {
            w.say(says);
        }
        w.pass(8..30, &[]);
        w.read(470).await;
        assert_eq!(w.look(478, &[]), "", "{says:?}");
        assert_eq!(w.look(480, &[]), "event weekly", "{says:?}");
    }
    // Whoever records the call has begun the meeting of that event.
    let w = with_events(vec![with_link(event("weekly", 3.0))]).await;
    w.pass(0..8, &[ZOOM]);
    w.say(Say::Yes);
    w.begins(8);
    w.pass(8..100, &[ZOOM]);
    w.ends(100);
    w.read(110).await;
    w.pass(110..120, &[]);
    w.quiet(120..180, &[]);
}

#[test]
fn a_call_that_began_before_the_end_of_the_recorded_one_is_asked_about_too() {
    // The user joins the next meeting before leaving this one, or within a second after it.
    for left in [410, 402, 400, 398] {
        let w = world();
        w.pass(0..8, &[CHROME]);
        w.say(Say::Yes);
        w.begins(9);
        w.quiet(10..400, &[CHROME]);
        let mut asked = String::new();
        for second in (400..430).step_by(2) {
            let holders = if second < left { &[CHROME, ZOOM][..] } else { &[ZOOM][..] };
            asked = w.look(second, holders);
        }
        assert_eq!(asked, "over chrome", "left at {left}");
        assert_eq!(w.say(Say::Yes), Some(Order::Finish));
        w.is_ending(430);
        w.quiet(430..434, &[ZOOM]);
        w.session(434, None);
        assert_eq!(w.question(), "call zoom", "left at {left}");
    }
    // Finish was pressed in the toolbar, while both were still going on.
    let w = world();
    w.pass(0..8, &[CHROME]);
    w.begins(9);
    w.quiet(10..400, &[CHROME]);
    w.quiet(400..410, &[CHROME, ZOOM]);
    w.ends(410);
    assert_eq!(w.question(), "call zoom");
    // Not when it is over by then.
    let w = world();
    w.pass(0..8, &[CHROME]);
    w.begins(9);
    w.quiet(10..400, &[CHROME]);
    w.quiet(400..410, &[CHROME, ZOOM]);
    w.quiet(410..430, &[CHROME]);
    w.ends(430);
    w.quiet(430..500, &[CHROME]);
}

#[test]
fn a_call_waits_while_another_one_is_asked_about() {
    let w = world();
    w.look(0, &[ZOOM]);
    assert_eq!(w.look(5, &[ZOOM, DISCORD]), "call zoom");
    assert_eq!(w.pass(7..15, &[ZOOM, DISCORD]), "call zoom", "no other question comes under the pointer");
    w.say(Say::No);
    assert_eq!(w.look(16, &[ZOOM, DISCORD]), "call discord");
    w.say(Say::Yes);
    w.begins(17);
    w.quiet(18..100, &[ZOOM, DISCORD]);
    w.ends(100);
    w.quiet(100..200, &[ZOOM, DISCORD]); // each was asked about once
    // The one that was asked about is the one that the user begins to record, however they begin.
    let w = world();
    w.look(0, &[ZOOM]);
    w.pass(5..15, &[ZOOM, DISCORD]);
    w.begins(15);
    w.quiet(16..400, &[ZOOM, DISCORD]);
    assert_eq!(w.pass(400..412, &[DISCORD]), "over zoom");
    // Without a question it is the one that began last.
    let w = world();
    w.look(0, &[ZOOM]);
    w.pass(5..15, &[ZOOM, DISCORD]);
    w.say(Say::No);
    w.look(15, &[ZOOM, DISCORD]);
    w.say(Say::No);
    w.begins(16);
    w.quiet(17..400, &[ZOOM, DISCORD]);
    assert_eq!(w.pass(400..412, &[ZOOM]), "over discord");
}

#[test]
fn a_session_without_a_call_takes_the_first_one_that_begins_within_five_minutes() {
    // "Join and record" and Listen alike. The microphone counts, and not the moment when it is clear that it is a call.
    for (taken, holds) in [(20, true), (298, true), (300, true), (302, false), (900, false)] {
        let w = world();
        w.begins(0);
        w.quiet(0..taken, &[]);
        w.quiet(taken..taken + 60, &[ZOOM]);
        let after = w.pass(taken + 60..taken + 72, &[]);
        assert_eq!(after, if holds { "over zoom" } else { "" }, "taken at {taken}");
    }
    // The first one, and the other is another matter.
    let w = world();
    w.begins(0);
    w.quiet(0..20, &[]);
    w.quiet(20..40, &[ZOOM]);
    w.quiet(40..400, &[ZOOM, DISCORD]);
    w.quiet(400..420, &[ZOOM]);
    assert_eq!(w.pass(420..432, &[]), "over zoom");
    // It is the session's own, so nobody asks about it when that is over.
    let w = world();
    w.begins(0);
    w.quiet(0..60, &[ZOOM]);
    w.ends(60);
    w.quiet(60..100, &[ZOOM]);
    // A session that is being saved takes none.
    let w = world();
    w.begins(0);
    w.quiet(0..20, &[]);
    w.is_ending(20);
    w.quiet(20..30, &[ZOOM]);
    w.session(30, None);
    assert_eq!(w.question(), "call zoom");
    // One that comes later is not part of it.
    let w = world();
    w.begins(0);
    w.quiet(0..400, &[]);
    w.quiet(400..500, &[ZOOM]);
    w.ends(500);
    assert_eq!(w.question(), "call zoom");
}

#[test]
fn a_session_takes_a_call_that_was_there_before_it_and_only_lacked_the_microphone() {
    let w = world();
    w.pass(0..10, &[ZOOM]);
    w.say(Say::No);
    w.look(10, &[]);
    w.begins(11);
    w.quiet(12..60, &[ZOOM]);
    assert_eq!(w.pass(60..72, &[]), "over zoom");
    // The answer names the program, also when that has no microphone at this moment.
    let w = world();
    w.pass(0..8, &[ZOOM]);
    w.look(8, &[]);
    w.say(Say::Yes);
    w.begins(9);
    w.quiet(10..16, &[]);
    assert_eq!(w.look(16, &[]), "over zoom");
}

#[test]
fn the_yes_to_a_call_is_for_the_next_session_only_while_that_call_goes_on() {
    // Another question comes before the session is there.
    let w = world();
    w.look(0, &[ZOOM]);
    w.pass(5..15, &[ZOOM, DISCORD]);
    w.say(Say::Yes);
    assert_eq!(w.look(15, &[ZOOM, DISCORD]), "call discord");
    w.begins(16);
    w.quiet(16..400, &[ZOOM, DISCORD]);
    assert_eq!(w.pass(400..412, &[DISCORD]), "over zoom");
    w.ends(412);
    assert_eq!(w.question(), "call discord", "nobody has answered it");
    // The start was refused, and the call is over. The next session is for another one.
    let w = world();
    w.pass(0..8, &[ZOOM]);
    w.say(Say::Yes);
    w.quiet(8..30, &[]);
    w.begins(30);
    w.quiet(30..60, &[DISCORD]);
    assert_eq!(w.pass(60..72, &[]), "over discord");
}

#[test]
fn an_ignored_program_is_not_taken_and_does_not_take_the_place_of_another() {
    let w = world();
    w.settings.update(&json!({ "ignoredPrograms": ["discord"] }), Origin::Local);
    w.pass(0..8, &[ZOOM]);
    w.say(Say::No);
    w.pass(8..16, &[ZOOM, DISCORD]);
    w.begins(16);
    w.quiet(16..40, &[ZOOM, DISCORD]);
    assert_eq!(w.pass(40..52, &[DISCORD]), "over zoom");
    let w = world();
    w.settings.update(&json!({ "ignoredPrograms": ["discord"] }), Origin::Local);
    w.begins(0);
    w.quiet(0..20, &[DISCORD]);
    w.quiet(20..60, &[DISCORD, ZOOM]);
    assert_eq!(w.pass(60..72, &[DISCORD]), "over zoom");
}

#[test]
fn a_call_that_moves_from_the_page_of_its_link_to_its_program_stays_the_same_call() {
    // The user opens the link, the page has the microphone, and then Zoom takes over.
    let w = world();
    w.begins(0);
    w.quiet(4..20, &[CHROME]);
    w.quiet(20..28, &[CHROME, ZOOM]);
    w.quiet(28..600, &[ZOOM]);
    assert_eq!(w.pass(600..612, &[]), "over zoom", "and nobody asked about the page");
    w.ends(612);
    w.quiet(612..640, &[]);
    // The same when the user begins to record on the page.
    let w = world();
    assert_eq!(w.pass(0..8, &[CHROME]), "call chrome");
    w.say(Say::Yes);
    w.begins(8);
    w.quiet(8..16, &[CHROME, ZOOM]);
    w.quiet(16..600, &[ZOOM]);
    assert_eq!(w.pass(600..612, &[]), "over zoom");
    // A long call has not moved, also when the user began to record it only at its end.
    let w = world();
    w.pass(0..600, &[CHROME]);
    w.begins(600);
    w.quiet(600..620, &[CHROME]);
    w.quiet(620..630, &[CHROME, ZOOM]);
    assert_eq!(w.pass(630..642, &[ZOOM]), "over chrome");
}

#[tokio::test]
async fn after_join_and_record_an_older_call_is_not_the_one_of_the_session() {
    // The user is in a call that they did not want recorded, and goes from there into the meeting of the reminder.
    for left in [606, 628, 1200] {
        let w = with_events(vec![with_link(event("weekly", 11.0))]).await;
        w.pass(0..8, &[CHROME]);
        w.say(Say::No);
        w.quiet(8..560, &[CHROME]);
        w.read(560).await;
        w.pass(560..602, &[CHROME]);
        assert_eq!(w.question(), "event weekly");
        assert!(matches!(w.say(Say::Yes), Some(Order::Listen { join: Some(_), .. })));
        w.begins(602);
        w.quiet(602..606, &[CHROME]);
        for second in (606..2000).step_by(2) {
            let holders = if second < left { &[CHROME, ZOOM][..] } else { &[ZOOM][..] };
            assert_eq!(w.look(second, holders), "", "left at {left}, at {second}");
        }
        assert_eq!(w.pass(2000..2012, &[]), "over zoom", "left at {left}");
    }
    // Only the reminder's session is so. After a refused start the next one belongs to its call again.
    let w = with_events(vec![with_link(event("weekly", 1.0))]).await;
    assert_eq!(w.look(0, &[]), "event weekly");
    w.say(Say::Yes);
    assert_eq!(w.pass(20..28, &[ZOOM]), "call zoom weekly");
    w.say(Say::Yes);
    w.begins(28);
    w.quiet(28..400, &[ZOOM]);
    assert_eq!(w.pass(400..412, &[]), "over zoom");
}

/// "Join and record" at 602, out of a call in this program that the user did not want recorded.
async fn joined_out_of(older: &str) -> World {
    let w = with_events(vec![with_link(event("weekly", 11.0))]).await;
    w.pass(0..8, &[older]);
    w.say(Say::No);
    w.quiet(8..560, &[older]);
    w.read(560).await;
    assert_eq!(w.pass(560..602, &[older]), "event weekly");
    w.say(Say::Yes);
    w.begins(602);
    w
}

#[tokio::test]
async fn from_one_call_to_the_next_in_the_same_program_the_end_is_asked_about() {
    // Teams lets go of the microphone for a moment, or never. That looks like one call, and after five minutes without
    // another one it must be the one that the user has joined.
    for free in [0, 4, 8] {
        let w = joined_out_of(TEAMS).await;
        w.quiet(602..620, &[TEAMS]);
        w.quiet(620..620 + free, &[]);
        w.quiet(620 + free..1000, &[TEAMS]);
        assert_eq!(w.pass(1000..1012, &[]), "over teams", "free for {free}");
        // Then the matter is settled.
        w.say(Say::No);
        w.quiet(1012..1100, &[]);
    }
    // Longer, and it is a new call.
    let w = joined_out_of(TEAMS).await;
    w.quiet(602..620, &[TEAMS]);
    w.quiet(620..632, &[]);
    w.quiet(632..700, &[TEAMS]);
    assert_eq!(w.pass(700..712, &[]), "over teams");
}

#[tokio::test]
async fn an_older_call_is_the_sessions_only_when_no_new_one_comes_in_five_minutes() {
    // It ends before that.
    let w = joined_out_of(WHATSAPP).await;
    w.quiet(602..880, &[WHATSAPP]);
    w.quiet(880..1000, &[]);
    // Of two that go on it is the one that began last.
    let w = with_events(vec![with_link(event("weekly", 3.0))]).await;
    w.pass(0..8, &[WHATSAPP]);
    w.say(Say::No);
    w.pass(8..16, &[WHATSAPP, DISCORD]);
    w.say(Say::No);
    w.quiet(16..118, &[WHATSAPP, DISCORD]);
    w.read(118).await;
    assert_eq!(w.look(120, &[WHATSAPP, DISCORD]), "event weekly");
    w.say(Say::Yes);
    w.begins(120);
    w.quiet(120..1000, &[WHATSAPP, DISCORD]);
    w.quiet(1000..1100, &[DISCORD]);
    assert_eq!(w.pass(1100..1112, &[]), "over discord");
    // It goes on beside the new one, which comes at once or in the last moment.
    for joined in [610, 898, 900, 902] {
        let w = joined_out_of(WHATSAPP).await;
        w.quiet(602..joined, &[WHATSAPP]);
        w.quiet(joined..1000, &[WHATSAPP, ZOOM]);
        w.quiet(1000..1100, &[ZOOM]);
        assert_eq!(w.pass(1100..1112, &[]), "over zoom", "joined at {joined}");
        w.say(Say::No);
        w.quiet(1112..1200, &[]);
    }
    // Later than that the new one is another matter.
    let w = joined_out_of(WHATSAPP).await;
    w.quiet(602..904, &[WHATSAPP]);
    w.quiet(904..1000, &[WHATSAPP, ZOOM]);
    assert_eq!(w.pass(1000..1012, &[ZOOM]), "over whatsapp");
    // When the new one is over and the user goes on, the older one does not take its place.
    let w = joined_out_of(WHATSAPP).await;
    w.quiet(602..610, &[WHATSAPP]);
    w.quiet(610..1000, &[WHATSAPP, ZOOM]);
    assert_eq!(w.pass(1000..1012, &[WHATSAPP]), "over zoom");
    w.say(Say::No);
    w.quiet(1012..1100, &[WHATSAPP]);
    w.quiet(1100..1200, &[]);
    // One that is ignored is never taken.
    let w = with_events(vec![with_link(event("weekly", 1.0))]).await;
    w.settings.update(&json!({ "ignoredPrograms": ["whatsapp"] }), Origin::Local);
    assert_eq!(w.pass(0..8, &[WHATSAPP]), "event weekly");
    w.say(Say::Yes);
    w.begins(8);
    w.quiet(8..1000, &[WHATSAPP]);
    w.quiet(1000..1100, &[]);
    // Only after "Join and record": whoever goes on without a call does not want the one that they have refused.
    let w = world();
    w.pass(0..8, &[WHATSAPP]);
    w.say(Say::No);
    assert_eq!(w.pass(8..16, &[WHATSAPP, CHROME]), "call chrome");
    w.say(Say::Yes);
    w.begins(16);
    assert_eq!(w.pass(16..34, &[WHATSAPP]), "over chrome");
    w.say(Say::No);
    w.quiet(34..1000, &[WHATSAPP]);
    w.quiet(1000..1100, &[]);
}

#[test]
fn a_page_that_lets_go_of_the_microphone_before_the_program_takes_it_hands_the_session_on() {
    // The last look that sees the page is 2 s before the microphone is free. In the second round the first five minutes
    // of the session are over when Zoom takes it, and the call goes on all the same.
    for page in [10, 290] {
        for free in (2..=28).step_by(2) {
            let w = world();
            w.begins(0);
            w.quiet(0..page, &[]);
            w.quiet(page..page + 20, &[CHROME]);
            w.pass(page + 20..page + 20 + free, &[]);
            assert_eq!(w.pass(page + 20 + free..page + 28 + free, &[ZOOM]), "", "free for {free}, page at {page}");
            w.quiet(page + 28 + free..1000, &[ZOOM]);
            assert_eq!(w.pass(1000..1012, &[]), "over zoom", "free for {free}, page at {page}");
        }
    }
    // Also when the user has said "Go on" in between.
    let w = world();
    w.begins(0);
    w.quiet(0..290, &[]);
    w.quiet(290..310, &[CHROME]);
    assert_eq!(w.pass(310..322, &[]), "over chrome");
    w.say(Say::No);
    w.quiet(322..330, &[]);
    w.quiet(330..1000, &[ZOOM]);
    assert_eq!(w.pass(1000..1012, &[]), "over zoom");
    // The one that has it now keeps it.
    let w = world();
    w.begins(0);
    w.quiet(2..22, &[CHROME]);
    w.quiet(22..24, &[]);
    w.quiet(24..40, &[ZOOM]);
    w.quiet(40..400, &[ZOOM, DISCORD]);
    assert_eq!(w.pass(400..412, &[DISCORD]), "over zoom");
    assert_eq!(w.asks.call(), None, "nobody has said that the meeting goes on in the other one");
    // After a long call it is another meeting.
    for free in [2, 12] {
        let w = world();
        w.begins(0);
        w.quiet(0..290, &[]);
        w.quiet(290..900, &[CHROME]);
        w.pass(900..900 + free, &[]);
        assert_eq!(w.pass(900 + free..914 + free, &[ZOOM]), "over chrome", "free for {free}");
        w.ends(914 + free);
        assert_eq!(w.question(), "call zoom", "free for {free}");
    }
    // Later than that too, when the user has said "Go on" and the first five minutes are over.
    let w = world();
    w.begins(0);
    w.quiet(0..290, &[]);
    w.quiet(290..310, &[CHROME]);
    assert_eq!(w.pass(310..322, &[]), "over chrome");
    w.say(Say::No);
    w.quiet(322..350, &[]);
    w.quiet(350..400, &[ZOOM]);
    w.ends(400);
    assert_eq!(w.question(), "call zoom");
    // Nobody sees a question while another program has just taken the microphone, and might have the call now.
    let w = world();
    w.begins(0);
    w.quiet(2..22, &[CHROME]);
    w.quiet(22..28, &[]);
    w.quiet(28..60, &[ZOOM]);
    // When that is no call after all, the question comes.
    let w = world();
    w.begins(0);
    w.quiet(2..22, &[CHROME]);
    w.quiet(22..28, &[]);
    w.quiet(28..32, &[ZOOM]);
    assert_eq!(w.look(32, &[]), "over chrome");
}

#[test]
fn a_call_that_comes_soon_after_an_end_that_nobody_answered_is_the_sessions() {
    // The question about the page has gone unanswered, because the user is busy with joining.
    let w = world();
    w.begins(0);
    w.quiet(2..22, &[CHROME]);
    assert_eq!(w.pass(22..34, &[]), "over chrome");
    w.pass(34..62, &[]);
    w.quiet(62..120, &[]);
    w.quiet(120..1000, &[ZOOM]);
    assert_eq!(w.pass(1000..1012, &[]), "over zoom");
}

#[test]
fn after_an_end_that_nobody_answered_the_next_call_is_the_sessions_whenever_it_begins() {
    // Nobody is at the computer when the call ends, and the recording goes on into the next meeting.
    for (begins, next) in [(1100, CHROME), (1100, ZOOM), (1016, CHROME), (5000, CHROME)] {
        let recorded = || {
            let w = world();
            w.pass(0..8, &[ZOOM]);
            w.say(Say::Yes);
            w.begins(9);
            w.quiet(10..1000, &[ZOOM]);
            assert_eq!(w.pass(1000..1012, &[]), "over zoom");
            w.pass(1012..begins, &[]);
            w.pass(begins..begins + 40, &[next]);
            w.quiet(begins + 40..begins + 2000, &[next]);
            w
        };
        let w = recorded();
        assert!(w.pass(begins + 2000..begins + 2012, &[]).starts_with("over"), "{next} at {begins}");
        // It is in the recording, so nobody asks about it when the user finishes by hand.
        let w = recorded();
        w.ends(begins + 2000);
        w.quiet(begins + 2000..begins + 2100, &[next]);
    }
}

#[tokio::test]
async fn a_moment_of_another_program_does_not_take_the_place_of_the_call_that_goes_on() {
    for answers in [false, true] {
        // From Teams to Teams, and a voice message in between.
        let w = joined_out_of(TEAMS).await;
        w.quiet(602..660, &[TEAMS]);
        w.quiet(660..680, &[TEAMS, WHATSAPP]);
        assert_eq!(w.pass(680..692, &[TEAMS]), "over whatsapp");
        if answers {
            w.say(Say::No);
        }
        w.pass(692..720, &[TEAMS]);
        w.quiet(720..1400, &[TEAMS]);
        assert_eq!(w.pass(1400..1412, &[]), "over teams", "answers: {answers}");
        // The same when the user presses Listen in a call that they had refused at first.
        let w = world();
        w.pass(0..8, &[ZOOM]);
        w.say(Say::No);
        w.pass(8..16, &[ZOOM, WHATSAPP]);
        w.say(Say::No);
        w.begins(16);
        assert_eq!(w.pass(16..34, &[ZOOM]), "over whatsapp");
        if answers {
            w.say(Say::No);
        }
        w.pass(34..70, &[ZOOM]);
        w.quiet(70..1000, &[ZOOM]);
        assert_eq!(w.pass(1000..1012, &[]), "over zoom", "answers: {answers}");
    }
}

#[test]
fn without_an_answer_the_session_goes_on_into_the_next_call_and_its_end_is_asked_about() {
    let w = world();
    w.pass(0..8, &[CHROME]);
    w.begins(9);
    w.quiet(10..400, &[CHROME]);
    w.quiet(400..408, &[CHROME, ZOOM]);
    assert_eq!(w.pass(408..420, &[ZOOM]), "over chrome");
    w.pass(420..450, &[ZOOM]);
    w.quiet(450..600, &[ZOOM]);
    assert_eq!(w.pass(600..612, &[]), "over zoom");
}

#[tokio::test]
async fn after_the_sleep_of_the_computer_an_old_question_goes_and_the_calendar_is_read_at_once() {
    let w = with_events(vec![with_link(event("weekly", 1.0))]).await;
    assert_eq!(w.look(0, &[]), "event weekly");
    let is_asked_to_read = || async { tokio::time::timeout(Duration::from_millis(1), w.asks.read_again.notified()).await.is_ok() };
    assert!(!is_asked_to_read().await);
    // The lid was closed for an hour. Only the calendar's time has gone on.
    let (now, wall) = w.time(2);
    w.asks.look_at_the_clock(now, wall + 3_600_000.0);
    assert_eq!(w.question(), "");
    assert!(is_asked_to_read().await);
    // Once. A calendar that does not answer then is not asked every two seconds.
    w.asks.look_at_the_clock(now, wall + 3_602_000.0);
    assert!(!is_asked_to_read().await);
}

#[tokio::test]
async fn while_nobody_says_who_has_the_microphone_questions_still_come_and_go() {
    // Core Audio hangs, so only the clock is looked at.
    let w = with_events(vec![with_link(event("weekly", 1.5))]).await;
    assert_eq!(w.pass(0..8, &[ZOOM]), "call zoom weekly");
    for (second, question) in [(30, "call zoom weekly"), (37, "event weekly"), (66, "event weekly"), (67, "")] {
        let (now, wall) = w.time(second);
        w.asks.look_at_the_clock(now, wall);
        assert_eq!(w.question(), question, "at {second}");
    }
    // A call that waits goes before the event.
    let w = with_events(vec![with_link(event("weekly", 1.5))]).await;
    w.look(0, &[ZOOM]);
    assert_eq!(w.pass(5..15, &[ZOOM, DISCORD]), "call zoom weekly");
    let (now, wall) = w.time(35);
    w.asks.look_at_the_clock(now, wall);
    assert_eq!(w.question(), "call discord weekly");
}

#[test]
fn the_question_about_the_end_goes_when_the_user_finishes_elsewhere() {
    let w = world();
    w.pass(0..8, &[ZOOM]);
    w.begins(9);
    w.look(10, &[ZOOM]);
    assert_eq!(w.look(20, &[]), "over zoom");
    w.is_ending(21);
    assert_eq!(w.question(), "");
    w.session(23, None);
    w.quiet(24..60, &[]);
    // Finish was pressed before anybody knew that the call is over.
    w.pass(60..68, &[ZOOM]);
    w.begins(68);
    w.look(70, &[ZOOM]);
    w.is_ending(79);
    let told = w.told.load(SeqCst);
    assert_eq!(w.look(80, &[]), "");
    assert_eq!(w.told.load(SeqCst), told, "not even for a moment");
}

#[tokio::test]
async fn no_question_comes_during_a_practice() {
    let w = with_events(vec![with_link(event("soon", 1.5))]).await;
    let practice = |number| Some(GoingOn { number, practice: true, ending: false });
    w.pass(0..4, &[]);
    w.session(4, practice(1));
    // Somebody calls. The practice is no recording of that call, so it is asked about afterwards.
    w.quiet(4..80, &[ZOOM]);
    w.session(80, None);
    assert_eq!(w.question(), "call zoom soon");
    w.say(Say::No);
    w.session(82, practice(2));
    w.quiet(84..120, &[]); // and its end is none of the practice's
}

#[tokio::test]
async fn a_question_has_the_title_of_the_event_and_the_yes_brings_the_event_along() {
    let weekly = Event { title: "Weekly".into(), ..event("weekly", 3.0) };
    let w = with_events(vec![event("far", 9.0), weekly.clone(), Event { all_day: true, ..event("holiday", -600.0) }]).await;
    assert_eq!(w.pass(0..8, &[ZOOM]), "call zoom Weekly");
    assert_eq!(w.say(Say::Yes), Some(Order::Listen { event: Some(weekly), join: None }));
}

#[tokio::test]
async fn a_call_and_an_event_at_the_same_moment_are_one_question() {
    let w = with_events(vec![with_link(event("weekly", 1.1))]).await;
    // The user is there early, and the reminder is due at the same moment.
    assert_eq!(w.pass(0..8, &[ZOOM]), "call zoom weekly");
    w.say(Say::No);
    w.quiet(8..66, &[ZOOM]); // the answer was for both
    // The reminder is on the screen when the user joins without it.
    let w = with_events(vec![with_link(event("weekly", 1.0))]).await;
    assert_eq!(w.look(0, &[]), "event weekly");
    assert_eq!(w.pass(2..10, &[ZOOM]), "call zoom weekly");
    w.say(Say::No);
    w.quiet(10..60, &[ZOOM]);
}

#[tokio::test]
async fn an_event_with_a_link_is_asked_about_a_minute_before_it_begins() {
    let weekly = with_link(event("weekly", 5.0));
    let w = with_events(vec![weekly.clone(), event("no link", 5.0)]).await;
    assert_eq!(w.look(120, &[]), "");
    w.read(180).await;
    assert_eq!(w.look(239, &[]), "");
    assert_eq!(w.look(240, &[]), "event weekly");
    assert_eq!(w.asks.state(), json!({ "id": 1, "kind": "event", "title": "weekly" }), "the page needs no link");
    assert_eq!(w.say(Say::Yes), Some(Order::Listen { join: weekly.link.clone(), event: Some(weekly) }));
    assert_eq!(w.look(242, &[]), "", "once");
}

#[tokio::test]
async fn an_event_that_nobody_goes_to_is_not_asked_about() {
    let soon = |id: &str| with_link(event(id, 0.5));
    let not = vec![
        Event { all_day: true, ..soon("all day") },
        Event { cancelled: true, ..soon("cancelled") },
        Event { answer: calendar::Answer::Declined, ..soon("declined") },
        Event { link: None, ..soon("no link") },
        with_link(event("begun", -0.1)),
    ];
    let w = with_events(not).await;
    w.quiet(0..60, &[]);
    // One of a calendar that the user leaves out, also when they do that a moment before.
    let w = with_events(vec![Event { calendar: "home".into(), ..soon("private") }]).await;
    w.settings.update(&json!({ "calendarsLeftOut": [{ "ids": ["home"], "title": "Ev", "account": "iCloud", "beside": [] }] }), Origin::Local);
    w.asks.settings_changed();
    assert_eq!(w.look(0, &[]), "");
    w.read(1).await;
    assert_eq!(w.pass(2..20, &[ZOOM]), "call zoom");
}

#[tokio::test]
async fn of_two_events_at_the_same_time_each_has_its_own_title_and_link() {
    let (a, b) = (with_link(event("a", 1.0)), with_link(Event { answer: calendar::Answer::Pending, ..event("b", 1.0) }));
    let w = with_events(vec![b.clone(), a]).await;
    assert_eq!(w.look(0, &[]), "event a", "the one that the user has accepted goes first");
    assert_eq!(w.say(Say::No), None);
    assert_eq!(w.look(2, &[]), "event b");
    assert_eq!(w.say(Say::Yes), Some(Order::Listen { join: b.link.clone(), event: Some(b) }));
}

#[tokio::test]
async fn no_event_is_asked_about_while_a_session_runs_or_when_that_is_switched_off() {
    let w = with_events(vec![with_link(event("weekly", 1.0))]).await;
    w.begins(0);
    w.quiet(0..40, &[]);
    let w = with_events(vec![with_link(event("weekly", 1.0))]).await;
    w.settings.update(&json!({ "remindEvents": false }), Origin::Local);
    w.quiet(0..60, &[]);
    // The title of a call does not hang on that switch.
    assert_eq!(w.pass(60..68, &[ZOOM]), "call zoom weekly");
}

#[tokio::test]
async fn a_calendar_that_does_not_answer_or_is_not_connected_holds_nothing_up() {
    let w = with_calendar(MadeUp { events: Mutex::new(None), ..MadeUp::with(Access::Connected) });
    w.read(0).await;
    assert_eq!(w.pass(0..8, &[ZOOM]), "call zoom");
    for access in [Access::NotAsked, Access::Refused, Access::Restricted, Access::Absent] {
        let w = with_calendar(MadeUp { events: Mutex::new(Some(vec![with_link(event("weekly", 1.0))])), ..MadeUp::with(access) });
        w.read(0).await;
        assert_eq!(w.look(0, &[]), "");
        assert_eq!((w.diary.asked.load(SeqCst), w.diary.read.load(SeqCst)), (0, 0), "{access:?}");
    }
    // What was read before the computer slept can have moved since.
    let w = with_events(vec![with_link(event("weekly", 5.0))]).await;
    assert_eq!(w.look(240, &[]), "");
    assert_eq!(w.pass(242..250, &[ZOOM]), "call zoom");
}

#[tokio::test]
async fn the_log_names_the_program_and_nothing_of_the_event() {
    let guests = vec![calendar::Guest { name: "HAZELNUT".into(), mail: Some("hazelnut@example.com".into()), ..Default::default() }];
    let w = with_events(vec![Event { title: "HAZELNUT".into(), guests, link: Some("https://zoom.us/j/hazelnut".into()), ..event("hazelnut", 1.0) }]).await;
    assert_eq!(w.look(0, &[]), "event HAZELNUT");
    assert_eq!(w.pass(2..10, &["com.vivaldi.Vivaldi"]), "call vivaldi HAZELNUT");
    w.say(Say::Yes);
    w.begins(10);
    w.look(11, &["com.vivaldi.Vivaldi"]);
    assert_eq!(w.look(21, &[]), "over vivaldi");
    let lines = crate::logger::lines();
    for line in ["[calls] a call began: vivaldi", "[calls] a call ended: vivaldi"] {
        assert!(lines.iter().any(|l| l.contains(line)), "{line}");
    }
    let told: Vec<_> = lines.iter().filter(|l| l.to_lowercase().contains("hazelnut")).collect();
    assert!(told.is_empty(), "{told:#?}");
}

#[test]
fn while_the_switch_is_off_nobody_is_asked_and_without_a_meeting_nobody_looks() {
    let w = world();
    w.settings.update(&json!({ "noticeCalls": false }), Origin::Local);
    w.quiet(0..60, &[ZOOM]);
    assert_eq!(w.microphones.looks.load(SeqCst), 0);
    // Switched on in a call, it asks. Switched off, the question goes, and the end is not asked about either.
    w.settings.update(&json!({ "noticeCalls": true }), Origin::Local);
    assert_eq!(w.pass(60..68, &[ZOOM]), "call zoom");
    w.settings.update(&json!({ "noticeCalls": false }), Origin::Local);
    assert_eq!(w.look(68, &[ZOOM]), "");
    w.settings.update(&json!({ "noticeCalls": true }), Origin::Local);
    w.pass(70..78, &[ZOOM]);
    w.say(Say::Yes);
    w.begins(78);
    w.settings.update(&json!({ "noticeCalls": false }), Origin::Local);
    w.quiet(80..100, &[]);
    // The call has ended meanwhile, and the user is in the next one when somebody looks again.
    w.settings.update(&json!({ "noticeCalls": true }), Origin::Local);
    w.quiet(100..200, &[CHROME]);
    assert_eq!(w.pass(200..212, &[]), "over chrome");
}

/// The call that a picture may have without a press, and with one.
fn pictured(w: &World) -> (Option<&'static str>, Option<&'static str>) {
    let id = |program: Option<Program>| program.map(|program| program.id);
    (id(w.asks.call()), id(w.asks.call_after_press()))
}

#[test]
fn a_picture_begins_by_itself_only_with_a_call_and_after_a_press_also_a_moment_earlier() {
    // Also when nobody wants to be asked about calls: the setting for the picture is another one.
    for notices in [true, false] {
        let w = world();
        w.settings.update(&json!({ "noticeCalls": notices }), Origin::Local);
        w.look(0, &[]);
        w.begins(1);
        // A voice message, or a page that tries the microphone out.
        w.look(2, &[WHATSAPP]);
        w.look(6, &[WHATSAPP]);
        assert_eq!(w.asks.call(), None, "four seconds are no call");
        w.look(8, &[]);
        assert_eq!(pictured(&w), (None, None));
        w.look(10, &[WHATSAPP]);
        w.look(14, &[WHATSAPP]);
        w.look(16, &[WHATSAPP]);
        assert_eq!(pictured(&w), (Some("whatsapp"), Some("whatsapp")), "notices: {notices}");
        w.pass(18..40, &[]);
        // The user presses the button in the first seconds of the call, so it is one.
        w.look(40, &[ZOOM]);
        assert_eq!(pictured(&w), (None, Some("zoom")));
        assert_eq!(w.asks.call().map(|program| program.id), Some("zoom"));
        // And nobody else is.
        w.look(42, &["com.apple.VoiceMemos", ZOOM]);
        assert_eq!(pictured(&w), (Some("zoom"), Some("zoom")));
    }
}

#[test]
fn a_program_that_is_ignored_has_no_picture_without_a_press() {
    for notices in [true, false] {
        let w = world();
        w.settings.update(&json!({ "noticeCalls": notices, "ignoredPrograms": ["discord"] }), Origin::Local);
        w.begins(0);
        w.pass(0..60, &[DISCORD]);
        assert_eq!(pictured(&w), (None, Some("discord")), "the user means what they are in");
        w.pass(60..70, &[DISCORD, ZOOM]);
        assert_eq!(pictured(&w), (Some("zoom"), Some("zoom")));
        w.pass(70..80, &[DISCORD]);
        assert_eq!(w.asks.call(), None);
    }
}

/// The session's rules, for the picture. When nobody answers at the end of a call, the session takes the next one whenever
/// it comes, only to ask about its end. That one can be private, so it has no picture.
#[test]
fn a_picture_follows_only_the_call_of_the_meeting() {
    // How the user is asked, and what they say to it.
    for (notices, says_go_on) in [(false, false), (true, false), (true, true)] {
        let about = format!("notices: {notices}, go on: {says_go_on}");
        let begun = || {
            let w = world();
            w.settings.update(&json!({ "noticeCalls": notices }), Origin::Local);
            w.begins(0);
            w
        };
        let call = |w: &World| w.asks.call().map(|program| program.id);
        // Nobody holds the microphone in this time. Without an answer the question goes after half a minute.
        let is_quiet = |w: &World, seconds: std::ops::Range<u64>| {
            for second in seconds.step_by(2) {
                if w.look(second, &[]).starts_with("over") && says_go_on {
                    w.say(Say::No);
                }
                assert!(second % 100 < 10 || call(w).is_none(), "{about}, at {second}");
            }
        };

        // Fifty minutes after the meeting, and nobody has pressed Finish.
        let w = begun();
        w.pass(0..600, &[ZOOM]);
        assert_eq!(call(&w), Some("zoom"), "{about}");
        is_quiet(&w, 600..3600);
        w.pass(3600..3800, &[FACETIME]);
        assert_eq!(call(&w), None, "{about}");
        // A short one hands the session on, but not the picture.
        w.pass(3800..3900, &[WHATSAPP]);
        assert_eq!(call(&w), None, "{about}");
        // After the longest mute it is still the call of the meeting, also beside another one.
        w.pass(3900..3920, &[WHATSAPP, ZOOM]);
        assert_eq!(call(&w), Some("zoom"), "{about}");
        // And a press means the call that the user is in now.
        is_quiet(&w, 3920..4000);
        w.look(4000, &[FACETIME]);
        assert_eq!((call(&w), w.asks.call_after_press().map(|program| program.id), call(&w)), (None, Some("facetime"), Some("facetime")), "{about}");

        // Nor is it filmed when it has begun before the meeting was over. Only an answer brings it into the meeting.
        if !says_go_on {
            let w = begun();
            w.pass(0..590, &[ZOOM]);
            w.pass(590..600, &[ZOOM, FACETIME]);
            for second in (602..900).step_by(2) {
                w.look(second, &[FACETIME]);
                assert_eq!(call(&w), None, "{about}, at {second}");
            }
        }

        // A mute comes back at once, also while the question about the end is on the screen.
        let w = begun();
        w.pass(0..400, &[ZOOM]);
        w.pass(400..414, &[]);
        assert_eq!((w.question().starts_with("over"), call(&w)), (notices, None), "{about}");
        w.pass(414..424, &[ZOOM]);
        assert_eq!(call(&w), Some("zoom"), "{about}");

        // The page of a link hands on to its program: at once, and in the first five minutes whenever that comes.
        for zoom in [28, 36, 200] {
            let w = begun();
            w.pass(0..30, &[CHROME]);
            assert_eq!(call(&w), Some("chrome"), "{about}");
            if zoom < 30 { drop(w.pass(28..30, &[CHROME, ZOOM])) } else { is_quiet(&w, 30..zoom) }
            w.pass(zoom.max(30)..zoom + 30, &[ZOOM]);
            assert_eq!(call(&w), Some("zoom"), "{about}, from {zoom}");
        }

        // A meeting in a room, and a call twenty minutes later.
        let w = begun();
        is_quiet(&w, 0..1200);
        w.pass(1200..1300, &[FACETIME]);
        assert_eq!(call(&w), None, "{about}");
    }
    // Whoever wants no questions gets none, not even for a moment: neither at an end nor about a call after the meeting.
    let w = world();
    w.settings.update(&json!({ "noticeCalls": false }), Origin::Local);
    w.begins(0);
    w.pass(0..400, &[ZOOM]);
    w.pass(400..500, &[TEAMS]);
    w.pass(500..600, &[ZOOM, TEAMS]);
    w.ends(600);
    w.look(602, &[ZOOM, TEAMS]);
    assert_eq!(w.told.load(SeqCst), 0);
    // "Go on" while another call waits already: the user knows what is recorded from now on.
    let w = world();
    w.begins(0);
    w.pass(0..590, &[ZOOM]);
    w.pass(590..600, &[ZOOM, TEAMS]);
    assert_eq!(w.pass(600..612, &[TEAMS]), "over zoom");
    assert_eq!(w.asks.call(), None);
    w.say(Say::No);
    assert_eq!(w.asks.call().map(|program| program.id), Some("teams"));
}

/// The question about the end and the end of the picture come at the same look.
#[test]
fn a_call_goes_on_for_its_picture_until_it_counts_as_over() {
    for notices in [true, false] {
        let w = world();
        let zoom = calls::program(ZOOM).unwrap();
        w.settings.update(&json!({ "noticeCalls": notices }), Origin::Local);
        assert!(!w.asks.goes_on(zoom));
        w.begins(0);
        w.pass(0..60, &[ZOOM]);
        assert!(w.asks.goes_on(zoom));
        for second in (60..68).step_by(2) {
            assert_eq!(w.look(second, &[]), "");
            assert!(w.asks.goes_on(zoom), "it lets go of the microphone for a moment");
        }
        let question = w.look(68, &[]);
        assert_eq!((question.as_str(), w.asks.goes_on(zoom)), (if notices { "over zoom" } else { "" }, false));
        // The switch for the questions has nothing to do with the call.
        w.pass(70..80, &[ZOOM]);
        w.settings.update(&json!({ "noticeCalls": !notices }), Origin::Local);
        w.look(80, &[ZOOM]);
        assert!(w.asks.goes_on(zoom));
        // Without the switch and without a meeting nobody looks, so nobody knows of a call. The next meeting begins anew.
        w.settings.update(&json!({ "noticeCalls": false }), Origin::Local);
        w.session(82, None);
        w.look(82, &[ZOOM]);
        assert!(!w.asks.goes_on(zoom));
        w.begins(84);
        w.look(84, &[ZOOM]);
        assert_eq!(w.asks.call(), None);
    }
}

/// Numbers that look random and are the same in every run.
struct Dice(u64);

impl Dice {
    fn new(seed: u64) -> Dice {
        Dice((seed + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15))
    }

    /// From `from` up to `to`, that one left out.
    fn number(&mut self, from: u64, to: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        from + (self.0 >> 20) % (to - from)
    }

    fn once_in(&mut self, times: u64) -> bool {
        self.number(0, times) == 0
    }
}

const SLACK: &str = "com.tinyspeck.slackmacgap";
const WEBEX: &str = "com.webex.meetingmanager";
const WHATSAPP: &str = "net.whatsapp.WhatsApp";
const FACETIME: &str = "com.apple.FaceTime";

/// Which program has the microphone from when to when.
#[derive(Default, Debug)]
struct Uses(Vec<(&'static str, u64, u64)>);

impl Uses {
    fn at(&self, second: u64) -> Vec<&'static str> {
        self.0.iter().filter(|(_, from, to)| (*from..*to).contains(&second)).map(|(program, ..)| *program).collect()
    }

    /// A call from `from` to `to`, in which the program lets go of the microphone now and then, too briefly for an end.
    fn call(&mut self, dice: &mut Dice, program: &'static str, mut from: u64, to: u64) {
        while from < to {
            let until = (from + dice.number(20, 900)).min(to);
            self.0.push((program, from, until));
            from = until + dice.number(2, 7);
        }
    }
}

/// However the user gets into a meeting, and whatever else uses the microphone meanwhile: its end is asked about. The
/// story knows what the user means. The app only sees the microphones.
#[tokio::test]
async fn the_end_of_the_meeting_is_asked_about_in_every_story() {
    let programs = [ZOOM, TEAMS, CHROME, DISCORD];
    for seed in 0..600 {
        let mut dice = Dice::new(seed);
        let mut uses = Uses::default();
        let meeting = programs[dice.number(0, 4) as usize];
        let older = programs[dice.number(0, 4) as usize];
        // How the session begins: by the answer to the question about the call, by hand in it, by hand before it, or by the
        // reminder.
        let how = ["yes", "in it", "before it", "join"][dice.number(0, 4) as usize];
        let begins = dice.number(300, 900);
        let mut from = match how {
            "yes" | "in it" => begins,
            _ => begins + 2 + dice.number(0, 296),
        };
        // An older call that the user does not want recorded. By hand in a room there is none, or that one is meant. With the
        // yes or by hand in the meeting the two are in different programs.
        let has_older = how != "before it" && (how == "join" || older != meeting) && !dice.once_in(3);
        let same = has_older && older == meeting;
        // In the same program the user leaves it for the meeting, perhaps without a gap.
        let left = from;
        // The link of the meeting opens a page first.
        let has_page = matches!(how, "before it" | "join") && meeting != CHROME && !(has_older && older == CHROME) && dice.once_in(2);
        if has_page {
            let gone = from + dice.number(10, 100);
            uses.0.push((CHROME, from, gone));
            from = gone + dice.number(0, 27);
        } else if same {
            from = (from + dice.number(0, 40)).min(begins + 298);
        }
        // Somebody sends a voice message, but not just before the reminder, which would then come too late.
        let earliest = if how == "join" { begins + 2 } else { begins - 20 };
        let latest = begins + 30 * dice.number(1, 50);
        let voice_message = dice.once_in(2).then(|| dice.number(earliest, latest));
        // The known limit: a call from before counts only after five minutes, so a meeting that looks like one must last longer.
        let looks_older = same || voice_message.is_some_and(|at| at < begins + 390);
        let until = if looks_older { from.max(begins + 390) } else { from + 40 } + dice.number(0, 2000);
        uses.call(&mut dice, meeting, from, until);
        if has_older {
            // The other program ends it at any time, but not after a short meeting: then it would be the session's in the end.
            let is_over = dice.number(100, begins + 1500);
            let is_over = if same { left } else if until - from < 320 { is_over.min(until) } else { is_over };
            uses.call(&mut dice, older, 0, is_over);
        }
        let mut last = until;
        if let Some(at) = voice_message {
            let gone = at + dice.number(10, 25);
            uses.0.push((WHATSAPP, at, gone));
            last = last.max(gone);
        }
        // Nobody answers at the end, and later there is another meeting.
        if dice.once_in(2) {
            let program = programs[dice.number(0, 4) as usize];
            if !has_older || program != older {
                // It can begin before the user has left this one.
                let next = until + dice.number(0, 900) - if program == meeting { 0 } else { 10 };
                let over = next + dice.number(20, 900);
                uses.call(&mut dice, program, next, over);
                last = last.max(over);
            }
        }
        // An ignored program comes and goes all the time, and another one takes the microphone only for a moment.
        let mut at = 0;
        while at < last {
            let gone = at + dice.number(2, 200);
            uses.0.push((SLACK, at, gone));
            uses.0.push((WEBEX, gone + 40, gone + 44));
            at = gone + dice.number(80, 400);
        }

        let start = begins as f64 / 60.0 + 1.0;
        let w = with_events(if how == "join" { vec![with_link(event("weekly", start))] } else { vec![] }).await;
        w.settings.update(&json!({ "ignoredPrograms": ["slack"] }), Origin::Local);
        let story = format!("story {seed}, {how} at {begins}: {meeting} from {from} to {until}, {uses:?}");
        let is_older = |question: &str| has_older && question.starts_with("call") && w.asks.state()["program"] == json!(crate::calls::program(older).unwrap().id);
        let (mut has_begun, mut released, mut was_asked) = (false, 0, true);
        for second in (0..last + 40).step_by(2) {
            if second % 100 == 0 {
                w.read(second).await;
            }
            let holders = uses.at(second);
            let question = w.look(second, &holders);
            if !has_begun {
                let begins_now = match how {
                    "yes" => question.starts_with("call") && w.asks.state()["program"] == json!(crate::calls::program(meeting).unwrap().id),
                    "in it" => second >= begins + 20 && holders.contains(&meeting),
                    "before it" => second >= begins,
                    _ => question.starts_with("event"),
                };
                if begins_now {
                    if matches!(how, "yes" | "join") {
                        w.say(Say::Yes);
                    }
                    w.begins(second);
                    has_begun = true;
                } else if is_older(&question) {
                    w.say(Say::No);
                }
                continue;
            }
            assert!(question.is_empty() || question.starts_with("over"), "{question} at {second} in {story}");
            if holders.iter().any(|program| ![SLACK, WEBEX].contains(program) && (*program != older || !has_older || same)) {
                (released, was_asked) = (second, false);
            }
            was_asked |= !question.is_empty();
            assert!(was_asked || second < released + 30 || second < from, "nobody asked after {released}, seen at {second}, in {story}");
            // The question comes too early, and the user is still in the meeting or on the way to it.
            if !question.is_empty() && second < begins + 290 && second < until && dice.once_in(4) {
                w.say(Say::No);
            }
        }
        assert!(has_begun, "{story}");
        assert!(was_asked, "{story}");
    }
}

/// Whatever comes in whatever order: a session never loses its call without a question, and never keeps one that is over.
#[tokio::test]
async fn no_order_of_events_ends_the_call_of_a_session_in_silence() {
    let programs = [ZOOM, CHROME, DISCORD, SLACK];
    for seed in 0..150 {
        let mut dice = Dice::new(seed);
        let w = with_events([5.0, 15.0, 25.0, 40.0].map(|minute| with_link(event(&minute.to_string(), minute))).into()).await;
        let mut uses = Uses::default();
        for program in programs {
            let mut at = dice.number(0, 200);
            while at < 3000 {
                let gone = at + if dice.once_in(3) { dice.number(2, 20) } else { dice.number(20, 700) };
                uses.0.push((program, at, gone));
                at = gone + if dice.once_in(2) { dice.number(2, 40) } else { dice.number(40, 600) };
            }
        }
        let call = || w.asks.state.lock().unwrap().session.as_ref().and_then(Session::call).map(|program| program.id);
        let (mut runs, mut before, mut used, mut unanswered, mut had) = (false, None, 0, None, vec![]);
        for second in (0..3000).step_by(2) {
            if second % 100 == 0 {
                w.read(second).await;
            }
            let holders = uses.at(second);
            let question = w.look(second, &holders);
            let now = call();
            let place = format!("seed {seed} at {second}: {before:?}, then {now:?} and {question:?}");
            if runs {
                assert!(question.is_empty() || question.starts_with("over"), "{place}");
            }
            // A picture is only ever of a call that this session has, or has had.
            had.extend(now);
            let picture = w.asks.call().map(|program| program.id);
            assert!(picture.is_none_or(|picture| runs && had.contains(&picture)), "a picture of {picture:?}, {place}");
            if let Some(over) = before.filter(|_| now.is_none()) {
                assert_eq!(question, format!("over {over}"), "{place}");
                unanswered = Some(w.start + Duration::from_secs(used));
            }
            if now.is_some() {
                unanswered = None;
                if now != before || holders.iter().any(|holder| crate::calls::program(holder).map(|program| program.id) == now) {
                    used = second;
                }
                assert!(second - used <= 30, "nobody has the microphone since {used}, {place}");
            }
            if let Some(until) = unanswered.filter(|_| question.is_empty()) {
                let ignored = w.settings.get().ignored_programs;
                let next = w.asks.state.lock().unwrap().calls.going_on().find(|(program, took)| *took > until && !is_ignored(&ignored, *program));
                assert_eq!(next, None, "the session does not take it, {place}");
            }
            // The user, at any moment.
            if !question.is_empty() && dice.once_in(6) {
                match w.say([Say::Yes, Say::No, Say::Never][dice.number(0, 3) as usize]) {
                    Some(Order::Listen { .. }) => {
                        w.begins(second);
                        runs = true;
                    }
                    Some(Order::Finish) => {
                        w.ends(second);
                        runs = false;
                    }
                    None => {}
                }
            } else if dice.once_in(if runs { 400 } else { 100 }) {
                if runs { w.ends(second) } else { w.begins(second) }
                runs = !runs;
            }
            before = call();
            if !runs {
                had.clear();
            }
            had.extend(before);
            if before != now {
                used = second;
            }
            if !runs || question != w.question() {
                unanswered = None;
            }
        }
    }
}
