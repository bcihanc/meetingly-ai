//! The people whose voices the user has chosen to remember, in people.json: a name, and what the voice is like as a mean of
//! 256 numbers (people_worker.rs). It is sensitive personal data, so the file is sealed like the API keys (secret_box.rs).
//! Nobody else's voice comes in here. A log line has neither a name nor a number of it.
//!
//! A file that is no JSON any more is set aside, as disk.rs does it. One that is whole and cannot be opened, because it comes
//! from another computer or its key is gone, stays where it is: `problem` says so, nobody is recognised, and nothing is
//! written until the user forgets all of them.

use crate::chat::new_id;
use crate::disk::{self, JsonFile};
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
const MOST_PEOPLE: usize = 200;

#[derive(Serialize, Deserialize, Clone)]
pub struct SavedPerson {
    pub id: String,
    pub name: String,
    /// From how many meetings the voice is.
    pub meetings: u32,
    /// When it was saved first, in ms since 1970.
    pub since: f64,
    /// The mean of its prints. Each of those has the length 1, and their mean is a little shorter.
    print: Vec<f32>,
}

impl SavedPerson {
    /// As `alike`: 1 for the same voice.
    fn is_like(&self, print: &[f32]) -> f32 {
        alike(&self.print, print) / alike(&self.print, &self.print).sqrt().max(f32::MIN_POSITIVE)
    }

    /// Takes the voice of one more meeting into the mean.
    fn hear(&mut self, print: &[f32]) {
        let before = self.meetings as f32;
        self.meetings += 1;
        self.print.iter_mut().zip(print).for_each(|(mean, new)| *mean = (*mean * before + new) / (before + 1.0));
    }
}

/// Whose voice it is.
pub enum Match<'a> {
    None,
    One(&'a SavedPerson),
    /// The most alike first.
    Several(Vec<&'a SavedPerson>),
}

pub fn best<'a>(people: &'a [SavedPerson], print: &[f32], limits: Limits) -> Match<'a> {
    let mut all: Vec<_> = people.iter().map(|person| (person.is_like(print), person)).collect();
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
fn is_same_person(a: &str, b: &str) -> bool {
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
}

impl SavedPeople {
    pub fn new(path: PathBuf, safe: Safe) -> SavedPeople {
        let mut file = JsonFile::new(path.clone());
        let voices = file.read::<Stored>().map_or_else(|| Voices::Open(Default::default()), |stored| Voices::Sealed(stored.sealed));
        SavedPeople { path, safe, kept: Mutex::new(Kept { file, voices }) }
    }

