//! From the voices of a sound to the people of a meeting, and what the user mends of that. No files, and no model.
//!
//! Every sentence of the other side gets the voice that says most of it. The user's side is one person and never gets a
//! number, and neither does a sentence that has no place in the sound.

use crate::i18n::t;
use crate::meetings::{Meeting, Person, Segment};
use crate::people_worker::Voices;
use crate::saved_people::{Match, SavedPerson};
use crate::speakers::{clean_name, is_label, is_same_name};

/// So much of the speech in a sentence is one person's, or it is nobody's (docs/turkish-speakers.md).
const MOST: f64 = 0.6;
/// The model sometimes hears a voice too many. One with less than this share of all speech, and less than this many ms, is
/// none.
const LEAST_SHARE: f64 = 0.03;
const LEAST_MS: f64 = 10_000.0;
/// What is played to say who somebody is: so many sentences of so many ms.
const CLIPS: usize = 2;
const CLIP_MS: std::ops::RangeInclusive<f64> = 3_000.0..=10_000.0;

/// A stretch of the recording, in ms.
#[derive(serde::Serialize, Clone, Copy, Debug, PartialEq)]
pub struct Clip {
    pub from: f64,
    pub to: f64,
}

/// Who gets a line that the user takes from somebody.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum To {
    Person(i64),
    /// Somebody who is not among the people yet.
    New,
}

pub(crate) fn is_other_side(s: &Segment) -> bool {
    s.channel.as_deref() == Some("them") && !s.text.trim().is_empty()
}

/// Whether there is anything to tell apart: a sentence of the other side with its place in the sound.
pub fn can_be_told_apart(m: &Meeting) -> bool {
    m.transcript.iter().any(|s| is_other_side(s) && s.from.is_some() && s.to.is_some())
}

fn somebody(speaker: i64) -> Person {
    Person { speaker, ..Default::default() }
}

/// Everybody on the other side is one person.
fn as_one_person(m: &mut Meeting) {
    m.transcript.iter_mut().filter(|s| is_other_side(s)).for_each(|s| s.speaker = Some(0));
    m.people = vec![somebody(0)];
    without_the_silent(m);
}

/// Who has no sentence is no longer among the people. The numbers of the others stay.
fn without_the_silent(m: &mut Meeting) {
    let transcript = &m.transcript;
    m.people.retain(|p| transcript.iter().any(|s| is_other_side(s) && s.speaker == Some(p.speaker)));
}

/// Gives the sentences their speakers, and the meeting its people. The answer has the person's number for each voice, and
/// None for a voice that is nobody's.
pub fn tell_apart(m: &mut Meeting, voices: &Voices) -> Vec<Option<i64>> {
    let all = voices.speaking(0.0, f64::MAX);
    let speech: f64 = all.iter().map(|(_, ms)| ms).sum();
    let is_somebody = |voice: usize| all.iter().any(|(v, ms)| *v == voice && (*ms >= LEAST_MS || *ms >= LEAST_SHARE * speech));
    // Whose voice a sentence is, and whether it is the only one in it.
    let voice_of = |s: &Segment| {
        let heard = voices.speaking(s.from?, s.to?);
        let (voice, ms) = *heard.first()?;
        let speech: f64 = heard.iter().map(|(_, ms)| ms).sum();
        (is_other_side(s) && is_somebody(voice) && ms >= MOST * speech).then_some((voice, heard.len() == 1))
    };
    let found: Vec<Option<(usize, bool)>> = m.transcript.iter().map(voice_of).collect();
    let mut people = 0..;
    // The voices are in the order in which they first speak.
    let numbers: Vec<Option<i64>> = (0..voices.prints.len()).map(|voice| found.iter().flatten().any(|(v, _)| *v == voice).then(|| people.next()).flatten()).collect();
    for (s, found) in m.transcript.iter_mut().zip(found).filter(|(s, _)| is_other_side(s)) {
        s.speaker = found.and_then(|(voice, _)| numbers[voice]);
        s.one_voice = found.is_some_and(|(_, alone)| alone);
    }
    m.people = numbers.iter().flatten().map(|number| somebody(*number)).collect();
    let has_voice = |s: &Segment| s.from.zip(s.to).is_some_and(|(from, to)| !voices.speaking(from, to).is_empty());
    if m.people.is_empty() && !m.transcript.iter().any(|s| is_other_side(s) && has_voice(s)) {
        // Somebody was there, too quiet for the model. When it heard voices and no sentence is one person's, a name would
        // stand on the words of two.
        as_one_person(m);
    }
    numbers
}

