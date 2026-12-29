//! The events of the Mac's Calendar app: what they are called, who is invited, and which of them a meeting is for. They
//! are read and never changed. macOS asks the user for the permission when they connect the calendar in the settings,
//! and not before.
//!
//! `Diary` is the calendar as the rest of the app sees it, so that nothing but calendar/event_kit.rs needs a real one.
//! Titles, names and addresses never go into the log.

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub(crate) mod event_kit;
#[cfg(any(test, all(target_os = "macos", target_arch = "aarch64")))]
mod guests;
#[cfg(any(test, all(target_os = "macos", target_arch = "aarch64")))]
mod links;

use crate::i18n::t;
use crate::settings::{LeftOutCalendar, Origin, SettingsStore};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// `CalendarAccess` in shared/types.ts.
#[derive(Serialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum Access {
    NotAsked,
    Connected,
    /// Also when the app may only add events: it cannot read any then.
    Refused,
    /// The administrator of the Mac decides, and not the user.
    Restricted,
    /// This computer has no calendar that the app can read.
    Absent,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct CalendarInfo {
    pub id: String,
    pub title: String,
    /// The account that it belongs to, as the Calendar app calls it.
    pub account: String,
    /// "#rrggbb"
    pub color: Option<String>,
}

/// The user's own answer to an invitation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Answer {
    /// The event is their own, or nobody asked.
    None,
    Pending,
    Accepted,
    Tentative,
    Declined,
}

/// Somebody else who is invited: no room, and not the user. A meeting keeps its guests like this, too.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Guest {
    /// Never a mail address. Empty when the calendar knows only that.
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mail: Option<String>,
    /// It stands for several people, so its name is nobody's.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub group: bool,
}

/// One event. Each date of a repeated one is an event of its own. Times are in ms since 1970.
#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    /// Another one for every date of a repeated event, and after it was moved.
    pub id: String,
    /// In one line, and empty when it has none.
    pub title: String,
    pub start: f64,
    pub end: f64,
    pub all_day: bool,
    pub cancelled: bool,
    pub answer: Answer,
    pub guests: Vec<Guest>,
    /// Of a video call that a browser can open.
    pub link: Option<String>,
    /// The id of its calendar.
    pub calendar: String,
}

/// The calendar can hang, for example over an account that is offline. So every question has a limit of some seconds, and
/// None is the answer that did not come. Whoever cannot wait so long gives it less: a question can be given up.
#[async_trait::async_trait]
pub trait Diary: Send + Sync {
    /// Asks the user nothing.
    fn access(&self) -> Access;
    /// The only call that makes macOS ask the user. It returns when they have answered, and `access` then says what. An
    /// error is in words for the user.
    async fn connect(&self) -> Result<(), String>;
    /// In no order. None of them without the permission.
    async fn calendars(&self) -> Option<Vec<CalendarInfo>>;
    /// Every event that has a part between these two times, in no order, also those of calendars that are left out.
    async fn events(&self, from: f64, to: f64) -> Option<Vec<Event>>;
}

/// A reading takes far less when all is well. But a late answer is no use to the next question, which reads again, so a
/// slow calendar gets its time. Whoever cannot wait so long puts a limit of their own around the question.
pub(crate) const ANSWERS_WITHIN: Duration = Duration::from_secs(10);

/// An event that begins later than this is not the one that a meeting is for.
pub const BEGINS_WITHIN: f64 = 10.0 * 60_000.0;
/// The user can choose among the events that are so near to a meeting.
const AROUND: f64 = 60.0 * 60_000.0;

/// The event that a meeting is for when it begins `now`, of those that run or begin soon. One with guests or a call goes
/// before one without. Then the nearest beginning decides, before now or after. `left_out` has the ids of the calendars
/// that do not count, from `Calendar::left_out`.
pub fn pick<'a>(events: &'a [Event], now: f64, left_out: &[String]) -> Option<&'a Event> {
    let fits = |e: &&Event| {
        let in_time = if e.start <= now { now < e.end } else { e.start - now <= BEGINS_WITHIN };
        in_time && !e.all_day && !e.cancelled && e.answer != Answer::Declined && !left_out.contains(&e.calendar)
    };
    let is_alone = |e: &Event| e.guests.is_empty() && e.link.is_none();
    let doubt = |e: &Event| match e.answer {
        Answer::None | Answer::Accepted => 0,
        Answer::Tentative => 1,
        Answer::Pending | Answer::Declined => 2,
    };
    events.iter().filter(fits).min_by(|a, b| {
        let nearer = (a.start - now).abs().total_cmp(&(b.start - now).abs());
        // The calendar has no order of its own, and the choice between equals must stay the same.
        is_alone(a).cmp(&is_alone(b)).then(nearer).then(doubt(a).cmp(&doubt(b))).then_with(|| a.id.cmp(&b.id))
    })
}

