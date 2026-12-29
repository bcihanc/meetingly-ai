//! Who does a task of a report. The model begins each task with them and a colon: "You: …", "Ayşe: …", "You ve Ayşe: …". The
//! task stays as the model has written it, because the search, the questions about meetings and the account read it. Only what
//! stands for the user or for a label of the transcript is stored as that data word, which whoever shows the task translates.

use crate::archive::speaks_turkish;
use crate::i18n::{lower, t, translate, tv};
use crate::meetings::Meeting;
use crate::search::{each_word, Telling};
use crate::speakers::{clean_name, data_word, is_same_name, Reader};
use regex::{Captures, Regex};
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::sync::LazyLock;

/// What a model can call the user, who is "You" in the transcript.
const THE_USER: [&str; 3] = ["you", "siz", "sen"];
/// It can use these words too, but a meeting about software has them in its topics: "Kullanıcı ve yetki yönetimi".
const A_USER: [&str; 3] = ["user", "the user", "kullanıcı"];
/// What stands before a colon in a report and is nobody, or everybody.
const NOBODY: &str = "
    herkes hepimiz hepiniz hepsi biz bizler onlar ekip ekibi takım takımı taraf tarafı tüm bütün bu şu o
    not notlar görev görevler karar kararlar öncelik öncelikli önemli acil tarih konu sonuç durum hedef rapor toplantı proje müşteri
    bugün yarın pazartesi salı çarşamba perşembe cuma cumartesi pazar
    everyone everybody all team the we they note notes task tasks todo action actions decision priority important urgent deadline date
    topic status next report meeting project customer client today tomorrow monday tuesday wednesday thursday friday saturday sunday";
const NAME_WORDS: usize = 4;

/// What is said about somebody in round brackets.
static NOTE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\(([^()]*)\)").unwrap());
/// What stands between several people, and a note, which can have the same in it.
static BETWEEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\([^()]*\)|\s+(?:ve|and|ile)\s+|\s*[/&]\s*|\s*,\s+").unwrap());
/// "Unknown" among others, with what stands between it and them.
static UNKNOWN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*Unknown(?:\s+(?:ve|and|ile)\s+|\s*[/&]\s*|\s*,\s+)|(?:\s+(?:ve|and|ile)\s+|\s*[/&]\s*|\s*,\s+)Unknown\b").unwrap());
/// Between two owners as they are stored.
const AND: &str = ", ";

/// A task as it is stored, and who does it: "You", a label such as "Speaker 2", or a name. Of several people it is all of them,
/// with ", " between them: "You, Ayşe Yılmaz". No name has that in it. None when nobody is named. `user` is the name that the
/// user goes by, or empty.
pub fn assign(task: String, m: &Meeting, user: &str) -> (String, Option<String>) {
    // Without a space it is a time or an address.
    let Some((who, what)) = task.split_once(':').filter(|(who, what)| !who.trim().is_empty() && what.starts_with(char::is_whitespace)) else { return (task, None) };
    match one(who, m, user) {
        Some(owner) if data_word(&owner).is_some() => (format!("{owner}:{what}"), Some(owner)),
        Some(owner) => (task, Some(owner)),
        None if data_word(who).is_some() => (what.trim_start().into(), None),
        None => match several(who, m, user) {
            Some((who, owners)) => (format!("{who}:{what}"), Some(owners)),
            None => (without_unknown(who, what), None),
        },
    }
}

/// "Unknown ve rapor ekibi: …" has no owner, so nobody would translate the word.
fn without_unknown(who: &str, what: &str) -> String {
    let others = UNKNOWN.replace_all(who, "");
    if data_word(&others).is_some() { what.trim_start().into() } else { format!("{others}:{what}") }
}

