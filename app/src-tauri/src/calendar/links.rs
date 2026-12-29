//! The link of a video call in what a calendar says about an event: Teams, Zoom, Google Meet and Webex, and nothing else.
//! A button opens it later, so an address that only looks like one of them is none.

use regex::Regex;
use std::sync::LazyLock;
use url::Url;

/// A link that was forwarded is wrapped again each time.
const WRAPPED: usize = 5;

/// The first link of a call in these texts.
pub fn call_link<'a>(texts: impl IntoIterator<Item = &'a str>) -> Option<String> {
    // Without the brackets and quotes that stand around a link in a text or in Markdown, and without a Turkish ending behind
    // an apostrophe. None of the four services has one of these signs in its links.
    static LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)https://[^\s<>\[\]()"'“”„«»‘’]+"#).unwrap());
    // Some calendars hand out their notes as HTML.
    let plain = |text: &str| [("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&amp;", "&")].iter().fold(text.to_string(), |text, (html, sign)| text.replace(html, sign));
    let texts: Vec<String> = texts.into_iter().map(plain).collect();
    let mut links = texts.iter().flat_map(|text| LINK.find_iter(text)).map(|link| link.as_str().trim_end_matches(['.', ',', ';', ':', '!', '?', '}', '*']));
    links.find_map(|link| unwrapped(Url::parse(link).ok()?).filter(is_call)).map(String::from)
}

/// Outlook sends every link through a page of its own, with the real one in `url`.
fn unwrapped(mut link: Url) -> Option<Url> {
    for _ in 0..WRAPPED {
        if !link.domain()?.ends_with(".safelinks.protection.outlook.com") {
            return Some(link);
        }
        let real = link.query_pairs().find(|(key, _)| key == "url")?.1.into_owned();
        link = Url::parse(&real).ok()?;
    }
    None
}

