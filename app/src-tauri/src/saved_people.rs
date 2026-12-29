//! The people whose voices the user has chosen to remember, in people.json: a name, and for each of the last ten meetings what
//! the voice was like in it, as 256 numbers (people_worker.rs). It is sensitive personal data, so the file is sealed like the
//! API keys (secret_box.rs). Nobody else's voice comes in here. A log line has neither a name nor a number of it.
//!
//! The meetings are kept apart, so that one can never count twice and can be taken off again: a voice that the user has
//! confirmed by mistake is of somebody who never agreed. A voice is compared with the mean of the prints.
//!
//! Event: "changed", when somebody can have come, gone or got another name.
//!
//! A file that is no JSON any more is set aside, as disk.rs does it. One that is whole and cannot be opened, because it comes
//! from another computer or its key is gone, stays where it is: `problem` says so, nobody is recognised, and nothing is
//! written until the user forgets all of them.

use crate::asr_model::PEOPLE_MODEL;
use crate::chat::new_id;
use crate::disk::{self, JsonFile};
use crate::events::Events;
use crate::i18n::{lower, t, tv};
use crate::meetings::now_ms;
use crate::people_worker::alike;
use crate::secret_box::Safe;
use crate::speakers::clean_name;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};

/// How alike a voice and a saved one have to be, and how far ahead of the next saved one (docs/turkish-speakers.md).
#[derive(Clone, Copy)]
pub struct Limits {
    pub least: f32,
    pub lead: f32,
}
/// For a voice of a whole meeting. When two people reach it, both are offered.
pub const AFTER_A_MEETING: Limits = Limits { least: 0.65, lead: 0.0 };
/// For one sentence.
pub const LIVE: Limits = Limits { least: 0.55, lead: 0.1 };
/// Two voices under the same name that are less alike than this are two people.
const SAME_NAME: f32 = 0.55;
const MOST_PEOPLE: usize = 200;
const MOST_PRINTS: usize = 10;
/// How long a print is.
const NUMBERS: usize = 256;

/// What a voice was like in one meeting.
#[derive(Serialize, Deserialize, Clone)]
struct Print {
    meeting: String,
    /// Prints of two models have nothing to do with each other.
    model: String,
    numbers: Vec<f32>,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct SavedPerson {
    pub id: String,
    pub name: String,
    /// When it was saved first, in ms since 1970.
    pub since: f64,
    /// One for each meeting, the newest last.
    prints: Vec<Print>,
}

impl SavedPerson {
    /// From how many meetings the voice is.
    pub fn meetings(&self) -> usize {
        self.prints.len()
    }

    /// As `alike`, with the mean of the prints: 1 for the same voice. None when no print can be compared.
    fn is_like(&self, print: &[f32]) -> Option<f32> {
        let mut sum = [0.0; NUMBERS];
        for heard in self.prints.iter().filter(|heard| heard.model == PEOPLE_MODEL.folder) {
            sum.iter_mut().zip(&heard.numbers).for_each(|(sum, x)| *sum += x);
        }
        // The mean of several is shorter than a print, which makes nobody less alike.
        let length = alike(&sum, &sum).sqrt();
        (is_print(print) && length > 0.0).then(|| alike(&sum, print) / length)
    }

    /// The voice in one more meeting, or in the same one once more.
    fn hear(&mut self, meeting: &str, numbers: Vec<f32>) {
        self.prints.retain(|heard| heard.meeting != meeting);
        self.prints.push(Print { meeting: meeting.into(), model: PEOPLE_MODEL.folder.into(), numbers });
        self.prints.drain(..self.prints.len().saturating_sub(MOST_PRINTS));
    }
}

/// Somebody who is saved under another name, and whose voice is so much alike that it can be theirs.
#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Same {
    pub id: String,
    pub name: String,
    /// The name that the user has entered is saved for a third person, so this one cannot get it.
    pub name_taken: bool,
}

pub enum Remembered {
    /// Under this id.
    Saved(String),
    /// Nothing is saved yet. The user has to say whether it is them.
    Same(Same),
}

fn is_print(numbers: &[f32]) -> bool {
    let length = alike(numbers, numbers);
    numbers.len() == NUMBERS && length > 0.0 && length.is_finite()
}

/// One with a number that is none would cost the whole file: JSON cannot have it.
fn checked(print: Vec<f32>) -> Result<Vec<f32>, String> {
    if is_print(&print) { Ok(print) } else { Err(t("The voice could not be heard in the recording.")) }
}

/// Whose voice it is.
pub enum Match<'a> {
    None,
    One(&'a SavedPerson),
    /// The most alike first.
    Several(Vec<&'a SavedPerson>),
}

pub fn best<'a>(people: &'a [SavedPerson], print: &[f32], limits: Limits) -> Match<'a> {
    let mut all: Vec<_> = people.iter().filter_map(|person| Some((person.is_like(print)?, person))).collect();
    all.sort_by(|a, b| b.0.total_cmp(&a.0));
    let reached = all.iter().take_while(|(like, _)| *like >= limits.least).count();
    match all[..] {
        [(first, _), (next, _), ..] if limits.lead > 0.0 && first - next < limits.lead => Match::None,
        [(_, person), ..] if reached == 1 || (reached > 1 && limits.lead > 0.0) => Match::One(person),
        _ if reached == 0 => Match::None,
        _ => Match::Several(all[..reached].iter().map(|(_, person)| *person).collect()),
    }
}