/// "Siz ve Ayşe (satış)" as it is stored, "You ve Ayşe (satış)", and the owners in it.
fn several(who: &str, m: &Meeting, user: &str) -> Option<(String, String)> {
    let mut parts = vec![0..who.len()];
    for between in BETWEEN.find_iter(who).filter(|between| !between.as_str().starts_with('(')) {
        parts.last_mut()?.end = between.start();
        parts.push(between.end()..who.len());
    }
    let (mut stored, mut owners) = (String::new(), vec![]);
    let (mut a_user, mut stranger, mut unnamed) = (false, false, false);
    let mut i = 0;
    while i < parts.len() {
        // "Demir, Mehmet" and "Kaya ve Oğulları" are names, too.
        let last = (i..parts.len().min(i + NAME_WORDS)).rev().find(|&last| last == i || person(&who[parts[i].start..parts[last].end], m).is_some())?;
        let part = &who[parts[i].start..parts[last].end];
        let (name, notes) = match person(part, m) {
            Some(name) => (Some(name), vec![]),
            None => (clean_name(&NOTE.replace_all(part, " ")), NOTE.captures_iter(part).map(|note| note.get(1).unwrap().as_str()).collect()),
        };
        let mut shown = part.to_string();
        // "Unknown" is nobody, also beside others.
        if let Some(name) = name.filter(|name| data_word(name).as_deref() != Some("Unknown")) {
            let is_certain = |name: &str| known(name, m, user).is_some();
            let owner = one(&name, m, user);
            if !is_certain(&name) {
                let is_a_user = owner.as_deref() == Some("You");
                a_user |= is_a_user;
                stranger |= !is_a_user || !notes.iter().all(|note| is_certain(note));
            }
            unnamed |= owner.is_none();
            if let Some(label) = owner.as_deref().and_then(data_word) {
                // "You (Cihan)" says it twice.
                let says_more = |note: &&&str| label != "You" || one(note, m, user).as_deref() != Some("You");
                shown = notes.iter().filter(says_more).fold(label.clone(), |shown, note| format!("{shown} ({note})"));
            }
            let owner = owner.unwrap_or(name);
            if !owners.contains(&owner) {
                owners.push(owner);
            }
        }
        stored += &shown;
        stored += &who[parts[last].end..parts.get(last + 1).map_or(who.len(), |next| next.start)];
        i = last + 1;
    }
    let has_label = owners.iter().any(|owner| data_word(owner).is_some());
    // "UI/UX", "R&D"
    let is_short_form = owners.iter().all(|owner| owner.chars().count() <= 3 && !owner.contains(char::is_lowercase));
    if owners.is_empty() || is_short_form || (unnamed && !has_label) || (a_user && stranger) {
        return None;
    }
    let owners = owners.join(AND);
    // "Siz ve Cihan": the user, and nobody else.
    let is_said_twice = data_word(&owners).is_some() && !stored.contains('(') && !stored.contains("Unknown");
    Some((if is_said_twice { owners.clone() } else { stored }, owners))
}

/// The name without "Bey" or "Hanım" behind it.
fn untitled(who: &str) -> &str {
    let title = [" bey", " hanım"].into_iter().find(|title| lower(who).ends_with(title)).map_or(0, |title| title.chars().count());
    who.char_indices().rev().take(title).last().map_or(who, |(at, _)| &who[..at])
}

/// "Demir, Mehmet", as Outlook writes the guests of a meeting, in the order in which people say it.
fn in_order(name: &str) -> String {
    name.split_once(AND).map_or(name.into(), |(last, first)| format!("{first} {last}").replace(AND, " "))
}

/// Somebody of the meeting by the whole name, which can be a guess.
fn person(who: &str, m: &Meeting) -> Option<String> {
    let who = clean_name(who)?;
    let is_called = |name: &str| is_same_name(name, untitled(&who));
    m.people.iter().filter_map(|p| p.name.as_deref()).find(|name| is_called(name) || is_called(&in_order(name))).map(in_order)
}

/// The name of the user for `assign`, or nothing when somebody else in the meeting has it, also as a guess: then it does not
/// say who the user is. When it only begins like another one, `assign` leaves it to nobody.
pub fn own_name<'a>(user: &'a str, m: &Meeting) -> &'a str {
    if person(user, m).is_some() { "" } else { user }
}