/// The sentences that are this person's now and in which nobody else speaks.
pub fn alone(m: &Meeting, speaker: i64) -> Vec<Clip> {
    let theirs = m.transcript.iter().filter(|s| is_other_side(s) && s.speaker == Some(speaker) && s.one_voice);
    theirs.filter_map(|s| Some(Clip { from: s.from?, to: s.to? })).collect()
}

/// The two longest sentences in which only this person speaks, the longest first.
pub fn clips(m: &Meeting, speaker: i64) -> Vec<Clip> {
    let mut clips = alone(m, speaker);
    clips.retain(|clip| CLIP_MS.contains(&(clip.to - clip.from)));
    clips.sort_by(|a, b| (b.to - b.from).total_cmp(&(a.to - a.from)));
    clips.truncate(CLIPS);
    clips
}

/// The voice was compared with the saved people. The name of one is a guess, and of several the user has to choose.
pub fn recognise(m: &mut Meeting, speaker: i64, found: Match) {
    let Ok(p) = person(m, speaker) else { return };
    match found {
        Match::None => {}
        Match::One(saved) => (p.name, p.person_id) = (Some(saved.name.clone()), Some(saved.id.clone())),
        Match::Several(people) => p.offered = people.iter().map(|saved| saved.id.clone()).collect(),
    }
}

/// The user has chosen this one of the saved people who were offered. The name is a guess until `name` or `confirm`.
pub fn choose(m: &mut Meeting, speaker: i64, saved: &SavedPerson) {
    if person(m, speaker).is_ok_and(|p| p.offered.contains(&saved.id)) {
        recognise(m, speaker, Match::One(saved));
    }
}

/// The voice of this person is saved now, and is from this meeting too. None: it is not saved any more.
pub fn link(m: &mut Meeting, speaker: i64, saved: Option<String>) -> Result<(), String> {
    let p = person(m, speaker)?;
    (p.voice_saved, p.person_id) = (saved.is_some(), saved);
    Ok(())
}

/// The voice of this saved person is forgotten, or with None everybody's. The names stay. Whether there was anything of it.
pub fn forget(m: &mut Meeting, saved: Option<&str>) -> bool {
    let goes = |id: &String| saved.is_none_or(|saved| saved == id);
    let mut changed = false;
    for p in &mut m.people {
        let offered = p.offered.len();
        p.offered.retain(|id| !goes(id));
        let linked = p.person_id.as_ref().is_some_and(goes);
        if linked {
            (p.person_id, p.voice_saved) = (None, false);
        }
        changed |= linked || p.offered.len() != offered;
    }
    changed
}

fn person(m: &mut Meeting, speaker: i64) -> Result<&mut Person, String> {
    m.people.iter_mut().find(|p| p.speaker == speaker).ok_or_else(|| t("This person is no longer in the meeting."))
}

/// The user names somebody. Typing nothing takes the name away. The same name for two people makes them one.
pub fn name(m: &mut Meeting, speaker: i64, typed: &str) -> Result<(), String> {
    let name = clean_name(typed);
    if name.as_deref().is_some_and(is_label) {
        return Err(t("The transcript already uses this word for somebody else. Enter a name."));
    }
    let p = person(m, speaker)?;
    let is_same = matches!((&p.name, &name), (Some(before), Some(now)) if is_same_name(before, now));
    // Another name is another person than the one whose voice was saved.
    let saved = is_same.then(|| (p.person_id.take(), p.voice_saved));
    let (person_id, voice_saved) = saved.unwrap_or_default();
    *p = Person { speaker, confirmed: name.is_some(), name, person_id, voice_saved, offered: vec![] };
    one_for_each_name(m);
    Ok(())
}