/// Where the user allows it: Privacy & Security, Calendars.
pub const SYSTEM_SETTINGS: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy_Calendars";

/// Whether this computer has a calendar that the app can read.
pub fn is_possible() -> bool {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    return event_kit::is_possible();
    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    false
}

/// The calendar of this computer.
pub fn of_this_computer() -> Arc<dyn Diary> {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    if is_possible() {
        return Arc::new(event_kit::MacDiary::default());
    }
    Arc::new(NoDiary)
}

/// Where the app can read no calendar.
struct NoDiary;

#[async_trait::async_trait]
impl Diary for NoDiary {
    fn access(&self) -> Access {
        Access::Absent
    }

    async fn connect(&self) -> Result<(), String> {
        Ok(())
    }

    async fn calendars(&self) -> Option<Vec<CalendarInfo>> {
        Some(vec![])
    }

    async fn events(&self, _from: f64, _to: f64) -> Option<Vec<Event>> {
        Some(vec![])
    }
}

/// The calendars that are left out, compared with those that are there now. Apple says that a calendar can lose its id when
/// its account is read in full again. So when none of its ids is there, it is the one with the same title in an account of
/// the same name, but never one that the user has left on beside it. It keeps its old ids: an account that was off for a
/// while can come back with them.
///
/// When it and such a namesake get new ids at the same time, nothing says which is which. Then both are left out. The user
/// sees that in the list and can switch one on, and nobody would see that a private event has named a meeting.
fn follow(left_out: &[LeftOutCalendar], now: &[CalendarInfo]) -> Vec<LeftOutCalendar> {
    let mut all = left_out.to_vec();
    for one in &mut all {
        let there: Vec<_> = now.iter().filter(|c| one.ids.contains(&c.id)).collect();
        if let (Some(first), false) = (there.first(), there.iter().any(|c| c.title == one.title && c.account == one.account)) {
            // It was renamed.
            (one.title, one.account) = (first.title.clone(), first.account.clone());
        }
        let is_new = |c: &&CalendarInfo| c.title == one.title && c.account == one.account && !one.ids.contains(&c.id) && !one.beside.contains(&c.id);
        let new: Vec<_> = now.iter().filter(is_new).map(|c| c.id.clone()).collect();
        if there.is_empty() { one.ids.extend(new) } else { one.beside.extend(new) }
    }
    all
}

/// The calendar with what the user has chosen about it.
pub struct Calendar {
    pub diary: Arc<dyn Diary>,
    settings: Arc<SettingsStore>,
    /// Opens the place in System Settings where the calendar is allowed.
    open_settings: Box<dyn Fn() + Send + Sync>,
    /// Held while macOS asks. A second press waits for the answer to the first question.
    asking: tokio::sync::Mutex<()>,
    /// The calendars at the last look. Also held for each change of those that are left out, so that two at the same time
    /// both count.
    seen: Mutex<Vec<CalendarInfo>>,
}

impl Calendar {
    pub fn new(diary: Arc<dyn Diary>, settings: Arc<SettingsStore>, open_settings: impl Fn() + Send + Sync + 'static) -> Calendar {
        Calendar { diary, settings, open_settings: Box::new(open_settings), asking: Default::default(), seen: Default::default() }
    }

    /// `CalendarState` in shared/types.ts.
    pub async fn state(&self) -> Value {
        if self.is_connected() {
            return self.view(self.look().await);
        }
        json!({ "access": self.diary.access(), "calendars": [], "lost": self.is_lost() })
    }

    /// Whether the app may read it. The settings remember a yes, for `is_lost`.
    pub fn is_connected(&self) -> bool {
        let is_connected = self.diary.access() == Access::Connected;
        if is_connected && !self.settings.get().calendar_connected {
            self.settings.update(&json!({ "calendarConnected": true }), Origin::Local);
        }
        is_connected
    }

    /// The user has connected the calendar, and macOS does not let the app read it any more. They can have switched that off.
    /// It can also go with an update: without a certificate of its developer macOS takes each version for another app.
    pub fn is_lost(&self) -> bool {
        self.settings.get().calendar_connected && !matches!(self.diary.access(), Access::Connected | Access::Absent)
    }

