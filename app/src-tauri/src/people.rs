//! After a meeting: who spoke on the other side. The model (people_worker.rs) hears the kept sound, cut_sentences.rs cuts
//! the sentences in which the person changes and puts them in order, who_spoke.rs makes the meeting's people of that, and
//! the text file follows. The report waits for all of it, for five minutes at most; people who come later still go into the
//! meeting. What the user mends goes through here too, so that the text file follows as well.
//!
//! What an earlier run did not get to is done at the next start: the marks in the folder of a recording say what that is.
//! While the model is still being downloaded nothing waits, and a sound that is kept is heard once the model has come.
//!
//! A voice that is like that of a saved person (saved_people.rs) gets their name as a guess, right after the people are told
//! apart. people/remember.rs has what the user can do with a voice.
//!
//! A meeting is worked on by one at a time, and one that is being deleted by nobody. Event: "changed", when the page has to
//! ask again whose people are being found.

mod remember;

use crate::cut_sentences;
use crate::events::Events;
use crate::i18n::t;
use crate::meeting_event;
use crate::meetings::{Meeting, MeetingStore};
use crate::people_worker::{Ear, Voices};
use crate::recordings::{Recordings, Stage};
use crate::reports::{Claim, ReportGenerator, Running};
use crate::saved_people::{best, SavedPeople, AFTER_A_MEETING};
use crate::transcript_files::TranscriptAutosave;
use crate::who_spoke::{self, To};
use futures_util::future::BoxFuture;
use serde_json::Value;
use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// The report waits this long at most.
pub(crate) const PATIENCE: Duration = Duration::from_secs(5 * 60);

pub(crate) use remember::sound_of;
use remember::Wish;

pub struct People {
    ear: Arc<dyn Ear>,
    saved: Arc<SavedPeople>,
    recordings: Arc<Recordings>,
    meetings: Arc<MeetingStore>,
    autosave: Arc<TranscriptAutosave>,
    patience: Duration,
    claims: Running,
    /// The meetings whose people are being found, or wait for their turn.
    finding: watch::Sender<HashSet<String>>,
    /// The meetings that were left to the next start.
    left: Mutex<Vec<String>>,
    /// Two presses of the user at once are done one after the other.
    mending: Mutex<()>,
    /// Whom the app is listening to, to remember their voice. The user can still say no.
    wishes: Mutex<Vec<Wish>>,
    pub events: Events,
}

/// Why nobody was told apart.
enum Deaf {
    /// The sound could not be read, for a reason that can pass.
    Sound(String),
    Model,
}

/// The people of one meeting are being found, until this is dropped.
struct Finding {
    people: Arc<People>,
    id: String,
    claim: Option<Claim>,
}

impl Drop for Finding {
    fn drop(&mut self) {
        self.claim = None;
        self.people.finding.send_modify(|all| {
            all.remove(&self.id);
        });
        self.people.events.emit("changed", &Value::Null);
    }
}

impl People {
    pub fn new(ear: Arc<dyn Ear>, saved: Arc<SavedPeople>, recordings: Arc<Recordings>, meetings: Arc<MeetingStore>, autosave: Arc<TranscriptAutosave>) -> Arc<People> {
        People::with_patience(ear, saved, recordings, meetings, autosave, PATIENCE)
    }

    pub(crate) fn with_patience(ear: Arc<dyn Ear>, saved: Arc<SavedPeople>, recordings: Arc<Recordings>, meetings: Arc<MeetingStore>, autosave: Arc<TranscriptAutosave>, patience: Duration) -> Arc<People> {
        Arc::new(People { ear, saved, recordings, meetings, autosave, patience, claims: Default::default(), finding: Default::default(), left: Default::default(), mending: Default::default(), wishes: Default::default(), events: Default::default() })
    }

    /// From here on every report waits for the people of its meeting.
    pub fn follow(self: &Arc<Self>, reports: &ReportGenerator) {
        let me = self.clone();
        reports.waits_for(move |id| me.is_finding(id).then(|| me.clone().found(id.into())));
    }

