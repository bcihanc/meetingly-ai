//! Who does a task of a report. The model begins each task with them and a colon: "You: …", "Ayşe: …". The task stays as the
//! model has written it, because the search, the questions about meetings and the account read it. Only what stands for the
//! user or for a label of the transcript is stored as that data word, which whoever shows the task translates.

use crate::archive::speaks_turkish;
use crate::i18n::{lower, t, tv};
use crate::meetings::Meeting;
use crate::search::{each_word, Telling};
use crate::speakers::{clean_name, data_word, is_same_name, Reader};
use regex::Regex;
use std::borrow::Cow;
use std::sync::LazyLock;

/// What a model can call the user, who is "You" in the transcript.
const THE_USER: [&str; 6] = ["you", "siz", "sen", "user", "the user", "kullanıcı"];
/// What stands before a colon in a report and is nobody, or everybody.
const NOBODY: &str = "
    herkes hepimiz hepiniz hepsi biz bizler onlar ekip ekibi takım takımı taraf tarafı tüm bütün bu şu o
    not notlar görev görevler karar kararlar öncelik öncelikli önemli acil tarih konu sonuç durum hedef rapor toplantı proje müşteri
    bugün yarın pazartesi salı çarşamba perşembe cuma cumartesi pazar
    everyone everybody all team the we they note notes task tasks todo action actions decision priority important urgent deadline date
    topic status next report meeting project customer client today tomorrow monday tuesday wednesday thursday friday saturday sunday";
const NAME_WORDS: usize = 4;

/// A task as it is stored, and who does it: "You", a label such as "Speaker 2", or a name. None when nobody is named. `user` is
/// the name that the user goes by, or empty.
pub fn assign(task: String, m: &Meeting, user: &str) -> (String, Option<String>) {
    // Without a space it is a time or an address.
    let Some((who, what)) = task.split_once(':').filter(|(who, what)| !who.trim().is_empty() && what.starts_with(char::is_whitespace)) else { return (task, None) };
    match one(who, m, user) {
        Some(owner) if data_word(&owner).is_some() => (format!("{owner}:{what}"), Some(owner)),
        Some(owner) => (task, Some(owner)),
        None => {
            let owner = several(who, m, user);
            (task, owner)
        }
    }
}

/// "Mehmet ve Zeynep". The user's when the user is one of them.
fn several(who: &str, m: &Meeting, user: &str) -> Option<String> {
    static AND: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+(?:ve|and|&|/)\s+|,\s+").unwrap());
    if !AND.is_match(who) {
        return None;
    }
    let owners = AND.split(who).map(|part| one(part, m, user)).collect::<Option<Vec<String>>>()?;
    Some(if owners.iter().any(|owner| owner == "You") { "You".into() } else { who.trim().into() })
}

fn one(who: &str, m: &Meeting, user: &str) -> Option<String> {
    let who = clean_name(who)?;
    let simple = [" bey", " hanım"].iter().find_map(|title| lower(&who).ends_with(title).then(|| who.chars().take(who.chars().count() - title.chars().count()).collect())).unwrap_or(who.clone());
    let known: Vec<&str> = m.people.iter().filter_map(|p| p.name.as_deref()).collect();
    // In the transcript the user is "You", so somebody with the same name is the one that a report calls by it.
    if let Some(name) = known.iter().find(|name| is_same_name(name, &simple)) {
        return Some(name.to_string());
    }
    if THE_USER.contains(&&*lower(&who)) || is_same_name(user, &simple) {
        return Some("You".into());
    }
    if let Some(word) = data_word(&who) {
        return Some(word).filter(|word| word != "Unknown");
    }
    // "Ayşe" for Ayşe Yılmaz, as long as there is only one.
    let begins = |name: &str| name.chars().count() > simple.chars().count() && is_same_name(&name.chars().take(simple.chars().count() + 1).collect::<String>(), &format!("{simple} "));
    let called: Vec<&str> = known.into_iter().chain([user]).filter(|name| begins(name)).collect();
    match called[..] {
        [name] => Some(if name == user { "You".into() } else { name.to_string() }),
        _ => is_a_name(&simple, m).then_some(who),
    }
}