/// Whether two names are the same but for capital letters and the marks of letters: "Ayse" is typed for "Ayşe".
pub fn is_same_person(a: &str, b: &str) -> bool {
    let plain = |name: &str| lower(name).nfd().filter(|c| !is_combining_mark(*c)).map(|c| if c == 'ı' { 'i' } else { c }).collect::<String>();
    plain(a) == plain(b)
}

fn locked() -> String {
    t("The saved voices cannot be opened on this computer. If it stays that way, forget all of them in Settings and save them again.")
}

/// What the disk has.
#[derive(Serialize, Deserialize)]
struct Stored {
    sealed: String,
}

enum Voices {
    /// Nobody has asked for them yet, so the keychain was not either.
    Sealed(String),
    Open(Arc<Vec<SavedPerson>>),
    /// They could not be opened. Tried again when the user wants something of them.
    Locked(String),
}

struct Kept {
    file: JsonFile,
    voices: Voices,
}

pub struct SavedPeople {
    path: PathBuf,
    safe: Safe,
    kept: Mutex<Kept>,
    /// Those of `kept` when they are open, for a session that cannot wait until the user has answered the keychain.
    now: Mutex<Arc<Vec<SavedPerson>>>,
    pub events: Events,
}

impl SavedPeople {
    pub fn new(path: PathBuf, safe: Safe) -> SavedPeople {
        let mut file = JsonFile::new(path.clone());
        let voices = file.read::<Stored>().map_or_else(|| Voices::Open(Default::default()), |stored| Voices::Sealed(stored.sealed));
        SavedPeople { path, safe, kept: Mutex::new(Kept { file, voices }), now: Default::default(), events: Default::default() }
    }

