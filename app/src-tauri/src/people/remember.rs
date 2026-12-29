//! The saved people (saved_people.rs) and a stored meeting. The user ticks "Remember this voice", or says that the name of a
//! recognised voice is right, and only then the voice is made from the kept sound: of the sentences that are this person's
//! now and in which nobody else speaks. Until then nobody has it, and it is on no disk.

use super::{still_finding, People};
use crate::asr::history::SAMPLES_PER_MS;
use crate::i18n::t;
use crate::meetings::Person;
use crate::saved_people::SavedPerson;
use crate::speakers::is_same_name;
use crate::who_spoke::{self, Clip};
use serde_json::{json, Value};
use std::sync::{Arc, PoisonError};

/// Less of a voice alone is too little, in ms.
const LEAST: f64 = 10_000.0;
/// More of it makes the voice no better (docs/turkish-speakers.md).
const ENOUGH: f64 = 120_000.0;

/// Somebody in a meeting, as they were when the user asked for something.
#[derive(PartialEq)]
struct Asked {
    person: Person,
    sentences: Vec<Clip>,
}

/// The sound of these sentences, one after the other. When there is more than enough, only the longest ones.
pub(crate) fn sound_of(sound: &[f32], sentences: &[Clip]) -> Vec<f32> {
    let mut chosen = sentences.to_vec();
    chosen.sort_by(|a, b| (b.to - b.from).total_cmp(&(a.to - a.from)));
    let mut ms = 0.0;
    chosen.retain(|s| {
        let more = ms < ENOUGH;
        ms += s.to - s.from;
        more
    });
    chosen.sort_by(|a, b| a.from.total_cmp(&b.from));
    let sample = |ms: f64| ((ms * SAMPLES_PER_MS as f64) as usize).min(sound.len());
    chosen.iter().flat_map(|s| &sound[sample(s.from)..sample(s.to)]).copied().collect()
}

impl People {
    /// The user wants the voice of somebody who has a name to be recognised in later meetings. "No" takes that back, as long
    /// as the voice is from this meeting alone.
    pub async fn remember(&self, id: &str, speaker: i64, yes: bool) -> Result<(), String> {
        let asked = self.asked(id, speaker)?;
        let saved = self.saved_as(&asked.person);
        if !yes {
            let Some(saved) = saved else { return Ok(()) };
            if saved.meetings > 1 || !asked.person.voice_saved {
                return Err(t("This voice is from other meetings too. You can forget it in Settings."));
            }
            return self.forget(Some(&saved.id));
        }
        let Some(name) = asked.person.name.as_deref().filter(|_| asked.person.confirmed) else {
            return Err(t("Enter the name first, or say that it is right."));
        };
        if saved.is_some() && asked.person.voice_saved {
            return Ok(());
        }
        let print = self.voice_of(id, &asked.sentences).await?;
        self.keep(id, speaker, &asked, || self.saved.remember(name, print))
    }

    /// The user has just said that names are right. The voices of those who are saved become more certain with this meeting,
    /// when its sound is there. In the background, because the names are right with or without it.
    pub(super) fn learn(self: &Arc<Self>, id: &str) {
        let (me, id) = (self.clone(), id.to_string());
        tauri::async_runtime::spawn(async move {
            for speaker in me.people_of(&id).into_iter().filter(|p| p.confirmed && !p.voice_saved && me.saved_as(p).is_some()).map(|p| p.speaker) {
                if let Err(why) = me.learn_from(&id, speaker).await {
                    crate::info!("people", "a voice stays as it was: {why}");
                }
            }
        });
    }

    async fn learn_from(&self, id: &str, speaker: i64) -> Result<(), String> {
        let asked = self.asked(id, speaker)?;
        let Some(saved) = self.saved_as(&asked.person) else { return Ok(()) };
        let print = self.voice_of(id, &asked.sentences).await?;
        self.keep(id, speaker, &asked, || self.saved.add(&saved.id, &print).map(|_| saved.id.clone()))
    }

