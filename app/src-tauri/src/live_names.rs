//! Who of the saved people (saved_people.rs) speaks, while the meeting goes on. The engine hands on what a finished sentence
//! of the other side sounds like, and a name that is found is a guess about that sentence. Nothing waits for it: neither
//! the sentence, nor an answer, nor Finish. After the meeting the voices of the whole sound have the last word (people.rs),
//! and nothing of this is kept.
//!
//! What a sentence sounds like is forgotten as soon as it is compared. An ear that fails or is too slow is not asked again
//! until the next session, and only the log says so.

use crate::asr::history::SAMPLES_PER_MS;
use crate::people_worker::Ear;
use crate::saved_people::{best, Match, SavedPeople, LIVE};
use crate::transcription::Voice;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A shorter sentence says too little about a voice (docs/turkish-speakers.md).
const LONG_ENOUGH: usize = 1000 * SAMPLES_PER_MS;
/// A sentence that is cut by its sound has 0.25 s of it before and after the speech. Another one can have seconds of silence
/// around a single word, so the speech is measured too, in ms.
const LEAST_SPEECH: f64 = 500.0;
/// For one sentence. Half of them take less than 0.06 s, and a worker that has to start needs a second more.
const PATIENCE: Duration = Duration::from_secs(5);
/// A name that comes later than this helps nobody, and an ear that is slow each time would let the sentences pile up.
const LATE: Duration = Duration::from_secs(10);

pub struct LiveNames {
    /// Not the one of people.rs, which can be busy with the meeting before this one.
    ear: Arc<dyn Ear>,
    saved: Arc<SavedPeople>,
    patience: Duration,
    /// How long a sentence waits for its turn at most.
    late: Duration,
    /// One sentence after the other.
    turn: tokio::sync::Mutex<()>,
    /// The session in which the ear has failed.
    gave_up: AtomicU64,
}

impl LiveNames {
    pub fn new(ear: Arc<dyn Ear>, saved: Arc<SavedPeople>) -> LiveNames {
        LiveNames::with_patience(ear, saved, PATIENCE, LATE)
    }

    pub(crate) fn with_patience(ear: Arc<dyn Ear>, saved: Arc<SavedPeople>, patience: Duration, late: Duration) -> LiveNames {
        LiveNames { ear, saved, patience, late, turn: Default::default(), gave_up: Default::default() }
    }

    /// Whether an engine that starts now should hand on what the other side sounds like.
    pub fn is_wanted(&self) -> bool {
        self.saved.is_anybody() && self.ear.is_ready()
    }

    /// The name of a saved person now. It never waits.
    pub fn name_of(&self, saved: &str) -> Option<String> {
        self.saved.name_of(saved)
    }

    /// `changed` is told when somebody was forgotten or has another name.
    pub fn on_change(&self, changed: impl Fn() + Send + Sync + 'static) {
        self.saved.events.on("changed", move |_| changed());
    }

    /// The id of the saved person who says this. None when it is none of the saved people, or not certain enough, and when the
    /// session no longer `goes_on` by the time it is this sentence's turn.
    pub async fn who_is(&self, session: u64, voice: Voice, goes_on: impl Fn() -> bool) -> Option<String> {
        if voice.sound.len() < LONG_ENOUGH || voice.to - voice.from < LEAST_SPEECH {
            return None;
        }
        let came = Instant::now();
        let _in_turn = self.turn.lock().await;
        if came.elapsed() > self.late || !goes_on() || self.gave_up.load(Ordering::SeqCst) == session {
            return None;
        }
        if self.saved.all().is_empty() {
            return None;
        }
        let print = match tokio::time::timeout(self.patience, self.hear(voice.sound)).await {
            Ok(Ok(print)) => print?,
            failed => {
                let why = failed.map_or_else(|_| "no answer in time".into(), |heard| heard.err().unwrap_or_default());
                crate::warn!("people", "no more names during this meeting: {why}");
                self.gave_up.store(session, Ordering::SeqCst);
                return None;
            }
        };
        // Only now, because somebody can have been forgotten meanwhile.
        match best(&self.saved.all(), &print, LIVE) {
            Match::One(person) => Some(person.id.clone()),
            _ => None,
        }
    }