    /// Those that have a part between these two times, without the calendars that are left out. None when the calendar does not
    /// answer. This can take 20 seconds.
    pub async fn events(&self, from: f64, to: f64) -> Option<Vec<Event>> {
        let mut events = self.diary.events(from, to).await?;
        let left_out = self.left_out().await?;
        events.retain(|event| !left_out.contains(&event.calendar));
        Some(events)
    }

    /// The event of a meeting that begins `now`, or Some(None) when there is none. None when the calendar does not answer.
    pub async fn event_at(&self, now: f64) -> Option<Option<Event>> {
        if !self.is_connected() {
            return Some(None);
        }
        Some(pick(&self.events(now, now + BEGINS_WITHIN).await?, now, &[]).cloned())
    }

    /// Those that a meeting between these two times can have been for, the earliest first. An answer to an invitation does not
    /// count: whoever has declined can have come all the same. None when the calendar does not answer.
    pub async fn events_around(&self, from: f64, to: f64) -> Option<Vec<Event>> {
        let (from, to) = (from - AROUND, to + AROUND);
        let mut events = self.events(from, to).await?;
        events.retain(|event| event.start <= to && event.end >= from && !event.all_day && !event.cancelled);
        events.sort_by(|a, b| a.start.total_cmp(&b.start).then_with(|| a.id.cmp(&b.id)));
        Some(events)
    }

    fn view(&self, calendars: Option<Vec<CalendarInfo>>) -> Value {
        let left_out = self.settings.get().calendars_left_out;
        let shown = calendars.map(|all| {
            let one = |c: CalendarInfo| json!({ "leftOut": left_out.iter().any(|one| one.ids.contains(&c.id)), "id": c.id, "title": c.title, "account": c.account, "color": c.color });
            all.into_iter().map(one).collect::<Vec<_>>()
        });
        json!({ "access": Access::Connected, "calendars": shown, "lost": false })
    }

    /// The calendars as they are now. The settings follow those that are left out.
    async fn look(&self) -> Option<Vec<CalendarInfo>> {
        let now = self.diary.calendars().await?;
        let mut seen = self.seen.lock().unwrap();
        let left_out = self.settings.get().calendars_left_out;
        let followed = follow(&left_out, &now);
        if followed != left_out {
            self.settings.update(&json!({ "calendarsLeftOut": followed }), Origin::Local);
        }
        seen.clone_from(&now);
        Some(now)
    }

    /// The ids of the calendars that are left out, for `pick`. None when the calendar does not answer: then nobody can
    /// say which events do not count.
    pub async fn left_out(&self) -> Option<Vec<String>> {
        if self.settings.get().calendars_left_out.is_empty() {
            return Some(vec![]);
        }
        self.look().await?;
        Some(self.settings.get().calendars_left_out.into_iter().flat_map(|one| one.ids).collect())
    }

    /// Asks for the permission. macOS does that only once, so after a no this opens the place where it can be given.
    pub async fn connect(&self) -> Result<Value, String> {
        // The button that was pressed. When the answer comes while this waits, the other one was not.
        let pressed_at = self.diary.access();
        let _one_question = self.asking.lock().await;
        if pressed_at == Access::Refused {
            (self.open_settings)();
        } else if self.diary.access() == Access::NotAsked {
            self.diary.connect().await?;
            let access = self.diary.access();
            crate::info!("calendar", "asked for the permission: {access:?}");
            if access == Access::NotAsked {
                return Err(no_answer());
            }
        }
        Ok(self.state().await)
    }

    /// Whether the events of this calendar are meetings. Reads nothing, so the switch in the settings moves at once.
    pub fn choose(&self, id: &str, used: bool) -> Result<Value, String> {
        let seen = self.seen.lock().unwrap();
        // The others stay, also those that the calendar does not name now: their account can be offline.
        let mut left_out = self.settings.get().calendars_left_out;
        let has = |one: &LeftOutCalendar| one.ids.iter().any(|other| other == id);
        if used {
            for one in left_out.iter_mut().filter(|one| has(one)) {
                one.ids.retain(|other| other != id);
                // What only has ids from before would find the calendar again by its title.
                if !seen.iter().any(|c| one.ids.contains(&c.id)) {
                    one.ids.clear();
                }
            }
            left_out.retain(|one| !one.ids.is_empty());
        } else if !left_out.iter().any(has) {
            let entry = |c: &CalendarInfo| LeftOutCalendar { ids: vec![c.id.clone()], title: c.title.clone(), account: c.account.clone(), beside: vec![] };
            left_out.extend(seen.iter().find(|c| c.id == id).map(entry));
        }
        self.settings.update(&json!({ "calendarsLeftOut": follow(&left_out, &seen) }), Origin::Local);
        match self.settings.unsaved() {
            Some(why) => Err(format!("{} {why}", t("Your settings could not be saved."))),
            None => Ok(self.view(Some(seen.clone()))),
        }
    }
}

