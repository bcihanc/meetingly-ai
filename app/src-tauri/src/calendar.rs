//! The events of the Mac's Calendar app: what they are called, who is invited, and which of them a meeting is for. They
//! are read and never changed. macOS asks the user for the permission when they connect the calendar in the settings,
//! and not before.
//!
//! `Diary` is the calendar as the rest of the app sees it, so that nothing but calendar/event_kit.rs needs a real one.
//! Titles, names and addresses never go into the log.

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod event_kit;
#[cfg(any(test, all(target_os = "macos", target_arch = "aarch64")))]
mod guests;
#[cfg(any(test, all(target_os = "macos", target_arch = "aarch64")))]
mod links;

use crate::i18n::t;
use crate::settings::{Origin, SettingsStore};
use serde::Serialize;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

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

/// Somebody else who is invited: no room, and not the user.
#[derive(Clone, Debug, PartialEq)]
pub struct Guest {
    /// Never a mail address. Empty when the calendar knows only that.
    pub name: String,
    pub mail: Option<String>,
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

/// The calendar can hang, for example over an account that is offline. So every question has a time limit, and None is
/// the answer that did not come.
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

/// An event that begins later than this is not the one that a meeting is for.
pub const BEGINS_WITHIN: f64 = 10.0 * 60_000.0;

/// The event that a meeting is for when it begins `now`. One with guests or a call goes before one without, then one that
/// runs before one that comes, and then the nearest beginning decides.
pub fn pick<'a>(events: &'a [Event], now: f64, left_out: &[String]) -> Option<&'a Event> {
    let fits = |e: &&Event| {
        let in_time = if e.start <= now { now < e.end } else { e.start - now <= BEGINS_WITHIN };
        in_time && !e.all_day && !e.cancelled && e.answer != Answer::Declined && !left_out.contains(&e.calendar)
    };
    let rank = |e: &Event| (e.guests.is_empty() && e.link.is_none(), e.start > now);
    events.iter().filter(fits).min_by(|a, b| {
        let nearer = (a.start - now).abs().total_cmp(&(b.start - now).abs());
        // The calendar has no order of its own, and the choice between equals must stay the same.
        rank(a).cmp(&rank(b)).then(nearer).then_with(|| a.id.cmp(&b.id))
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

/// The calendar with what the user has chosen about it.
pub struct Calendar {
    pub diary: Arc<dyn Diary>,
    settings: Arc<SettingsStore>,
    /// Opens the place in System Settings where the calendar is allowed.
    open_settings: Box<dyn Fn() + Send + Sync>,
    /// Held while macOS asks. A second press waits for the answer to the first question.
    asking: tokio::sync::Mutex<()>,
    /// Held for one change of the calendars that are left out, so that two at the same time both count.
    choosing: Mutex<()>,
}

impl Calendar {
    pub fn new(diary: Arc<dyn Diary>, settings: Arc<SettingsStore>, open_settings: impl Fn() + Send + Sync + 'static) -> Calendar {
        Calendar { diary, settings, open_settings: Box::new(open_settings), asking: Default::default(), choosing: Default::default() }
    }

    /// `CalendarState` in shared/types.ts.
    pub async fn state(&self) -> Value {
        let access = self.diary.access();
        let calendars = if access == Access::Connected { self.diary.calendars().await } else { Some(vec![]) };
        let left_out = self.settings.get().calendars_left_out;
        let shown = calendars.map(|all| {
            let view = |c: CalendarInfo| json!({ "leftOut": left_out.contains(&c.id), "id": c.id, "title": c.title, "account": c.account, "color": c.color });
            all.into_iter().map(view).collect::<Vec<_>>()
        });
        json!({ "access": access, "calendars": shown })
    }

    /// Asks for the permission. macOS does that only once, so after a no this opens the place where it can be given.
    pub async fn connect(&self) -> Result<Value, String> {
        let _one_question = self.asking.lock().await;
        match self.diary.access() {
            Access::NotAsked => {
                self.diary.connect().await?;
                let access = self.diary.access();
                crate::info!("calendar", "asked for the permission: {access:?}");
                if access == Access::NotAsked {
                    return Err(no_answer());
                }
            }
            Access::Refused => (self.open_settings)(),
            Access::Connected | Access::Restricted | Access::Absent => {}
        }
        Ok(self.state().await)
    }

    /// Whether the events of this calendar are meetings.
    pub async fn choose(&self, id: &str, used: bool) -> Result<Value, String> {
        {
            let _one_change = self.choosing.lock().unwrap();
            // The others stay, also those that the calendar does not name now: their account can be offline.
            let mut left_out = self.settings.get().calendars_left_out;
            left_out.retain(|other| other != id);
            if !used {
                left_out.push(id.into());
            }
            self.settings.update(&json!({ "calendarsLeftOut": left_out }), Origin::Local);
        }
        match self.settings.unsaved() {
            Some(why) => Err(format!("{} {why}", t("Your settings could not be saved."))),
            None => Ok(self.state().await),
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
        pub calendars: Option<Vec<CalendarInfo>>,
        pub events: Option<Vec<Event>>,
        pub asked: AtomicUsize,
        pub read: AtomicUsize,
    }

    impl MadeUp {
        pub fn with(access: Access) -> MadeUp {
            let calendar = |id: &str, title: &str| CalendarInfo { id: id.into(), title: title.into(), account: "iCloud".into(), color: Some("#1badf8".into()) };
            MadeUp { access: Mutex::new(access), says: Access::Connected, calendars: Some(vec![calendar("work", "İş"), calendar("home", "Ev")]), events: Some(vec![]), asked: Default::default(), read: Default::default() }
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
            self.calendars.clone()
        }

        async fn events(&self, _from: f64, _to: f64) -> Option<Vec<Event>> {
            self.read.fetch_add(1, SeqCst);
            self.events.clone()
        }
    }

    const NOW: f64 = 1_798_538_400_000.0;
    const MINUTE: f64 = 60_000.0;

    /// An event from `begins` minutes after now for half an hour, with one guest.
    pub fn event(id: &str, begins: f64) -> Event {
        let start = NOW + begins * MINUTE;
        let guests = vec![Guest { name: "Ayşe Yılmaz".into(), mail: None }];
        Event { id: id.into(), title: id.into(), start, end: start + 30.0 * MINUTE, all_day: false, cancelled: false, answer: Answer::Accepted, guests, link: None, calendar: "work".into() }
    }

    fn alone(id: &str, begins: f64) -> Event {
        Event { guests: vec![], answer: Answer::None, ..event(id, begins) }
    }

    fn picked(events: &[Event]) -> Option<&str> {
        pick(events, NOW, &["private".into()]).map(|e| e.id.as_str())
    }

    #[test]
    fn a_running_event_goes_before_one_that_comes() {
        assert_eq!(picked(&[event("comes", 2.0), event("runs", -20.0)]), Some("runs"));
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
            assert_eq!(calendar.state().await, json!({ "access": access, "calendars": [] }));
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
    async fn a_question_that_macos_never_asked_is_an_error() {
        let (_, calendar, _) = calendar(MadeUp { says: Access::NotAsked, ..MadeUp::with(Access::NotAsked) });
        assert!(calendar.connect().await.unwrap_err().contains("macOS"));
    }

    #[tokio::test]
    async fn the_calendars_that_are_left_out_stay_so() {
        let (_, calendar, _) = calendar(MadeUp::with(Access::Connected));
        let left_out = |state: &Value| state["calendars"].as_array().unwrap().iter().filter(|c| c["leftOut"] == true).map(|c| c["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        // One of an account that is offline now.
        calendar.choose("offline", false).await.unwrap();
        assert_eq!(left_out(&calendar.choose("home", false).await.unwrap()), ["home"]);
        assert_eq!(left_out(&calendar.choose("home", false).await.unwrap()), ["home"]);
        assert_eq!(calendar.settings.get().calendars_left_out, ["offline", "home"]);
        assert!(left_out(&calendar.choose("home", true).await.unwrap()).is_empty());
        assert_eq!(calendar.settings.get().calendars_left_out, ["offline"]);
    }

    #[tokio::test]
    async fn a_calendar_without_an_answer_is_not_shown_as_empty() {
        let (_, calendar, _) = calendar(MadeUp { calendars: None, ..MadeUp::with(Access::Connected) });
        assert_eq!(calendar.state().await, json!({ "access": "connected", "calendars": null }));
    }
}
