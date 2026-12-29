//! Which window has the call, by its program, its title and its size. Only a window for which that is certain is recorded
//! without asking. In every other case the user chooses.
//!
//! - A title that is the call window's own: the one that Zoom gives it, or a browser's page of a service with calls.
//! - The only large window of a program without chats.
//!
//! Every window counts, also one that is minimized or on another space: what is hidden is perhaps the call. A title that
//! only has a word like "meeting" or "arama" proves nothing, because chats, mails and searches have such words too.

use super::WindowInfo;
use crate::calls::{self, Program};

/// Smaller windows are controls, notices and previews, and no call. In points.
const SMALLEST: (f64, f64) = (320.0, 240.0);

/// What Zoom calls the window of a meeting and of a webinar, in each of its languages: LN_Meeting_Title_148329 and
/// LN_Webinar_Title_148329 in the language files of Zoom 6.7.2. Compared byte for byte, and so is the Vietnamese one, whose
/// dots are characters of their own there.
const ZOOM_CALLS: [&str; 28] = [
    "Zoom Meeting", "Reunión de Zoom", "Réunion Zoom", "Riunione Zoom", "Zoom ミーティング", "Zoom 회의", "Zoom-vergadering", "Spotkanie Zoom",
    "Reunião Zoom", "Конференция Zoom", "Zoom-möte", "Zoom Toplantısı", "Cu\u{f4}\u{323}c ho\u{323}p Zoom", "Zoom会议", "Zoom會議",
    "Zoom Webinar", "Zoom-Webinar", "Seminario web de Zoom", "Webinaire Zoom", "Webinar Zoom", "Zoom ウェビナー", "Zoom 웨비나", "Webinar w Zoomie",
    "Вебинар Zoom", "Zoom Web Semineri", "Hội thảo trực tuyến Zoom", "Zoom网络研讨会", "Zoom網路研討會",
];

/// People have chats in the main window of all others, and nobody has asked to record those.
const WITHOUT_CHATS: [&str; 3] = ["zoom", "facetime", "webex"];

const BROWSERS: [&str; 10] = ["safari", "chrome", "arc", "edge", "brave", "firefox", "opera", "vivaldi", "comet", "ego"];

/// How these services end the titles of their pages.
const SERVICES: [&str; 6] = ["Google Meet", "Microsoft Teams", "Zoom", "Webex", "Webex Meetings", "Cisco Webex Meetings"];

/// Meet begins with its name, and so does a search for the word, or an article about it. Those end like this.
const NOT_MEET: [&str; 12] = ["google", "bing", "yahoo", "yandex", "ecosia", "search", "wikipedia", "vikipedi", "youtube", "mail", "outlook", "docs"];

/// The window in which this program has its call. None when that is not certain.
pub fn call_window(windows: &[WindowInfo], program: Program) -> Option<&WindowInfo> {
    let its = || windows.iter().filter(|window| calls::program(&window.bundle) == Some(program));
    let is_large = |window: &&WindowInfo| window.width >= SMALLEST.0 && window.height >= SMALLEST.1;
    let is_call = |window: &&WindowInfo| is_title_of_a_call(&window.title, program);
    if let Some(call) = only(its().filter(is_large).filter(is_call)) {
        return Some(call);
    }
    // When the call is a small window now, the large one is something else.
    let can_be_the_only_one = WITHOUT_CHATS.contains(&program.id) && !its().any(|window| is_call(&window));
    only(its().filter(is_large)).filter(|_| can_be_the_only_one)
}

fn only<T>(mut all: impl Iterator<Item = T>) -> Option<T> {
    all.next().filter(|_| all.next().is_none())
}

fn is_title_of_a_call(title: &str, program: Program) -> bool {
    match program.id {
        "zoom" => ZOOM_CALLS.contains(&title.trim()),
        id => BROWSERS.contains(&id) && is_page_of_a_call(title),
    }
}