    /// The worker crashes now and then, for no reason that is known, so it is asked a second time.
    async fn hear(&self, sound: Vec<f32>) -> Result<Option<Vec<f32>>, String> {
        match self.ear.print(sound.clone()).await {
            Err(_) => self.ear.print(sound).await,
            heard => heard,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::people::tests::{a_voice, another_voice, FakeEar};
    use crate::privacy_tests::{new_folder, world_in, World};
    use crate::saved_people::tests::KEY;
    use crate::session::tests::until;
    use crate::settings::Origin;
    use crate::test_dir::test_dir;
    use crate::test_server::{Reply, TestServer};
    use serde_json::{json, Value};
    use std::sync::Mutex;

    /// A sentence of so many ms, of which the speech takes so many.
    fn sentence(ms: usize, speech: f64) -> Voice {
        Voice { from: 1000.0, to: 1000.0 + speech, sound: vec![0.1; ms * 16] }
    }

    fn names(patience: Duration, late: Duration) -> (LiveNames, Arc<FakeEar>, Arc<SavedPeople>) {
        let ear = FakeEar::new(true);
        let saved = Arc::new(SavedPeople::new(test_dir("live-names").join("people.json"), KEY));
        (LiveNames::with_patience(ear.clone(), saved.clone(), patience, late), ear, saved)
    }

    #[tokio::test]
    async fn a_sentence_of_a_second_is_compared_when_somebody_is_saved() {
        let (names, ear, saved) = names(PATIENCE, LATE);
        let who = async |ms, speech| names.who_is(1, sentence(ms, speech), || true).await.and_then(|id| names.name_of(&id));
        assert!(!names.is_wanted());
        assert_eq!(who(3000, 2500.0).await, None);
        assert!(ear.alone.lock().unwrap().is_empty(), "nobody is saved, so nobody listens");

        let id = saved.save("Ayşe", a_voice()).unwrap();
        assert!(names.is_wanted());
        assert_eq!([who(3000, 2500.0).await, who(1000, 500.0).await], [Some("Ayşe".into()), Some("Ayşe".into())]);
        assert_eq!([who(999, 500.0).await, who(4000, 499.0).await], [None, None], "a word with silence around it is as short");
        assert_eq!(ear.alone.lock().unwrap().len(), 2);
        // Somebody else, and nobody at all.
        ear.prints.lock().unwrap().extend([Ok(Some(another_voice())), Ok(None)]);
        assert_eq!([who(3000, 2500.0).await, who(3000, 2500.0).await, who(3000, 2500.0).await], [None, None, Some("Ayşe".into())]);

        ear.ready.store(false, Ordering::SeqCst);
        assert!(!names.is_wanted(), "without the model nobody can be recognised");
        ear.ready.store(true, Ordering::SeqCst);
        saved.forget(&id).unwrap();
        assert_eq!((names.is_wanted(), who(3000, 2500.0).await, ear.alone.lock().unwrap().len()), (false, None, 5));
    }

    #[tokio::test]
    async fn whoever_is_forgotten_while_the_ear_listens_is_not_named() {
        let (names, ear, saved) = names(PATIENCE, LATE);
        let id = saved.save("Ayşe", a_voice()).unwrap();
        ear.answers_now.forget_permits(1000);
        let forget = async {
            until("the ear", || ear.alone.lock().unwrap().len() == 1).await;
            saved.forget(&id).unwrap();
            ear.answers_now.add_permits(1);
        };
        assert_eq!(tokio::join!(names.who_is(1, sentence(3000, 2500.0), || true), forget).0, None);
    }

    #[tokio::test]
    async fn an_ear_that_fails_or_is_slow_is_given_up_until_the_next_session() {
        let (names, ear, saved) = names(Duration::from_millis(200), LATE);
        saved.save("Ayşe", a_voice()).unwrap();
        let who = async |session| names.who_is(session, sentence(3000, 2500.0), || true).await.and_then(|id| names.name_of(&id));
        // It crashes now and then, so once is no reason.
        ear.prints.lock().unwrap().push_back(Err("the worker has stopped".into()));
        assert_eq!(who(1).await, Some("Ayşe".into()));
        ear.prints.lock().unwrap().extend([Err("the worker has stopped".into()), Err("no answer".into())]);
        assert_eq!([who(1).await, who(1).await], [None, None]);
        assert_eq!(ear.alone.lock().unwrap().len(), 4);
        assert_eq!(who(2).await, Some("Ayşe".into()));

        ear.answers_now.forget_permits(1000);
        assert_eq!(who(2).await, None);
        ear.answers_now.add_permits(1000);
        assert_eq!([who(2).await, who(3).await], [None, Some("Ayşe".into())]);
    }

    #[tokio::test]
    async fn a_sentence_that_has_waited_too_long_for_its_turn_is_left_out() {
        let (names, ear, saved) = names(PATIENCE, Duration::from_millis(100));
        saved.save("Ayşe", a_voice()).unwrap();
        ear.answers_now.forget_permits(1000);
        let who = || names.who_is(1, sentence(3000, 2500.0), || true);
        let slow = async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            ear.answers_now.add_permits(1000);
        };
        let (first, second, ()) = tokio::join!(who(), who(), slow);
        assert_eq!((first.is_some(), second, ear.alone.lock().unwrap().len()), (true, None, 1));
        assert!(who().await.is_some(), "the ear is not given up for that");
    }

    #[tokio::test]
    async fn an_engine_hands_on_voices_only_when_somebody_can_be_recognised() {
        let w = world_in(&new_folder());
        let is_asked = async |practice: bool| {
            if practice { w.session.start_practice().await.unwrap() } else { drop(w.session.start().await.unwrap()) }
            let voices = w.engine().voices;
            if practice { w.session.end_practice() } else { drop(w.session.cancel()) }
            voices
        };
        assert!(!is_asked(false).await, "nobody is saved");
        let id = w.saved.save("Ayşe", a_voice()).unwrap();
        assert!(is_asked(false).await);
        assert!(!is_asked(true).await, "the other side of a practice is the app");
        w.live_ear.ready.store(false, Ordering::SeqCst);
        assert!(!is_asked(false).await, "without the model");
        w.live_ear.ready.store(true, Ordering::SeqCst);
        w.saved.forget(&id).unwrap();
        assert!(!is_asked(false).await);
    }

    #[tokio::test]
    async fn whoever_is_forgotten_in_the_middle_of_a_meeting_has_no_name_from_then_on() {
        let w = world();
        let elif = w.saved.save("Elif", another_voice()).unwrap();
        let told = told(&w);
        w.live_ear.prints.lock().unwrap().extend([Ok(Some(a_voice())), Ok(Some(another_voice()))]);
        w.session.start().await.unwrap();
        w.session.send_audio(&[1; 12 * 64_000]);
        for (n, from, words) in [(1, 0.0, "I send the offer on Friday."), (2, 4000.0, "Then we decide in May.")] {
            w.sounds_like(from, from + 3000.0);
            w.hear_between(words, "them", from, from + 3000.0);
            until("the name", || told.lock().unwrap().len() == n).await;
        }
        // The next sentence is with the ear when she is forgotten.
        w.live_ear.answers_now.forget_permits(1000);
        w.sounds_like(8000.0, 11_000.0);
        w.hear_between("The price stays.", "them", 8000.0, 11_000.0);
        until("the ear", || w.live_ear.alone.lock().unwrap().len() == 3).await;
        w.saved.rename(&elif, "Elif Şahin", None).unwrap();
        let ayse = w.saved.all()[0].id.clone();
        w.people.forget(Some(&ayse)).unwrap();
        assert_eq!(told.lock().unwrap()[2..], [json!({ "seg": 1, "from": 4000.0, "name": "Elif Şahin?" }), json!({ "seg": 0, "from": 0.0, "name": null })]);
        w.live_ear.answers_now.add_permits(1);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(told.lock().unwrap().len(), 4);
        assert_eq!(w.recent(), "Them: I send the offer on Friday.\nThem (Elif Şahin): Then we decide in May.\nThem: The price stays.");
        w.people.forget(None).unwrap();
        assert!(!w.recent().contains("Elif") && !w.session.transcript().contains("Elif"));
    }

    fn world() -> World {
        let w = world_in(&new_folder());
        w.settings.update(&json!({ "autoAnswer": "off" }), Origin::Local);
        w.saved.save("Ayşe", a_voice()).unwrap();
        w
    }

    /// What the page is told of names.
    fn told(w: &World) -> Arc<Mutex<Vec<Value>>> {
        let told = Arc::new(Mutex::new(vec![]));
        let log = told.clone();
        w.session.events.on("named", move |e| log.lock().unwrap().push(e.clone()));
        told
    }

    impl World {
        fn recent(&self) -> String {
            crate::chat::SessionView::recent_transcript(&*self.session, 5, 0)
        }
    }

    #[tokio::test]
    async fn a_name_follows_its_sentence_and_goes_along_with_requests() {
        let server = TestServer::start(vec![Reply::Text("Yes.")]);
        let w = world();
        w.set("ownKey", &server);
        let told = told(&w);
        w.live_ear.answers_now.forget_permits(1000);
        w.live_ear.prints.lock().unwrap().extend([Ok(Some(a_voice())), Ok(Some(another_voice())), Ok(Some(a_voice()))]);
        w.session.start().await.unwrap();
        w.session.send_audio(&[1; 12 * 64_000]);
        w.sounds_like(0.0, 3000.0);
        until("the ear", || w.live_ear.alone.lock().unwrap().len() == 1).await;
        w.hear_between("I send the offer on Friday.", "them", 0.0, 3000.0);
        w.hear_between("Fine with me.", "you", 3000.0, 4000.0);
        w.sounds_like(4000.0, 7000.0);
        w.hear_between("Then we decide in May.", "them", 4000.0, 7000.0);
        let before = "Them: I send the offer on Friday.\nYou: Fine with me.\nThem: Then we decide in May.";
        assert_eq!((w.recent().as_str(), told.lock().unwrap().len()), (before, 0), "the sentences are there without it");

        w.live_ear.answers_now.add_permits(2);
        until("the name", || w.live_ear.alone.lock().unwrap().len() == 2 && told.lock().unwrap().len() == 1).await;
        assert_eq!(*told.lock().unwrap(), [json!({ "seg": 0, "from": 0.0, "name": "Ayşe?" })]);
        assert_eq!(w.recent(), "Them (Ayşe): I send the offer on Friday.\nYou: Fine with me.\nThem: Then we decide in May.");
        assert_eq!(w.session.transcript(), "Ayşe?: I send the offer on Friday.\nYou: Fine with me.\nThem: Then we decide in May.");
        // The second model can still write a sentence whose voice is known already.
        w.live_ear.answers_now.add_permits(1);
        w.sounds_like(8000.0, 11_000.0);
        until("the third one", || w.live_ear.alone.lock().unwrap().len() == 3).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(told.lock().unwrap().len(), 1);
        w.hear_between("The price stays.", "them", 8000.0, 11_000.0);
        assert_eq!(told.lock().unwrap()[1..], [json!({ "seg": 3, "from": 8000.0, "name": "Ayşe?" })]);
        w.ask(&server, "Who sends the offer?").await;
        let request = &server.requests()[0];
        assert!(request.contains("Them (Ayşe): I send the offer on Friday.") && request.contains("Them: Then we decide in May.\\nThem (Ayşe): The price stays."), "{request}");
    }

    #[tokio::test]
    async fn after_finish_the_whole_meeting_has_the_last_word() {
        for heard in [true, false] {
            let w = world();
            if !heard {
                w.ear.answers.lock().unwrap().extend([Err("the worker has stopped".into()), Err("no answer".into())]);
            }
            let told = told(&w);
            w.session.start().await.unwrap();
            w.session.send_audio(&[1; 3 * 64_000]);
            w.sounds_like(0.0, 1000.0);
            w.hear_between("I send the offer on Friday.", "them", 0.0, 1000.0);
            until("the name", || told.lock().unwrap().len() == 1).await;
            w.live_ear.answers_now.forget_permits(1000);
            w.sounds_like(1000.0, 2000.0);
            w.hear_between("Then we decide in May.", "them", 1000.0, 2000.0);
            until("the ear", || w.live_ear.alone.lock().unwrap().len() == 2).await;

            let began = std::time::Instant::now();
            let id = w.session.finish().await.unwrap().id;
            assert!(began.elapsed() < Duration::from_secs(2), "Finish waits for no name");
            w.live_ear.answers_now.add_permits(1);
            until("the people", || !w.people.is_finding(&id)).await;
            tokio::time::sleep(Duration::from_millis(100)).await;
            let m = w.meetings.get(&id).unwrap();
            assert_eq!((told.lock().unwrap().len(), w.session.transcript().contains("Ayşe")), (1, false));
            // `two_people` are both like the saved one in this world, and without them nobody has a name.
            assert_eq!(m.people.iter().filter(|p| p.name.is_some() && !p.confirmed).count(), if heard { 2 } else { 0 });
            assert!(!m.full_transcript_text.contains("Ayşe"));
            assert_eq!(w.saved.all()[0].meetings(), 1, "nothing of a sentence is kept");
        }
    }

    #[tokio::test]
    async fn a_name_of_the_running_meeting_gets_into_no_report() {
        let server = TestServer::start(vec![Reply::Text("**TITLE:**\nThe offer\n\n**ACTION ITEMS:**\n- Them: send the offer on Friday [1]")]);
        let w = world();
        w.set("ownKey", &server);
        // Nobody is told apart after the meeting, so nobody has a name any more.
        w.ear.answers.lock().unwrap().extend([Err("the worker has stopped".into()), Err("no answer".into())]);
        w.session.start().await.unwrap();
        w.session.send_audio(&[1; 3 * 64_000]);
        w.sounds_like(0.0, 1000.0);
        w.hear_between("I send the offer on Friday.", "them", 0.0, 1000.0);
        until("the name", || w.recent().contains("Them (Ayşe)")).await;
        let id = w.session.finish().await.unwrap().id;
        until("the report", || !w.people.is_finding(&id) && !w.reports.is_running(&id)).await;
        let m = w.meetings.get(&id).unwrap();
        let report = m.summary.as_ref().unwrap();
        assert!(server.requests()[0].contains("[1] Them: I send the offer on Friday."), "{}", server.requests()[0]);
        assert_eq!((&report["owners"], &report["evidence"]["actionItems"][0]["places"][0]["from"]), (&json!(["Them"]), &json!(0.0)));
        assert!(!server.requests()[0].contains("Ayşe") && !serde_json::to_string(&m).unwrap().contains("Ayşe"));
    }

    #[tokio::test]
    async fn a_practice_and_a_discarded_session_have_no_names() {
        let w = world();
        w.session.start_practice().await.unwrap();
        w.session.send_audio(&[1; 3 * 64_000]);
        w.sounds_like(0.0, 2000.0);
        w.hear_between("Why do you want to lead this team?", "them", 0.0, 2000.0);
        w.session.end_practice();
        // A name of the session before finds no sentence in the next one, which begins at the same place.
        let told = told(&w);
        w.live_ear.answers_now.forget_permits(1000);
        w.session.start().await.unwrap();
        w.session.send_audio(&[1; 3 * 64_000]);
        w.sounds_like(0.0, 2000.0);
        until("the ear", || !w.live_ear.alone.lock().unwrap().is_empty()).await;
        w.session.cancel();
        w.session.start().await.unwrap();
        w.session.send_audio(&[1; 3 * 64_000]);
        w.hear_between("Hello.", "them", 0.0, 2000.0);
        w.live_ear.answers_now.add_permits(1);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!((w.live_ear.alone.lock().unwrap().len(), told.lock().unwrap().len(), w.recent()), (1, 0, "Them: Hello.".into()));
    }
}
