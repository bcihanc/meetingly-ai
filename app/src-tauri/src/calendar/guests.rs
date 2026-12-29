//! Who is invited to an event, out of what the calendar tells about each of them.

use super::{Answer, Guest};
use crate::i18n::lower;
use crate::speakers::is_same_name;

/// What can stand behind a name and a comma and is no first name. Without dots and in small letters.
const TITLES: [&str; 26] = [
    "dr", "prof", "doç", "av", "öğr", "gör", "üyesi", "uzm", "phd", "md", "dds", "mba", "msc", "bsc", "ma", "ba", "jr", "sr", "esq", "inc", "ltd", "llc", "gmbh", "corp", "aş", "şti",
];

/// Somebody or something in an invitation.
#[derive(Clone, Debug)]
pub struct Invited {
    pub name: Option<String>,
    /// Usually `mailto:`, and other forms exist. Missing when the server gave an address that is no URL.
    pub url: Option<String>,
    /// False for a room or a device.
    pub is_person: bool,
    /// Several people under one address.
    pub is_group: bool,
    pub is_user: bool,
    pub answer: Answer,
}

/// What the user has answered.
pub fn answer(invited: &[Invited]) -> Answer {
    invited.iter().find(|one| one.is_user).map_or(Answer::None, |user| user.answer)
}

/// The other people, each once, the one who invited first.
pub fn guests(organizer: Option<Invited>, invited: Vec<Invited>) -> Vec<Guest> {
    let guest = |one: &Invited| Guest { name: name(one), mail: mail(one), group: one.is_group };
    // The organizer is not always marked as the user, although the same attendee is.
    let user: Vec<Guest> = organizer.iter().chain(&invited).filter(|one| one.is_user).map(guest).collect();
    let mut all: Vec<Guest> = vec![];
    for one in organizer.iter().chain(&invited).filter(|one| one.is_person && !one.is_user).map(guest) {
        // By the name too: the calendar does not know every address of the user.
        let is_user = |user: &Guest| is_same(user, &one) || !user.name.is_empty() && is_same_name(&user.name, &one.name);
        if user.iter().any(is_user) || one.name.is_empty() && one.mail.is_none() {
            continue;
        }
        match all.iter_mut().find(|known| is_same(known, &one)) {
            // One entry can have what the other lacks.
            Some(known) => {
                if known.name.is_empty() {
                    known.name = one.name;
                }
                known.mail = known.mail.take().or(one.mail);
                known.group |= one.group;
            }
            None => all.push(one),
        }
    }
    all
}

