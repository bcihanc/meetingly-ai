//! Which event of the calendar a meeting is for. Looked for when the meeting begins, and chosen or taken away by the user on
//! the stored one. What the meeting then has of it is in meeting_event.rs.
//!
//! A meeting begins at once, and the calendar is asked beside it: the answer can take 20 seconds, and one that does not come
//! in time is asked for again (`PAUSES`). It counts as long as this session is there, also while Finish waits for the last
//! sentence, and nothing waits for it. The event is the one that `pick` chooses for the moment at which the meeting began.
//!
//! No line of the log has a title, a name, an address or an id of an event.

use crate::calendar::{Access, Calendar, Event};
use crate::i18n::t;
use crate::meeting_event::{self, can_have_one, names};
use crate::meetings::{now_ms, Meeting, MeetingEvent, MeetingStore};
use crate::notices::{Cause, Notices};
use crate::session::RecordingSession;
use crate::settings::SettingsStore;
use crate::transcript_files::{rename_after_title, text_changes, TranscriptAutosave};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// So long after a question without an answer comes the next one, and after the last of them none.
const PAUSES: [Duration; 3] = [Duration::from_secs(30), Duration::from_secs(2 * 60), Duration::from_secs(5 * 60)];

pub struct WhichEvent {
    pub calendar: Arc<Calendar>,
    pub session: Arc<RecordingSession>,
    pub meetings: Arc<MeetingStore>,
    pub autosave: Arc<TranscriptAutosave>,
    /// Read for the name of the user, who is no guest.
    pub settings: Arc<SettingsStore>,
    pub notices: Arc<Notices>,
    /// The user has been told in this run that macOS does not allow the calendar any more.
    pub told: AtomicBool,
}

impl WhichEvent {
    /// A session has begun. `event` is the one that the order to listen was about, and then nothing is looked for.
    pub fn begins(self: &Arc<Self>, event: Option<Event>) {
        let Some(session) = self.session.going_on().filter(|session| !session.practice).map(|session| session.number) else { return };
        if let Some(event) = event {
            self.session.set_event(session, self.kept(&event));
            return;
        }
        let (me, now) = (self.clone(), now_ms());
        // Everything beside it, also the question to macOS whether the calendar may be read.
        tauri::async_runtime::spawn(async move {
            me.tell_when_it_is_lost();
            me.look_for_the_event(session, now).await;
        });
    }

    /// The event of a session that has begun `now`. A calendar that does not answer is asked again, as long as the session is
    /// there. The question stays the same: which event was it then.
    async fn look_for_the_event(&self, session: u64, now: f64) {
        let mut pauses = PAUSES.into_iter();
        let event = loop {
            if let Some(event) = self.calendar.event_at(now).await {
                break event;
            }
            let Some(pause) = pauses.next() else { return };
            tokio::time::sleep(pause).await;
            if !self.session.going_on().is_some_and(|now| now.number == session) {
                return;
            }
        };
        let Some(event) = event.map(|event| self.kept(&event)) else { return };
        let guests = event.guests.len();
        let takes = self.session.set_event(session, event);
        crate::info!("calendar", "the meeting has an event with {guests} guests, after {:.0} ms{}", now_ms() - now, if takes { "" } else { ", but it is over" });
    }

    fn kept(&self, event: &Event) -> MeetingEvent {
        MeetingEvent::of(event, &self.settings.get().user_name)
    }

    fn tell_when_it_is_lost(&self) {
        if self.calendar.is_lost() && !self.told.swap(true, Ordering::SeqCst) {
            crate::info!("calendar", "macOS does not allow it any more");
            self.notices.set(Cause::Calendar, Some(lost()));
        }
    }

    /// The line about the calendar goes when macOS allows it again.
    pub fn look_at_the_permission(&self) {
        if !self.calendar.is_lost() {
            self.notices.set(Cause::Calendar, None);
        }
    }

    /// A stored meeting that can have an event.
    fn meeting(&self, id: &str) -> Result<Meeting, String> {
        self.meetings.get(id).filter(can_have_one).ok_or_else(|| t("This meeting could not be found."))
    }

    async fn events_near(&self, m: &Meeting) -> Result<Option<Vec<MeetingEventAt>>, String> {
        if !self.calendar.is_connected() {
            return Err(lost());
        }
        let events = self.calendar.events_around(m.start_time, m.end_time.max(m.start_time)).await;
        Ok(events.map(|all| all.into_iter().map(|event| MeetingEventAt { start: event.start, end: event.end, event: self.kept(&event) }).collect()))
    }