/// macOS was asked for the permission, and no answer has come.
fn no_answer() -> String {
    t("macOS gave no answer. Quit Meetingly, open it again and press Connect once more.")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::settings::Meta;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    use std::time::Duration;

    /// A calendar that is made up. It counts how often it was asked for the permission and how often it was read.
    pub struct MadeUp {
        pub access: Mutex<Access>,
        /// What the user answers when macOS asks.
        pub says: Access,
        pub calendars: Mutex<Option<Vec<CalendarInfo>>>,
        pub events: Mutex<Option<Vec<Event>>>,
        /// Each answer about events takes one of these. Without one it does not come in time, as with the real calendar.
        pub answers_now: tokio::sync::Semaphore,
        pub asked: AtomicUsize,
        pub read: AtomicUsize,
    }

    impl MadeUp {
        pub fn with(access: Access) -> MadeUp {
            let calendar = |id: &str, title: &str| CalendarInfo { id: id.into(), title: title.into(), account: "iCloud".into(), color: Some("#1badf8".into()) };
            MadeUp { access: Mutex::new(access), says: Access::Connected, calendars: Mutex::new(Some(vec![calendar("work", "İş"), calendar("home", "Ev")])), events: Mutex::new(Some(vec![])), answers_now: tokio::sync::Semaphore::new(1000), asked: Default::default(), read: Default::default() }
        }
    }

    #[async_trait::async_trait]
    impl Diary for MadeUp {
        fn access(&self) -> Access {
            *self.access.lock().unwrap()
        }

        async fn connect(&self) -> Result<(), String> {
            self.asked.fetch_add(1, SeqCst);
            tokio::time::sleep(Duration::from_millis(20)).await;
            *self.access.lock().unwrap() = self.says;
            Ok(())
        }

        async fn calendars(&self) -> Option<Vec<CalendarInfo>> {
            self.read.fetch_add(1, SeqCst);
            self.calendars.lock().unwrap().clone()
        }

        async fn events(&self, _from: f64, _to: f64) -> Option<Vec<Event>> {
            self.read.fetch_add(1, SeqCst);
            tokio::time::timeout(ANSWERS_WITHIN, self.answers_now.acquire()).await.ok()?.unwrap().forget();
            self.events.lock().unwrap().clone()
        }
    }

    pub const NOW: f64 = 1_798_538_400_000.0;
    const MINUTE: f64 = 60_000.0;

    /// An event from `begins` minutes after now for half an hour, with one guest.
    pub fn event(id: &str, begins: f64) -> Event {
        let start = NOW + begins * MINUTE;
        let guests = vec![Guest { name: "Ayşe Yılmaz".into(), ..Default::default() }];
        Event { id: id.into(), title: id.into(), start, end: start + 30.0 * MINUTE, all_day: false, cancelled: false, answer: Answer::Accepted, guests, link: None, calendar: "work".into() }
    }

    fn alone(id: &str, begins: f64) -> Event {
        Event { guests: vec![], answer: Answer::None, ..event(id, begins) }
    }

    fn picked(events: &[Event]) -> Option<&str> {
        pick(events, NOW, &["private".into()]).map(|e| e.id.as_str())
    }

    #[test]
    fn of_two_calls_in_a_row_the_one_that_begins_nearer_is_taken() {
        // One from 10 to 11 and one at 11, looked at some minutes before 11.
        let at = |minutes_before: f64| {
            let first = Event { end: NOW + minutes_before * MINUTE, ..event("first", minutes_before - 60.0) };
            picked(&[first, event("second", minutes_before)]).map(String::from)
        };
        // Early for the next is more usual than an hour late, and the app itself offers to join a minute before.
        assert_eq!([at(1.0), at(5.0)], [Some("second".into()), Some("second".into())]);
        assert_eq!(at(15.0).as_deref(), Some("first"), "the next is too far away");
        assert_eq!(picked(&[event("begun", -5.0), event("comes", 8.0)]), Some("begun"));
        // A duty that others are invited to runs all day behind the calls.
        assert_eq!(picked(&[Event { end: NOW + 480.0 * MINUTE, ..event("duty", -60.0) }, event("call", 5.0)]), Some("call"));
    }

    #[test]
    fn an_event_that_runs_counts_until_it_ends() {
        assert_eq!(picked(&[event("runs", -29.0)]), Some("runs"));
        assert_eq!(picked(&[event("begins now", 0.0)]), Some("begins now"));
        assert_eq!(picked(&[event("has just ended", -30.0)]), None);
    }

    #[test]
    fn only_the_next_ten_minutes_count() {
        assert_eq!(picked(&[event("comes", 10.0)]), Some("comes"));
        assert_eq!(picked(&[event("later", 10.1)]), None);
        assert_eq!(picked(&[]), None);
    }

    #[test]
    fn what_nobody_goes_to_is_never_the_meeting() {
        let not = [
            Event { all_day: true, ..event("all day", -5.0) },
            Event { cancelled: true, ..event("cancelled", -5.0) },
            Event { answer: Answer::Declined, ..event("declined", -5.0) },
            Event { calendar: "private".into(), ..event("left out", -5.0) },
        ];
        assert_eq!(picked(&not), None);
        let all = [not.as_slice(), &[alone("the one", 9.0)]].concat();
        assert_eq!(picked(&all), Some("the one"));
        for answer in [Answer::None, Answer::Pending, Answer::Tentative] {
            assert_eq!(picked(&[Event { answer, ..event("perhaps", 0.0) }]), Some("perhaps"), "{answer:?}");
        }
    }

    #[test]
    fn one_with_others_goes_before_one_without() {
        let call = Event { link: Some("https://zoom.us/j/1".into()), ..alone("call", 8.0) };
        assert_eq!(picked(&[alone("errand", 1.0), call.clone()]), Some("call"));
        assert_eq!(picked(&[alone("errand", 1.0), event("guests", 8.0)]), Some("guests"));
        // Time that the user keeps free for work runs on while the call begins.
        assert_eq!(picked(&[alone("focus time", -29.0), call]), Some("call"));
        assert_eq!(picked(&[alone("errand", 1.0)]), Some("errand"));
    }

    #[test]
    fn the_nearest_beginning_wins() {
        assert_eq!(picked(&[event("far", 9.0), event("near", 3.0)]), Some("near"));
        assert_eq!(picked(&[event("long ago", -25.0), event("just begun", -1.0)]), Some("just begun"));
        // At the same time the user goes to the one that they have accepted.
        for answer in [Answer::Tentative, Answer::Pending] {
            assert_eq!(picked(&[Event { answer, ..event("a", 0.0) }, event("b", 0.0)]), Some("b"), "{answer:?}");
        }
        // The calendar hands them out in no order, and the choice between equals must not change from one look to the next.
        let (a, b) = (event("a", 0.0), event("b", 0.0));
        assert_eq!(picked(&[a.clone(), b.clone()]), picked(&[b, a]));
    }

    fn settings() -> Arc<SettingsStore> {
        Arc::new(SettingsStore::new(crate::test_dir::test_dir("calendar").join("settings.json"), Meta { version: "1".into(), platform: "darwin".into(), locale: "en".into() }))
    }

    /// With the number of times that System Settings was opened.
    fn calendar(diary: MadeUp) -> (Arc<MadeUp>, Arc<Calendar>, Arc<AtomicUsize>) {
        let (diary, opened) = (Arc::new(diary), Arc::new(AtomicUsize::new(0)));
        let count = opened.clone();
        let calendar = Calendar::new(diary.clone(), settings(), move || {
            count.fetch_add(1, SeqCst);
        });
        (diary, Arc::new(calendar), opened)
    }

    #[test]
    fn macos_lets_the_app_ask() {
        // Without the text macOS ends an app that asks. Without the entitlement it says no and the user sees no question.
        assert!(include_str!("../Info.plist").contains("<key>NSCalendarsFullAccessUsageDescription</key>"));
        assert!(include_str!("../../build/entitlements.mac.plist").contains("<key>com.apple.security.personal-information.calendars</key>"));
    }

    #[tokio::test]
    async fn nothing_is_read_or_asked_before_the_user_connects() {
        for access in [Access::NotAsked, Access::Refused, Access::Restricted, Access::Absent] {
            let (diary, calendar, _) = calendar(MadeUp::with(access));
            assert_eq!(calendar.state().await, json!({ "access": access, "calendars": [], "lost": false }));
            assert_eq!(calendar.event_at(NOW).await, Some(None));
            assert_eq!((diary.asked.load(SeqCst), diary.read.load(SeqCst)), (0, 0), "{access:?}");
        }
    }

    #[tokio::test]
    async fn two_presses_on_connect_ask_once() {
        let (diary, calendar, opened) = calendar(MadeUp::with(Access::NotAsked));
        let (first, second) = tokio::join!(calendar.connect(), calendar.connect());
        assert_eq!(diary.asked.load(SeqCst), 1);
        assert_eq!(first.as_ref().unwrap()["access"], "connected");
        assert_eq!(first.as_ref().unwrap()["calendars"][0], json!({ "id": "work", "title": "İş", "account": "iCloud", "color": "#1badf8", "leftOut": false }));
        assert_eq!((first, opened.load(SeqCst)), (second, 0));
    }

    #[tokio::test]
    async fn a_no_is_shown_and_after_it_connect_opens_system_settings() {
        // macOS asks only once, so asking again would do nothing.
        let (diary, calendar, opened) = calendar(MadeUp { says: Access::Refused, ..MadeUp::with(Access::NotAsked) });
        assert_eq!((calendar.connect().await.unwrap()["access"].clone(), opened.load(SeqCst)), (json!("refused"), 0));
        calendar.connect().await.unwrap();
        assert_eq!((diary.asked.load(SeqCst), opened.load(SeqCst)), (1, 1));
        // The user cannot change what the administrator decides.
        *diary.access.lock().unwrap() = Access::Restricted;
        calendar.connect().await.unwrap();
        assert_eq!((diary.asked.load(SeqCst), opened.load(SeqCst)), (1, 1));
    }

    #[tokio::test]
    async fn a_second_press_while_macos_asks_only_waits_for_the_answer() {
        let (diary, calendar, opened) = calendar(MadeUp { says: Access::Refused, ..MadeUp::with(Access::NotAsked) });
        let (first, second) = tokio::join!(calendar.connect(), calendar.connect());
        assert_eq!((first.unwrap()["access"].clone(), second.unwrap()["access"].clone()), (json!("refused"), json!("refused")));
        assert_eq!((diary.asked.load(SeqCst), opened.load(SeqCst)), (1, 0), "nobody pressed on System Settings");
    }

    #[tokio::test]
    async fn a_question_that_macos_never_asked_is_an_error() {
        let (_, calendar, _) = calendar(MadeUp { says: Access::NotAsked, ..MadeUp::with(Access::NotAsked) });
        assert!(calendar.connect().await.unwrap_err().contains("macOS"));
    }

    fn info(id: &str, title: &str, account: &str) -> CalendarInfo {
        CalendarInfo { id: id.into(), title: title.into(), account: account.into(), color: None }
    }

    /// Those that the page shows as left out.
    fn off(state: &Value) -> Vec<&str> {
        state["calendars"].as_array().unwrap().iter().filter(|c| c["leftOut"] == true).map(|c| c["id"].as_str().unwrap()).collect()
    }

    #[tokio::test]
    async fn the_calendars_that_are_left_out_stay_so() {
        let (diary, calendar, _) = calendar(MadeUp::with(Access::Connected));
        calendar.state().await;
        assert_eq!(off(&calendar.choose("home", false).unwrap()), ["home"]);
        assert_eq!(off(&calendar.choose("home", false).unwrap()), ["home"]);
        assert_eq!(diary.read.load(SeqCst), 1, "a switch does not wait for the calendar");
        // The account of one of them is offline for a while.
        let all = diary.calendars.lock().unwrap().replace(vec![info("work", "İş", "iCloud")]);
        assert!(off(&calendar.state().await).is_empty());
        assert_eq!(off(&calendar.choose("work", false).unwrap()), ["work"]);
        *diary.calendars.lock().unwrap() = all;
        assert_eq!(off(&calendar.state().await), ["work", "home"]);
        assert_eq!(calendar.left_out().await.unwrap(), ["home", "work"]);
        assert_eq!(off(&calendar.choose("work", true).unwrap()), ["home"]);
    }

    #[tokio::test]
    async fn a_calendar_that_is_left_out_is_found_again_under_another_id() {
        let (diary, calendar, _) = calendar(MadeUp::with(Access::Connected));
        let now = |all: &[CalendarInfo]| *diary.calendars.lock().unwrap() = Some(all.to_vec());
        calendar.state().await;
        calendar.choose("home", false).unwrap();
        // The account was read in full again, and another one has a calendar with the same title.
        now(&[info("work 2", "İş", "iCloud"), info("home 2", "Ev", "iCloud"), info("other", "Ev", "Google")]);
        let left_out = calendar.left_out().await.unwrap();
        assert!(left_out.contains(&"home 2".into()) && !left_out.contains(&"other".into()), "also when nobody has opened the settings since");
        assert_eq!(off(&calendar.state().await), ["home 2"]);
        // From now on it goes by the new id, whatever it is called, and later by its new title.
        now(&[info("home 2", "Aile", "iCloud"), info("new", "Ev", "iCloud")]);
        assert_eq!(off(&calendar.state().await), ["home 2"]);
        now(&[info("home 3", "Aile", "iCloud"), info("new", "Ev", "iCloud")]);
        assert_eq!(off(&calendar.state().await), ["home 3"]);
        // One that comes to it later with the same title is another one.
        now(&[info("home 3", "Aile", "iCloud"), info("second", "Aile", "iCloud")]);
        assert_eq!(off(&calendar.state().await), ["home 3"]);
    }

    /// Calendars with one title in one account, or in two accounts with one name.
    fn namesakes(ids: &[&str]) -> Vec<CalendarInfo> {
        ids.iter().map(|id| info(id, "Takvim", "Exchange")).collect()
    }

    /// The ids that the page shows as left out, when the calendars with these ids are there one after the other. Before the
    /// first look `choices` were switched off, while `a` and `b` were there.
    async fn over_time(choices: &[&str], looks: &[&[&str]]) -> (Arc<Calendar>, Vec<String>) {
        let (diary, calendar, _) = calendar(MadeUp { calendars: Mutex::new(Some(namesakes(&["a", "b"]))), ..MadeUp::with(Access::Connected) });
        calendar.state().await;
        for id in choices {
            calendar.choose(id, false).unwrap();
        }
        let mut shown = vec![];
        for ids in looks {
            *diary.calendars.lock().unwrap() = Some(namesakes(ids));
            shown.push(off(&calendar.state().await).join(" "));
        }
        (calendar, shown)
    }

    #[tokio::test]
    async fn a_namesake_that_the_user_left_on_stays_on() {
        // The user deletes the one that they do not need, or its account is off for a while and comes back.
        assert_eq!(over_time(&["a"], &[&["b"], &["b"], &["b", "a"]]).await.1, ["", "", "a"]);
        assert_eq!(over_time(&["a", "b"], &[&["b"], &["b", "a"]]).await.1, ["b", "b a"], "the user switched both off");
        // One that came after the choice was left on as well.
        assert_eq!(over_time(&["a"], &[&["a", "b", "late"], &["b", "late"]]).await.1, ["a", ""]);
        // The account comes back with another id, while the namesake was there all the time.
        assert_eq!(over_time(&["a"], &[&["b"], &["b", "a2"], &["b"], &["b", "a"]]).await.1, ["", "a2", "", "a"]);
        // It was taken for another one, and then it comes back itself.
        assert_eq!(over_time(&["a"], &[&["b", "new"], &["b", "new", "a"]]).await.1, ["new", "new a"]);
    }

    #[tokio::test]
    async fn when_both_namesakes_get_new_ids_both_are_left_out_until_the_user_says_which() {
        let (calendar, shown) = over_time(&["a"], &[&["c", "d"]]).await;
        assert_eq!(shown, ["c d"]);
        assert_eq!(off(&calendar.choose("d", true).unwrap()), ["c"]);
        assert_eq!(off(&calendar.state().await), ["c"], "and it stays like that");
    }

    #[tokio::test]
    async fn a_calendar_that_is_switched_on_again_stays_on() {
        // Nothing of the old id is left that could find it by its title.
        let (calendar, shown) = over_time(&["a"], &[&["a2", "b"]]).await;
        assert_eq!(shown, ["a2"]);
        assert!(off(&calendar.choose("a2", true).unwrap()).is_empty());
        assert!(off(&calendar.state().await).is_empty());
        assert!(calendar.settings.get().calendars_left_out.is_empty());
    }

    #[tokio::test]
    async fn without_an_answer_nobody_says_which_events_count() {
        let (diary, calendar, _) = calendar(MadeUp { calendars: Mutex::new(None), ..MadeUp::with(Access::Connected) });
        assert_eq!(calendar.left_out().await, Some(vec![]));
        assert_eq!(diary.read.load(SeqCst), 0, "nothing is left out, so nothing is read for it");
        calendar.settings.update(&json!({ "calendarsLeftOut": [{ "ids": ["home"], "title": "Ev", "account": "iCloud", "beside": [] }] }), Origin::Local);
        assert_eq!(calendar.left_out().await, None);
    }

    #[tokio::test]
    async fn a_calendar_without_an_answer_is_not_shown_as_empty() {
        let (_, calendar, _) = calendar(MadeUp { calendars: Mutex::new(None), ..MadeUp::with(Access::Connected) });
        assert_eq!(calendar.state().await, json!({ "access": "connected", "calendars": null, "lost": false }));
    }

    #[tokio::test]
    async fn the_event_of_a_meeting_is_the_one_that_counts_when_it_begins() {
        let events = vec![Event { calendar: "home".into(), ..event("private", 0.0) }, event("runs", -20.0), event("comes", 5.0)];
        let (diary, calendar, _) = calendar(MadeUp { events: Mutex::new(Some(events)), ..MadeUp::with(Access::Connected) });
        calendar.state().await;
        let id = |event: Option<Option<Event>>| event.expect("an answer").map(|event| event.id);
        assert_eq!(id(calendar.event_at(NOW).await).as_deref(), Some("private"));
        calendar.choose("home", false).unwrap();
        assert_eq!(id(calendar.event_at(NOW).await).as_deref(), Some("comes"));
        assert_eq!(id(calendar.event_at(NOW - 10.0 * MINUTE).await).as_deref(), Some("runs"));
        assert_eq!(id(calendar.event_at(NOW + 40.0 * MINUTE).await), None);
        // Without an answer about one of the two nobody knows.
        let all = diary.calendars.lock().unwrap().take();
        assert_eq!(calendar.event_at(NOW).await, None);
        *diary.calendars.lock().unwrap() = all;
        *diary.events.lock().unwrap() = None;
        assert_eq!(calendar.event_at(NOW).await, None);
    }

    #[tokio::test]
    async fn the_user_can_choose_among_the_events_of_that_hour() {
        // The meeting takes from 0 to 60 minutes, and each of these half an hour.
        let not = [
            Event { all_day: true, ..event("all day", 0.0) },
            Event { cancelled: true, ..event("cancelled", 0.0) },
            Event { calendar: "home".into(), ..event("left out", 0.0) },
            event("before", -91.0),
            event("after", 121.0),
        ];
        let events = [vec![event("just after", 120.0), event("in it", 10.0), Event { answer: Answer::Declined, ..event("declined", 5.0) }, event("just before", -90.0)], vec![Event { end: NOW + 600.0 * MINUTE, ..event("around it", -300.0) }], not.to_vec()].concat();
        let (diary, calendar, _) = calendar(MadeUp { events: Mutex::new(Some(events)), ..MadeUp::with(Access::Connected) });
        calendar.state().await;
        calendar.choose("home", false).unwrap();
        let ids = |events: Option<Vec<Event>>| events.map(|all| all.into_iter().map(|event| event.id).collect::<Vec<_>>());
        assert_eq!(ids(calendar.events_around(NOW, NOW + 60.0 * MINUTE).await).unwrap(), ["around it", "just before", "declined", "in it", "just after"]);
        *diary.events.lock().unwrap() = None;
        assert_eq!(calendar.events_around(NOW, NOW).await, None);
    }

    #[tokio::test]
    async fn a_permission_can_only_be_lost_by_somebody_who_had_it() {
        let gone = [Access::Refused, Access::NotAsked, Access::Restricted];
        let (diary, calendar, _) = calendar(MadeUp::with(Access::NotAsked));
        for access in gone {
            *diary.access.lock().unwrap() = access;
            assert!(!calendar.is_lost(), "{access:?}");
        }
        *diary.access.lock().unwrap() = Access::NotAsked;
        calendar.connect().await.unwrap();
        assert!(!calendar.is_lost());
        for access in gone {
            *diary.access.lock().unwrap() = access;
            assert!(calendar.is_lost(), "{access:?}");
            assert_eq!(calendar.state().await, json!({ "access": access, "calendars": [], "lost": true }));
        }
        // An older system, or the profile of another Mac.
        *diary.access.lock().unwrap() = Access::Absent;
        assert!(!calendar.is_lost());
        // Somebody who had connected it before the app remembered that.
        let (diary, calendar, _) = self::calendar(MadeUp::with(Access::Connected));
        calendar.event_at(NOW).await;
        *diary.access.lock().unwrap() = Access::Refused;
        assert!(calendar.is_lost());
    }
}