    fn kept(&self) -> MutexGuard<'_, Kept> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn open(&self, kept: &mut Kept, people: Arc<Vec<SavedPerson>>) {
        *self.now.lock().unwrap() = people.clone();
        kept.voices = Voices::Open(people);
    }

    /// Tells it afterwards, when nobody has to wait for the file any more.
    fn change<T>(&self, change: impl FnOnce(&mut Kept) -> Result<T, String>) -> Result<T, String> {
        let result = change(&mut self.kept());
        self.events.emit("changed", &Value::Null);
        result
    }

    /// Where the file went when it could not be read, for the one time that the user is told.
    pub fn take_set_aside(&self) -> Option<PathBuf> {
        self.kept().file.take_set_aside()
    }

    /// Whether anybody is saved. It opens nothing.
    pub fn is_anybody(&self) -> bool {
        self.path.exists()
    }

    /// Opens them when nobody has. After a failure only when it is worth to try `again`: macOS can ask the user each time.
    fn opened(&self, kept: &mut Kept, again: bool) -> Result<Arc<Vec<SavedPerson>>, String> {
        let sealed = match &kept.voices {
            Voices::Open(people) => return Ok(people.clone()),
            Voices::Locked(_) if !again => return Err(locked()),
            Voices::Locked(sealed) | Voices::Sealed(sealed) => sealed.clone(),
        };
        let people = self.safe.open(&sealed).and_then(|plain| {
            let plain = plain.ok_or("they were sealed with another key")?;
            serde_json::from_str::<Vec<SavedPerson>>(&plain).map_err(|e| disk::broken(&e))
        });
        match people {
            Ok(people) => {
                let people = Arc::new(people);
                self.open(kept, people.clone());
                Ok(people)
            }
            Err(e) => {
                crate::warn!("people", "the saved voices cannot be opened: {e}");
                kept.voices = Voices::Locked(sealed);
                Err(locked())
            }
        }
    }

    /// The disk comes first: what it does not take did not happen. Without anybody there is no file.
    fn store(&self, kept: &mut Kept, people: Vec<SavedPerson>) -> Result<(), String> {
        if people.is_empty() {
            return self.delete(kept);
        }
        let sealed = serde_json::to_string(&people).map_err(|e| disk::broken(&e)).and_then(|plain| self.safe.seal(&plain)).map_err(|e| {
            crate::warn!("people", "the voices cannot be sealed: {e}");
            t("The voice could not be saved, because the system’s keychain is not available.")
        })?;
        kept.file.write(&Stored { sealed }).map_err(|why| format!("{} {why}", t("The saved voices could not be changed.")))?;
        self.open(kept, Arc::new(people));
        Ok(())
    }

    fn delete(&self, kept: &mut Kept) -> Result<(), String> {
        kept.file.delete().map_err(not_changed)?;
        self.open(kept, Default::default());
        Ok(())
    }

    /// Everybody, to compare a voice with. Nobody when they cannot be opened.
    pub fn all(&self) -> Arc<Vec<SavedPerson>> {
        self.opened(&mut self.kept(), false).unwrap_or_default()
    }

    /// The name of somebody who is saved now, once `all` has opened them. It never waits.
    pub fn name_of(&self, id: &str) -> Option<String> {
        self.now.lock().unwrap().iter().find(|p| p.id == id).map(|p| p.name.clone())
    }

    /// Why nobody is recognised, when they could not be opened.
    pub fn problem(&self) -> Option<String> {
        matches!(self.kept().voices, Voices::Locked(_)).then(locked)
    }

    /// For the page, the first one saved first. An error is a line for the user, like every other one here.
    pub fn list(&self) -> Result<Value, String> {
        let people = self.opened(&mut self.kept(), true)?;
        Ok(people.iter().map(|p| json!({ "id": p.id, "name": p.name, "meetings": p.meetings(), "since": p.since })).collect())
    }

    /// Saves a voice under a name. Somebody who has this name already is the same person, unless the voice is clearly another
    /// one. A voice like that of somebody under another name, and more like it than like the one of this name, is only saved
    /// `anyway`.
    pub fn remember(&self, name: &str, meeting: &str, print: Vec<f32>, anyway: bool) -> Result<Remembered, String> {
        let name = clean_name(name).ok_or_else(|| t("Enter a name first."))?;
        let print = checked(print)?;
        self.change(|kept| {
            let mut people = self.opened(kept, true)?.to_vec();
            let own = people.iter().position(|p| is_same_person(&p.name, &name));
            let like: Vec<_> = people.iter().map(|p| p.is_like(&print)).collect();
            let own_like = own.and_then(|own| like[own]);
            let others = (0..people.len()).filter(|other| Some(*other) != own).filter_map(|other| Some((like[other]?, other)));
            let closest = others.max_by(|a, b| a.0.total_cmp(&b.0)).filter(|(like, _)| *like >= AFTER_A_MEETING.least && own_like.is_none_or(|own| *like > own));
            if let (Some((_, other)), false) = (closest, anyway) {
                return Ok(Remembered::Same(Same { id: people[other].id.clone(), name: people[other].name.clone(), name_taken: own.is_some() }));
            }
            if let Some(own) = own {
                if own_like.is_some_and(|like| like < SAME_NAME) {
                    return Err(t("This name is saved with another voice. Enter a fuller name, with the surname for example."));
                }
                people[own].hear(meeting, print);
                people[own].name = name;
                let id = people[own].id.clone();
                return self.store(kept, people).map(|_| Remembered::Saved(id));
            }
            if people.len() >= MOST_PEOPLE {
                return Err(tv("{n} voices are saved, and there is no room for more. Forget one in Settings first.", &[("n", MOST_PEOPLE.to_string())]));
            }
            let mut person = SavedPerson { id: new_id(), name, since: now_ms(), prints: vec![] };
            person.hear(meeting, print);
            let id = person.id.clone();
            people.push(person);
            self.store(kept, people).map(|_| Remembered::Saved(id))
        })
    }

    /// The voice of somebody who is saved, in this meeting. Nothing when they were forgotten.
    pub fn add(&self, id: &str, meeting: &str, print: Vec<f32>) -> Result<(), String> {
        let print = checked(print)?;
        self.change(|kept| {
            let mut people = self.opened(kept, false)?.to_vec();
            let Some(person) = people.iter_mut().find(|p| p.id == id) else { return Ok(()) };
            person.hear(meeting, print);
            self.store(kept, people)
        })
    }

    /// Another name for somebody, and with `heard` their voice in one more meeting.
    pub fn rename(&self, id: &str, name: &str, heard: Option<(&str, Vec<f32>)>) -> Result<(), String> {
        let name = clean_name(name).ok_or_else(|| t("Enter a name first."))?;
        let heard = heard.map(|(meeting, print)| Ok::<_, String>((meeting, checked(print)?))).transpose()?;
        self.change(|kept| {
            let mut people = self.opened(kept, true)?.to_vec();
            if people.iter().any(|p| p.id != id && is_same_person(&p.name, &name)) {
                return Err(t("Somebody else is saved under this name."));
            }
            let person = people.iter_mut().find(|p| p.id == id).ok_or_else(|| t("This person has changed in the meantime. Try again."))?;
            person.name = name;
            if let Some((meeting, print)) = heard {
                person.hear(meeting, print);
            }
            self.store(kept, people)
        })
    }

    /// Leaves only the prints that belong to somebody, by the ids of the saved person and of the meeting. Whoever has none left
    /// goes, and the answer has their ids. While the voices are locked nothing goes.
    pub fn keep_only(&self, belongs: impl Fn(&str, &str) -> bool) -> Result<Vec<String>, String> {
        let is_right = |p: &SavedPerson| p.prints.iter().all(|heard| belongs(&p.id, &heard.meeting));
        if self.all().iter().all(is_right) {
            return Ok(vec![]);
        }
        self.change(|kept| {
            let mut people = self.opened(kept, false)?.to_vec();
            for p in &mut people {
                p.prints.retain(|heard| belongs(&p.id, &heard.meeting));
            }
            let (left, gone): (Vec<_>, Vec<_>) = people.into_iter().partition(|p| !p.prints.is_empty());
            self.store(kept, left)?;
            // One that was damaged once can still have them.
            kept.file.delete_copies().map_err(not_changed)?;
            Ok(gone.into_iter().map(|p| p.id).collect())
        })
    }

    /// The user has changed a name in a meeting, from `before`, of somebody who is linked to this saved person. Says whether
    /// it is still the same person, who then has the name as it is written now. When the voice is from this meeting alone,
    /// and of nobody else in it (`is_the_only_one`), the saved person follows another name too.
    pub fn follow(&self, id: &str, meeting: &str, is_the_only_one: bool, before: Option<&str>, name: Option<&str>) -> Result<bool, String> {
        let is_as_before = before.zip(name).is_some_and(|(before, name)| is_same_person(before, name));
        self.change(|kept| {
            // While they are locked nothing can change here, and the user can mend the name all the same.
            let Ok(people) = self.opened(kept, false) else { return Ok(is_as_before) };
            let (Some(person), Some(name)) = (people.iter().find(|p| p.id == id), name) else { return Ok(false) };
            let is_free = || !people.iter().any(|p| is_same_person(&p.name, name));
            let is_from_here_alone = is_the_only_one && person.prints.iter().all(|heard| heard.meeting == meeting);
            if person.name == name {
                return Ok(true);
            }
            if is_same_person(&person.name, name) || (!is_as_before && is_from_here_alone && is_free()) {
                let mut people = people.to_vec();
                people.iter_mut().filter(|p| p.id == id).for_each(|p| p.name = name.into());
                return self.store(kept, people).map(|_| true);
            }
            // They can have got a fuller name since.
            Ok(is_as_before)
        })
    }

    /// Nothing of this voice is on the disk after that.
    pub fn forget(&self, id: &str) -> Result<(), String> {
        self.change(|kept| {
            let people = self.opened(kept, true)?;
            if people.iter().any(|p| p.id == id) {
                self.store(kept, people.iter().filter(|p| p.id != id).cloned().collect())?;
            }
            // One that was damaged once can still have it.
            kept.file.delete_copies().map_err(not_changed)
        })
    }

    /// Also when they cannot be opened.
    pub fn forget_all(&self) -> Result<(), String> {
        self.change(|kept| self.delete(kept))
    }
}