/// The same for a text that others or a model read. There it says nothing either when the name of somebody else begins like it:
/// "Ayşe" beside "Ayşe Yılmaz".
pub fn name_of_user<'a>(user: &'a str, m: &Meeting) -> &'a str {
    let Some(name) = clean_name(user) else { return "" };
    let is_like_it = |other: String| begins_with(&other, &name) || begins_with(&name, &other);
    if m.people.iter().filter_map(|p| p.name.as_deref()).map(in_order).any(is_like_it) { "" } else { own_name(user, m) }
}

/// Whether a name begins with another one, as whole words.
fn begins_with(name: &str, short: &str) -> bool {
    let short = format!("{short} ");
    is_same_name(&name.chars().take(short.chars().count()).collect::<String>(), &short)
}

/// The user, a voice, or somebody of the meeting.
fn known(who: &str, m: &Meeting, user: &str) -> Option<String> {
    // In the transcript the user is "You", so somebody with the same name is the one that a report calls by it.
    if let Some(name) = person(who, m) {
        return Some(name);
    }
    let who = clean_name(who)?;
    if THE_USER.contains(&&*lower(&who)) {
        return Some("You".into());
    }
    if let Some(word) = data_word(&who) {
        return Some(word).filter(|word| word != "Unknown");
    }
    // "Ayşe" is short for Ayşe Yılmaz, as long as there is only one. The user can have entered a first name alone.
    let begins = |name: &str| begins_with(name, untitled(&who));
    let mut called: Vec<String> = m.people.iter().filter_map(|p| p.name.as_deref()).map(in_order).filter(|name| begins(name)).collect();
    // A guess can have the name of somebody else in the meeting.
    called.dedup_by(|a, b| is_same_name(a, b));
    if is_same_name(user, untitled(&who)) || begins(user) {
        called.push("You".into());
    }
    match called.len() {
        0 | 1 => called.pop(),
        // Nobody can tell which of them.
        _ => Some(who),
    }
}

/// The same, or a name that the meeting does not know.
fn one(who: &str, m: &Meeting, user: &str) -> Option<String> {
    known(who, m, user).or_else(|| {
        let who = clean_name(who)?;
        if A_USER.contains(&&*lower(&who)) {
            return Some("You".into());
        }
        (data_word(&who).is_none() && is_a_name(untitled(&who), m)).then_some(who)
    })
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

/// The task with something else in the place of each data word before its colon. In a report without owners nobody knows
/// whether it is one.
fn each_label<'a>(task: &'a str, owners: Option<&str>, put: impl Fn(&str) -> String) -> Cow<'a, str> {
    static LABEL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(?:You|Them|Unknown|Speaker [0-9]+)\b").unwrap());
    let (Some(owners), Some((who, what))) = (owners, task.split_once(':')) else { return task.into() };
    let is_in_a_name = |label: &str| owners.split(AND).any(|owner| data_word(owner).is_none() && owner.contains(label));
    let who = LABEL.replace_all(who, |label: &Captures| if is_in_a_name(&label[0]) { label[0].to_string() } else { put(&label[0]) });
    format!("{who}:{what}").into()
}

/// Whether the user is one of those who do a task.
pub fn has_user(owners: Option<&str>) -> bool {
    owners.is_some_and(|owners| owners.split(AND).any(|owner| owner == "You"))
}

/// What of a task can have been said in the meeting: all but "You" and "Speaker 2" before its colon.
pub fn without_labels(task: &str, owners: Option<&str>) -> String {
    each_label(task, owners, |_| String::new()).trim_start_matches(|c: char| c == ':' || c.is_whitespace()).into()
}

