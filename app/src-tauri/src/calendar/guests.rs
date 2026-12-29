//! Who is invited to an event, out of what the calendar tells about each of them.

use super::{Answer, Guest};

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
        if user.iter().any(|user| is_same(user, &one)) || one.name.is_empty() && one.mail.is_none() {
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

/// Without the mail address that some servers write into the name, or in its place.
fn name(one: &Invited) -> String {
    let words: Vec<&str> = one.name.as_deref().unwrap_or_default().split_whitespace().filter(|word| !word.contains('@')).collect();
    words.join(" ").trim_matches(['"', '\'', ' ']).into()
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
            ("\"Yılmaz, Ayşe\"", "Yılmaz, Ayşe"),
            ("  Ayşe\n Yılmaz ", "Ayşe Yılmaz"),
        ] {
            assert_eq!(list(None, vec![person(said, "mailto:ayse@example.com")]), [(name.to_string(), "ayse@example.com".to_string())], "{said}");
        }
        assert!(list(None, vec![person("ayse@example.com", "urn:uuid:7")]).is_empty(), "nothing is left to call them by");
        assert_eq!(list(None, vec![Invited { name: None, url: None, ..person("", "") }]), []);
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