    /// Returns when the people of this meeting are found, or when the patience is at its end.
    fn found(self: Arc<Self>, id: String) -> BoxFuture<'static, ()> {
        let mut finding = self.finding.subscribe();
        Box::pin(async move {
            if tokio::time::timeout(self.patience, finding.wait_for(|all| !all.contains(&id))).await.is_err() {
                crate::info!("people", "the report does not wait for the people any longer");
            }
        })
    }

    /// The meeting has just been stored. When the app is `leaving`, the next start does it.
    pub fn after_meeting(self: &Arc<Self>, id: &str, leaving: bool) {
        if leaving {
            self.left.lock().unwrap().push(id.into());
            return;
        }
        if self.ear.is_ready() {
            return self.find(vec![id.into()]);
        }
        self.recordings.people_later(id);
        if self.ear.is_ready() {
            self.model_has_come(); // in between
        }
    }

    /// The app was `leaving` and stays after all.
    pub fn stay(self: &Arc<Self>) {
        let left = std::mem::take(&mut *self.left.lock().unwrap());
        left.iter().for_each(|id| self.after_meeting(id, false));
    }

    /// At the start of the app, before the reports of the last run are looked for.
    pub fn resume(self: &Arc<Self>) {
        let mut left = self.recordings.waiting_for(Stage::People);
        // Without its meeting a sound is not ours to decide about, see `Recordings::tidy`.
        left.retain(|id| self.meetings.read(|all| all.iter().any(|m| m.id == *id)));
        if !self.ear.is_ready() {
            return left.iter().for_each(|id| self.recordings.people_later(id));
        }
        left.extend(self.recordings.for_later());
        self.find(left);
    }

    /// The model has been downloaded.
    pub fn model_has_come(self: &Arc<Self>) {
        let me = self.clone();
        tauri::async_runtime::spawn(async move {
            // A meeting that was put off a moment ago is in the list only when that is written.
            me.recordings.written().await;
            me.find(me.recordings.for_later());
        });
    }

    /// Finds the people of these meetings in the background, one meeting after the other. From this call on their reports
    /// wait.
    fn find(self: &Arc<Self>, ids: Vec<String>) {
        let claimed = ids.into_iter().filter_map(|id| Some(Finding { claim: Some(self.claims.claim(&id)?), people: self.clone(), id }));
        let all: Vec<Finding> = claimed.collect();
        if all.is_empty() {
            return;
        }
        self.finding.send_modify(|ids| ids.extend(all.iter().map(|one| one.id.clone())));
        self.events.emit("changed", &Value::Null);
        let me = self.clone();
        tauri::async_runtime::spawn(async move {
            for one in all {
                me.find_in(&one.id).await;
            }
        });
    }

    async fn find_in(&self, id: &str) {
        let began = Instant::now();
        // None: there is no such meeting. False: it has its people, or nobody can be told apart in it.
        let is_open = |m: &Meeting| !m.is_practice() && m.people.is_empty() && who_spoke::can_be_told_apart(m);
        let Some(open) = self.meetings.read(|all| all.iter().find(|m| m.id == id).map(is_open)) else { return };
        if open {
            let voices = match self.hear(id).await {
                Ok(voices) => voices,
                Err(Deaf::Sound(e)) => {
                    // A sound that is kept is tried again at the next start.
                    crate::warn!("people", "the sound of a meeting cannot be heard: {e}");
                    return self.recordings.people_later(id);
                }
                Err(Deaf::Model) => return self.recordings.ended(id, Stage::People),
            };
            // Opened before anything is locked, because the keychain can ask the user first. Then nobody is forgotten between
            // this look at them and the meeting that has their names.
            drop(self.saved.all());
            let in_turn = self.mending.lock().unwrap_or_else(PoisonError::into_inner);
            let saved = self.saved.all();
            // Onto the stored copy, which is gone when the meeting was deleted. The account is not told who was there.
            let (mut more_lines, mut as_they_are) = (0, 0);
            let stored = self.meetings.update(id, true, |m| {
                // First, so that each part gets its own person. Both go to the disk at once: after a crash the meeting is as it
                // was, and the next start does all of it.
                let whole = m.transcript.len();
                as_they_are = cut_sentences::cut(m, &voices.turns);
                more_lines = m.transcript.len() - whole;
                let numbers = who_spoke::tell_apart(m, &voices);
                // Nobody has the prints after this, and nobody keeps them.
                for (number, print) in numbers.into_iter().zip(&voices.prints).filter_map(|(number, print)| Some((number?, print))) {
                    who_spoke::recognise(m, number, best(&saved, print, AFTER_A_MEETING));
                }
                // After the voices, which say more than an invitation.
                meeting_event::guess(m);
            });
            drop((voices, in_turn));
            let Some(m) = stored else { return };
            crate::info!("people", "{} people on the other side, {more_lines} more lines where they change, {as_they_are} lines up to one without a place left alone, found after {} ms", m.people.len(), began.elapsed().as_millis());
        }
        // Also when an earlier run has stored the people and was killed before this.
        self.autosave.write_again(id);
        // Until the disk has them, the next start does it again.
        if self.meetings.is_on_disk(id) {
            self.recordings.ended(id, Stage::People);
        }
    }

    /// The worker has crashed once in some hundred sounds, for no reason that is known, so it is asked a second time.
    async fn hear(&self, id: &str) -> Result<Voices, Deaf> {
        for _ in 0..2 {
            let sound = self.recordings.other_side(id).await.map_err(Deaf::Sound)?;
            match self.ear.people(sound).await {
                Ok(voices) => return Ok(voices),
                Err(e) => crate::warn!("people", "nobody was told apart: {e}"),
            }
        }
        Err(Deaf::Model)
    }

    pub fn is_finding(&self, id: &str) -> bool {
        self.finding.borrow().contains(id)
    }

    /// While it is held, nobody works on the people of this meeting. None when somebody does.
    pub(crate) fn claim(&self, id: &str) -> Option<Claim> {
        self.claims.claim(id)
    }

    /// The user names somebody, or takes a name away with an empty one.
    pub fn name(self: &Arc<Self>, id: &str, speaker: i64, typed: &str) -> Result<(), String> {
        let name = who_spoke::typed_name(typed)?;
        let _in_turn = self.in_turn(id)?;
        let linked = self.linked_as(id, speaker, name.as_deref())?;
        self.change(id, |m| {
            if linked.is_none() {
                who_spoke::unlink(m, speaker)?;
            }
            who_spoke::name(m, speaker, typed, linked.clone())
        })?;
        if let Some(saved) = linked {
            self.learn(id, saved);
        }
        Ok(())
    }

    /// The user says whether a guess is right.
    pub fn confirm(self: &Arc<Self>, id: &str, speaker: i64, yes: bool) -> Result<(), String> {
        if !yes {
            return self.name(id, speaker, "");
        }
        let linked = self.people_of(id).into_iter().find(|p| p.speaker == speaker).and_then(|p| p.person_id);
        self.mend(id, |m| who_spoke::confirm(m, speaker))?;
        if let Some(saved) = linked {
            self.learn(id, saved);
        }
        Ok(())
    }

    /// The user gives lines to somebody else, by the places of their first and last segment.
    pub fn assign(&self, id: &str, from_seg: usize, to_seg: usize, to: To) -> Result<(), String> {
        self.mend(id, |m| who_spoke::assign(m, from_seg, to_seg, to))
    }

    /// While it is held, the user changes nothing else, and nobody else works on this meeting.
    fn in_turn(&self, id: &str) -> Result<(Claim, MutexGuard<'_, ()>), String> {
        let in_turn = self.mending.lock().unwrap_or_else(PoisonError::into_inner);
        // The claim is let go first. Else whoever comes next would find the meeting still taken.
        Ok((self.claims.claim(id).ok_or_else(still_finding)?, in_turn))
    }

    fn mend(&self, id: &str, change: impl FnOnce(&mut Meeting) -> Result<(), String>) -> Result<(), String> {
        let _in_turn = self.in_turn(id)?;
        self.change(id, change)
    }

    /// Only with `in_turn`.
    fn change(&self, id: &str, change: impl FnOnce(&mut Meeting) -> Result<(), String>) -> Result<(), String> {
        let mut result = Err(t("This meeting could not be found."));
        self.meetings.update(id, true, |m| {
            // The other side of a practice is the app itself.
            if !m.is_practice() {
                result = change(m);
                meeting_event::guess(m);
            }
        });
        result?;
        self.autosave.write_again(id);
        self.settle()
    }
}