/// Sites have their own name at the end of a title, so a search for a service, or a mail about it, ends in another one.
fn is_page_of_a_call(title: &str) -> bool {
    // Chrome and its kin add a loudspeaker while something in the window can be heard.
    let title = title.trim_end_matches(|c: char| c.is_whitespace() || c == '🔊' || c == '🔇');
    let title = [" – ", " — ", " | "].into_iter().fold(title.to_string(), |title, line| title.replace(line, " - "));
    let parts: Vec<&str> = title.split(" - ").map(str::trim).collect();
    let last = parts[parts.len() - 1];
    // "Meet - abc-defg-hij", or the name of the event in place of the code.
    let is_meet = || {
        let end = last.to_lowercase();
        parts[0] == "Meet" && parts.len() > 1 && end != "ara" && end != "arama" && !NOT_MEET.iter().any(|word| end.contains(word))
    };
    SERVICES.contains(&last) || (parts.len() == 1 && ZOOM_CALLS.contains(&last)) || is_meet()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ZOOM: &str = "us.zoom.xos";
    const CHROME: &str = "com.google.Chrome";

    fn window(id: u32, bundle: &str, title: &str) -> WindowInfo {
        WindowInfo { id, bundle: bundle.into(), title: title.into(), width: 1200.0, height: 800.0 }
    }

    /// The number of the window that is recorded without asking, for the program with this bundle id.
    fn found(windows: &[WindowInfo], of: &str) -> Option<u32> {
        call_window(windows, calls::program(of).unwrap()).map(|w| w.id)
    }

    /// Windows of one program, large ones, numbered from 1.
    fn windows(bundle: &str, titles: &[&str]) -> Vec<WindowInfo> {
        titles.iter().zip(1..).map(|(title, id)| window(id, bundle, title)).collect()
    }

    fn small(window: WindowInfo) -> WindowInfo {
        WindowInfo { width: 300.0, height: 200.0, ..window }
    }

    #[test]
    fn a_window_with_the_title_that_zoom_gives_its_calls_is_the_call() {
        let zoom = |titles: &[&str]| found(&windows(ZOOM, titles), ZOOM);
        for title in ["Zoom Meeting", "Zoom Toplantısı", "Zoom Webinar", "Zoom Web Semineri", "Zoom-vergadering", "Zoom ミーティング"] {
            assert_eq!(zoom(&["Zoom Workplace", title, "Settings"]), Some(2), "{title}");
        }
        // Words of a call in another title prove nothing: these are places in the program, and names of chats.
        for title in ["Meetings", "Toplantılar", "Zoom Meeting chat", "Satış toplantısı", "Weekly call | Ann", "zoom meeting", ""] {
            assert_eq!(zoom(&["Zoom Workplace", title]), None, "{title}");
        }
        assert_eq!(zoom(&["Zoom Meeting", "Zoom Meeting"]), None, "one of them is perhaps the meeting before");
        // The title is Zoom's own only in Zoom.
        assert_eq!(found(&[windows(ZOOM, &["Zoom Workplace", "Ann"]), windows("com.meetingly.app", &["Zoom Meeting"])].concat(), ZOOM), None);
        // The call is a small window now, so the large one is something else.
        assert_eq!(found(&[window(1, ZOOM, "Zoom Workplace"), small(window(2, ZOOM, "Zoom Meeting"))], ZOOM), None);
        assert_eq!(found(&[window(1, ZOOM, "Zoom Meeting"), small(window(2, ZOOM, "Zoom Meeting"))], ZOOM), Some(1));
    }

    #[test]
    fn the_only_window_is_the_call_only_in_a_program_without_chats() {
        for bundle in [ZOOM, "com.apple.FaceTime", "com.webex.meetingmanager"] {
            assert_eq!(found(&windows(bundle, &["Ann"]), bundle), Some(1), "{bundle}");
            // Controls and previews do not count, and neither do other programs.
            let more = [windows(bundle, &["Ann"]), vec![small(window(2, bundle, "Controls"))], windows(CHROME, &["News"])].concat();
            assert_eq!(found(&more, bundle), Some(1), "{bundle}");
            assert_eq!(found(&windows(bundle, &["Ann", "Recent"]), bundle), None, "{bundle}");
            assert_eq!(found(&[], bundle), None);
        }
        for bundle in ["com.microsoft.teams2", "com.tinyspeck.slackmacgap", "com.hnc.Discord", "net.whatsapp.WhatsApp", "ru.keepcoder.Telegram"] {
            for title in ["Ann", "Meeting | Microsoft Teams", "Huddle", "Call", "Zoom Meeting", ""] {
                assert_eq!(found(&windows(bundle, &[title]), bundle), None, "{bundle}: {title}");
            }
        }
        assert_eq!(found(&windows(CHROME, &["News"]), CHROME), None, "a browser can have anything in its only window");
    }

    #[test]
    fn a_page_of_a_browser_is_the_call_when_its_title_is_that_of_a_service_with_calls() {
        let page = |title: &str| found(&windows(CHROME, &["News", title]), CHROME) == Some(2);
        for title in [
            "Meet - abc-defg-hij",
            "Meet – Haftalık toplantı",
            "Google Meet",
            "Proje durumu | Microsoft Teams",
            "(2) Meeting | Ann | Microsoft Teams",
            "Zoom Meeting",
            "Zoom Toplantısı",
            "Haftalık görüşme - Zoom",
            "Webex",
            "Weekly - Webex",
            // While somebody is heard, Chrome and its kin say so in the title.
            "Meet - abc-defg-hij 🔊",
            "Proje durumu | Microsoft Teams 🔇",
        ] {
            assert!(page(title), "{title}");
        }
        // Searches, mails, articles and documents about them, and everything else.
        for title in [
            "meet - Google'da Ara",
            "Meet - Google Search",
            "Meet - Ara",
            "Meet - Wikipedia",
            "zoom toplantısı - Google'da Ara",
            "Zoom Meeting - Google Search",
            "Microsoft Teams - Vikipedi",
            "Re: Zoom Meeting - ann@example.com - Gmail",
            "Teams toplantısı | Outlook",
            "How to use Zoom - YouTube",
            "Zoom - 3 windows - Docs",
            "Webex at DuckDuckGo",
            "Meeting notes - Google Docs",
            "Python arama",
            "Meeting",
            "Meet",
            "Meet the team",
            "",
        ] {
            assert!(!page(title), "{title}");
        }
        assert_eq!(found(&windows(CHROME, &["Meet - abc-defg-hij", "Meet - klm-nopq-rst"]), CHROME), None);
        // The window belongs to the program that has the microphone, which can be a helper.
        assert_eq!(found(&windows(CHROME, &["Inbox", "Meet - abc-defg-hij"]), "com.google.Chrome.helper"), Some(2));
        assert_eq!(found(&windows("com.apple.Safari", &["Meet - abc-defg-hij"]), "com.apple.WebKit.GPU"), Some(1));
    }

    /// What a rule about words and the only window on the screen once chose. None of these was the call.
    #[test]
    fn the_wrong_window_is_never_taken_for_the_call() {
        // "Zoom Workplace" was here, and the call in full screen on another space.
        assert_eq!(found(&windows(ZOOM, &["Zoom Workplace", "Zoom Meeting"]), ZOOM), Some(2));
        // The mail was here, and the call on another space.
        assert_eq!(found(&windows(CHROME, &["Inbox (3) - Gmail", "Meet - abc-defg-hij"]), CHROME), Some(2));
        let teams = "com.microsoft.teams2";
        for chat in ["Sohbet | Satış toplantısı | Microsoft Teams", "Arama | Microsoft Teams"] {
            assert_eq!(found(&windows(teams, &[chat, "Proje durumu | Microsoft Teams"]), teams), None, "{chat}");
        }
        // Its call is a small window, so the only large one has the chats.
        let whatsapp = "net.whatsapp.WhatsApp";
        assert_eq!(found(&[window(1, whatsapp, "WhatsApp"), small(window(2, whatsapp, "Ann"))], whatsapp), None);
    }
}