/// The user says whether a name that is a guess is right.
pub fn confirm(m: &mut Meeting, speaker: i64, yes: bool) -> Result<(), String> {
    let p = person(m, speaker)?;
    if !yes {
        *p = somebody(speaker);
        return Ok(());
    }
    if p.name.is_none() {
        return Err(t("This person has no name yet."));
    }
    p.confirmed = true;
    one_for_each_name(m);
    Ok(())
}

/// Joins those of whom the user has said that they have the same name, to the one with the lowest number. A name that is a
/// guess joins nobody: the voice can be somebody else's, and nothing takes them apart again.
fn one_for_each_name(m: &mut Meeting) {
    let mut people: Vec<Person> = vec![];
    for p in std::mem::take(&mut m.people) {
        let same = |other: &&mut Person| other.confirmed && p.confirmed && matches!((&other.name, &p.name), (Some(a), Some(b)) if is_same_name(a, b));
        match people.iter_mut().find(same) {
            Some(first) => {
                m.transcript.iter_mut().filter(|s| is_other_side(s) && s.speaker == Some(p.speaker)).for_each(|s| s.speaker = Some(first.speaker));
                if first.person_id.is_none() {
                    (first.person_id, first.voice_saved) = (p.person_id, p.voice_saved);
                } else if first.person_id == p.person_id {
                    first.voice_saved |= p.voice_saved;
                }
            }
            None => people.push(p),
        }
    }
    m.people = people;
}