/// For the user, who has to wait with a change or a deletion.
pub(crate) fn still_finding() -> String {
    t("Meetingly is still finding out who spoke. Try again when that is done.")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::people_worker::Turn;
    use crate::privacy_tests::{new_folder, world_in, world_with, World};
    use crate::session::tests::{keep_local, until};
    use crate::settings::Origin;
    use crate::speakers::Reader;
    use crate::test_server::{Reply, TestServer};
    use serde_json::json;
    use std::collections::VecDeque;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::sync::Semaphore;

    /// What the made-up voices are like. No request, file or log line may ever have it.
    pub(crate) const PRINT: f32 = 0.123_456_7;

    /// Hears what the test says. Without an answer left it hears that of `two_people`.
    pub(crate) struct FakeEar {
        pub ready: AtomicBool,
        pub answers: Mutex<VecDeque<Result<Voices, String>>>,
        /// The length of every sound that it was given, in ms.
        pub asked: Mutex<Vec<usize>>,
        /// Each answer takes one of these.
        pub answers_now: Semaphore,
        /// What `print` hears. Without one left it hears `a_voice`.
        pub prints: Mutex<VecDeque<Result<Option<Vec<f32>>, String>>>,
        /// How it hears a sound for which there is none.
        pub hears: Mutex<Option<fn(&[f32]) -> Vec<f32>>>,
        /// The sounds that `print` was given.
        pub alone: Mutex<Vec<Vec<f32>>>,
    }

    impl FakeEar {
        pub(crate) fn new(ready: bool) -> Arc<FakeEar> {
            Arc::new(FakeEar { ready: AtomicBool::new(ready), answers: Default::default(), asked: Default::default(), answers_now: Semaphore::new(1000), prints: Default::default(), hears: Default::default(), alone: Default::default() })
        }
        /// From now on it answers only when it is told to, with `answers_now`.
        fn waits(&self) {
            self.answers_now.forget_permits(1000);
        }
        fn times_asked(&self) -> usize {
            self.asked.lock().unwrap().len()
        }
    }

    #[async_trait::async_trait]
    impl Ear for FakeEar {
        fn is_ready(&self) -> bool {
            self.ready.load(Ordering::SeqCst)
        }
        async fn people(&self, sound: Vec<f32>) -> Result<Voices, String> {
            self.asked.lock().unwrap().push(sound.len() / 16);
            self.answers_now.acquire().await.unwrap().forget();
            self.answers.lock().unwrap().pop_front().unwrap_or_else(|| Ok(two_people()))
        }
        async fn print(&self, sound: Vec<f32>) -> Result<Option<Vec<f32>>, String> {
            self.alone.lock().unwrap().push(sound);
            self.answers_now.acquire().await.unwrap().forget();
            let next = self.prints.lock().unwrap().pop_front();
            next.unwrap_or_else(|| Ok(Some(self.hears.lock().unwrap().map_or_else(a_voice, |hears| hears(self.alone.lock().unwrap().last().unwrap())))))
        }
    }

    /// Two voices that have nothing in common, of about the length 1.
    pub(crate) fn a_voice() -> Vec<f32> {
        (0..256).map(|i| if i < 64 { PRINT } else { 0.0 }).collect()
    }
    pub(crate) fn another_voice() -> Vec<f32> {
        a_voice().iter().enumerate().map(|(i, x)| if i % 2 == 0 { *x } else { -x }).collect()
    }

    /// What was said at each place of the report's key points and tasks, as the page finds it.
    pub(crate) fn said_at_the_places(m: &Meeting) -> Vec<String> {
        let evidence = &m.summary.as_ref().unwrap()["evidence"];
        let proofs = ["keyPoints", "actionItems"].into_iter().flat_map(|list| evidence[list].as_array().unwrap());
        let places = proofs.flat_map(|proof| proof["places"].as_array().unwrap());
        places.map(|place| crate::archive::tests::words_at(m, &serde_json::from_value(place.clone()).unwrap())).collect()
    }

    /// Two voices who speak for a second each.
    pub(crate) fn two_people() -> Voices {
        let turn = |voice: usize| Turn { from: voice as f64 * 1000.0, to: voice as f64 * 1000.0 + 1000.0, voice };
        Voices { turns: vec![turn(0), turn(1)], prints: vec![a_voice(); 2] }
    }

    impl World {
        /// Three seconds of sound: two people on the other side with a sentence each, and then the user.
        pub(crate) async fn talk(&self) {
            self.session.start().await.unwrap();
            self.session.send_audio(&[1; 3 * 64_000]);
            self.hear_between("I send the offer on Friday.", "them", 0.0, 1000.0);
            self.hear_between("Then we decide in May.", "them", 1000.0, 2000.0);
            self.hear_between("Fine with me.", "you", 2000.0, 3000.0);
        }
        async fn finished_talk(&self) -> Meeting {
            self.talk().await;
            self.session.finish().await.unwrap()
        }
        async fn found(&self, id: &str) -> Meeting {
            until("the people", || !self.people.is_finding(id)).await;
            self.recordings.written().await;
            self.meetings.get(id).unwrap()
        }
        async fn reported(&self, id: &str) -> Meeting {
            until("the end of the report", || !self.reports.is_running(id)).await;
            self.meetings.get(id).unwrap()
        }
        fn text_file(&self, id: &str) -> String {
            std::fs::read_to_string(self.meetings.get(id).unwrap().text_file.unwrap().path).unwrap()
        }
        fn has_sound(&self, id: &str) -> bool {
            self.recordings.files(id).sound.is_some()
        }
        /// What App::background_start does.
        async fn begin(&self) {
            self.unfinished.recover(&self.meetings, false);
            self.people.resume();
            self.reports.resume_unfinished().await;
            self.recordings.tidy(&self.meetings, &self.unfinished).await;
        }
    }

    const TOLD: &str = "Speaker 1: I send the offer on Friday.\nSpeaker 2: Then we decide in May.\nYou: Fine with me.";
    const UNTOLD: &str = "Them: I send the offer on Friday. Then we decide in May.\nYou: Fine with me.";

    fn text(m: &Meeting) -> String {
        m.text(Reader::Model)
    }

    #[tokio::test]
    async fn the_report_and_the_text_file_say_who_spoke() {
        for private in [false, true] {
            let (main, private_model) = (TestServer::start(vec![Reply::Text("**TITLE:**\nThe offer")]), TestServer::start(vec![Reply::Text("**TITLE:**\nThe offer")]));
            let w = world_in(&new_folder());
            w.settings.update(&json!({ "autoAnswer": "off" }), Origin::Local);
            w.set("ownKey", &main);
            w.set("privateModel", &private_model);
            keep_local(&w.session, private);
            w.ear.waits();
            w.talk().await;
            let id = w.session.finish().await.unwrap().id;
            until("the model hears it", || w.ear.times_asked() == 1).await;
            assert!(w.people.is_finding(&id) && w.reports.is_running(&id));
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert_eq!(main.requests().len() + private_model.requests().len(), 0, "the report waits");
            assert!(w.text_file(&id).contains("Them: I send the offer on Friday. Then we decide in May."), "and the text file does not");

            w.ear.answers_now.add_permits(1);
            let m = w.reported(&id).await;
            assert_eq!((text(&m).as_str(), m.title.as_str()), (TOLD, "The offer"));
            assert_eq!(*w.ear.asked.lock().unwrap(), [3000], "it was given the whole sound");
            let (asked, silent) = if private { (private_model.requests(), main.requests()) } else { (main.requests(), private_model.requests()) };
            assert!(asked.len() == 1 && asked[0].contains("Speaker 2: Then we decide in May.") && silent.is_empty(), "{asked:?}");
            assert!(w.text_file(&id).contains("Speaker 1: I send the offer on Friday.\r\nSpeaker 2: Then we decide in May.\r\nYou: Fine with me.\r\n"));
            assert_eq!(m.full_transcript_text, UNTOLD, "the stored text keeps the data words");
            assert!(w.recordings.waiting_for(Stage::People).is_empty() && !w.people.is_finding(&id));
        }
    }

    /// Three seconds of sound again, but the two on the other side answer each other in one sentence.
    async fn quick_talk(w: &World) -> String {
        w.session.start().await.unwrap();
        w.session.send_audio(&[1; 3 * 64_000]);
        w.hear_between("I send the offer on Friday. Then we decide in May.", "them", 0.0, 2000.0);
        w.hear_between("Fine with me.", "you", 2000.0, 3000.0);
        w.session.finish().await.unwrap().id
    }

    /// The user answers while the two are still in their sentence, so the answer ends first.
    async fn quick_talk_with_an_answer(w: &World) -> String {
        w.session.start().await.unwrap();
        w.session.send_audio(&[1; 3 * 64_000]);
        w.hear_between("Fine with me.", "you", 500.0, 900.0);
        w.hear_between("I send the offer on Friday. Then we decide in May.", "them", 0.0, 2000.0);
        w.session.finish().await.unwrap().id
    }

    #[tokio::test]
    async fn an_answer_in_between_stands_where_it_was_given() {
        let server = TestServer::start(vec![Reply::Text("**TITLE:**\nThe offer")]);
        let w = world_in(&new_folder());
        w.settings.update(&json!({ "autoAnswer": "off" }), Origin::Local);
        w.set("ownKey", &server);
        let id = quick_talk_with_an_answer(&w).await;
        let m = w.reported(&id).await;
        assert_eq!(text(&m), "Speaker 1: I send the offer on Friday.\nYou: Fine with me.\nSpeaker 2: Then we decide in May.");
        assert!(server.requests()[0].contains("on Friday.\\n[2] You: Fine with me.\\n[3] Speaker 2: Then"), "{}", server.requests()[0]);
        assert!(w.text_file(&id).contains("on Friday.\r\nYou: Fine with me.\r\nSpeaker 2: Then"));
    }

    #[tokio::test]
    async fn a_sentence_of_two_people_is_cut_before_the_report_and_the_text_file() {
        for private in [false, true] {
            let (main, private_model) = (TestServer::start(vec![Reply::Text("**TITLE:**\nThe offer")]), TestServer::start(vec![Reply::Text("**TITLE:**\nThe offer")]));
            let w = world_in(&new_folder());
            w.settings.update(&json!({ "autoAnswer": "off" }), Origin::Local);
            w.set("ownKey", &main);
            w.set("privateModel", &private_model);
            keep_local(&w.session, private);
            w.ear.waits();
            let id = quick_talk(&w).await;
            until("the model hears it", || w.ear.times_asked() == 1).await;
            let before = w.meetings.get(&id).unwrap();
            assert_eq!((before.transcript.len(), text(&before).as_str()), (2, UNTOLD));
            assert!(w.reports.is_running(&id) && main.requests().len() + private_model.requests().len() == 0, "the report waits");

            w.ear.answers_now.add_permits(1);
            let m = w.reported(&id).await;
            assert_eq!(text(&m), TOLD);
            let places: Vec<_> = m.transcript.iter().map(|s| (s.speaker, s.from.unwrap(), s.to.unwrap(), s.one_voice)).collect();
            assert_eq!(places, [(Some(0), 0.0, 1000.0, true), (Some(1), 1000.0, 2000.0, true), (None, 2000.0, 3000.0, false)]);
            assert_eq!(m.transcript[2], before.transcript[1], "nothing of the user's side changes");
            let (asked, silent) = if private { (private_model.requests(), main.requests()) } else { (main.requests(), private_model.requests()) };
            assert!(asked.len() == 1 && asked[0].contains("Speaker 2: Then we decide in May.") && silent.is_empty(), "{asked:?}");
            assert!(w.text_file(&id).contains("Speaker 1: I send the offer on Friday.\r\nSpeaker 2: Then we decide in May.\r\nYou: Fine with me.\r\n"));
            assert_eq!(m.full_transcript_text, UNTOLD);
        }
    }

    #[tokio::test]
    async fn a_crash_before_the_cutting_leaves_the_sentence_whole_and_the_next_start_cuts_it() {
        let dir = new_folder();
        let w = world_in(&dir);
        w.ear.waits();
        let id = quick_talk(&w).await;
        until("the model hears it", || w.ear.times_asked() == 1).await;
        w.recordings.written().await;
        let before = w.meetings.get(&id).unwrap();

        let next = world_in(&dir);
        assert_eq!(next.meetings.get(&id).unwrap(), before);
        next.begin().await;
        until("the people", || !next.meetings.get(&id).unwrap().people.is_empty()).await;
        assert_eq!(text(&next.found(&id).await), TOLD);
        assert!(next.text_file(&id).contains("Speaker 2: Then we decide in May."));
        // It is done once. After that the numbers of the sentences stay.
        let after = next.meetings.get(&id).unwrap();
        next.people.resume();
        assert_eq!(next.found(&id).await, after);
    }

    #[tokio::test]
    async fn a_report_that_did_not_wait_any_longer_can_be_written_again_with_the_parts() {
        let server = TestServer::start(vec![Reply::Text("**TITLE:**\nThe offer")]);
        let w = world_with(&new_folder(), Duration::from_millis(300));
        w.settings.update(&json!({ "autoAnswer": "off" }), Origin::Local);
        w.set("ownKey", &server);
        w.ear.waits();
        let id = quick_talk(&w).await;
        w.reported(&id).await;
        assert!(server.requests()[0].contains(UNTOLD.lines().next().unwrap()), "with what was there");
        // Until the sentence is cut nobody mends the meeting, so nothing is cut that somebody has mended.
        assert_eq!(w.people.assign(&id, 0, 0, To::New), Err(still_finding()));
        w.ear.answers_now.add_permits(1);
        let m = w.found(&id).await;
        assert_eq!((text(&m).as_str(), &crate::archive::view(&m)["reportOutdated"]), (TOLD, &json!(true)));
        w.people.name(&id, 1, "Ayşe").unwrap();
        assert!(w.text_file(&id).contains("Ayşe: Then we decide in May."));
    }

    #[tokio::test]
    async fn the_places_of_a_report_from_before_the_people_lead_to_the_same_moments_after_them() {
        let reply = "**TITLE:**\nThe offer\n\n**KEY POINTS:**\n- The offer goes out on Friday [1]\n- Fine [2]\n\n**ACTION ITEMS:**\n- Them: decide in May [1]";
        let again = "**TITLE:**\nThe offer\n\n**KEY POINTS:**\n- The offer goes out on Friday [1]\n- Fine [3]\n\n**ACTION ITEMS:**\n- Ayşe: decide in May [2]";
        let server = TestServer::start(vec![Reply::Text(reply), Reply::Text(again)]);
        let w = world_with(&new_folder(), Duration::from_millis(300));
        w.settings.update(&json!({ "autoAnswer": "off" }), Origin::Local);
        w.set("ownKey", &server);
        w.ear.waits();
        let id = quick_talk(&w).await;
        w.reported(&id).await;
        let whole = "I send the offer on Friday. Then we decide in May.";
        assert_eq!(said_at_the_places(&w.meetings.get(&id).unwrap()), [whole, "Fine with me.", whole]);
        w.ear.answers_now.add_permits(1);
        let m = w.found(&id).await;
        // The sentence is two now, and its place is where it began.
        assert_eq!(said_at_the_places(&m), ["I send the offer on Friday.", "Fine with me.", "I send the offer on Friday."]);
        w.people.name(&id, 1, "Ayşe").unwrap();
        w.reports.make(&id, true).unwrap();
        let m = w.reported(&id).await;
        assert_eq!(said_at_the_places(&m), ["I send the offer on Friday.", "Fine with me.", "Then we decide in May."]);
        assert_eq!(m.summary.unwrap()["owners"], json!(["Ayşe"]));
    }

    /// An answer cites the sentence, and then it is cut. The place still leads to its beginning.
    #[tokio::test]
    async fn a_place_from_before_the_cutting_opens_the_first_part() {
        let w = world_in(&new_folder());
        w.ear.waits();
        let id = quick_talk(&w).await;
        let whole = w.meetings.get(&id).unwrap().transcript[0].clone();
        w.ear.answers_now.add_permits(1);
        let m = w.found(&id).await;
        let first = m.transcript.iter().find(|s| s.channel == whole.channel && s.from == whole.from).unwrap();
        assert_eq!(first.text, "I send the offer on Friday.");
    }

    #[tokio::test]
    async fn what_the_user_has_mended_before_the_model_came_is_not_cut_and_keeps_its_order() {
        let w = world_in(&new_folder());
        w.ear.ready.store(false, Ordering::SeqCst);
        let id = quick_talk_with_an_answer(&w).await;
        w.found(&id).await;
        w.reported(&id).await;
        w.people.assign(&id, 1, 1, To::New).unwrap();
        w.people.name(&id, 1, "Ayşe").unwrap();
        let mended = w.meetings.get(&id).unwrap();
        w.ear.ready.store(true, Ordering::SeqCst);
        w.people.model_has_come();
        until("the end of the mark", || w.recordings.for_later().is_empty()).await;
        assert_eq!((w.found(&id).await, w.ear.times_asked()), (mended, 0));
    }

    #[tokio::test]
    async fn people_who_come_too_late_for_the_report_still_go_into_the_meeting() {
        let server = TestServer::start(vec![Reply::Text("**TITLE:**\nThe offer")]);
        let w = world_with(&new_folder(), Duration::from_millis(300));
        w.settings.update(&json!({ "autoAnswer": "off" }), Origin::Local);
        w.set("ownKey", &server);
        w.ear.waits();
        let id = w.finished_talk().await.id;
        let m = w.reported(&id).await;
        assert!(m.title == "The offer" && server.requests()[0].contains("Them: I send the offer on Friday. Then we decide in May."));
        assert!(w.people.is_finding(&id));
        w.ear.answers_now.add_permits(1);
        let m = w.found(&id).await;
        assert_eq!((text(&m).as_str(), m.title.as_str(), server.requests().len()), (TOLD, "The offer", 1));
        assert_eq!(crate::archive::view(&m)["reportOutdated"], true, "so the page can offer to write it again");
    }

    #[tokio::test]
    async fn after_a_crash_the_worker_is_asked_once_more_and_then_the_report_goes_without_people() {
        for (answers, told) in [(vec![Err("the worker has stopped".into())], TOLD), (vec![Err("the worker has stopped".into()), Err("no answer".into())], UNTOLD)] {
            let server = TestServer::start(vec![Reply::Text("**TITLE:**\nThe offer")]);
            let dir = new_folder();
            let w = world_in(&dir);
            w.settings.update(&json!({ "autoAnswer": "off", "keepRecordings": false }), Origin::Local);
            w.set("ownKey", &server);
            w.ear.answers.lock().unwrap().extend(answers);
            let id = w.finished_talk().await.id;
            let m = w.reported(&id).await;
            w.found(&id).await;
            assert_eq!((text(&m).as_str(), w.ear.times_asked(), m.title.as_str(), m.people.len()), (told, 2, "The offer", if told == TOLD { 2 } else { 0 }));
            assert!(!w.has_sound(&id), "nobody needs it any more");
            // The next start does not try it again either.
            let next = world_in(&dir);
            next.people.resume();
            assert!(!next.people.is_finding(&id));
        }
    }

    #[tokio::test]
    async fn a_meeting_without_the_other_side_or_without_its_places_is_not_listened_to() {
        let w = world_in(&new_folder());
        for side in ["you", "them"] {
            w.session.start().await.unwrap();
            w.session.send_audio(&[1; 64_000]);
            if side == "you" { w.hear_between("Only me.", "you", 0.0, 1000.0) } else { w.hear("The engine does not say where this was.") }
            let id = w.session.finish().await.unwrap().id;
            let m = w.found(&id).await;
            assert_eq!((m.people.len(), w.ear.times_asked()), (0, 0), "{side}");
            assert!(!Path::new(&w.recordings.folder(&id).unwrap()).join("people.open").exists());
        }
        // One from before all this has no recording, and nothing touches it.
        let old = Meeting { id: "old".into(), status: "completed".into(), full_transcript_text: "Them: hi".into(), ..Default::default() };
        w.meetings.save(old.clone(), true);
        w.people.resume();
        w.people.model_has_come();
        assert_eq!(w.found("old").await, old);
    }

    #[tokio::test]
    async fn without_the_model_nothing_waits_and_a_kept_sound_is_told_apart_when_it_comes() {
        for next_start in [false, true] {
            let server = TestServer::start(vec![Reply::Text("**TITLE:**\nThe offer")]);
            let dir = new_folder();
            let mut w = world_in(&dir);
            w.settings.update(&json!({ "autoAnswer": "off" }), Origin::Local);
            w.set("ownKey", &server);
            w.ear.ready.store(false, Ordering::SeqCst);
            let id = w.finished_talk().await.id;
            assert!(!w.people.is_finding(&id));
            assert_eq!(text(&w.reported(&id).await), UNTOLD);
            assert!(server.requests()[0].contains("Them: I send the offer on Friday. Then we decide in May."));
            w.recordings.written().await;
            assert_eq!(w.recordings.for_later(), [&id[..]]);

            if next_start {
                w = world_in(&dir);
                w.begin().await;
            } else {
                w.ear.ready.store(true, Ordering::SeqCst);
                w.people.model_has_come();
            }
            until("the people", || !w.meetings.get(&id).unwrap().people.is_empty()).await;
            let m = w.found(&id).await;
            assert_eq!((text(&m).as_str(), server.requests().len(), w.has_sound(&id)), (TOLD, 1, true));
            assert!(w.text_file(&id).contains("Speaker 2: Then we decide in May."));
            assert!(crate::archive::view(&m)["reportOutdated"] == true && w.recordings.for_later().is_empty());
        }
    }

    #[test]
    fn presses_at_once_wait_for_each_other_and_none_is_refused() {
        let w = world_in(&new_folder());
        std::thread::scope(|threads| {
            for _ in 0..8 {
                threads.spawn(|| (0..5000).for_each(|_| drop(w.people.in_turn("m").unwrap())));
            }
        });
    }

    #[tokio::test]
    async fn a_sound_that_is_gone_is_looked_for_only_once() {
        let dir = new_folder();
        let w = world_in(&dir);
        w.ear.ready.store(false, Ordering::SeqCst);
        let id = w.finished_talk().await.id;
        w.reported(&id).await;
        w.recordings.written().await;
        assert_eq!(w.recordings.for_later(), [&id[..]]);
        // "Show in Finder" leads to it.
        std::fs::remove_file(w.recordings.files(&id).sound.unwrap()).unwrap();
        let w = world_in(&dir);
        w.begin().await;
        until("the end of it", || w.recordings.for_later().is_empty() && !w.recordings.folder(&id).unwrap().exists()).await;
        assert!(w.meetings.get(&id).unwrap().people.is_empty());
    }

    #[tokio::test]
    async fn a_sound_that_is_not_kept_never_waits_for_the_model() {
        let w = world_in(&new_folder());
        w.settings.update(&json!({ "keepRecordings": false }), Origin::Local);
        w.ear.ready.store(false, Ordering::SeqCst);
        let id = w.finished_talk().await.id;
        w.reported(&id).await;
        w.recordings.written().await;
        assert!(!w.has_sound(&id) && w.recordings.for_later().is_empty());
        // It is there until people and report have ended when the model is here.
        w.ear.ready.store(true, Ordering::SeqCst);
        w.ear.waits();
        let id = w.finished_talk().await.id;
        w.reported(&id).await;
        w.recordings.written().await;
        assert!(w.has_sound(&id));
        w.ear.answers_now.add_permits(1);
        assert_eq!(text(&w.found(&id).await), TOLD);
        assert!(!w.has_sound(&id));
    }

    #[tokio::test]
    async fn what_a_crash_left_is_made_good_at_the_next_start() {
        for private in [false, true] {
            let server = TestServer::start(vec![Reply::Text("**TITLE:**\nThe offer")]);
            let dir = new_folder();
            let w = world_in(&dir);
            w.settings.update(&json!({ "autoAnswer": "off" }), Origin::Local);
            for slot in ["ownKey", "privateModel"] {
                w.set(slot, &server);
            }
            keep_local(&w.session, private);
            // Killed while the model listens, and once in the middle of the meeting.
            w.ear.waits();
            let stored = w.finished_talk().await.id;
            until("the model hears it", || w.ear.times_asked() == 1).await;
            w.talk().await;
            let cut_short = w.session.draft().unwrap().id;
            w.unfinished.save().unwrap();
            w.recordings.written().await;

            let next = world_in(&dir);
            next.begin().await;
            for id in [&stored, &cut_short] {
                until("the people", || !next.meetings.get(id).unwrap().people.is_empty()).await;
                assert_eq!(text(&next.found(id).await), TOLD);
            }
            // The report starts by itself and has the people, but that of a private meeting waits for the button.
            assert_eq!(server.requests().len(), if private { 0 } else { 2 });
            assert!(server.requests().iter().all(|request| request.contains("Speaker 2: Then we decide in May.")));
            // The user has named somebody before the mark was gone. Nothing is found once more.
            next.people.name(&stored, 0, "Ayşe").unwrap();
            std::fs::write(next.recordings.folder(&stored).unwrap().join("people.open"), "").unwrap();
            let last = world_in(&dir);
            last.begin().await;
            assert!(text(&last.found(&stored).await).starts_with("Ayşe: ") && last.ear.times_asked() == 0);
        }
    }

    #[tokio::test]
    async fn a_text_file_that_a_kill_has_left_without_the_people_gets_them_at_the_next_start() {
        let dir = new_folder();
        let w = world_in(&dir);
        w.ear.ready.store(false, Ordering::SeqCst);
        let id = w.finished_talk().await.id;
        // Killed between the archive and the file.
        w.meetings.update(&id, true, |m| drop(who_spoke::tell_apart(m, &two_people())));
        w.recordings.written().await;
        std::fs::write(w.recordings.folder(&id).unwrap().join("people.open"), "").unwrap();
        assert!(!w.text_file(&id).contains("Speaker 2"));
        let next = world_in(&dir);
        next.begin().await;
        next.found(&id).await;
        assert!(next.text_file(&id).contains("Speaker 2: Then we decide in May.") && next.ear.times_asked() == 0);
    }

    #[tokio::test]
    async fn on_its_way_out_the_app_leaves_it_to_the_next_start() {
        let w = world_in(&new_folder());
        w.ear.ready.store(false, Ordering::SeqCst); // so that the world's own hook does not begin
        let id = w.finished_talk().await.id;
        w.ear.ready.store(true, Ordering::SeqCst);
        w.people.after_meeting(&id, true);
        assert!(!w.people.is_finding(&id));
        w.people.after_meeting(&id, false);
        assert!(w.people.is_finding(&id));
        w.found(&id).await;

        // Or to the moment in which it stays after all, because the disk did not take the archive.
        w.meetings.update(&id, true, |m| m.people.clear());
        w.people.after_meeting(&id, true);
        w.people.stay();
        assert_eq!(text(&w.found(&id).await), TOLD);
        w.people.stay();
        assert!(!w.people.is_finding(&id), "once");
    }

    #[tokio::test]
    async fn a_sound_that_cannot_be_read_now_is_tried_again_at_the_next_start() {
        let dir = new_folder();
        let w = world_in(&dir);
        w.ear.ready.store(false, Ordering::SeqCst);
        let id = w.finished_talk().await.id;
        w.recordings.written().await;
        let sound = w.recordings.files(&id).sound.unwrap();
        let aside = sound.with_extension("aside.open");
        std::fs::rename(&sound, &aside).unwrap();
        // It is there, and nobody can read it.
        std::fs::create_dir(&sound).unwrap();
        w.ear.ready.store(true, Ordering::SeqCst);
        w.people.model_has_come();
        until("the first try", || crate::logger::lines().iter().any(|line| line.contains("cannot be heard"))).await;
        assert!(w.found(&id).await.people.is_empty() && w.ear.times_asked() == 0);
        std::fs::remove_dir(&sound).unwrap();
        std::fs::rename(&aside, &sound).unwrap();
        let next = world_in(&dir);
        next.begin().await;
        assert_eq!(text(&next.found(&id).await), TOLD);
    }

    #[tokio::test]
    async fn names_and_lines_that_the_user_mends_are_stored_and_the_text_file_follows() {
        let w = world_in(&new_folder());
        let id = w.finished_talk().await.id;
        let before = w.found(&id).await;
        w.people.name(&id, 0, "Ayşe").unwrap();
        assert!(w.text_file(&id).contains("Ayşe: I send the offer on Friday.\r\nSpeaker 2: Then"));
        w.people.assign(&id, 1, 1, To::Person(0)).unwrap();
        assert!(w.text_file(&id).contains("Ayşe: I send the offer on Friday. Then we decide in May.\r\n"));
        let m = w.meetings.get(&id).unwrap();
        assert_eq!((m.people.len(), m.updated_at), (1, before.updated_at), "the account hears nothing of names");
        w.meetings.update(&id, true, |m| m.people[0].confirmed = false);
        w.people.confirm(&id, 0, false).unwrap();
        assert!(w.text_file(&id).contains("Them: I send the offer on Friday. Then we decide in May.\r\n"));

        // What cannot be done says why, and changes nothing.
        let before = w.meetings.get(&id).unwrap();
        for refused in [w.people.name(&id, 0, "You"), w.people.name(&id, 9, "Ayşe"), w.people.confirm(&id, 0, true), w.people.assign(&id, 2, 2, To::New)] {
            assert!(refused.is_err());
        }
        assert_eq!(w.meetings.get(&id).unwrap(), before);
        assert_eq!(w.people.name("nobody", 0, "Ayşe"), Err("This meeting could not be found.".into()));
        // The other side of a practice is the app's own voice.
        w.meetings.save(Meeting { id: "p".into(), kind: Some("practice".into()), transcript: before.transcript.clone(), ..Default::default() }, true);
        assert!(w.people.assign("p", 0, 0, To::New).is_err());
    }

    #[tokio::test]
    async fn nobody_mends_or_deletes_a_meeting_while_its_people_are_found() {
        let w = world_in(&new_folder());
        w.ear.waits();
        let id = w.finished_talk().await.id;
        until("the model hears it", || w.ear.times_asked() == 1).await;
        let still = "Meetingly is still finding out who spoke. Try again when that is done.";
        assert_eq!(w.people.name(&id, 0, "Ayşe"), Err(still.into()));
        assert_eq!(w.people.assign(&id, 0, 0, To::New), Err(still.into()));
        assert_eq!(w.delete(&id).await, Err(still.into()));
        // One that disappears all the same does not come back.
        w.meetings.delete(&id);
        w.ear.answers_now.add_permits(1);
        until("the end", || !w.people.is_finding(&id)).await;
        assert!(w.meetings.list().is_empty());

        // And nobody begins with one that is being deleted.
        let id = { w.ear.ready.store(false, Ordering::SeqCst); w.finished_talk().await.id };
        w.reported(&id).await;
        w.found(&id).await;
        w.ear.ready.store(true, Ordering::SeqCst);
        let deletion = w.deletion();
        let mut deleting = Box::pin(deletion.delete(&id));
        let held = w.recordings.held();
        assert!(futures_util::poll!(deleting.as_mut()).is_pending());
        w.people.after_meeting(&id, false);
        assert!(!w.people.is_finding(&id));
        drop(held);
        assert_eq!(deleting.await, Ok(None));
        w.people.model_has_come();
        w.recordings.written().await;
        assert_eq!((w.meetings.list().len(), w.ear.times_asked()), (0, 1));
    }

    #[tokio::test]
    async fn the_page_hears_when_somebody_is_found_and_when_not() {
        let w = world_in(&new_folder());
        let told = Arc::new(Mutex::new(vec![]));
        let (log, people) = (told.clone(), Arc::downgrade(&w.people));
        w.people.events.on("changed", move |_| log.lock().unwrap().push(people.upgrade().unwrap().finding.borrow().len()));
        w.ear.answers.lock().unwrap().extend([Err("too strange".into()), Err("too strange".into())]);
        let id = w.finished_talk().await.id;
        w.found(&id).await;
        until("the end", || told.lock().unwrap().len() == 2).await;
        assert_eq!(*told.lock().unwrap(), [1, 0]);
    }
}