    /// `NearbyEvent[]` in shared/types.ts: the events that this meeting can have been for. Null when the calendar does not
    /// answer.
    pub async fn near(&self, id: &str) -> Result<Value, String> {
        let events = self.events_near(&self.meeting(id)?).await?;
        Ok(events.map_or(Value::Null, |all| all.iter().map(|at| json!({ "id": at.event.id, "title": at.event.title, "start": at.start, "end": at.end, "guests": at.event.guests.len() })).collect()))
    }

    /// The user says which event a stored meeting was for, or with None that it was for none of them.
    pub async fn choose(&self, id: &str, event: Option<&str>) -> Result<(), String> {
        let m = self.meeting(id)?;
        let event = match event {
            None => None,
            Some(wanted) => {
                let near = self.events_near(&m).await?.ok_or_else(|| t("The Calendar app does not answer."))?;
                Some(near.into_iter().map(|at| at.event).find(|event| event.id == wanted).ok_or_else(|| t("This event is no longer in the calendar. Choose again."))?)
            }
        };
        crate::info!("calendar", "{}", event.as_ref().map_or("the user has taken the event of a meeting away".into(), |event| format!("the user has chosen an event with {} guests", event.guests.len())));
        // Quietly, because the account gets nothing of it. The saved voices have nothing to follow (`settle` in
        // people/remember.rs): a name that is certain stays.
        let change = |m: &mut Meeting| {
            let before = m.title.clone();
            meeting_event::put(m, event);
            if m.title != before {
                rename_after_title(m); // or its file keeps the title of an event that it was not for
            }
            text_changes(m);
        };
        self.meetings.update(id, true, change).ok_or_else(|| t("This meeting could not be found."))?;
        self.autosave.write_again(id);
        Ok(())
    }

    /// What `archive::view` does not know: the event of the meeting, and whether another one can be chosen. Where there is no
    /// calendar nothing of it is shown.
    pub fn add_event(&self, id: &str, view: &mut Value) {
        if self.calendar.diary.access() == Access::Absent {
            return;
        }
        let Some((event, guests, can)) = self.meetings.read(|all| all.iter().find(|m| m.id == id).map(|m| (json!(m.event), names(m), can_have_one(m)))) else { return };
        (view["event"], view["guests"]) = (event, json!(guests));
        view["canChooseEvent"] = json!(can && self.calendar.is_connected());
    }
}

struct MeetingEventAt {
    start: f64,
    end: f64,
    event: MeetingEvent,
}