fn not_changed(e: std::io::Error) -> String {
    format!("{} {}", t("The saved voices could not be changed."), disk::why(&e))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::test_dir::test_dir;
    use std::path::Path;

    pub(crate) const KEY: Safe = Safe::Key([7; 32]);

    /// A voice of length 1 that is so much like `voice(1.0)`.
    pub(crate) fn voice(like: f32) -> Vec<f32> {
        let mut print = vec![0.0; NUMBERS];
        (print[0], print[1]) = (like, (1.0 - like * like).sqrt());
        print
    }

    impl SavedPeople {
        /// One more meeting with this voice, whoever else is like it.
        pub(crate) fn save(&self, name: &str, print: Vec<f32>) -> Result<String, String> {
            self.save_from(&new_id(), name, print)
        }
        pub(crate) fn save_from(&self, meeting: &str, name: &str, print: Vec<f32>) -> Result<String, String> {
            match self.remember(name, meeting, print, true)? {
                Remembered::Saved(id) => Ok(id),
                Remembered::Same(same) => panic!("{same:?}"),
            }
        }
    }

    fn people_in(dir: &Path) -> SavedPeople {
        SavedPeople::new(dir.join("people.json"), KEY)
    }

    fn someone(name: &str, print: Vec<f32>) -> SavedPerson {
        let mut person = SavedPerson { id: name.into(), name: name.into(), since: 0.0, prints: vec![] };
        person.hear("m", print);
        person
    }

    pub(crate) fn saved_person(id: &str, name: &str) -> SavedPerson {
        SavedPerson { id: id.into(), ..someone(name, voice(1.0)) }
    }

    impl SavedPerson {
        /// The meetings that the voice is from.
        pub(crate) fn heard_in(&self) -> Vec<&str> {
            self.prints.iter().map(|heard| heard.meeting.as_str()).collect()
        }
    }

    /// (name, the meetings that the voice is from) of everybody.
    fn everybody(people: &SavedPeople) -> Vec<(String, Vec<String>)> {
        people.all().iter().map(|p| (p.name.clone(), p.prints.iter().map(|print| print.meeting.clone()).collect())).collect()
    }

    fn is(name: &str, meetings: &[&str]) -> (String, Vec<String>) {
        (name.into(), meetings.iter().map(|m| m.to_string()).collect())
    }

    fn names(found: Match) -> Vec<String> {
        match found {
            Match::None => vec![],
            Match::One(person) => vec![person.name.clone()],
            Match::Several(people) => people.iter().map(|p| p.name.clone()).chain(["?".into()]).collect(),
        }
    }

    #[test]
    fn a_voice_of_a_meeting_is_whose_saved_one_is_alike_and_two_are_both_offered() {
        let heard = voice(1.0);
        let found = |all: &[f32]| {
            let people: Vec<_> = all.iter().zip(["Ayşe", "Mehmet", "Elif"]).map(|(like, name)| someone(name, voice(*like))).collect();
            names(best(&people, &heard, AFTER_A_MEETING))
        };
        assert_eq!(found(&[0.66]), ["Ayşe"]);
        assert!(found(&[0.64]).is_empty() && found(&[]).is_empty());
        // Only somebody who reaches it as well makes it uncertain, however close the next one is.
        assert_eq!(found(&[0.66, 0.64, 0.2]), ["Ayşe"]);
        assert_eq!(found(&[0.7, 0.3, 0.9]), ["Elif", "Ayşe", "?"]);
    }

    #[test]
    fn a_sentence_needs_a_saved_voice_that_is_ahead_of_the_next_one() {
        let heard = voice(1.0);
        let found = |all: &[f32]| {
            let people: Vec<_> = all.iter().zip(["Ayşe", "Mehmet", "Elif"]).map(|(like, name)| someone(name, voice(*like))).collect();
            names(best(&people, &heard, LIVE))
        };
        assert!(found(&[0.6, 0.52]).is_empty(), "the next one is close, although it is not alike enough by itself");
        assert_eq!(found(&[0.6, 0.45]), ["Ayşe"]);
        assert_eq!(found(&[0.45, 0.1, 0.6]), ["Elif"]);
        assert_eq!(found(&[0.56]), ["Ayşe"], "nobody else is saved");
        assert!(found(&[0.54]).is_empty() && found(&[0.8, 0.75]).is_empty() && found(&[]).is_empty());
    }

    #[test]
    fn each_meeting_counts_once_and_the_ten_newest_make_the_voice() {
        let dir = test_dir("saved");
        let people = people_in(&dir);
        let id = people.save_from("m0", "Ayşe", voice(1.0)).unwrap();
        people.add(&id, "m1", voice(1.0)).unwrap();
        people.add(&id, "m2", voice(0.0)).unwrap();
        // The mean is (2/3, 1/3), and that it is shorter than a print makes nobody less alike.
        let like = |print: Vec<f32>| people.all()[0].is_like(&print).unwrap();
        assert!((like(voice(1.0)) - 2.0 / 5.0f32.sqrt()).abs() < 1e-5 && (like(voice(0.0)) - 1.0 / 5.0f32.sqrt()).abs() < 1e-5);
        assert_eq!(everybody(&people), [is("Ayşe", &["m0", "m1", "m2"])]);

        // Once more from the same meeting: the new print takes the place of the old one, by both ways.
        people.add(&id, "m2", voice(1.0)).unwrap();
        assert!((like(voice(1.0)) - 1.0).abs() < 1e-5);
        assert_eq!(people.save_from("m0", "Ayşe", voice(1.0)).unwrap(), id);
        assert_eq!(everybody(&people), [is("Ayşe", &["m1", "m2", "m0"])]);

        for n in 3..11 {
            people.add(&id, &format!("m{n}"), voice(1.0)).unwrap();
        }
        assert_eq!((people.all()[0].meetings(), everybody(&people)[0].1[0].as_str()), (10, "m2"), "the oldest one goes");
        // Whoever was forgotten meanwhile does not come back.
        people.forget(&id).unwrap();
        people.add(&id, "m1", voice(1.0)).unwrap();
        assert!(people.all().is_empty());
    }

    #[test]
    fn a_print_of_another_model_is_neither_compared_nor_mixed_in() {
        let mut ayse = someone("Ayşe", voice(1.0));
        ayse.prints[0].model = "speakrs-of-last-year".into();
        let old = ayse.clone();
        assert!(names(best(&[old.clone()], &voice(1.0), LIVE)).is_empty() && names(best(&[old.clone()], &voice(1.0), AFTER_A_MEETING)).is_empty());
        // It does not count against somebody else either, and a print of today is enough.
        assert_eq!(names(best(&[old.clone(), someone("Elif", voice(0.9))], &voice(1.0), LIVE)), ["Elif"]);
        ayse.hear("today", voice(0.0));
        assert_eq!((ayse.is_like(&voice(0.0)), ayse.meetings()), (Some(1.0), 2));

        // The file says of each print which model it is from.
        let people = people_in(&test_dir("saved"));
        people.save("Ayşe", voice(1.0)).unwrap();
        assert_eq!(people.all()[0].prints[0].model, PEOPLE_MODEL.folder);
        // With such a print alone nobody can say whether the voice is another one, so the name decides.
        people.store(&mut people.kept(), vec![old]).unwrap();
        people.save_from("new", "Ayşe", voice(-1.0)).unwrap();
        assert_eq!(everybody(&people), [is("Ayşe", &["m", "new"])]);
    }

    #[test]
    fn what_is_no_print_is_refused() {
        let people = people_in(&test_dir("saved"));
        let id = people.save_from("m", "Ayşe", voice(1.0)).unwrap();
        let with = |x: f32| [vec![x], voice(1.0)[1..].to_vec()].concat();
        for print in [with(f32::NAN), with(f32::INFINITY), voice(1.0)[..192].to_vec(), vec![0.0; 256], vec![]] {
            assert!(people.remember("Ayşe", "x", print.clone(), true).is_err() && people.remember("Elif", "x", print.clone(), true).is_err());
            assert!(people.add(&id, "x", print.clone()).is_err() && people.rename(&id, "Elif", Some(("x", print.clone()))).is_err());
            assert!(names(best(&people.all(), &print, AFTER_A_MEETING)).is_empty());
        }
        assert_eq!(everybody(&people), [is("Ayşe", &["m"])]);
    }

    #[test]
    fn a_name_that_is_saved_already_is_the_same_person() {
        let people = people_in(&test_dir("saved"));
        let id = people.save(" Ayşe:  Işık", voice(1.0)).unwrap();
        for typed in ["ayşe ışık", "AYŞE IŞIK", "Ays\u{327}e Işık", "Ayse Isik"] {
            assert_eq!(people.save(typed, voice(1.0)).unwrap(), id, "{typed}");
        }
        assert_ne!(people.save("Ayşe", voice(1.0)).unwrap(), id);
        let list = people.list().unwrap();
        let told: Vec<_> = list.as_array().unwrap().iter().map(|p| (p["name"].as_str().unwrap(), p["meetings"].as_u64().unwrap())).collect();
        assert_eq!(told, [("Ayse Isik", 5), ("Ayşe", 1)], "as the user has written it last");
        assert_eq!(list[0].as_object().unwrap().keys().collect::<Vec<_>>(), ["id", "meetings", "name", "since"], "and nothing of the voice");
        assert!(people.save(" : ", voice(1.0)).is_err());
    }

    #[test]
    fn a_saved_name_with_a_clearly_different_voice_is_another_person() {
        let people = people_in(&test_dir("saved"));
        people.save_from("m", "Ayşe", voice(1.0)).unwrap();
        for anyway in [false, true] {
            let why = people.remember("Ayse", "n", voice(0.54), anyway).map(drop).unwrap_err();
            assert_eq!(why, "This name is saved with another voice. Enter a fuller name, with the surname for example.");
        }
        assert_eq!(everybody(&people), [is("Ayşe", &["m"])]);
        people.save_from("n", "Ayşe", voice(0.56)).unwrap();
        assert_eq!(everybody(&people), [is("Ayşe", &["m", "n"])]);
        // Two people of one meeting: the second one does not take the place of the first.
        assert!(people.save_from("m", "Ayse", voice(-1.0)).is_err());
        assert_eq!(everybody(&people), [is("Ayşe", &["m", "n"])]);
    }

    #[test]
    fn a_voice_that_is_saved_under_another_name_is_asked_about_first() {
        let people = people_in(&test_dir("saved"));
        let ayse = people.save_from("m", "Ayşe", voice(1.0)).unwrap();
        people.save_from("m", "Elif", voice(0.7)).unwrap();
        let asked = |name: &str, like: f32, anyway| match people.remember(name, "n", voice(like), anyway).unwrap() {
            Remembered::Same(same) => Some(same),
            Remembered::Saved(_) => None,
        };
        assert_eq!(asked("Zeynep", 0.95, false), Some(Same { id: ayse.clone(), name: "Ayşe".into(), name_taken: false }), "the one who is most alike");
        assert_eq!(everybody(&people), [is("Ayşe", &["m"]), is("Elif", &["m"])], "and nothing is saved yet");

        // It is her, under another name.
        people.rename(&ayse, " Ayşe:  Işık", Some(("n", voice(0.95)))).unwrap();
        assert_eq!(everybody(&people), [is("Ayşe Işık", &["m", "n"]), is("Elif", &["m"])]);
        people.rename(&ayse, "AYŞE IŞIK", None).unwrap();
        assert_eq!(people.rename(&ayse, "elif", None), Err("Somebody else is saved under this name.".into()));
        assert!(people.rename(&ayse, " ", None).is_err() && people.rename("nobody", "Can", None).is_err());
        assert_eq!(everybody(&people), [is("AYŞE IŞIK", &["m", "n"]), is("Elif", &["m"])]);
        // It is somebody else.
        assert_eq!(asked("Zeynep", 0.95, true), None);
        assert_eq!(everybody(&people)[2], is("Zeynep", &["n"]));
        assert_eq!(asked("Can", -0.9, false), None, "nobody has a voice like that");
    }

    #[test]
    fn a_voice_that_is_more_like_somebody_else_than_like_the_one_of_that_name_is_asked_about() {
        // The first one is 0.83 like Elif, and the second one 0.97.
        for (like, name_of_same) in [(0.56, Some("Elif")), (0.99, None)] {
            let people = people_in(&test_dir("saved"));
            people.save_from("m", "Ayşe", voice(1.0)).unwrap();
            let elif = people.save_from("m", "Elif", voice(0.927)).unwrap();
            let same = match people.remember("Ayşe", "n", voice(like), false).unwrap() {
                Remembered::Same(same) => Some(same),
                Remembered::Saved(_) => None,
            };
            assert_eq!(same, name_of_same.map(|name| Same { id: elif, name: name.into(), name_taken: true }), "{like}");
            // The user says that it is not Elif.
            people.remember("Ayşe", "n", voice(like), true).unwrap();
            assert_eq!(everybody(&people), [is("Ayşe", &["m", "n"]), is("Elif", &["m"])]);
        }
        // It is neither like Ayşe nor anybody else.
        let people = people_in(&test_dir("saved"));
        people.save_from("m", "Ayşe", voice(1.0)).unwrap();
        people.save_from("m", "Elif", voice(0.0)).unwrap();
        for (like, asks) in [(0.2, true), (-0.9, false)] {
            assert_eq!(matches!(people.remember("Ayşe", "n", voice(like), false), Ok(Remembered::Same(_))), asks);
            assert!(people.remember("Ayşe", "n", voice(like), true).is_err(), "another voice than hers, whatever the answer is");
        }
    }

    #[test]
    fn prints_that_belong_to_nobody_go_and_with_the_last_one_the_person() {
        let dir = test_dir("saved");
        let people = people_in(&dir);
        let file = || std::fs::read(dir.join("people.json")).unwrap();
        let ayse = people.save_from("m", "Ayşe", voice(1.0)).unwrap();
        people.add(&ayse, "n", voice(0.0)).unwrap();
        let elif = people.save_from("n", "Elif", voice(0.0)).unwrap();
        let before = file();
        assert_eq!((people.keep_only(|_, _| true), file()), (Ok(vec![]), before.clone()), "then the file is not written");

        let copy = dir.join("people.json.damaged-2026-12-28-101500");
        std::fs::write(&copy, &before).unwrap();
        assert_eq!(people.keep_only(|person, meeting| (person, meeting) != (&ayse, "n")), Ok(vec![]));
        assert_eq!((everybody(&people), people.all()[0].is_like(&voice(1.0)), copy.exists()), (vec![is("Ayşe", &["m"]), is("Elif", &["n"])], Some(1.0), false));
        assert_eq!(people.keep_only(|_, meeting| meeting != "n"), Ok(vec![elif]));
        assert_eq!(everybody(&people_in(&dir)), [is("Ayşe", &["m"])]);

        // Locked, nothing goes.
        let before = file();
        let elsewhere = SavedPeople::new(dir.join("people.json"), Safe::Key([8; 32]));
        assert_eq!((elsewhere.keep_only(|_, _| false), file()), (Ok(vec![]), before));
        assert_eq!(people.keep_only(|_, _| false), Ok(vec![ayse]));
        assert!(!people.is_anybody() && people.all().is_empty());
        assert_eq!(people.keep_only(|_, _| false), Ok(vec![]));
    }

    #[test]
    fn a_saved_person_follows_a_mended_name_and_not_another_person() {
        let saved = |all: &[(&str, &str)]| {
            let people = people_in(&test_dir("saved"));
            all.iter().for_each(|(meeting, name)| drop(people.save_from(meeting, name, voice(1.0)).unwrap()));
            let id = people.all()[0].id.clone();
            (people, id)
        };
        // Another spelling, for a guess too.
        for is_theirs in [true, false] {
            let (people, id) = saved(&[("m", "Ayse"), ("n", "Ayse")]);
            assert_eq!((people.follow(&id, "m", is_theirs, Some("Ayse"), Some("Ayşe")), everybody(&people)), (Ok(true), vec![is("Ayşe", &["m", "n"])]));
        }
        // Another name, and the voice is from this meeting alone.
        let (people, id) = saved(&[("m", "Ayşe"), ("n", "Elif")]);
        assert_eq!((people.follow(&id, "m", true, Some("Ayşe"), Some("Zeynep")), everybody(&people)), (Ok(true), vec![is("Zeynep", &["m"]), is("Elif", &["n"])]));
        // That name is somebody else's.
        assert_eq!((people.follow(&id, "m", true, Some("Zeynep"), Some("elif")), everybody(&people)), (Ok(false), vec![is("Zeynep", &["m"]), is("Elif", &["n"])]));
        // There are prints of other meetings, or others in this one, or the name is taken away.
        for (meetings, is_the_only_one, name) in [(&["m", "n"][..], true, Some("Zeynep")), (&["m"], false, Some("Zeynep")), (&["m"], true, None)] {
            let (people, id) = saved(&meetings.iter().map(|m| (*m, "Ayşe")).collect::<Vec<_>>());
            assert_eq!((people.follow(&id, "m", is_the_only_one, Some("Ayşe"), name), everybody(&people)), (Ok(false), vec![is("Ayşe", meetings)]));
        }
        // She has got a fuller name meanwhile, and the old meeting has the old one.
        let (people, id) = saved(&[("m", "Ayşe")]);
        people.rename(&id, "Ayşe Işık", None).unwrap();
        assert_eq!((people.follow(&id, "m", true, Some("Ayse"), Some("Ayşe")), everybody(&people)), (Ok(true), vec![is("Ayşe Işık", &["m"])]));
        assert_eq!(people.follow("nobody", "m", true, Some("Ayşe"), Some("Ayşe")), Ok(false));
    }

    #[test]
    fn a_name_can_be_mended_while_the_voices_are_locked() {
        let dir = test_dir("saved");
        let id = people_in(&dir).save("Ayşe", voice(1.0)).unwrap();
        let elsewhere = SavedPeople::new(dir.join("people.json"), Safe::Key([8; 32]));
        assert_eq!(elsewhere.follow(&id, "m", true, Some("Ayse"), Some("Ayşe")), Ok(true));
        assert_eq!(elsewhere.follow(&id, "m", true, Some("Ayşe"), Some("Zeynep")), Ok(false));
        assert_eq!(people_in(&dir).all().len(), 1);
    }

    #[test]
    fn whoever_listens_knows_at_once_who_is_saved() {
        let people = Arc::new(people_in(&test_dir("saved")));
        let told = Arc::new(Mutex::new(vec![]));
        let (log, me) = (told.clone(), Arc::downgrade(&people));
        // The file is free again by then.
        people.events.on("changed", move |_| log.lock().unwrap().push(me.upgrade().unwrap().all().iter().map(|p| p.name.clone()).collect::<Vec<_>>()));
        let id = people.save("Ayşe", voice(1.0)).unwrap();
        assert_eq!(people.name_of(&id).as_deref(), Some("Ayşe"));
        people.rename(&id, "Elif", None).unwrap();
        assert_eq!(people.name_of(&id).as_deref(), Some("Elif"));
        people.forget(&id).unwrap();
        assert_eq!((people.name_of(&id), told.lock().unwrap().clone()), (None, vec![vec!["Ayşe".to_string()], vec!["Elif".into()], vec![]]));
    }

    #[test]
    fn the_file_has_neither_a_name_nor_a_number_in_clear() {
        let dir = test_dir("saved");
        let people = people_in(&dir);
        people.save("Zeynep", vec![0.123_456_7; 256]).unwrap();
        let content = std::fs::read_to_string(dir.join("people.json")).unwrap();
        assert!(!content.contains("Zeynep") && !content.contains("0.123"), "{content}");
        assert_eq!(serde_json::from_str::<serde_json::Map<_, _>>(&content).unwrap().keys().collect::<Vec<_>>(), ["sealed"]);
        // The next run has all of it.
        let next = people_in(&dir);
        assert_eq!((next.list(), next.all()[0].prints[0].numbers.clone()), (people.list(), vec![0.123_456_7; 256]));
    }

    #[test]
    fn a_file_that_is_no_json_is_set_aside() {
        let dir = test_dir("saved");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("people.json"), "{\"sealed\":\"enc:").unwrap();
        let people = people_in(&dir);
        let aside = people.take_set_aside().unwrap();
        assert!(aside.file_name().unwrap().to_string_lossy().starts_with("people.json.damaged-"));
        assert!(people.all().is_empty() && people.problem().is_none() && !people.is_anybody());
        people.save("Ayşe", voice(1.0)).unwrap();
        assert!(aside.exists() && people.is_anybody());
    }

    #[test]
    fn what_cannot_be_opened_stays_as_it_is_until_the_user_forgets_all() {
        let dir = test_dir("saved");
        people_in(&dir).save("Ayşe", voice(1.0)).unwrap();
        let file = dir.join("people.json");
        let sealed = std::fs::read(&file).unwrap();
        let elsewhere = SavedPeople::new(file.clone(), Safe::Key([8; 32]));
        assert_eq!((elsewhere.problem(), elsewhere.take_set_aside()), (None, None), "nobody has looked yet");
        assert!(elsewhere.all().is_empty() && elsewhere.is_anybody());
        let why = elsewhere.problem().unwrap();
        assert_eq!([elsewhere.list().map(drop), elsewhere.save("Mehmet", voice(1.0)).map(drop), elsewhere.forget("x"), elsewhere.add("x", "m", voice(1.0)), elsewhere.rename("x", "Can", None)].map(Result::unwrap_err), std::array::from_fn::<_, 5, _>(|_| why.clone()));
        assert_eq!(std::fs::read(&file).unwrap(), sealed);

        elsewhere.forget_all().unwrap();
        assert_eq!((file.exists(), elsewhere.problem()), (false, None));
        elsewhere.save("Mehmet", voice(1.0)).unwrap();
        assert_eq!(SavedPeople::new(file, Safe::Key([8; 32])).all().len(), 1);
        // A text that was never sealed is none of ours either.
        let plain = test_dir("saved");
        std::fs::create_dir_all(&plain).unwrap();
        std::fs::write(plain.join("people.json"), r#"{"sealed":"[]"}"#).unwrap();
        assert!(people_in(&plain).list().is_err());
    }

    #[test]
    fn nothing_of_somebody_who_is_forgotten_is_left() {
        let dir = test_dir("saved");
        let files = || {
            let mut names: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
            names.sort();
            names
        };
        let people = people_in(&dir);
        let (ayse, mehmet) = (people.save("Ayşe", voice(1.0)).unwrap(), people.save("Mehmet", voice(0.0)).unwrap());
        let before = std::fs::read(dir.join("people.json")).unwrap();
        // As a damaged file and a kill in the middle of a write leave them.
        for copy in ["people.json.damaged-2026-12-28-101500", "people.json.tmp"] {
            std::fs::write(dir.join(copy), &before).unwrap();
        }
        people.forget(&ayse).unwrap();
        assert_eq!(files(), ["people.json"]);
        assert_eq!(people_in(&dir).all().iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Mehmet"]);
        people.forget(&ayse).unwrap();
        // The last one takes the file along, so that everything is as if nobody had ever been saved.
        people.forget(&mehmet).unwrap();
        assert!(files().is_empty() && !people.is_anybody());
        people.save("Elif", voice(1.0)).unwrap();
        people.forget_all().unwrap();
        assert!(files().is_empty() && people.all().is_empty());
        people.forget_all().unwrap();
    }

    #[test]
    fn what_the_disk_does_not_take_did_not_happen() {
        let dir = test_dir("saved");
        let people = people_in(&dir);
        let id = people.save("Ayşe", voice(1.0)).unwrap();
        // As on a full disk, the new copy cannot be made.
        let in_the_way = dir.join("people.json.tmp");
        std::fs::create_dir_all(in_the_way.join("x")).unwrap();
        assert!(people.save("Mehmet", voice(0.0)).is_err() && people.add(&id, "n", voice(0.0)).is_err());
        std::fs::remove_dir_all(&in_the_way).unwrap();
        let next = people_in(&dir);
        assert_eq!((next.list(), next.all().len(), next.all()[0].meetings()), (people.list(), 1, 1));
    }

    #[test]
    fn there_is_room_for_two_hundred() {
        let people = people_in(&test_dir("saved"));
        let everybody = (0..MOST_PEOPLE).map(|n| someone(&format!("Person {n}"), voice(1.0))).collect();
        people.store(&mut people.kept(), everybody).unwrap();
        let why = people.save("Ayşe", voice(1.0)).unwrap_err();
        assert!(why.contains("200"), "{why}");
        people.save("Person 7", voice(0.6)).unwrap();
        assert_eq!(people.all().len(), MOST_PEOPLE);
    }
}