/// Whether this looks like the name of somebody whom the meeting does not know. A word that is written small in the transcript
/// is none.
fn is_a_name(who: &str, m: &Meeting) -> bool {
    let words: Vec<&str> = who.split(' ').collect();
    let capital = |word: &&str| word.starts_with(char::is_uppercase) && word.chars().all(|c| c.is_alphabetic() || matches!(c, '.' | '-' | '\'' | '’'));
    if words.len() > NAME_WORDS || !words.iter().all(capital) || words.iter().any(|word| NOBODY.split_whitespace().any(|nobody| lower(word) == nobody)) {
        return false;
    }
    let (said, mut small) = (m.text(Reader::Model), String::new());
    each_word(&said, |_, at| {
        // "ali’ye": the engine has only missed the capital letter.
        if said[at.clone()].starts_with(char::is_lowercase) && !said[at.end..].starts_with(['\'', '’']) {
            small = std::mem::take(&mut small) + &said[at] + " ";
        }
        true
    });
    Telling::new(who, "", speaks_turkish(m)).found_in(&small) == 0
}

fn label_of<'a>(task: &'a str, owner: Option<&str>) -> Option<(String, &'a str)> {
    let word = data_word(owner?)?;
    let what = task.strip_prefix(word.as_str())?;
    what.starts_with(':').then_some((word, what))
}

/// A task without the "You: " or "Speaker 2: " before it. A name stays, because it can be said in the meeting.
pub fn without_label<'a>(task: &'a str, owner: Option<&str>) -> &'a str {
    label_of(task, owner).map_or(task, |(_, what)| what[1..].trim_start())
}