/// The numbers of those who speak on the other side of these meetings, as their labels have them. Whoever has got a name since
/// is still "Speaker 2" in a report from before.
pub fn voices<'a>(meetings: impl IntoIterator<Item = &'a Meeting>) -> BTreeSet<i64> {
    let of = |m: &'a Meeting| m.transcript.iter().filter(|s| s.channel.as_deref() != Some("you")).filter_map(|s| s.speaker).chain(m.people.iter().map(|p| p.speaker));
    meetings.into_iter().flat_map(of).map(|speaker| speaker + 1).collect()
}

/// A text of a report with its voices as the user reads them: "Speaker 2 ile" is "Konuşmacı 2 ile". Nobody is called that,
/// so it needs no owners, but a loudspeaker can be, so it has to be one of the `voices`. "You" and "Them" in a sentence can be
/// words of its language. The page does the same (withVoices in src/lib/meetings.ts).
pub fn with_voices<'a>(text: &'a str, voices: &BTreeSet<i64>) -> Cow<'a, str> {
    static VOICE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bSpeaker ([0-9]+)(\.[0-9])?").unwrap());
    VOICE.replace_all(text, |found: &Captures| match found[1].parse() {
        Ok(n) if found.get(2).is_none() && voices.contains(&n) => voice(&n.to_string()),
        _ => found[0].to_string(),
    })
}

fn voice(n: &str) -> String {
    tv("Speaker {n}", &[("n", n.into())])
}

/// What of a text in this language can have been said in the meeting: the 2 of "Konuşmacı 2" is no number of the point.
pub fn without_voices(text: &str, language: &str, voices: &BTreeSet<i64>) -> String {
    let label = regex::escape(&translate(language, "Speaker {n}")).replace(r"\{n\}", "([0-9]+)");
    let Ok(label) = Regex::new(&format!("(?:Speaker ([0-9]+)|{label})")) else { return text.into() };
    let is_voice = |found: &Captures| found.get(1).or(found.get(2)).and_then(|n| n.as_str().parse().ok()).is_some_and(|n| voices.contains(&n));
    label.replace_all(text, |found: &Captures| if is_voice(found) { String::new() } else { found[0].to_string() }).into_owned()
}

/// A task as the user reads it, with these words translated. The page does the same (taskText in src/lib/meetings.ts).
pub fn as_read<'a>(task: &'a str, owners: Option<&str>, voices: &BTreeSet<i64>) -> Cow<'a, str> {
    as_others_read(task, owners, "", voices)
}