fn is_call(link: &Url) -> bool {
    static MEET: LazyLock<Regex> = LazyLock::new(|| Regex::new("^/[a-z]{3}-[a-z]{4}-[a-z]{3}$").unwrap());
    let plain = link.scheme() == "https" && link.username().is_empty() && link.password().is_none() && link.port().is_none();
    let (Some(host), true) = (link.domain(), plain) else { return false };
    let path = link.path();
    // Each service has other pages too: the phone numbers and the settings of a call stand in the same invitation.
    let below = |places: &[&str]| places.iter().any(|place| path.strip_prefix(place).is_some_and(|rest| !rest.is_empty()));
    match host {
        // Microsoft moves the web page of Teams to the second one.
        "teams.microsoft.com" | "teams.cloud.microsoft" => below(&["/l/meetup-join/", "/meet/"]),
        "teams.live.com" => below(&["/meet/"]),
        "meet.google.com" => MEET.is_match(path) || below(&["/lookup/"]),
        // A company has a name of its own in front.
        _ if host == "zoom.us" || host.ends_with(".zoom.us") => below(&["/j/", "/my/", "/w/"]),
        _ if host.ends_with(".webex.com") => {
            below(&["/meet/", "/join/", "/wbxmjs/joinservice/"]) || (path.ends_with("/j.php") && link.query_pairs().any(|(key, _)| key == "MTID"))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str) -> Option<String> {
        call_link([text])
    }

    #[test]
    fn the_link_of_each_service_is_found() {
        for link in [
            "https://teams.microsoft.com/l/meetup-join/19%3ameeting_ZmQ3%40thread.v2/0?context=%7b%22Tid%22%3a%2272f9%22%7d",
            "https://teams.microsoft.com/meet/2345678901234?p=aB3dE5",
            "https://teams.cloud.microsoft/meet/2345678901234?p=aB3dE5",
            "https://teams.live.com/meet/9345678901234?p=aB3dE5",
            "https://zoom.us/j/98765432101",
            "https://us02web.zoom.us/j/98765432101?pwd=c2VjcmV0.1",
            "https://acme.zoom.us/my/ayse.yilmaz",
            "https://acme.zoom.us/w/98765432101?tk=x",
            "https://meet.google.com/abc-defg-hij",
            "https://meet.google.com/abc-defg-hij?authuser=0",
            "https://meet.google.com/lookup/weekly",
            "https://acme.webex.com/acme/j.php?MTID=m8b623b62",
            "https://acme.webex.com/meet/ayse",
            "https://acme.webex.com/join/ayse",
            "https://acme.webex.com/wbxmjs/joinservice/sites/acme/meeting/download/5f2d?siteurl=acme",
        ] {
            assert_eq!(found(link).as_deref(), Some(link));
        }
    }

    #[test]
    fn an_address_that_only_looks_like_one_is_none() {
        for link in [
            "https://evil-zoom.us/j/1",
            "https://zoom.us.example.com/j/1",
            "https://zoom.us@example.com/j/1",
            "https://example.com/zoom.us/j/1",
            "https://example.com/?next=https://zoom.us/j/1",
            "https://notteams.microsoft.com/meet/1",
            "https://teams.microsoft.com.example.com/meet/1",
            "https://teams.live.com.example.com/meet/1",
            "https://meet.google.com.example.com/abc-defg-hij",
            "https://evilwebex.com/meet/ayse",
            "https://webex.com.example.com/meet/ayse",
            "https://xn--zom-8cd.us/j/1",
            "https://zооm.us/j/1", // two Cyrillic letters
            "https://zoom.us:8443/j/1",
            "http://zoom.us/j/1",
            "zoommtg://zoom.us/join?confno=1",
        ] {
            assert_eq!(found(link), None, "{link}");
        }
    }

    #[test]
    fn the_other_pages_of_a_service_are_no_call() {
        for link in [
            "https://teams.microsoft.com/meetingOptions/?organizerId=1&tenantId=2",
            "https://teams.microsoft.com/l/channel/19%3a1/General",
            "https://teams.microsoft.com/meet/",
            "https://aka.ms/JoinTeamsMeeting?omkt=tr-TR",
            "https://us02web.zoom.us/u/kc1a2b3",
            "https://support.zoom.us/hc/tr",
            "https://meet.google.com/",
            "https://meet.google.com/landing",
            "https://tel.meet/abc-defg-hij?pin=1234567890",
            "https://acme.webex.com/acme/globalcallin.php?MTID=m8b6",
            "https://acme.webex.com/acme/j.php",
            "https://www.webex.com/downloads",
        ] {
            assert_eq!(found(link), None, "{link}");
        }
    }

    #[test]
    fn it_is_found_inside_an_invitation() {
        let teams = "Microsoft Teams toplantısı\nKatılın: https://teams.microsoft.com/meet/2345?p=aB3 \nYardıma mı ihtiyacınız var? <https://aka.ms/JoinTeamsMeeting?omkt=tr-TR>\nDüzenleyenler için: <https://teams.microsoft.com/meetingOptions/?organizerId=1>";
        assert_eq!(found(teams).as_deref(), Some("https://teams.microsoft.com/meet/2345?p=aB3"));
        assert_eq!(found("Bağlantı (https://zoom.us/j/12345).").as_deref(), Some("https://zoom.us/j/12345"));
        assert_eq!(found("HTTPS://ZOOM.US/j/12345, sonra").as_deref(), Some("https://zoom.us/j/12345"));
        for text in ["&lt;https://zoom.us/j/12345&gt;", "“https://zoom.us/j/12345”", "[https://zoom.us/j/12345](https://zoom.us/j/12345)", "[Katıl](https://zoom.us/j/12345)", "**https://zoom.us/j/12345**", "https://zoom.us/j/12345’den", "https://zoom.us/j/12345'den", "'https://zoom.us/j/12345'", "&quot;https://zoom.us/j/12345&quot;"] {
            assert_eq!(found(text).as_deref(), Some("https://zoom.us/j/12345"), "{text}");
        }
        // Some calendars hand out their notes as HTML.
        assert_eq!(found(r#"<a href="https://zoom.us/j/1?pwd=a&amp;from=b">Katıl</a>"#).as_deref(), Some("https://zoom.us/j/1?pwd=a&from=b"));
    }

    #[test]
    fn the_first_text_with_a_call_counts() {
        let texts = ["https://www.google.com/calendar/event?eid=1", "https://zoom.us/j/1", "https://meet.google.com/abc-defg-hij"];
        assert_eq!(call_link(texts).as_deref(), Some("https://zoom.us/j/1"));
        assert_eq!(call_link([]), None);
    }

    #[test]
    fn the_real_link_is_taken_out_of_outlook_s() {
        let wrap = |link: &str| {
            let mut outer = Url::parse("https://eur01.safelinks.protection.outlook.com/?data=05%7C02&reserved=0").unwrap();
            outer.query_pairs_mut().append_pair("url", link);
            outer.to_string()
        };
        let real = "https://teams.microsoft.com/l/meetup-join/19%3ameeting_ZmQ3%40thread.v2/0?context=%7b%22Tid%22%7d";
        assert_eq!(found(&wrap(real)).as_deref(), Some(real));
        assert_eq!(found(&wrap(&wrap(real))).as_deref(), Some(real), "wrapped again when it was forwarded");
        for other in ["https://example.com/j/1", "http://zoom.us/j/1", "https://zoom.us.example.com/j/1", "javascript:alert(1)", "https", ""] {
            assert_eq!(found(&wrap(other)), None, "{other}");
        }
        let fake = wrap(real).replace("outlook.com", "outlook.com.example.com");
        assert_eq!(found(&fake), None);
    }
}