/// A task as the user reads it, with the label translated. The page does the same (taskText in src/lib/meetings.ts).
pub fn as_read<'a>(task: &'a str, owner: Option<&str>) -> Cow<'a, str> {
    let Some((word, what)) = label_of(task, owner) else { return task.into() };
    let label = match word.strip_prefix("Speaker ") {
        Some(n) => tv("Speaker {n}", &[("n", n.into())]),
        None => t(&word),
    };
    format!("{label}{what}").into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::in_language;
    use crate::meetings::{Person, Segment};

    /// Ayşe Yılmaz and Mehmet on the other side, and somebody without a name.
    fn meeting(said: &str) -> Meeting {
        let person = |speaker, name: Option<&str>| Person { speaker, name: name.map(String::from), confirmed: speaker == 0, person_id: None };
        let transcript = vec![Segment { text: said.into(), channel: Some("them".into()), speaker: Some(0), ..Default::default() }];
        Meeting { language: "tr".into(), transcript, people: vec![person(0, Some("Ayşe Yılmaz")), person(1, Some("Mehmet")), person(2, None)], ..Default::default() }
    }

    const SAID: &str = "Bugün raporu ve bütçeyi konuşalım, müşteri ekibi bekliyor. Satış tarafı da gelsin. ali'ye sorarız.";

    fn owner(task: &str) -> Option<String> {
        assign(task.into(), &meeting(SAID), "Cihan Cengiz").1
    }

    #[test]
    fn a_task_begins_with_who_does_it() {
        for (task, who) in [
            ("You: teklifi hazırla", "You"),
            ("Ayşe Yılmaz: teklifi hazırlar", "Ayşe Yılmaz"),
            ("ayşe yılmaz: teklifi hazırlar", "Ayşe Yılmaz"),
            ("Ayşe: teklifi hazırlar", "Ayşe Yılmaz"),
            ("Ayşe Hanım: teklifi hazırlar", "Ayşe Yılmaz"),
            ("Mehmet Bey: teklifi hazırlar", "Mehmet"),
            ("Speaker 3: teklifi hazırlar", "Speaker 3"),
            ("Them: teklifi hazırlar", "Them"),
            // Nobody of the meeting, but a name.
            ("Zeynep: teklifi hazırlar", "Zeynep"),
            ("Ali: teklifi hazırlar", "Ali"),
            ("Ann-Marie O’Neil: teklifi hazırlar", "Ann-Marie O’Neil"),
            ("Mehmet ve Zeynep: teklifi hazırlar", "Mehmet ve Zeynep"),
        ] {
            assert_eq!(assign(task.into(), &meeting(SAID), "Cihan Cengiz"), (task.to_string(), Some(who.into())), "{task}");
        }
    }

    #[test]
    fn the_name_and_the_other_words_for_the_user_become_you() {
        for who in ["Cihan Cengiz", "Cihan", "Cihan Bey", "cihan", "Siz", "Sen", "Kullanıcı", "User"] {
            assert_eq!(assign(format!("{who}: 10:30’da ara"), &meeting(SAID), "Cihan Cengiz"), ("You: 10:30’da ara".into(), Some("You".into())), "{who}");
        }
        // A task of two people stays as it is written, and is one of the user's.
        assert_eq!(assign("Siz ve Ayşe: ara".into(), &meeting(SAID), ""), ("Siz ve Ayşe: ara".into(), Some("You".into())));
        assert_eq!(assign("Cihan: ara".into(), &meeting(SAID), "").1.as_deref(), Some("Cihan"), "nobody has said who the user is");
        // Two of them: only the whole name tells.
        let mut m = meeting(SAID);
        m.people[1].name = Some("Cihan Demir".into());
        let owner = |task: &str| assign(task.into(), &m, "Cihan Cengiz").1.unwrap();
        assert_eq!([owner("Cihan: ara"), owner("Cihan Demir: ara"), owner("Cihan Cengiz: ara")], ["Cihan", "Cihan Demir", "You"]);
        m.people[1].name = Some("Cihan".into());
        assert_eq!(assign("Cihan: ara".into(), &m, "Cihan").1.as_deref(), Some("Cihan"), "the user is You in the transcript, so this is the other one");
    }

    #[test]
    fn what_only_looks_like_a_name_is_none() {
        for task in [
            "Herkes: takvime baksın", "Ekip: testleri bitirsin", "Tüm ekip: baksın", "Not: cuma tatil", "Saat 10:30’da ara", "Saat 10: ara", "Teklifi hazırla", "Öncelik: yüksek", "Everyone: read it", "Unknown: ara",
            // Words of the meeting, whatever their endings are.
            "Rapor: cuma günü çıkacak", "Müşteri: bilgilendirilecek", "Satış ekibi: arayacak", "Bütçe Ekibi: hazırlasın",
            "yarın sabah: ara", "https://a.b: aç", ": ara", "Ayşe:", "Ayşe’nin dün anlattığı ve hepimizin uzun uzun konuştuğu konu şu: ara",
        ] {
            assert_eq!(assign(task.into(), &meeting(SAID), "Cihan Cengiz"), (task.to_string(), None), "{task}");
        }
        assert_eq!(owner("Bu: ara"), None);
    }

    #[test]
    fn the_label_of_a_task_is_translated_for_the_reader_and_a_name_is_not() {
        in_language("tr", || {
            assert_eq!(as_read("You: teklifi hazırla", Some("You")), "Siz: teklifi hazırla");
            assert_eq!(as_read("Speaker 2: arar", Some("Speaker 2")), "Konuşmacı 2: arar");
            // A model can translate it by itself. It is stored as the data word all the same.
            let stored = |task: &str| assign(task.into(), &meeting(SAID), "");
            assert_eq!(stored("Konuşmacı 3: arar"), ("Speaker 3: arar".into(), Some("Speaker 3".into())));
            assert_eq!(stored("Karşı taraf: arar"), ("Them: arar".into(), Some("Them".into())));
        });
        assert_eq!(as_read("Ayşe: arar", Some("Ayşe Yılmaz")), "Ayşe: arar");
        assert_eq!(as_read("Siz ve Ayşe: arar", Some("You")), "Siz ve Ayşe: arar");
        assert_eq!(as_read("You: teklifi hazırla", None), "You: teklifi hazırla", "an old report stays as it is");
        assert_eq!(without_label("You: teklifi hazırla", Some("You")), "teklifi hazırla");
        assert_eq!(without_label("Ayşe: arar", Some("Ayşe Yılmaz")), "Ayşe: arar");
    }
}