    fn people_of(&self, id: &str) -> Vec<Person> {
        self.meetings.read(|all| all.iter().find(|m| m.id == id).map(|m| m.people.clone())).unwrap_or_default()
    }

    /// Nobody opens the saved voices for somebody who has nothing to do with them.
    fn saved_as(&self, person: &Person) -> Option<SavedPerson> {
        let id = person.person_id.as_ref()?;
        self.saved.all().iter().find(|saved| saved.id == *id).cloned()
    }

    fn asked(&self, id: &str, speaker: i64) -> Result<Asked, String> {
        if self.is_finding(id) {
            return Err(still_finding());
        }
        self.meetings.read(|all| {
            // The other side of a practice is the app itself.
            let m = all.iter().find(|m| m.id == id && !m.is_practice()).ok_or_else(|| t("This meeting could not be found."))?;
            let person = m.people.iter().find(|p| p.speaker == speaker).ok_or_else(|| t("This person is no longer in the meeting."))?;
            Ok(Asked { person: person.clone(), sentences: who_spoke::alone(m, speaker) })
        })
    }

    /// An error says to the user why there is no voice to save.
    async fn voice_of(&self, id: &str, sentences: &[Clip]) -> Result<Vec<f32>, String> {
        if self.recordings.files(id).sound.is_none() {
            return Err(t("The recording of this meeting is not there, and without it a voice cannot be remembered."));
        }
        if sentences.iter().map(|s| s.to - s.from).sum::<f64>() < LEAST {
            return Err(t("There is too little of this voice alone in the recording. At least 10 seconds are needed."));
        }
        if !self.ear.is_ready() {
            return Err(t("The model that tells people apart is not here."));
        }
        let not_heard = || t("The voice could not be heard in the recording.");
        let sound = self.recordings.other_side(id).await.map_err(|e| {
            crate::warn!("people", "the sound of a voice cannot be read: {e}");
            not_heard()
        })?;
        let theirs = sound_of(&sound, sentences);
        drop(sound);
        // A second time, because the worker crashes now and then.
        for _ in 0..2 {
            match self.ear.print(theirs.clone()).await {
                Ok(Some(print)) => return Ok(print),
                Ok(None) => break,
                Err(e) => crate::warn!("people", "a voice was not heard: {e}"),
            }
        }
        Err(not_heard())
    }

    /// Saves what was heard, and the link to it, unless the meeting was deleted or this person is another one by now.
    fn keep(&self, id: &str, speaker: i64, asked: &Asked, save: impl FnOnce() -> Result<String, String>) -> Result<(), String> {
        let _in_turn = self.mending.lock().unwrap_or_else(PoisonError::into_inner);
        let _claim = self.claims.claim(id).ok_or_else(still_finding)?;
        if self.asked(id, speaker)? != *asked {
            return Err(t("This person has changed in the meantime. Try again."));
        }
        let saved = save()?;
        self.meetings.update(id, true, |m| drop(who_spoke::link(m, speaker, Some(saved))));
        Ok(())
    }

    /// Nothing of this saved person's voice is left after that, or with None of anybody's. The names in the meetings stay.
    pub fn forget(&self, saved: Option<&str>) -> Result<(), String> {
        let _in_turn = self.mending.lock().unwrap_or_else(PoisonError::into_inner);
        match saved {
            Some(id) => self.saved.forget(id)?,
            None => self.saved.forget_all()?,
        }
        self.meetings.update_all(true, |m| who_spoke::forget(m, saved));
        Ok(())
    }

    /// Who of the saved people was offered for this voice under this name.
    pub(super) fn chosen(&self, id: &str, speaker: i64, name: &str) -> Option<SavedPerson> {
        let person = self.people_of(id).into_iter().find(|p| p.speaker == speaker && !p.offered.is_empty())?;
        self.saved.all().iter().find(|saved| person.offered.contains(&saved.id) && is_same_name(&saved.name, name.trim())).cloned()
    }