fn lost() -> String {
    t("macOS does not let Meetingly read your calendar any more. Look at the calendar in Settings.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calendar::tests::event;
    use crate::calendar::Guest;
    use crate::meeting_event::tests::guest;
    use crate::people::tests::a_voice;
    use crate::people_worker::{Turn, Voices};
    use crate::privacy_tests::{new_folder, world_in, World};
    use crate::session::tests::{keep_local, until};
    use crate::settings::Origin;
    use crate::speakers::Reader;
    use crate::test_server::{Reply, TestServer};
    use crate::who_spoke::To;
    use std::sync::atomic::Ordering::SeqCst;
    use std::time::Instant;

    const MINUTE: f64 = 60_000.0;

    /// An event from so many minutes after now for so long.
    fn from_now(title: &str, begins: f64, minutes: f64, guests: Vec<Guest>) -> Event {
        let start = now_ms() + begins * MINUTE;
        Event { title: title.into(), start, end: start + minutes * MINUTE, guests, ..event(title, 0.0) }
    }

    fn weekly() -> Event {
        from_now("Haftalık görüşme", -2.0, 30.0, vec![guest("Ayşe Yılmaz", "ayse@example.com")])
    }

    fn world(access: Access, events: Vec<Event>) -> World {
        let w = world_in(&new_folder());
        w.settings.update(&json!({ "autoAnswer": "off", "userName": "Cihan Cengiz" }), Origin::Local);
        *w.diary.access.lock().unwrap() = access;
        *w.diary.events.lock().unwrap() = Some(events);
        w
    }

    impl World {
        /// One person on the other side says one sentence.
        fn one_person_speaks(&self) {
            self.session.send_audio(&[1; 3 * 64_000]);
            self.hear_between("I send the offer on Friday.", "them", 0.0, 3000.0);
            self.ear.answers.lock().unwrap().push_back(Ok(Voices { turns: vec![Turn { from: 0.0, to: 3000.0, voice: 0 }], prints: vec![a_voice()] }));
        }

        pub(crate) async fn short_talk(&self) -> Meeting {
            self.session.start().await.unwrap();
            self.one_person_speaks();
            self.session.finish().await.unwrap()
        }

        async fn has_event(&self) {
            until("the event", || self.session.draft().is_some_and(|m| m.event.is_some())).await;
        }

        async fn settled(&self, id: &str) -> Meeting {
            until("the people and the report", || !self.people.is_finding(id) && !self.reports.is_running(id)).await;
            self.meetings.get(id).unwrap()
        }

        /// As the page gets it.
        fn page(&self, id: &str) -> Value {
            let mut view = crate::archive::view(&self.meetings.get(id).unwrap());
            self.which_event.add_event(id, &mut view);
            view
        }

        /// The name of the text file, and what is in it.
        fn file(&self, id: &str) -> (String, String) {
            let path = self.meetings.get(id).unwrap().text_file.unwrap().path;
            (path.rsplit('/').next().unwrap().into(), std::fs::read_to_string(&path).unwrap())
        }

        fn line(&self) -> Option<String> {
            self.notices.state()["calendar"].as_str().map(String::from)
        }
    }

    #[tokio::test]
    async fn the_meeting_has_its_event_in_the_list_the_file_and_the_report() {
        let server = TestServer::start(vec![Reply::Text("**TITLE:**\nThe offer\n\n**OVERVIEW:**\nIt was agreed.")]);
        let w = world(Access::Connected, vec![weekly()]);
        w.set("ownKey", &server);
        w.session.start().await.unwrap();
        w.one_person_speaks();
        w.autosave.save();
        w.has_event().await;
        w.autosave.save();
        let id = w.session.finish().await.unwrap().id;
        let m = w.settled(&id).await;
        assert_eq!((m.title.as_str(), m.summary.as_ref().unwrap()["title"].as_str()), ("Haftalık görüşme", Some("The offer")));
        assert_eq!(crate::archive::item(&m)["title"], "Haftalık görüşme");
        let (name, text) = w.file(&id);
        assert!(name.ends_with(" Haftalık görüşme.txt") && text.starts_with("Haftalık görüşme\r\n"), "{name}: {text}");
        assert_eq!(std::fs::read_dir(w.dir.join("Documents")).unwrap().count(), 1, "the file of the first minute has gone");
        // One person and one guest, as a guess, and the report knew both.
        assert!(text.contains("Ayşe Yılmaz?: I send the offer on Friday."), "{text}");
        assert!(server.requests()[0].contains("Ayşe Yılmaz: I send the offer on Friday.") && server.requests()[0].contains("Title: Haftalık görüşme"));
        let view = w.page(&id);
        assert_eq!(view["event"], json!({ "id": "Haftalık görüşme", "title": "Haftalık görüşme", "guests": [{ "name": "Ayşe Yılmaz", "mail": "ayse@example.com" }] }));
        assert_eq!((&view["guests"], &view["canChooseEvent"]), (&json!(["Ayşe Yılmaz"]), &json!(true)));
        assert_eq!((view["people"][0]["name"].as_str(), view["people"][0]["confirmed"].as_bool()), (Some("Ayşe Yılmaz"), Some(false)));
    }

    #[tokio::test]
    async fn listen_and_finish_do_not_wait_for_the_calendar() {
        let w = world(Access::Connected, vec![weekly()]);
        w.diary.answers_now.forget_permits(1000);
        let began = Instant::now();
        let first = w.short_talk().await;
        assert!(began.elapsed() < Duration::from_secs(3));
        assert_eq!((first.title.as_str(), &first.event), ("I send the offer on Friday", &None));
        until("the first question to the calendar", || w.diary.read.load(SeqCst) == 1).await;
        // The answer for a meeting that is over comes to nobody, also not to the next one.
        let end = now_ms() + 2000.0;
        *w.diary.events.lock().unwrap() = Some(vec![Event { end, ..weekly() }]);
        w.session.start().await.unwrap();
        w.one_person_speaks();
        until("the second one", || w.diary.read.load(SeqCst) == 2).await;
        w.diary.answers_now.add_permits(1);
        until("the end of the event", || now_ms() > end).await;
        assert!(w.session.draft().unwrap().event.is_none() && w.meetings.get(&first.id).unwrap().event.is_none());
        // Its own one is that of the moment at which it began, although the event has ended since.
        w.diary.answers_now.add_permits(1);
        w.has_event().await;
        assert_eq!(w.session.finish().await.unwrap().title, "Haftalık görüşme");
    }

    /// A session that has begun without a look at the calendar, and the moment at which it did. From here on nobody waits for
    /// the clock: it goes on as soon as everybody does.
    async fn begun(w: &World) -> (u64, f64) {
        *w.diary.access.lock().unwrap() = Access::NotAsked;
        w.session.start().await.unwrap();
        w.one_person_speaks();
        tokio::time::sleep(Duration::from_millis(50)).await;
        *w.diary.access.lock().unwrap() = Access::Connected;
        w.diary.answers_now.forget_permits(1000);
        tokio::time::pause();
        (w.session.going_on().unwrap().number, now_ms())
    }

    #[tokio::test]
    async fn a_calendar_that_takes_too_long_is_asked_again_for_the_same_moment() {
        let w = world(Access::Connected, vec![]);
        let (session, now) = begun(&w).await;
        // It has ended by the time that the calendar answers, and another one runs then.
        *w.diary.events.lock().unwrap() = Some(vec![Event { end: now + 1.0, ..weekly() }, from_now("Bütçe", 1.0, 30.0, vec![])]);
        let began = tokio::time::Instant::now();
        let answers = async {
            // The first question was given up after 10 seconds, and the second one came half a minute later.
            tokio::time::sleep(Duration::from_secs(55)).await;
            assert_eq!(w.diary.read.load(SeqCst), 2);
            w.diary.answers_now.add_permits(1);
        };
        tokio::join!(w.which_event.look_for_the_event(session, now), answers);
        assert_eq!((w.diary.read.load(SeqCst), began.elapsed().as_secs()), (3, 10 + 30 + 10 + 120));
        assert_eq!(w.session.draft().unwrap().title, "Haftalık görüşme");
    }

    #[tokio::test]
    async fn nobody_asks_a_calendar_for_ever_and_nobody_for_a_meeting_that_is_over() {
        let w = world(Access::Connected, vec![weekly()]);
        let (session, now) = begun(&w).await;
        let began = tokio::time::Instant::now();
        w.which_event.look_for_the_event(session, now).await;
        assert_eq!((w.diary.read.load(SeqCst), began.elapsed().as_secs()), (4, 4 * 10 + 30 + 120 + 300));
        w.diary.answers_now.add_permits(1000);
        // An answer that there is none is an answer.
        *w.diary.events.lock().unwrap() = Some(vec![]);
        w.which_event.look_for_the_event(session, now).await;
        assert_eq!(w.diary.read.load(SeqCst), 5);

        w.diary.answers_now.forget_permits(1000);
        let over = async {
            tokio::time::sleep(Duration::from_secs(20)).await;
            w.session.cancel();
        };
        tokio::join!(w.which_event.look_for_the_event(session, now), over);
        assert_eq!(w.diary.read.load(SeqCst), 6);
    }

    #[tokio::test]
    async fn with_the_event_of_a_reminder_nothing_is_looked_for() {
        let w = world(Access::Connected, vec![weekly()]);
        *w.begins_with.lock().unwrap() = Some(from_now("Bütçe", 1.0, 30.0, vec![]));
        w.session.start().await.unwrap();
        w.hear("Hello there everybody.");
        assert_eq!(w.session.draft().unwrap().title, "Bütçe");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!((w.session.finish().await.unwrap().title.as_str(), w.diary.read.load(SeqCst)), ("Bütçe", 0));
    }

    #[tokio::test]
    async fn a_practice_and_a_calendar_that_is_not_connected_have_no_event() {
        for access in [Access::NotAsked, Access::Refused, Access::Absent] {
            let w = world(access, vec![weekly()]);
            let m = w.short_talk().await;
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert_eq!((m.event, w.diary.read.load(SeqCst), w.diary.asked.load(SeqCst)), (None, 0, 0), "{access:?}");
        }
        let w = world(Access::Connected, vec![weekly()]);
        w.session.start_practice().await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(w.diary.read.load(SeqCst), 0);
        w.session.end_practice();
    }

    #[tokio::test]
    async fn not_this_meeting_gives_the_title_back_and_offers_the_others_of_that_hour() {
        for private in [false, true] {
            let budget = from_now("Bütçe", 20.0, 30.0, vec![guest("Can Işık", ""), guest("Cihan Cengiz", "c@example.com")]);
            let w = world(Access::Connected, vec![weekly(), budget, from_now("Yarın", 24.0 * 60.0, 30.0, vec![])]);
            keep_local(&w.session, private);
            w.session.start().await.unwrap();
            w.one_person_speaks();
            w.has_event().await;
            let id = w.session.finish().await.unwrap().id;
            w.settled(&id).await;
            assert_eq!(w.file(&id).1.lines().next(), Some("Haftalık görüşme"));

            w.which_event.choose(&id, None).await.unwrap();
            let m = w.meetings.get(&id).unwrap();
            assert_eq!((m.title.as_str(), &m.event, m.text(Reader::Page).as_str()), ("I send the offer on Friday", &None, "Them: I send the offer on Friday."));
            let (name, text) = w.file(&id);
            assert!(text.starts_with("I send the offer on Friday\r\n") && !text.contains("Ayşe"), "{text}");
            assert!(name.ends_with(" I send the offer on Friday.txt"), "{name}");
            let files = || std::fs::read_dir(w.dir.join(if private { "transcripts" } else { "Documents" })).unwrap().count();
            assert_eq!(files(), 1, "the one with the name of the wrong event has gone");
            let view = w.page(&id);
            assert_eq!((&view["event"], &view["guests"], &view["canChooseEvent"]), (&Value::Null, &json!([]), &json!(true)));

            let near = w.which_event.near(&id).await.unwrap();
            let shown: Vec<_> = near.as_array().unwrap().iter().map(|event| (event["title"].as_str().unwrap(), event["guests"].as_u64().unwrap())).collect();
            assert_eq!(shown, [("Haftalık görüşme", 1), ("Bütçe", 1)], "the user is no guest");
            w.which_event.choose(&id, near[1]["id"].as_str()).await.unwrap();
            let m = w.meetings.get(&id).unwrap();
            assert_eq!((m.title.as_str(), m.people[0].name.as_deref(), m.people[0].confirmed), ("Bütçe", Some("Can Işık"), false));
            let (name, text) = w.file(&id);
            assert!(name.ends_with(" Bütçe.txt") && text.starts_with("Bütçe\r\n") && files() == 1, "{name}: {text}");
            // An event without a title changes none, and so the file keeps its name, also when the report has one of its own.
            w.meetings.update(&id, true, |m| {
                m.title = "The offer".into();
                m.event = None;
            });
            w.diary.events.lock().unwrap().as_mut().unwrap().push(Event { id: "untitled".into(), ..from_now("", 5.0, 30.0, vec![]) });
            w.which_event.choose(&id, Some("untitled")).await.unwrap();
            assert!(w.file(&id).0.ends_with(" Bütçe.txt"));
        }
    }

    #[tokio::test]
    async fn the_guess_follows_the_lines_that_the_user_gives_to_somebody() {
        let w = world(Access::Connected, vec![weekly()]);
        w.session.start().await.unwrap();
        w.one_person_speaks();
        w.hear_between("And the contract on Monday.", "them", 1500.0, 2900.0);
        w.has_event().await;
        let id = w.session.finish().await.unwrap().id;
        w.settled(&id).await;
        let names = || w.meetings.get(&id).unwrap().people.into_iter().map(|p| p.name).collect::<Vec<_>>();
        assert_eq!(names(), [Some("Ayşe Yılmaz".to_string())]);
        w.people.assign(&id, 1, 1, To::New).unwrap();
        assert_eq!(names(), [None, None]);
        assert!(!w.file(&id).1.contains("Ayşe Yılmaz"));
        w.people.assign(&id, 1, 1, To::Person(0)).unwrap();
        assert_eq!(names(), [Some("Ayşe Yılmaz".to_string())]);
        assert!(w.file(&id).1.contains("Ayşe Yılmaz?"));
    }

    #[tokio::test]
    async fn what_cannot_be_chosen_says_so_and_changes_nothing() {
        let w = world(Access::Connected, vec![weekly()]);
        let id = w.short_talk().await.id;
        let before = w.settled(&id).await;
        assert_eq!(w.which_event.choose(&id, Some("gone")).await.unwrap_err(), "This event is no longer in the calendar. Choose again.");
        assert_eq!(w.which_event.choose("no such meeting", None).await.unwrap_err(), "This meeting could not be found.");
        w.meetings.save(Meeting { id: "practice".into(), kind: Some("practice".into()), start_time: now_ms(), transcript: before.transcript.clone(), ..Default::default() }, true);
        w.meetings.save(Meeting { id: "imported".into(), start_time: now_ms(), full_transcript_text: "Them: hello".into(), ..Default::default() }, true);
        for id in ["practice", "imported"] {
            assert!(w.which_event.near(id).await.is_err() && w.which_event.choose(id, Some("Haftalık görüşme")).await.is_err());
            assert_eq!((&w.page(id)["canChooseEvent"], &w.meetings.get(id).unwrap().event), (&json!(false), &None), "{id}");
        }
        *w.diary.events.lock().unwrap() = None;
        assert_eq!(w.which_event.near(&id).await.unwrap(), Value::Null);
        assert_eq!(w.which_event.choose(&id, Some("Haftalık görüşme")).await.unwrap_err(), "The Calendar app does not answer.");
        // Without the permission the event can still be taken away, and no other one is there.
        *w.diary.access.lock().unwrap() = Access::Refused;
        assert!(w.which_event.near(&id).await.unwrap_err().contains("macOS does not let Meetingly read your calendar any more"));
        w.which_event.choose(&id, None).await.unwrap();
        assert_eq!(w.page(&id)["canChooseEvent"], false);
    }

    #[tokio::test]
    async fn where_there_is_no_calendar_a_stored_event_stays_and_is_not_shown() {
        let w = world(Access::Connected, vec![weekly()]);
        w.session.start().await.unwrap();
        w.hear("Hello there everybody.");
        w.has_event().await;
        let id = w.session.finish().await.unwrap().id;
        *w.diary.access.lock().unwrap() = Access::Absent;
        let view = w.page(&id);
        assert_eq!((&view["event"], &view["guests"], &view["canChooseEvent"], &view["title"]), (&Value::Null, &json!([]), &json!(false), &json!("Haftalık görüşme")));
        assert!(w.meetings.get(&id).unwrap().event.is_some());
    }

    #[tokio::test]
    async fn a_lost_permission_is_told_once_and_only_to_somebody_who_had_it() {
        let w = world(Access::Refused, vec![]);
        w.short_talk().await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(w.line(), None, "never connected");
        w.settings.update(&json!({ "calendarConnected": true }), Origin::Local);
        for access in [Access::Restricted, Access::NotAsked, Access::Refused] {
            w.which_event.told.store(false, SeqCst);
            *w.diary.access.lock().unwrap() = access;
            w.short_talk().await;
            until("the line", || w.line().is_some_and(|line| line.contains("Settings"))).await;
            w.notices.set(Cause::Calendar, None); // the user has closed it
            w.short_talk().await;
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert_eq!(w.line(), None, "once in a run");
        }
        // It goes by itself when the permission is back.
        w.which_event.told.store(false, SeqCst);
        w.short_talk().await;
        until("the line", || w.line().is_some()).await;
        w.which_event.look_at_the_permission();
        assert!(w.line().is_some());
        *w.diary.access.lock().unwrap() = Access::Connected;
        w.which_event.look_at_the_permission();
        assert_eq!(w.line(), None);
    }

    #[tokio::test]
    async fn after_a_crash_the_meeting_still_has_its_event() {
        let w = world(Access::Connected, vec![weekly()]);
        w.diary.answers_now.forget_permits(1000);
        w.session.start().await.unwrap();
        w.one_person_speaks();
        w.unfinished.save().unwrap();
        w.diary.answers_now.add_permits(1);
        w.has_event().await;
        w.unfinished.save().unwrap();
        let next = world_in(&w.dir);
        next.unfinished.recover(&next.meetings, false);
        let m = next.meetings.list().remove(0);
        assert_eq!((m.title.as_str(), m.event.map(|event| event.guests.len())), ("Haftalık görüşme", Some(1)));
    }
}