/// The user gives the other side's sentences from one place in the transcript to another, both included, to somebody.
pub fn assign(m: &mut Meeting, from: usize, to: usize, whom: To) -> Result<(), String> {
    if !m.transcript.get(from..=to).is_some_and(|stretch| stretch.iter().any(is_other_side)) {
        return Err(t("This line is no longer in the meeting."));
    }
    let speaker = match whom {
        To::Person(speaker) => person(m, speaker)?.speaker,
        To::New => {
            if m.people.is_empty() {
                as_one_person(m);
            }
            let speaker = m.people.iter().map(|p| p.speaker).max().map_or(0, |last| last + 1);
            m.people.push(somebody(speaker));
            speaker
        }
    };
    m.transcript[from..=to].iter_mut().filter(|s| is_other_side(s)).for_each(|s| s.speaker = Some(speaker));
    without_the_silent(m);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::people_worker::Turn;
    use crate::saved_people::tests::saved_person;
    use crate::speakers::{label, who, Reader};

    /// A sentence of the other side between two moments, in seconds.
    fn them(from: f64, to: f64) -> Segment {
        Segment { text: format!("from {from}"), channel: Some("them".into()), from: Some(from * 1000.0), to: Some(to * 1000.0), ..Default::default() }
    }

    fn you(from: f64, to: f64) -> Segment {
        Segment { channel: Some("you".into()), ..them(from, to) }
    }

    /// Who speaks from when to when, in seconds. The voices are 0, 1 and so on.
    fn voices(turns: &[(f64, f64, usize)]) -> Voices {
        let count = turns.iter().map(|turn| turn.2 + 1).max().unwrap_or(0);
        Voices { turns: turns.iter().map(|&(from, to, voice)| Turn { from: from * 1000.0, to: to * 1000.0, voice }).collect(), prints: vec![vec![0.5]; count] }
    }

    fn meeting(transcript: Vec<Segment>) -> Meeting {
        Meeting { transcript, ..Default::default() }
    }

    fn speakers(m: &Meeting) -> Vec<Option<i64>> {
        m.transcript.iter().map(|s| s.speaker).collect()
    }

    fn numbers(m: &Meeting) -> Vec<i64> {
        m.people.iter().map(|p| p.speaker).collect()
    }

    /// The labels of the transcript as the page has them.
    fn labels(m: &Meeting) -> Vec<String> {
        m.transcript.iter().map(|s| label(m, who(m, s), Reader::Page).text).collect()
    }

    #[test]
    fn a_sentence_is_whose_voice_has_sixty_percent_of_its_speech() {
        let mut m = meeting(vec![them(0.0, 20.0), you(5.0, 9.0), them(20.0, 30.0), them(30.0, 40.0), them(40.0, 50.0), Segment { from: None, to: None, ..them(41.0, 42.0) }]);
        // The third is 6 s against 4, the fourth 5.9 against 4.1, and in the fifth nobody is heard.
        let told = tell_apart(&mut m, &voices(&[(1.0, 19.0, 0), (20.0, 26.0, 1), (26.0, 30.0, 0), (30.0, 35.9, 1), (35.9, 40.0, 0)]));
        assert_eq!((told, speakers(&m)), (vec![Some(0), Some(1)], vec![Some(0), None, Some(1), None, None, None]));
        assert_eq!(m.people, [0, 1].map(|speaker| Person { speaker, ..Default::default() }));
        assert_eq!(labels(&m), ["Speaker 1", "You", "Speaker 2", "Them", "Them", "Them"]);
    }

    #[test]
    fn of_a_sentence_only_the_speech_counts_and_not_its_pauses() {
        let mut m = meeting(vec![them(0.0, 28.0), them(30.0, 50.0)]);
        tell_apart(&mut m, &voices(&[(3.0, 5.0, 0), (30.0, 50.0, 1)]));
        assert_eq!(speakers(&m), [Some(0), Some(1)]);
    }

    #[test]
    fn people_are_numbered_in_the_order_in_which_they_first_speak() {
        // The second voice never has most of a sentence, so it is nobody, and there is no gap in the numbers.
        let mut m = meeting(vec![them(0.0, 20.0), them(20.0, 60.0), them(60.0, 80.0)]);
        let told = tell_apart(&mut m, &voices(&[(0.0, 20.0, 0), (20.0, 32.0, 1), (32.0, 60.0, 2), (60.0, 80.0, 2)]));
        assert_eq!((told, speakers(&m), numbers(&m)), (vec![Some(0), None, Some(1)], vec![Some(0), Some(1), Some(1)], vec![0, 1]));
    }

    #[test]
    fn a_voice_with_little_of_the_speech_and_little_at_all_is_nobody() {
        let talk = |seconds: f64, little: f64| {
            let mut m = meeting(vec![them(0.0, seconds), them(seconds, seconds + little)]);
            tell_apart(&mut m, &voices(&[(0.0, seconds, 0), (seconds, seconds + little, 1)]));
            (labels(&m), numbers(&m))
        };
        let (one, two) = ((vec!["Them".to_string(); 2], vec![0]), (vec!["Speaker 1".to_string(), "Speaker 2".into()], vec![0, 1]));
        assert_eq!(talk(400.0, 9.9), one);
        assert_eq!(talk(400.0, 10.0), two, "10 seconds are somebody");
        assert_eq!(talk(200.0, 6.5), two, "and so are 3 percent");
        // Its sentences go to nobody else, and it still counts as speech.
        let mut m = meeting(vec![them(0.0, 400.0), them(400.0, 410.0), them(410.0, 800.0)]);
        tell_apart(&mut m, &voices(&[(0.0, 400.0, 0), (400.0, 405.0, 1), (405.0, 410.0, 0), (410.0, 800.0, 2)]));
        assert_eq!((labels(&m), numbers(&m)), (vec!["Speaker 1".to_string(), "Them".into(), "Speaker 2".into()], vec![0, 1]));
    }

    #[test]
    fn a_meeting_in_which_the_model_hears_nobody_has_one_person_who_can_be_named() {
        // The second time it hears two, but in no sentence.
        for heard in [voices(&[]), voices(&[(20.0, 24.0, 0), (24.0, 28.0, 1)])] {
            let mut m = meeting(vec![them(0.0, 10.0), you(10.0, 12.0), Segment { from: None, to: None, ..them(12.0, 13.0) }]);
            tell_apart(&mut m, &heard);
            assert_eq!((numbers(&m), labels(&m)), (vec![0], vec!["Them".to_string(), "You".into(), "Them".into()]));
            name(&mut m, 0, "Ayşe").unwrap();
            assert_eq!(labels(&m), ["Ayşe", "You", "Ayşe"]);
        }
    }

    #[test]
    fn when_no_sentence_is_one_persons_nobody_gets_the_words_of_two() {
        let mut m = meeting(vec![them(0.0, 10.0), you(10.0, 12.0), them(12.0, 16.0)]);
        tell_apart(&mut m, &voices(&[(0.0, 5.0, 0), (5.0, 10.0, 1), (12.0, 14.0, 1), (14.0, 16.0, 0)]));
        assert_eq!((numbers(&m), speakers(&m), labels(&m)), (vec![], vec![None; 3], ["Them", "You", "Them"].map(String::from).to_vec()));
    }

    #[test]
    fn without_a_sentence_of_the_other_side_there_is_nobody() {
        for transcript in [vec![], vec![you(0.0, 5.0)], vec![Segment { text: " ".into(), ..them(0.0, 5.0) }]] {
            let mut m = meeting(transcript);
            assert!(!can_be_told_apart(&m));
            let before = m.clone();
            tell_apart(&mut m, &voices(&[(0.0, 5.0, 0)]));
            assert_eq!(m, before);
        }
        assert!(can_be_told_apart(&meeting(vec![you(0.0, 5.0), them(5.0, 6.0)])));
        assert!(!can_be_told_apart(&meeting(vec![Segment { from: None, ..them(5.0, 6.0) }])));
        // Deepgram hears both sides as one, and has numbers of its own.
        let mut m = meeting(vec![Segment { channel: None, speaker: Some(1), ..them(5.0, 6.0) }]);
        assert!(!can_be_told_apart(&m));
        tell_apart(&mut m, &voices(&[(0.0, 9.0, 0)]));
        assert_eq!((speakers(&m), numbers(&m)), (vec![Some(1)], vec![]));
    }

    #[test]
    fn the_clips_are_the_two_longest_sentences_of_one_voice_alone() {
        let at = |from: f64, to: f64| Clip { from: from * 1000.0, to: to * 1000.0 };
        // Too long, with a word of somebody else, too short, then three that are right, and the user's in between.
        let mut m = meeting(vec![them(0.0, 11.0), them(20.0, 29.0), them(30.0, 32.9), them(40.0, 44.0), them(50.0, 60.0), you(51.0, 59.0), them(70.0, 73.0), them(80.0, 100.0)]);
        tell_apart(&mut m, &voices(&[(0.0, 28.5, 0), (28.5, 29.0, 1), (30.0, 73.0, 0), (80.0, 100.0, 1)]));
        assert_eq!((clips(&m, 0), clips(&m, 1)), (vec![at(50.0, 60.0), at(40.0, 44.0)], vec![]));
        // A line that is somebody else's takes its clip along.
        assign(&mut m, 4, 4, To::Person(1)).unwrap();
        assert_eq!((clips(&m, 0), clips(&m, 1)), (vec![at(40.0, 44.0), at(70.0, 73.0)], vec![at(50.0, 60.0)]));
        assert_eq!(clips(&m, 7), []);
    }

    /// Three people with a sentence each, one more of the second, and one that is nobody's.
    fn three() -> Meeting {
        let mut m = meeting(vec![them(0.0, 20.0), them(20.0, 40.0), them(40.0, 60.0), you(60.0, 65.0), them(70.0, 80.0), them(80.0, 90.0)]);
        tell_apart(&mut m, &voices(&[(0.0, 20.0, 0), (20.0, 40.0, 1), (40.0, 60.0, 2), (70.0, 75.0, 0), (75.0, 80.0, 1), (80.0, 90.0, 1)]));
        assert_eq!(labels(&m), ["Speaker 1", "Speaker 2", "Speaker 3", "You", "Them", "Speaker 2"]);
        m
    }

    /// The voice of somebody who was saved is recognised.
    fn guess(m: &mut Meeting, speaker: i64, name: &str) {
        recognise(m, speaker, Match::One(&saved_person("saved", name)));
    }

    #[test]
    fn a_saved_voice_gives_its_name_as_a_guess_and_of_several_the_user_chooses() {
        let (ayse, elif) = (saved_person("a", "Ayşe"), saved_person("e", "Elif"));
        let mut m = three();
        recognise(&mut m, 0, Match::One(&ayse));
        recognise(&mut m, 1, Match::Several(vec![&ayse, &elif]));
        recognise(&mut m, 2, Match::None);
        assert_eq!(labels(&m)[..3], ["Ayşe?", "Speaker 2", "Speaker 3"]);
        assert_eq!(m.people[1], Person { speaker: 1, offered: vec!["a".into(), "e".into()], ..Default::default() });
        assert_eq!(m.people[2], Person { speaker: 2, ..Default::default() });

        // One of the two, or somebody else. Nobody is offered after that.
        let mut chosen = m.clone();
        choose(&mut chosen, 1, &elif);
        name(&mut chosen, 1, "elif").unwrap();
        assert_eq!(chosen.people[1], Person { speaker: 1, name: Some("elif".into()), confirmed: true, person_id: Some("e".into()), ..Default::default() });
        let mut other = m.clone();
        choose(&mut other, 1, &saved_person("z", "Zeynep"));
        name(&mut other, 1, "Zeynep").unwrap();
        assert_eq!(other.people[1], Person { speaker: 1, name: Some("Zeynep".into()), confirmed: true, ..Default::default() });
        confirm(&mut m, 1, false).unwrap();
        assert!(m.people[1].offered.is_empty(), "nor when it is neither of them");
    }

    #[test]
    fn a_link_to_a_saved_voice_goes_with_another_name_and_stays_when_two_become_one() {
        let mut m = three();
        name(&mut m, 0, "Ayşe").unwrap();
        link(&mut m, 0, Some("a".into())).unwrap();
        assert_eq!((m.people[0].person_id.as_deref(), m.people[0].voice_saved), (Some("a"), true));
        name(&mut m, 0, "AYŞE").unwrap();
        assert!(m.people[0].voice_saved);
        // Whoever joins them brings the link along, whichever of the two has it.
        for (first, second) in [(0, 1), (1, 0)] {
            let mut m = three();
            name(&mut m, first, "Ayşe").unwrap();
            link(&mut m, first, Some("a".into())).unwrap();
            name(&mut m, second, "Ayşe").unwrap();
            assert_eq!((m.people.len(), m.people[0].person_id.as_deref(), m.people[0].voice_saved), (2, Some("a"), true));
        }
        // The same saved voice twice, and only one of the two went into the mean.
        let mut twice = three();
        guess(&mut twice, 0, "Ayşe");
        guess(&mut twice, 1, "Ayşe");
        confirm(&mut twice, 1, true).unwrap();
        link(&mut twice, 1, Some("saved".into())).unwrap();
        confirm(&mut twice, 0, true).unwrap();
        assert_eq!((twice.people.len(), twice.people[0].voice_saved), (2, true));

        name(&mut m, 0, "Zeynep").unwrap();
        assert_eq!((&m.people[0].person_id, m.people[0].voice_saved), (&None, false));
        link(&mut m, 0, Some("z".into())).unwrap();
        link(&mut m, 0, None).unwrap();
        assert_eq!((&m.people[0].person_id, m.people[0].voice_saved, labels(&m)[0].as_str()), (&None, false, "Zeynep"));
        assert!(link(&mut m, 9, None).is_err());
    }

    #[test]
    fn of_a_voice_that_is_forgotten_only_the_name_stays() {
        let (ayse, elif) = (saved_person("a", "Ayşe"), saved_person("e", "Elif"));
        let mut m = three();
        recognise(&mut m, 0, Match::One(&ayse));
        recognise(&mut m, 1, Match::Several(vec![&ayse, &elif]));
        name(&mut m, 2, "Elif").unwrap();
        link(&mut m, 2, Some("e".into())).unwrap();
        let before = m.clone();
        assert!(!forget(&mut m, Some("z")) && m == before);
        assert!(forget(&mut m, Some("a")));
        assert_eq!((m.people[0].clone(), &m.people[1].offered), (Person { name: Some("Ayşe".into()), ..Default::default() }, &vec!["e".to_string()]));
        assert_eq!(m.people[2], before.people[2]);
        assert!(forget(&mut m, None) && !forget(&mut m, None));
        assert_eq!(m.people[2], Person { speaker: 2, name: Some("Elif".into()), confirmed: true, ..Default::default() });
        assert_eq!((labels(&m), &m.people[1].offered), (labels(&before), &vec![]));
    }

    #[test]
    fn a_voice_is_heard_in_the_sentences_that_are_the_persons_now() {
        let at = |m: &Meeting, speaker| alone(m, speaker).iter().map(|clip| (clip.from / 1000.0, clip.to / 1000.0)).collect::<Vec<_>>();
        // The fifth sentence has two voices in it.
        let mut m = three();
        assert_eq!((at(&m, 0), at(&m, 1)), (vec![(0.0, 20.0)], vec![(20.0, 40.0), (80.0, 90.0)]));
        assign(&mut m, 4, 5, To::Person(0)).unwrap();
        assert_eq!((at(&m, 0), at(&m, 1)), (vec![(0.0, 20.0), (80.0, 90.0)], vec![(20.0, 40.0)]));
        assert!(at(&m, 7).is_empty());
    }

    #[test]
    fn a_name_that_is_typed_is_certain_and_an_empty_one_takes_it_away() {
        let mut m = three();
        name(&mut m, 1, " Ayşe:\n").unwrap();
        assert_eq!(labels(&m), ["Speaker 1", "Ayşe", "Speaker 3", "You", "Them", "Ayşe"]);
        name(&mut m, 1, "  ").unwrap();
        assert_eq!((&m.people, labels(&m)), (&three().people, labels(&three())));
        guess(&mut m, 1, "Ayşe");
        name(&mut m, 1, "Ayşe").unwrap();
        assert_eq!((m.people[1].confirmed, m.people[1].person_id.as_deref()), (true, Some("saved")));
        // Another name is another person than the one whose voice was saved.
        name(&mut m, 1, "Zeynep").unwrap();
        assert_eq!((labels(&m)[1].as_str(), &m.people[1].person_id), ("Zeynep", &None));
        assert!(name(&mut m, 9, "Ayşe").is_err());
    }

    #[test]
    fn a_label_of_the_transcript_is_refused_as_a_name() {
        let mut m = three();
        for typed in ["You", "speaker 2", "Them:"] {
            assert!(name(&mut m, 0, typed).is_err(), "{typed}");
        }
        assert_eq!(m, three());
    }

    #[test]
    fn two_people_with_one_name_become_one() {
        let mut m = three();
        name(&mut m, 2, "İrem").unwrap();
        name(&mut m, 0, "irem").unwrap();
        assert_eq!((speakers(&m), numbers(&m)), (vec![Some(0), Some(1), Some(0), None, None, Some(1)], vec![0, 1]));
        assert_eq!(labels(&m), ["irem", "Speaker 2", "irem", "You", "Them", "Speaker 2"]);
        // The number of the third one stays.
        let mut m = three();
        name(&mut m, 0, "Ayşe").unwrap();
        name(&mut m, 1, "Ayşe").unwrap();
        assert_eq!((labels(&m), numbers(&m)), (["Ayşe", "Ayşe", "Speaker 3", "You", "Them", "Ayşe"].map(String::from).to_vec(), vec![0, 2]));
    }

    #[test]
    fn a_guess_is_joined_to_nobody_before_the_user_says_yes() {
        let mut m = three();
        guess(&mut m, 0, "Ayşe");
        name(&mut m, 1, "Ayşe").unwrap();
        assert_eq!(labels(&m), ["Ayşe?", "Ayşe", "Speaker 3", "You", "Them", "Ayşe"]);
        let mut no = m.clone();
        confirm(&mut no, 0, false).unwrap();
        assert_eq!(labels(&no), ["Speaker 1", "Ayşe", "Speaker 3", "You", "Them", "Ayşe"]);
        assert_eq!(no.people[0], Person::default());
        confirm(&mut m, 0, true).unwrap();
        assert_eq!((labels(&m)[..2].to_vec(), numbers(&m)), (vec!["Ayşe".to_string(), "Ayşe".into()], vec![0, 2]));
        assert_eq!(m.people[0].person_id.as_deref(), Some("saved"));
        assert!(confirm(&mut m, 2, true).is_err(), "there is no name to confirm");
        assert!(confirm(&mut m, 9, false).is_err());
    }

    #[test]
    fn a_stretch_goes_to_somebody_else_and_nothing_else_changes() {
        let mut m = three();
        assign(&mut m, 2, 4, To::Person(1)).unwrap();
        // The user's own line in between stays. Speaker 3 has nothing left, and goes.
        assert_eq!(labels(&m), ["Speaker 1", "Speaker 2", "Speaker 2", "You", "Speaker 2", "Speaker 2"]);
        assert_eq!((numbers(&m), m.transcript[3].speaker), (vec![0, 1], None));
        let texts = |m: &Meeting| m.transcript.iter().map(|s| (s.text.clone(), s.from)).collect::<Vec<_>>();
        assert_eq!(texts(&m), texts(&three()));
    }

    #[test]
    fn who_loses_the_last_sentence_goes_with_the_name() {
        let mut m = three();
        name(&mut m, 2, "Ayşe").unwrap();
        assign(&mut m, 2, 2, To::Person(0)).unwrap();
        assert_eq!((numbers(&m), labels(&m)[2].as_str()), (vec![0, 1], "Speaker 1"));
        assert!(assign(&mut m, 2, 2, To::Person(2)).is_err(), "nobody has this number any more");
    }

    #[test]
    fn somebody_new_gets_the_next_number() {
        let mut m = three();
        assign(&mut m, 5, 5, To::New).unwrap();
        assert_eq!((labels(&m)[5].as_str(), numbers(&m)), ("Speaker 4", vec![0, 1, 2, 3]));
        // Of the one person of a meeting, a line goes to a second one.
        let mut m = meeting(vec![them(0.0, 20.0), them(20.0, 30.0)]);
        tell_apart(&mut m, &voices(&[(0.0, 30.0, 0)]));
        assign(&mut m, 1, 1, To::New).unwrap();
        assert_eq!(labels(&m), ["Speaker 1", "Speaker 2"]);
        // Nobody was told apart in this one. Then the others are one person.
        let mut m = meeting(vec![them(0.0, 20.0), you(20.0, 21.0), them(21.0, 30.0)]);
        assign(&mut m, 0, 0, To::New).unwrap();
        assert_eq!(labels(&m), ["Speaker 2", "You", "Speaker 1"]);
    }

    #[test]
    fn a_line_that_is_not_there_or_is_the_users_changes_nothing() {
        let mut m = three();
        for (from, to) in [(3, 3), (5, 6), (4, 2), (99, 99), (0, usize::MAX)] {
            assert!(assign(&mut m, from, to, To::New).is_err(), "{from} to {to}");
        }
        assert_eq!(m, three());
    }
}