    fn kept(&self) -> MutexGuard<'_, Kept> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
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
                kept.voices = Voices::Open(people.clone());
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
        kept.voices = Voices::Open(Arc::new(people));
        Ok(())
    }

    fn delete(&self, kept: &mut Kept) -> Result<(), String> {
        kept.file.delete().map_err(not_changed)?;
        kept.voices = Voices::Open(Default::default());
        Ok(())
    }

    /// Everybody, to compare a voice with. Nobody when they cannot be opened.
    pub fn all(&self) -> Arc<Vec<SavedPerson>> {
        self.opened(&mut self.kept(), false).unwrap_or_default()
    }

    /// Why nobody is recognised, when they could not be opened.
    pub fn problem(&self) -> Option<String> {
        matches!(self.kept().voices, Voices::Locked(_)).then(locked)
    }

    /// For the page, the first one saved first. An error is a line for the user, like every other one here.
    pub fn list(&self) -> Result<Value, String> {
        let people = self.opened(&mut self.kept(), true)?;
        Ok(people.iter().map(|p| json!({ "id": p.id, "name": p.name, "meetings": p.meetings, "since": p.since })).collect())
    }

    /// Saves a voice under a name. Somebody who has this name already is the same person. Gives their id.
    pub fn remember(&self, name: &str, print: Vec<f32>) -> Result<String, String> {
        let name = clean_name(name).ok_or_else(|| t("Enter a name first."))?;
        let mut kept = self.kept();
        let mut people = self.opened(&mut kept, true)?.to_vec();
        if let Some(person) = people.iter_mut().find(|p| is_same_person(&p.name, &name)) {
            person.hear(&print);
            let id = person.id.clone();
            return self.store(&mut kept, people).map(|_| id);
        }
        if people.len() >= MOST_PEOPLE {
            return Err(tv("{n} voices are saved, and there is no room for more. Forget one in Settings first.", &[("n", MOST_PEOPLE.to_string())]));
        }
        let id = new_id();
        people.push(SavedPerson { id: id.clone(), name, meetings: 1, since: now_ms(), print });
        self.store(&mut kept, people).map(|_| id)
    }

    /// The voice of one more meeting. Nothing when this person was forgotten.
    pub fn add(&self, id: &str, print: &[f32]) -> Result<(), String> {
        let mut kept = self.kept();
        let mut people = self.opened(&mut kept, false)?.to_vec();
        let Some(person) = people.iter_mut().find(|p| p.id == id) else { return Ok(()) };
        person.hear(print);
        self.store(&mut kept, people)
    }

    /// Nothing of this voice is on the disk after that.
    pub fn forget(&self, id: &str) -> Result<(), String> {
        let mut kept = self.kept();
        let people = self.opened(&mut kept, true)?;
        if people.iter().any(|p| p.id == id) {
            self.store(&mut kept, people.iter().filter(|p| p.id != id).cloned().collect())?;
        }
        // One that was damaged once can still have it.
        kept.file.delete_copies().map_err(not_changed)
    }

    /// Also when they cannot be opened.
    pub fn forget_all(&self) -> Result<(), String> {
        self.delete(&mut self.kept())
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
        vec![like, (1.0 - like * like).sqrt()]
    }

    fn people_in(dir: &Path) -> SavedPeople {
        SavedPeople::new(dir.join("people.json"), KEY)
    }

    fn someone(name: &str, print: Vec<f32>) -> SavedPerson {
        SavedPerson { print, ..saved_person(name, name) }
    }

    pub(crate) fn saved_person(id: &str, name: &str) -> SavedPerson {
        SavedPerson { id: id.into(), name: name.into(), meetings: 1, since: 0.0, print: voice(1.0) }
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
    fn one_more_meeting_counts_as_much_as_each_one_before() {
        let dir = test_dir("saved");
        let people = people_in(&dir);
        let id = people.remember("Ayşe", voice(1.0)).unwrap();
        people.add(&id, &voice(1.0)).unwrap();
        people.add(&id, &voice(0.0)).unwrap();
        let ayse = people.all()[0].clone();
        assert_eq!((ayse.meetings, ayse.print.iter().map(|x| (x * 3.0).round()).collect::<Vec<_>>()), (3, vec![2.0, 1.0]));
        // The mean is shorter than a print, and that makes nobody less alike.
        let same = SavedPerson { print: vec![0.2, 0.1], ..ayse.clone() };
        let print = voice(0.9);
        assert!((ayse.is_like(&print) - same.is_like(&print)).abs() < 1e-6 && ayse.is_like(&print) > 0.99);
        // Whoever was forgotten meanwhile does not come back.
        people.forget(&id).unwrap();
        people.add(&id, &voice(1.0)).unwrap();
        assert!(people.all().is_empty());
    }

    #[test]
    fn a_name_that_is_saved_already_is_the_same_person() {
        let people = people_in(&test_dir("saved"));
        let id = people.remember(" Ayşe:  Işık", voice(1.0)).unwrap();
        for typed in ["ayşe ışık", "AYŞE IŞIK", "Ayse Isik", "Ays\u{327}e Işık"] {
            assert_eq!(people.remember(typed, voice(1.0)).unwrap(), id, "{typed}");
        }
        assert_ne!(people.remember("Ayşe", voice(1.0)).unwrap(), id);
        let list = people.list().unwrap();
        let told: Vec<_> = list.as_array().unwrap().iter().map(|p| (p["name"].as_str().unwrap(), p["meetings"].as_u64().unwrap())).collect();
        assert_eq!(told, [("Ayşe Işık", 5), ("Ayşe", 1)]);
        assert_eq!(list[0].as_object().unwrap().keys().collect::<Vec<_>>(), ["id", "meetings", "name", "since"], "and nothing of the voice");
        assert!(people.remember(" : ", voice(1.0)).is_err());
    }

    #[test]
    fn the_file_has_neither_a_name_nor_a_number_in_clear() {
        let dir = test_dir("saved");
        let people = people_in(&dir);
        people.remember("Zeynep", vec![0.123_456_7; 256]).unwrap();
        let content = std::fs::read_to_string(dir.join("people.json")).unwrap();
        assert!(!content.contains("Zeynep") && !content.contains("0.123"), "{content}");
        assert_eq!(serde_json::from_str::<serde_json::Map<_, _>>(&content).unwrap().keys().collect::<Vec<_>>(), ["sealed"]);
        // The next run has all of it.
        let next = people_in(&dir);
        assert_eq!((next.list(), next.all()[0].print.clone()), (people.list(), vec![0.123_456_7; 256]));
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
        people.remember("Ayşe", voice(1.0)).unwrap();
        assert!(aside.exists() && people.is_anybody());
    }

    #[test]
    fn what_cannot_be_opened_stays_as_it_is_until_the_user_forgets_all() {
        let dir = test_dir("saved");
        people_in(&dir).remember("Ayşe", voice(1.0)).unwrap();
        let file = dir.join("people.json");
        let sealed = std::fs::read(&file).unwrap();
        let elsewhere = SavedPeople::new(file.clone(), Safe::Key([8; 32]));
        assert_eq!((elsewhere.problem(), elsewhere.take_set_aside()), (None, None), "nobody has looked yet");
        assert!(elsewhere.all().is_empty() && elsewhere.is_anybody());
        let why = elsewhere.problem().unwrap();
        assert_eq!([elsewhere.list().map(drop), elsewhere.remember("Mehmet", voice(1.0)).map(drop), elsewhere.forget("x"), elsewhere.add("x", &voice(1.0))].map(Result::unwrap_err), [why.clone(), why.clone(), why.clone(), why]);
        assert_eq!(std::fs::read(&file).unwrap(), sealed);

        elsewhere.forget_all().unwrap();
        assert_eq!((file.exists(), elsewhere.problem()), (false, None));
        elsewhere.remember("Mehmet", voice(1.0)).unwrap();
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
        let (ayse, mehmet) = (people.remember("Ayşe", voice(1.0)).unwrap(), people.remember("Mehmet", voice(0.0)).unwrap());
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
        people.remember("Elif", voice(1.0)).unwrap();
        people.forget_all().unwrap();
        assert!(files().is_empty() && people.all().is_empty());
        people.forget_all().unwrap();
    }

    #[test]
    fn what_the_disk_does_not_take_did_not_happen() {
        let dir = test_dir("saved");
        let people = people_in(&dir);
        let id = people.remember("Ayşe", voice(1.0)).unwrap();
        // As on a full disk, the new copy cannot be made.
        let in_the_way = dir.join("people.json.tmp");
        std::fs::create_dir_all(in_the_way.join("x")).unwrap();
        assert!(people.remember("Mehmet", voice(0.0)).is_err() && people.add(&id, &voice(0.0)).is_err());
        std::fs::remove_dir_all(&in_the_way).unwrap();
        let next = people_in(&dir);
        assert_eq!((next.list(), next.all().len(), next.all()[0].meetings), (people.list(), 1, 1));
    }

    #[test]
    fn there_is_room_for_two_hundred() {
        let people = people_in(&test_dir("saved"));
        let everybody = (0..MOST_PEOPLE).map(|n| someone(&format!("Person {n}"), voice(1.0))).collect();
        people.store(&mut people.kept(), everybody).unwrap();
        let why = people.remember("Ayşe", voice(1.0)).unwrap_err();
        assert!(why.contains("200"), "{why}");
        people.remember("Person 7", voice(0.5)).unwrap();
        assert_eq!(people.all().len(), MOST_PEOPLE);
    }
}