/// The same for a text that others read, too: "You" would be the reader there. So `user` stands in its place, unless it is
/// empty.
pub fn as_others_read<'a>(task: &'a str, owners: Option<&str>, user: &str, voices: &BTreeSet<i64>) -> Cow<'a, str> {
    let task = each_label(task, owners, |label| match label {
        "You" if !user.is_empty() => user.into(),
        label => label.strip_prefix("Speaker ").map_or_else(|| t(label), voice),
    });
    match with_voices(&task, voices) {
        Cow::Owned(task) => task.into(),
        Cow::Borrowed(_) => task,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::in_language;
    use crate::meetings::{Person, Segment};

    const NONE: BTreeSet<i64> = BTreeSet::new();

    /// Ayşe Yılmaz and Mehmet on the other side, and somebody without a name.
    fn meeting(said: &str) -> Meeting {
        let person = |speaker, name: Option<&str>| Person { speaker, name: name.map(String::from), confirmed: speaker == 0, ..Default::default() };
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
        ] {
            assert_eq!(assign(task.into(), &meeting(SAID), "Cihan Cengiz"), (task.to_string(), Some(who.into())), "{task}");
        }
    }

    #[test]
    fn the_name_and_the_other_words_for_the_user_become_you() {
        for who in ["Cihan Cengiz", "Cihan", "Cihan Bey", "cihan", "Siz", "Sen", "Kullanıcı", "User"] {
            assert_eq!(assign(format!("{who}: 10:30’da ara"), &meeting(SAID), "Cihan Cengiz"), ("You: 10:30’da ara".into(), Some("You".into())), "{who}");
        }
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
    fn a_task_of_several_people_names_them_all() {
        for (task, stored, who) in [
            ("Ayşe ve Mehmet: arar", "Ayşe ve Mehmet: arar", "Ayşe Yılmaz, Mehmet"),
            ("Ayşe ile Mehmet: arar", "Ayşe ile Mehmet: arar", "Ayşe Yılmaz, Mehmet"),
            ("Ayşe/Mehmet: arar", "Ayşe/Mehmet: arar", "Ayşe Yılmaz, Mehmet"),
            ("Ayşe & Mehmet: arar", "Ayşe & Mehmet: arar", "Ayşe Yılmaz, Mehmet"),
            ("Ayşe, Mehmet ve Zeynep: arar", "Ayşe, Mehmet ve Zeynep: arar", "Ayşe Yılmaz, Mehmet, Zeynep"),
            ("Speaker 3 ve Mehmet: arar", "Speaker 3 ve Mehmet: arar", "Speaker 3, Mehmet"),
            // The user is one of them.
            ("You ve Ayşe: arar", "You ve Ayşe: arar", "You, Ayşe Yılmaz"),
            ("Siz ve Ayşe: arar", "You ve Ayşe: arar", "You, Ayşe Yılmaz"),
            ("Mehmet, Cihan Bey: arar", "Mehmet, You: arar", "Mehmet, You"),
            ("Siz ve Cihan: arar", "You: arar", "You"),
            // Whoever the others are: with the user among them these are people.
            ("You ve ekip: arar", "You ve ekip: arar", "You, ekip"),
            // What stands in round brackets says more about somebody.
            ("Ayşe (satış): arar", "Ayşe (satış): arar", "Ayşe Yılmaz"),
            ("Ayşe (satış, pazarlama) ve Mehmet (İK): arar", "Ayşe (satış, pazarlama) ve Mehmet (İK): arar", "Ayşe Yılmaz, Mehmet"),
            ("Ayşe (satış) Yılmaz: arar", "Ayşe (satış) Yılmaz: arar", "Ayşe Yılmaz"),
            ("Ayşe (satış) Yılmaz ve Siz: arar", "Ayşe (satış) Yılmaz ve You: arar", "Ayşe Yılmaz, You"),
            ("Siz (satış): arar", "You (satış): arar", "You"),
            ("Siz (satış) ve Ayşe: arar", "You (satış) ve Ayşe: arar", "You, Ayşe Yılmaz"),
            ("You (Cihan): arar", "You: arar", "You"),
            ("Cihan (You): arar", "You: arar", "You"),
        ] {
            assert_eq!(assign(task.into(), &meeting(SAID), "Cihan Cengiz"), (stored.to_string(), Some(who.into())), "{task}");
        }
        // Nobody has said that Cihan is the user.
        assert_eq!(assign("You (Cihan): arar".into(), &meeting(SAID), ""), ("You (Cihan): arar".into(), Some("You".into())));
        for task in ["UI/UX: ekranlar değişecek", "R&D: bütçe ayrılacak", "Rapor ve bütçe: cuma günü çıkacak", "Ayşe ile görüşme: salı", "12/05: ara", "C++: sürüm yükseltilecek", "(önemli): ara"] {
            assert_eq!(assign(task.into(), &meeting(SAID), "Cihan Cengiz"), (task.to_string(), None), "{task}");
        }
    }

    #[test]
    fn a_name_that_begins_like_that_of_the_user_does_not_say_who_the_user_is() {
        let with = |name: &str| Meeting { people: vec![Person { name: Some(name.into()), ..Default::default() }], ..Default::default() };
        for (user, other) in [("Ayşe", "Ayşe Yılmaz"), ("Ayşe Yılmaz", "Ayşe"), ("ayşe yılmaz", "Yılmaz, Ayşe"), ("Ayşe", "Yılmaz, Ayşe"), ("Ayşe Yılmaz", "Ayşe Yılmaz Demir")] {
            assert_eq!(name_of_user(user, &with(other)), "", "{user} and {other}");
        }
        for (user, other) in [("Ayşe", "Ayşegül Yılmaz"), ("Ayşe Yılmaz", "Ayşe Demir"), ("Yılmaz", "Ayşe Yılmaz"), ("Cihan", "Ayşe")] {
            assert_eq!(name_of_user(user, &with(other)), user, "{user} and {other}");
        }
        assert_eq!(name_of_user("", &with("Ayşe")), "");
    }

    #[test]
    fn a_topic_about_users_is_no_task_of_the_user() {
        for task in [
            "Kullanıcı ve yetki yönetimi: ekran hazırlanacak", "Kullanıcı/rol ekranı: tasarlanacak", "Kullanıcı, müşteri ve sipariş tabloları: taşınacak", "User/role management: write it",
            // Nobody of the meeting, so nobody can tell.
            "Kullanıcı ve Zeynep: arar", "The user and Admin: log in", "Kullanıcı, yetki ve siz: arar", "Kullanıcı (yönetici): ekranı görecek",
        ] {
            assert_eq!(assign(task.into(), &meeting(SAID), "Cihan Cengiz"), (task.to_string(), None), "{task}");
        }
        for (task, stored, who) in [
            ("Kullanıcı: arar", "You: arar", "You"),
            ("The user: call", "You: call", "You"),
            ("Kullanıcı ve Ayşe: arar", "You ve Ayşe: arar", "You, Ayşe Yılmaz"),
            ("Mehmet Bey/kullanıcı: arar", "Mehmet Bey/You: arar", "Mehmet, You"),
            ("User and Speaker 3: call", "You and Speaker 3: call", "You, Speaker 3"),
            ("Kullanıcı (Cihan): arar", "You: arar", "You"),
            ("Siz ve yetki ekibi: arar", "You ve yetki ekibi: arar", "You, yetki ekibi"),
        ] {
            assert_eq!(assign(task.into(), &meeting(SAID), "Cihan Cengiz"), (stored.to_string(), Some(who.into())), "{task}");
        }
    }

    #[test]
    fn a_name_with_a_comma_or_an_and_in_it_is_one_name() {
        // As Outlook writes the guests, and with them the calendar.
        let mut m = meeting(SAID);
        m.people[1].name = Some("Demir, Mehmet".into());
        m.people[2].name = Some("Kaya ve Oğulları".into());
        for user in ["Mehmet", "Mehmet Kaya", ""] {
            for (task, who) in [
                ("Demir, Mehmet: arar", "Mehmet Demir"),
                ("Demir, Mehmet ve Ayşe: arar", "Mehmet Demir, Ayşe Yılmaz"),
                ("Ayşe, demir, mehmet: arar", "Ayşe Yılmaz, Mehmet Demir"),
                ("Mehmet Demir: arar", "Mehmet Demir"),
                ("Kaya ve Oğulları, Ayşe: arar", "Kaya ve Oğulları, Ayşe Yılmaz"),
            ] {
                assert_eq!(assign(task.into(), &m, user), (task.to_string(), Some(who.into())), "{task} {user}");
            }
        }
        let short = |user: &str| assign("Mehmet: arar".into(), &m, user);
        assert_eq!(short(""), ("Mehmet: arar".into(), Some("Mehmet Demir".into())));
        assert_eq!([short("Mehmet"), short("Mehmet Kaya")], [("Mehmet: arar".into(), Some("Mehmet".into())), ("Mehmet: arar".into(), Some("Mehmet".into()))], "nobody can tell which of them");
        assert_eq!(assign("Demir, Mehmet ve siz: arar".into(), &m, "Mehmet"), ("Demir, Mehmet ve You: arar".into(), Some("Mehmet Demir, You".into())));
    }

    #[test]
    fn a_first_name_that_the_user_shares_with_somebody_stays_a_name() {
        let mut m = meeting(SAID);
        m.people[1].name = Some("Mehmet Demir".into());
        let task = |who: &str, user: &str| assign(format!("{who}: teklifi hazırlar"), &m, user);
        let stays = |who: &str| (format!("{who}: teklifi hazırlar"), Some(who.to_string()));
        for user in ["Mehmet", "Mehmet Kaya"] {
            assert_eq!(task("Mehmet", user), stays("Mehmet"), "{user}");
            assert_eq!(task("Mehmet Demir", user), stays("Mehmet Demir"), "{user}");
            assert_eq!(task("You", user), stays("You"), "{user}");
        }
        assert_eq!(task("Mehmet Kaya", "Mehmet Kaya").1.as_deref(), Some("You"));
        // Also where the engine has written the name small.
        let mut m = meeting("mehmet geldi");
        m.people[1].name = Some("Mehmet Demir".into());
        assert_eq!(assign("Mehmet: ara".into(), &m, "Mehmet Kaya").1.as_deref(), Some("Mehmet"));
    }

    #[test]
    fn two_voices_with_one_name_are_one_owner() {
        // The second one is a guess, else they would be one person already.
        let mut m = meeting(SAID);
        m.people[2].name = Some("Ayşe Yılmaz".into());
        assert_eq!(assign("Ayşe: ara".into(), &m, "Ayşen"), ("Ayşe: ara".into(), Some("Ayşe Yılmaz".into())));
        assert_eq!(assign("Ayşe Hanım ve siz: ara".into(), &m, "Ayşen").1.as_deref(), Some("Ayşe Yılmaz, You"));
    }

    #[test]
    fn a_label_that_names_nobody_goes() {
        assert_eq!(assign("Unknown: takvimi güncelle".into(), &meeting(SAID), ""), ("takvimi güncelle".into(), None));
        assert_eq!(in_language("tr", || assign("Bilinmeyen konuşmacı: ara".into(), &meeting(SAID), "")), ("ara".into(), None));
        // Beside others it is still nobody.
        for (task, owners) in [("Unknown ve Ayşe: ara", Some("Ayşe Yılmaz")), ("You ve Unknown: ara", Some("You"))] {
            assert_eq!(assign(task.into(), &meeting(SAID), ""), (task.to_string(), owners.map(String::from)), "{task}");
        }
        // Without an owner the page translates nothing, and a Turkish user would read "Unknown".
        for (task, stored) in [("Unknown ve rapor ekibi: ara", "rapor ekibi: ara"), ("rapor ekibi, satış ve Unknown: ara", "rapor ekibi, satış: ara"), ("Unknown/Unknown: ara", "ara")] {
            assert_eq!(assign(task.into(), &meeting(SAID), ""), (stored.to_string(), None), "{task}");
        }
        assert_eq!(in_language("tr", || as_read("Unknown ve Ayşe: ara", Some("Ayşe Yılmaz"), &NONE).into_owned()), "Bilinmeyen konuşmacı ve Ayşe: ara");
    }

    #[test]
    fn the_voices_of_a_meeting_are_those_who_spoke_with_and_without_a_name() {
        let said = |channel: Option<&str>, speaker| Segment { channel: channel.map(String::from), speaker, ..Default::default() };
        let m = Meeting { transcript: vec![said(Some("them"), Some(0)), said(None, Some(4)), said(Some("you"), Some(7)), said(Some("them"), None)], people: vec![Person { speaker: 1, ..Default::default() }], ..Default::default() };
        assert_eq!(voices([&m]), BTreeSet::from([1, 2, 5]));
        assert_eq!(voices([&meeting(SAID), &m]), BTreeSet::from([1, 2, 3, 5]));
    }

    #[test]
    fn the_number_of_a_voice_is_nothing_that_was_said() {
        let voices = BTreeSet::from([2]);
        for (text, left) in [("Konuşmacı 2 sözleşmeyi imzalayacak", " sözleşmeyi imzalayacak"), ("Speaker 2’ye 2 dosya", "’ye 2 dosya"), ("JBL Speaker 3", "JBL Speaker 3"), ("Konuşmacı 20", "Konuşmacı 20")] {
            assert_eq!(without_voices(text, "tr", &voices), left);
        }
    }

    #[test]
    fn what_only_looks_like_a_name_is_none() {
        for task in [
            "Herkes: takvime baksın", "Ekip: testleri bitirsin", "Tüm ekip: baksın", "Not: cuma tatil", "Saat 10:30’da ara", "Saat 10: ara", "Teklifi hazırla", "Öncelik: yüksek", "Everyone: read it",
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
            assert_eq!(as_read("You: teklifi hazırla", Some("You"), &NONE), "Siz: teklifi hazırla");
            assert_eq!(as_read("Speaker 2: arar", Some("Speaker 2"), &NONE), "Konuşmacı 2: arar");
            // A model can translate it by itself. It is stored as the data word all the same.
            let stored = |task: &str| assign(task.into(), &meeting(SAID), "");
            assert_eq!(stored("Konuşmacı 3: arar"), ("Speaker 3: arar".into(), Some("Speaker 3".into())));
            assert_eq!(stored("Karşı taraf: arar"), ("Them: arar".into(), Some("Them".into())));
        });
        assert_eq!(as_read("Ayşe: arar", Some("Ayşe Yılmaz"), &NONE), "Ayşe: arar");
        in_language("tr", || {
            for (task, owner, read) in [
                ("You ve Ayşe: You: arar", "You, Ayşe Yılmaz", "Siz ve Ayşe: You: arar"),
                ("Ayşe/You: arar", "Ayşe Yılmaz, You", "Ayşe/Siz: arar"),
                ("Speaker 3 ve Mehmet: arar", "Speaker 3, Mehmet", "Konuşmacı 3 ve Mehmet: arar"),
                ("Speaker 1, Speaker 12 ve Them: arar", "Speaker 1, Speaker 12, Them", "Konuşmacı 1, Konuşmacı 12 ve Karşı taraf: arar"),
                ("You (Cihan): arar", "You", "Siz (Cihan): arar"),
                ("Zeynep (You): arar", "Zeynep", "Zeynep (Siz): arar"),
                // A name of somebody.
                ("You Jin: arar", "You Jin", "You Jin: arar"),
            ] {
                assert_eq!(as_read(task, Some(owner), &NONE), read);
            }
        });
        assert_eq!(as_read("You: teklifi hazırla", None, &NONE), "You: teklifi hazırla", "an old report stays as it is");
        // A voice of the meeting is nobody's name, wherever it stands.
        let voices = BTreeSet::from([2, 12]);
        in_language("tr", || {
            assert_eq!(as_read("You: senaryoları Speaker 2’ye gönder", Some("You"), &voices), "Siz: senaryoları Konuşmacı 2’ye gönder");
            assert_eq!(as_read("Speaker 12 ile konuşulacak", None, &voices), "Konuşmacı 12 ile konuşulacak");
            for (text, read) in [
                ("Speaker 2 anlattı, You Jin dinledi.", "Konuşmacı 2 anlattı, You Jin dinledi."),
                ("Speaker 2ye sorulacak", "Konuşmacı 2ye sorulacak"),
                // Something else with that name.
                ("JBL Speaker 3 alınacak", "JBL Speaker 3 alınacak"),
                ("Speaker 2.0 sürümü, Speaker 2.", "Speaker 2.0 sürümü, Konuşmacı 2."),
                ("Speaker 22 ve Speaker 1", "Speaker 22 ve Speaker 1"),
            ] {
                assert_eq!(with_voices(text, &voices), read);
            }
        });
        for (task, owner, said) in [
            ("You: teklifi hazırla", "You", "teklifi hazırla"), ("You (satış): ara", "You", "(satış): ara"), ("You ve Ayşe: ara", "You, Ayşe Yılmaz", "ve Ayşe: ara"),
            ("Ayşe: arar", "Ayşe Yılmaz", "Ayşe: arar"),
        ] {
            assert_eq!(without_labels(task, Some(owner)), said, "{task}");
        }
    }
}