/// By the address, or by the name when one of them has no address.
fn is_same(a: &Guest, b: &Guest) -> bool {
    match (&a.mail, &b.mail) {
        (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
        _ => !a.name.is_empty() && a.name == b.name,
    }
}

/// Without the mail address that some servers write into the name, or in its place, and as people say it: "Ayşe Yılmaz".
fn name(one: &Invited) -> String {
    let words: Vec<&str> = one.name.as_deref().unwrap_or_default().split_whitespace().filter(|word| !word.contains('@')).collect();
    let name = words.join(" ");
    let name = name.trim_matches(['"', '\'', ' ', ',']);
    if one.is_group { name.into() } else { first_name_first(name) }
}

/// "Yılmaz, Ayşe (Satış)", as a company's directory has it, is "Ayşe Yılmaz (Satış)". Only with one comma and a single word
/// before it, because "Ayşe Yılmaz, Satış" is no such name. And not when a title or the kind of a company follows.
fn first_name_first(name: &str) -> String {
    // The note can have a comma of its own.
    let (said, note) = name.split_at(name.find(" (").unwrap_or(name.len()));
    let Some((last, first)) = said.split_once(',').map(|(last, first)| (last.trim(), first.trim())) else { return name.into() };
    let is_title = |word: &str| TITLES.contains(&&*lower(word).replace('.', ""));
    if last.contains([' ', '(']) || first.is_empty() || first.contains(',') || first.split(' ').all(is_title) {
        return name.into();
    }
    format!("{first} {last}{note}")
}

fn mail(one: &Invited) -> Option<String> {
    let (scheme, rest) = one.url.as_ref()?.split_once(':')?;
    let address = percent_encoding::percent_decode_str(rest.split('?').next()?).decode_utf8().ok()?;
    let (user, server) = address.split_once('@')?;
    let is_mail = scheme.eq_ignore_ascii_case("mailto") && !user.is_empty() && !server.is_empty() && !address.contains(|c: char| c.is_whitespace() || c.is_control());
    is_mail.then(|| address.into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(name: &str, url: &str) -> Invited {
        Invited { name: Some(name.into()), url: Some(url.into()), is_person: true, is_group: false, is_user: false, answer: Answer::Accepted }
    }

    fn user() -> Invited {
        Invited { is_user: true, answer: Answer::Tentative, ..person("Cem Ak", "mailto:cem@example.com") }
    }

    fn list(organizer: Option<Invited>, invited: Vec<Invited>) -> Vec<(String, String)> {
        guests(organizer, invited).into_iter().map(|g| (g.name, g.mail.unwrap_or_default())).collect()
    }

    fn mail(url: &str) -> Option<String> {
        guests(None, vec![person("Ayşe", url)]).remove(0).mail
    }

    #[test]
    fn rooms_devices_and_the_user_are_no_guests() {
        let room = Invited { is_person: false, ..person("Büyük Toplantı Odası", "mailto:oda@example.com") };
        assert_eq!(list(Some(user()), vec![user(), room, person("Ayşe Yılmaz", "mailto:ayse@example.com")]), [("Ayşe Yılmaz".to_string(), "ayse@example.com".to_string())]);
        // The organizer can be the user without the calendar knowing it there.
        assert!(list(Some(Invited { is_user: false, ..user() }), vec![user()]).is_empty());
        assert!(list(Some(person("Cem Ak", "/aMjA3/principal/")), vec![user()]).is_empty(), "known by the name when there is no address");
        // Without a name and an address nothing says that two are the same.
        assert_eq!(list(None, vec![Invited { name: None, url: None, ..user() }, person("", "mailto:ayse@example.com")]).len(), 1);
    }

    #[test]
    fn who_invited_is_a_guest_too_and_everybody_only_once() {
        let ayse = || person("Ayşe Yılmaz", "mailto:ayse@example.com");
        assert_eq!(list(Some(ayse()), vec![user(), person("Can", "mailto:can@example.com")]).len(), 2);
        assert_eq!(list(Some(ayse()), vec![person("", "MAILTO:Ayse@Example.com"), user()]), [("Ayşe Yılmaz".to_string(), "ayse@example.com".to_string())]);
        // The name can be in the second entry only.
        assert_eq!(list(Some(person("", "mailto:ayse@example.com")), vec![ayse()])[0].0, "Ayşe Yılmaz");
        // The address too.
        assert_eq!(list(None, vec![person("Can", "/aMjA3/principal/"), person("Can", "mailto:can@example.com")]), [("Can".to_string(), "can@example.com".to_string())]);
        // One entry can lack that it is a group.
        let sales = Invited { is_group: true, ..person("Satış Ekibi", "mailto:satis@example.com") };
        assert!(guests(Some(Invited { is_group: false, ..sales.clone() }), vec![sales]).iter().all(|guest| guest.group));
        // Two people with one name are two, unless there is nothing else to tell them apart.
        assert_eq!(list(None, vec![person("Can", "mailto:can1@example.com"), person("Can", "mailto:can2@example.com")]).len(), 2);
        assert_eq!(list(None, vec![person("Can", "mailto:can1@example.com"), person("Can", "/principals/7")]).len(), 1);
    }

    #[test]
    fn a_mail_address_is_no_name() {
        // Names go into requests to a model, and addresses never do.
        for (said, name) in [
            ("ayse@example.com", ""),
            ("'ayse@example.com'", ""),
            ("Ayşe Yılmaz (ayse@example.com)", "Ayşe Yılmaz"),
            ("Ayşe Yılmaz <ayse@example.com>", "Ayşe Yılmaz"),
            ("\"Yılmaz, Ayşe\"", "Ayşe Yılmaz"),
            ("  Ayşe\n Yılmaz ", "Ayşe Yılmaz"),
        ] {
            assert_eq!(list(None, vec![person(said, "mailto:ayse@example.com")]), [(name.to_string(), "ayse@example.com".to_string())], "{said}");
        }
        assert!(list(None, vec![person("ayse@example.com", "urn:uuid:7")]).is_empty(), "nothing is left to call them by");
        assert_eq!(list(None, vec![Invited { name: None, url: None, ..person("", "") }]), []);
    }

    #[test]
    fn the_last_name_does_not_stay_before_the_first_one() {
        let shown = |name: &str, is_group: bool| list(None, vec![Invited { is_group, ..person(name, "mailto:a@example.com") }]).remove(0).0;
        for (said, name) in [
            ("Yılmaz, Ayşe", "Ayşe Yılmaz"),
            ("Yılmaz, Ayşe Nur", "Ayşe Nur Yılmaz"),
            ("Yılmaz-Demir, Ayşe", "Ayşe Yılmaz-Demir"),
            ("Yılmaz, Ayşe (Satış)", "Ayşe Yılmaz (Satış)"),
            ("Yılmaz, Ayşe (Satış) (ayse@example.com)", "Ayşe Yılmaz (Satış)"),
            ("Yılmaz, Ayşe (Satış, Ankara)", "Ayşe Yılmaz (Satış, Ankara)"),
            ("Yılmaz, Ayşe (Satış, Ankara) (İzmir)", "Ayşe Yılmaz (Satış, Ankara) (İzmir)"),
            ("Yılmaz, Dr. Ayşe", "Dr. Ayşe Yılmaz"),
            // Nobody can tell what stands where, or it is no first name. Two words before the comma can be a whole name.
            ("Ayşe Yılmaz, Satış", "Ayşe Yılmaz, Satış"),
            ("Yılmaz Demir, Ayşe", "Yılmaz Demir, Ayşe"),
            ("Yılmaz (Satış), Ayşe", "Yılmaz (Satış), Ayşe"),
            ("Yılmaz (Satış, Ankara), Ayşe", "Yılmaz (Satış, Ankara), Ayşe"),
            ("Yılmaz, (Satış)", "Yılmaz, (Satış)"),
            ("Yılmaz, Ayşe, Dr.", "Yılmaz, Ayşe, Dr."),
            ("Yılmaz, Ayşe, Dr. (Satış)", "Yılmaz, Ayşe, Dr. (Satış)"),
            ("Ayşe Yılmaz, PhD (Satış, Ankara)", "Ayşe Yılmaz, PhD (Satış, Ankara)"),
            ("Ayşe Yılmaz, PhD", "Ayşe Yılmaz, PhD"),
            ("Ayşe Yılmaz, Ph.D.", "Ayşe Yılmaz, Ph.D."),
            ("Ayşe Yılmaz, Dr.", "Ayşe Yılmaz, Dr."),
            ("Ayşe Yılmaz, Prof. Dr.", "Ayşe Yılmaz, Prof. Dr."),
            ("Ayşe Yılmaz (Satış, Ankara)", "Ayşe Yılmaz (Satış, Ankara)"),
            ("Acme, Inc.", "Acme, Inc."),
            ("Acme, A.Ş.", "Acme, A.Ş."),
            ("Yılmaz,", "Yılmaz"),
            (", Ayşe", "Ayşe"),
        ] {
            assert_eq!(shown(said, false), name, "{said}");
        }
        assert_eq!(shown("Satış, Pazarlama", true), "Satış, Pazarlama", "a group has no first name");
    }

    #[test]
    fn whoever_has_the_name_of_the_user_is_the_user() {
        // A second address, which the calendar does not know as the user's.
        assert!(list(None, vec![user(), person("Cem Ak", "mailto:cem.ak@example.org")]).is_empty());
        assert!(list(Some(person("AK, CEM", "mailto:cem.ak@example.org")), vec![user()]).is_empty());
        assert_eq!(list(None, vec![user(), person("Cem Akın", "mailto:akin@example.com")]).len(), 1);
        // The user has no name there, and neither has the guest.
        assert_eq!(list(None, vec![Invited { name: None, ..user() }, person("", "mailto:ayse@example.com")]).len(), 1);
    }

    #[test]
    fn only_a_mailto_has_a_mail_address() {
        assert_eq!(mail("mailto:ayse+toplanti@example.com").as_deref(), Some("ayse+toplanti@example.com"));
        assert_eq!(mail("mailto:ayse%40example.com?subject=x").as_deref(), Some("ayse@example.com"));
        for other in ["https://example.com/ayse@example.com", "urn:uuid:7", "/aMjA3/principal/", "tel:+905551112233", "mailto:", "mailto:ayse", "mailto:@example.com", "mailto:a@b%0ABcc:c@d", "mailto:a b@example.com", "mailto:%ff@example.com"] {
            assert_eq!(mail(other), None, "{other}");
        }
    }

    #[test]
    fn the_answer_is_that_of_the_user() {
        assert_eq!(answer(&[person("Ayşe", "mailto:ayse@example.com"), user()]), Answer::Tentative);
        assert_eq!(answer(&[person("Ayşe", "mailto:ayse@example.com")]), Answer::None);
        assert_eq!(answer(&[]), Answer::None);
    }
}