    /// What `archive::view` does not know of the people: whose voice is saved, and who they can be.
    pub fn add_saved(&self, id: &str, view: &mut Value) {
        for person in self.people_of(id).iter().filter(|p| p.person_id.is_some() || !p.offered.is_empty()) {
            let Some(shown) = view["people"].as_array_mut().and_then(|all| all.iter_mut().find(|p| p["speaker"] == person.speaker)) else { continue };
            shown["remembered"] = json!(self.saved_as(person).is_some());
            let all = self.saved.all();
            shown["offered"] = person.offered.iter().filter_map(|id| all.iter().find(|saved| saved.id == *id)).map(|saved| json!(saved.name)).collect();
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::meetings::Meeting;
    use crate::people::tests::{a_voice, another_voice};
    use crate::people_worker::{Turn, Voices};
    use crate::privacy_tests::{new_folder, world_in, World};
    use crate::recordings::What;
    use crate::session::tests::until;
    use crate::settings::Origin;
    use crate::test_server::{Reply, TestServer};
    use crate::who_spoke::To;
    use std::sync::atomic::Ordering;

    /// Like `a_voice` by 0.8.
    fn a_similar_voice() -> Vec<f32> {
        a_voice().iter().zip(another_voice()).map(|(a, b)| a * 0.8 + b * 0.6).collect()
    }

    impl World {
        /// Forty seconds, in which every second has a loudness of its own. The first person on the other side speaks until 12
        /// s and from 26 to 32, the second one from 12 to 24, with a word of the first one at the end of a third sentence.
        pub(crate) async fn long_talk(&self, first: Vec<f32>, second: Vec<f32>) -> Meeting {
            self.session.start().await.unwrap();
            for second in 1..=40i16 {
                self.session.send_audio(&[[0, second]; 16_000].concat().iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<_>>());
            }
            self.hear_between("I send the offer on Friday.", "them", 0.0, 12_000.0);
            self.hear_between("Then we decide in May.", "them", 12_000.0, 24_000.0);
            self.hear_between("Fine with me.", "you", 24_000.0, 25_000.0);
            self.hear_between("And the price stays.", "them", 26_000.0, 32_000.0);
            self.hear_between("As it was, yes.", "them", 32_000.0, 36_000.0);
            let turn = |from: f64, to: f64, voice| Turn { from: from * 1000.0, to: to * 1000.0, voice };
            let turns = vec![turn(0.0, 12.0, 0), turn(12.0, 24.0, 1), turn(26.0, 32.0, 0), turn(32.0, 35.5, 1), turn(35.5, 36.0, 0)];
            self.ear.answers.lock().unwrap().push_back(Ok(Voices { turns, prints: vec![first, second] }));
            let id = self.session.finish().await.unwrap().id;
            until("the people and the report", || !self.people.is_finding(&id) && !self.reports.is_running(&id)).await;
            self.recordings.written().await;
            self.meetings.get(&id).unwrap()
        }

        /// In which `a_voice` is Ayşe's, and is remembered.
        async fn talk_with_ayse(&self) -> Meeting {
            let id = self.long_talk(a_voice(), another_voice()).await.id;
            self.people.name(&id, 0, "Ayşe").unwrap();
            self.people.remember(&id, 0, true).await.unwrap();
            self.meetings.get(&id).unwrap()
        }

        /// (name, how many meetings) of everybody who is saved.
        fn everybody(&self) -> Vec<(String, u32)> {
            self.saved.all().iter().map(|p| (p.name.clone(), p.meetings)).collect()
        }

        fn view(&self, id: &str) -> Value {
            let mut view = self.meetings.read(|all| crate::archive::view(all.iter().find(|m| m.id == id).unwrap()));
            self.people.add_saved(id, &mut view);
            view
        }

        /// The seconds that somebody was heard in, in their order.
        fn seconds_heard(&self) -> Vec<i32> {
            let mut seconds: Vec<i32> = self.ear.alone.lock().unwrap().last().unwrap().iter().map(|x| (x * 32_768.0).round() as i32).collect();
            seconds.dedup();
            seconds
        }
    }

    fn world() -> World {
        let w = world_in(&new_folder());
        w.settings.update(&json!({ "autoAnswer": "off" }), Origin::Local);
        w
    }

    fn ayse(meetings: u32) -> Vec<(String, u32)> {
        vec![("Ayşe".into(), meetings)]
    }

    #[tokio::test]
    async fn a_voice_is_made_of_the_persons_own_sentences_when_the_user_asks_for_it_and_not_before() {
        let w = world();
        let id = w.long_talk(a_voice(), another_voice()).await.id;
        w.people.name(&id, 0, "Ayşe").unwrap();
        assert!(w.ear.alone.lock().unwrap().is_empty() && !w.saved.is_anybody(), "a name alone saves nothing");
        assert_eq!(w.view(&id)["people"][0]["remembered"], false);

        w.people.remember(&id, 0, true).await.unwrap();
        assert_eq!(w.seconds_heard(), (1..=12).chain(27..=32).collect::<Vec<_>>());
        let p = w.meetings.get(&id).unwrap().people[0].clone();
        assert_eq!((w.everybody(), p.person_id.as_ref(), p.voice_saved), (ayse(1), Some(&w.saved.all()[0].id), true));
        assert_eq!((&w.view(&id)["people"][0]["remembered"], &w.view(&id)["people"][1]["remembered"]), (&json!(true), &json!(false)));
        // Twice is once.
        w.people.remember(&id, 0, true).await.unwrap();
        assert_eq!((w.everybody(), w.ear.alone.lock().unwrap().len()), (ayse(1), 1));

        // The numbers of the voices are of no use after the user has mended the lines.
        w.people.assign(&id, 3, 3, To::Person(1)).unwrap();
        w.people.assign(&id, 4, 4, To::Person(0)).unwrap();
        w.people.name(&id, 1, "Mehmet").unwrap();
        w.people.remember(&id, 1, true).await.unwrap();
        assert_eq!(w.seconds_heard(), (13..=24).chain(27..=32).collect::<Vec<_>>());
    }

    #[test]
    fn of_a_voice_that_speaks_long_the_longest_sentences_are_enough() {
        let sound: Vec<f32> = (0..400).flat_map(|second| vec![second as f32; 16_000]).collect();
        let at = |from: f64, to: f64| Clip { from: from * 1000.0, to: to * 1000.0 };
        let seconds = |sentences: &[Clip]| {
            let mut heard = sound_of(&sound, sentences);
            let length = heard.len() / 16_000;
            heard.dedup();
            (length, heard.first().copied(), heard.last().copied())
        };
        assert_eq!(seconds(&[at(5.0, 8.0), at(10.0, 20.0)]), (13, Some(5.0), Some(19.0)));
        let long = [at(0.0, 5.0), at(10.0, 90.0), at(100.0, 102.0), at(200.0, 260.0), at(300.0, 350.0)];
        assert_eq!(seconds(&long), (140, Some(10.0), Some(259.0)), "in the order in which they were said");
        // The transcript can end after the sound.
        assert_eq!(seconds(&[at(395.0, 410.0), at(420.0, 430.0)]), (5, Some(395.0), Some(399.0)));
    }

    #[tokio::test]
    async fn a_saved_person_is_a_guess_in_the_next_meeting_and_nobody_else_is_kept() {
        let server = TestServer::start(vec![Reply::Text("**TITLE:**\nThe offer")]);
        let w = world();
        w.set("ownKey", &server);
        w.talk_with_ayse().await;
        let file = |w: &World| std::fs::read(w.saved_file()).unwrap();
        let before = file(&w);
        // She speaks second this time, and the first one is a stranger.
        let m = w.long_talk(another_voice(), a_voice()).await;
        assert_eq!(m.people, [Person::default(), Person { speaker: 1, name: Some("Ayşe".into()), person_id: Some(w.saved.all()[0].id.clone()), ..Default::default() }]);
        assert!(server.requests().last().unwrap().contains("Speaker 1: I send the offer on Friday.\\nAyşe: Then we decide in May."));
        let text = std::fs::read_to_string(m.text_file.unwrap().path).unwrap();
        assert!(text.contains("Ayşe?: Then we decide in May.\r\n"), "{text}");
        assert_eq!((w.everybody(), file(&w)), (ayse(1), before), "a guess teaches nothing");
        let view = w.view(&m.id);
        assert_eq!((&view["namesOpen"], &view["people"][1]["remembered"], &view["people"][1]["offered"]), (&json!(true), &json!(true), &json!([])));
    }

    #[tokio::test]
    async fn a_right_guess_makes_the_voice_more_certain_and_a_wrong_one_is_not_made_again() {
        let w = world();
        w.talk_with_ayse().await;
        // The name is right, by a press or typed once more.
        for (n, typed) in [(2, false), (3, true)] {
            let id = w.long_talk(a_voice(), another_voice()).await.id;
            if typed { w.people.name(&id, 0, "ayşe").unwrap() } else { w.people.confirm(&id, 0, true).unwrap() }
            assert!(w.meetings.get(&id).unwrap().people[0].confirmed);
            until("the voice", || w.everybody() == ayse(n) && w.meetings.get(&id).unwrap().people[0].voice_saved).await;
            assert_eq!(w.seconds_heard().len(), 18);
            // Said once more, it counts no second time.
            w.people.confirm(&id, 0, true).unwrap();
            w.people.remember(&id, 0, true).await.unwrap();
            assert_eq!(w.everybody(), ayse(n));
        }

        let asked = w.ear.alone.lock().unwrap().len();
        let id = w.long_talk(a_voice(), another_voice()).await.id;
        w.people.confirm(&id, 0, false).unwrap();
        assert_eq!(w.meetings.get(&id).unwrap().people[0], Person::default());
        w.people.resume();
        w.people.model_has_come();
        until("the end", || !w.people.is_finding(&id)).await;
        w.people.name(&id, 0, "Zeynep").unwrap();
        let p = w.meetings.get(&id).unwrap().people[0].clone();
        assert_eq!((p.name.as_deref(), p.person_id, w.everybody(), w.ear.alone.lock().unwrap().len()), (Some("Zeynep"), None, ayse(3), asked));
    }

    #[tokio::test]
    async fn only_the_guess_that_the_user_has_confirmed_teaches_something() {
        let w = world();
        w.talk_with_ayse().await;
        w.saved.remember("Mehmet", another_voice()).unwrap();
        let id = w.long_talk(a_voice(), another_voice()).await.id;
        assert_eq!(w.meetings.get(&id).unwrap().people.iter().filter_map(|p| p.name.as_deref()).collect::<Vec<_>>(), ["Ayşe", "Mehmet"]);
        w.people.confirm(&id, 0, true).unwrap();
        until("the voice", || w.meetings.get(&id).unwrap().people[0].voice_saved).await;
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert_eq!(w.everybody(), [("Ayşe".to_string(), 2), ("Mehmet".into(), 1)]);
    }

    #[tokio::test]
    async fn without_its_sound_a_right_guess_is_only_right() {
        let w = world();
        w.talk_with_ayse().await;
        let id = w.long_talk(a_voice(), another_voice()).await.id;
        w.recordings.delete(&id, What::All).await.unwrap();
        w.people.confirm(&id, 0, true).unwrap();
        until("the look for its sound", || crate::logger::lines().iter().any(|line| line.contains("a voice stays as it was"))).await;
        let p = w.meetings.get(&id).unwrap().people[0].clone();
        assert_eq!((p.confirmed, p.voice_saved, w.everybody()), (true, false, ayse(1)));
        assert_eq!(w.view(&id)["people"][0]["remembered"], true, "she is saved all the same");
    }

    #[tokio::test]
    async fn two_saved_people_who_are_alike_are_both_offered() {
        let w = world();
        w.talk_with_ayse().await;
        w.saved.remember("Elif", a_similar_voice()).unwrap();
        for (typed, saved) in [("elif", Some("Elif")), ("Mehmet", None)] {
            let id = w.long_talk(another_voice(), a_voice()).await.id;
            let person = |w: &World| w.meetings.get(&id).unwrap().people[1].clone();
            assert_eq!((person(&w).name, person(&w).offered.len()), (None, 2));
            assert_eq!(w.view(&id)["people"][1]["offered"], json!(["Ayşe", "Elif"]), "the most alike first");
            let before = w.everybody();
            w.people.name(&id, 1, typed).unwrap();
            let is = w.saved.all().iter().find(|p| Some(p.id.as_str()) == person(&w).person_id.as_deref()).map(|p| p.name.clone());
            assert_eq!((is.as_deref(), w.view(&id)["people"][1]["offered"].clone()), (saved, json!([])));
            if saved.is_some() {
                until("the voice", || person(&w).voice_saved).await;
                assert_eq!(w.everybody(), [("Ayşe".to_string(), 1), ("Elif".into(), 2)]);
            } else {
                assert_eq!(w.everybody(), before);
            }
        }
        // Who was forgotten is offered no more.
        let id = w.long_talk(another_voice(), a_voice()).await.id;
        w.people.forget(Some(&w.saved.all()[0].id)).unwrap();
        assert_eq!(w.view(&id)["people"][1]["offered"], json!(["Elif"]));
    }

    #[tokio::test]
    async fn who_is_forgotten_keeps_the_name_in_old_meetings_and_is_nobody_in_new_ones() {
        let w = world();
        let old = w.talk_with_ayse().await;
        let guessed = w.long_talk(a_voice(), another_voice()).await;
        w.people.forget(Some(&w.saved.all()[0].id)).unwrap();
        let only_the_name = |m: &Meeting| {
            let p = m.people[0].clone();
            let people = [vec![Person { person_id: None, voice_saved: false, ..p }], m.people[1..].to_vec()].concat();
            Meeting { people, ..m.clone() }
        };
        assert_eq!((w.meetings.get(&old.id), w.meetings.get(&guessed.id)), (Some(only_the_name(&old)), Some(only_the_name(&guessed))));
        assert_eq!(w.view(&old.id)["people"][0]["remembered"], false);
        let new = w.long_talk(a_voice(), another_voice()).await;
        assert_eq!(new.people[0], Person::default());
        // The guess can still be right, and then it brings nobody back.
        w.people.confirm(&guessed.id, 0, true).unwrap();
        assert!(w.meetings.get(&guessed.id).unwrap().people[0].confirmed && !w.saved.is_anybody());
        w.people.forget(None).unwrap();
        // The user can start again with the old meeting.
        w.people.remember(&old.id, 0, true).await.unwrap();
        assert_eq!(w.everybody(), ayse(1));
    }

    #[tokio::test]
    async fn what_was_remembered_by_mistake_is_taken_back_and_never_what_other_meetings_gave() {
        let w = world();
        let first = w.talk_with_ayse().await;
        let guessed = w.long_talk(another_voice(), a_voice()).await.id;
        w.people.remember(&first.id, 0, false).await.unwrap();
        let p = w.meetings.get(&first.id).unwrap().people[0].clone();
        assert_eq!((p.name.as_deref(), p.person_id, p.voice_saved, w.saved.is_anybody()), (Some("Ayşe"), None, false, false));
        let p = w.meetings.get(&guessed).unwrap().people[1].clone();
        assert_eq!((p.name.as_deref(), p.person_id), (Some("Ayşe"), None), "nothing points to a voice that is gone");
        w.people.remember(&first.id, 0, false).await.unwrap();

        w.people.remember(&first.id, 0, true).await.unwrap();
        let second = w.long_talk(a_voice(), another_voice()).await;
        w.people.name(&second.id, 0, "Ayşe").unwrap();
        until("the voice", || w.everybody() == ayse(2)).await;
        assert_eq!(w.people.remember(&second.id, 0, false).await, Err("This voice is from other meetings too. You can forget it in Settings.".into()));
        assert_eq!(w.everybody(), ayse(2));
    }

    #[tokio::test]
    async fn when_a_voice_cannot_be_remembered_the_user_hears_why() {
        let w = world();
        let id = w.long_talk(a_voice(), another_voice()).await.id;
        let refused = async |speaker: i64| w.people.remember(&id, speaker, true).await.unwrap_err();
        assert_eq!(refused(0).await, "Enter the name first, or say that it is right.");
        w.meetings.update(&id, true, |m| m.people[0].name = Some("Ayşe".into()));
        assert_eq!(refused(0).await, "Enter the name first, or say that it is right.", "a guess is no name to remember");
        w.people.name(&id, 0, "Ayşe").unwrap();
        assert_eq!(refused(9).await, "This person is no longer in the meeting.");
        assert_eq!(w.people.remember("nobody", 0, true).await.unwrap_err(), "This meeting could not be found.");

        w.ear.ready.store(false, Ordering::SeqCst);
        assert_eq!(refused(0).await, "The model that tells people apart is not here.");
        w.ear.ready.store(true, Ordering::SeqCst);
        // It is asked twice, as after a crash. When nobody is heard, once more would not help.
        let not_heard = "The voice could not be heard in the recording.";
        w.ear.prints.lock().unwrap().extend([Err("the worker has stopped".into()), Err("no answer".into()), Ok(None)]);
        assert_eq!([refused(0).await, refused(0).await], [not_heard, not_heard]);
        assert_eq!(w.ear.alone.lock().unwrap().len(), 3);

        // Six seconds alone are left, and the seconds with somebody else in them do not count.
        w.people.assign(&id, 0, 0, To::Person(1)).unwrap();
        w.people.assign(&id, 4, 4, To::Person(0)).unwrap();
        assert_eq!(refused(0).await, "There is too little of this voice alone in the recording. At least 10 seconds are needed.");
        w.recordings.delete(&id, What::All).await.unwrap();
        assert_eq!(refused(0).await, "The recording of this meeting is not there, and without it a voice cannot be remembered.");
        // The other side of a practice is the app's own voice.
        w.meetings.update(&id, true, |m| m.kind = Some("practice".into()));
        assert!(w.people.remember(&id, 0, true).await.is_err());
        assert!(!w.saved.is_anybody());
    }

    #[tokio::test]
    async fn a_voice_whose_person_changes_or_goes_while_it_is_heard_is_not_saved() {
        let w = world();
        let id = w.long_talk(a_voice(), another_voice()).await.id;
        w.people.name(&id, 0, "Ayşe").unwrap();
        w.ear.answers_now.forget_permits(1000);
        type Change = Box<dyn Fn(&World, &str)>;
        let changes: [(&str, Change); 3] = [
            ("another name", Box::new(|w, id| w.people.name(id, 0, "Zeynep").unwrap())),
            ("a line of somebody else", Box::new(|w, id| w.people.assign(id, 1, 1, To::Person(0)).unwrap())),
            ("deleted", Box::new(|w, id| assert!(w.meetings.delete(id)))),
        ];
        for (n, (what, change)) in changes.iter().enumerate() {
            let (people, id2) = (w.people.clone(), id.clone());
            let remembering = tokio::spawn(async move { people.remember(&id2, 0, true).await });
            until("the model hears it", || w.ear.alone.lock().unwrap().len() == n + 1).await;
            change(&w, &id);
            w.ear.answers_now.add_permits(1);
            assert!(remembering.await.unwrap().is_err(), "{what}");
            assert!(!w.saved.is_anybody(), "{what}");
        }
    }

    #[tokio::test]
    async fn nobody_is_remembered_while_the_people_are_being_found() {
        let w = world();
        w.ear.answers_now.forget_permits(1000);
        w.talk().await;
        let id = w.session.finish().await.unwrap().id;
        until("the model hears it", || w.people.is_finding(&id)).await;
        assert_eq!(w.people.remember(&id, 0, true).await, Err(still_finding()));
    }
}
