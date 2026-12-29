//! Which window has the call, by its program, its title and its size. Only a window for which that is certain is recorded
//! without asking. In every other case the user chooses.
//!
//! - A title that is the call window's own: the one that Zoom gives it, or the page of a running meeting of Google Meet,
//!   "Meet - abc-defg-hij". The pages of Teams, Zoom and Webex have the same words in their titles when they show chats and
//!   lists. And "Meet - Weekly", for a meeting from the calendar, looks like any page about meeting somebody.
//! - The only large window of FaceTime, which has no chats. In all others the only one can be where the chats are: that is
//!   so in Zoom when the window of its call is not there. Nobody knows for certain what Webex calls its window.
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

const BROWSERS: [&str; 10] = ["safari", "chrome", "arc", "edge", "brave", "firefox", "opera", "vivaldi", "comet", "ego"];

/// The window in which this program has its call. None when that is not certain.
pub fn call_window(windows: &[WindowInfo], program: Program) -> Option<&WindowInfo> {
    let is_large = |window: &&WindowInfo| window.width >= SMALLEST.0 && window.height >= SMALLEST.1;
    let its = windows.iter().filter(|window| calls::program(&window.bundle) == Some(program)).filter(is_large);
    let mut calls = its.filter(|window| can_be_its_call(&window.title, program));
    calls.next().filter(|_| calls.next().is_none())
}

/// Whether the window that a call of this program opens anew can be told by its title. What is left of FaceTime when the
/// window of its call has closed is the list of the last calls.
pub fn is_known_by_title(program: Program) -> bool {
    program.id != "facetime"
}

/// Whether a window with this title is the call, when no other large one of the program can be it.
fn can_be_its_call(title: &str, program: Program) -> bool {
    match program.id {
        "facetime" => true,
        "zoom" => ZOOM_CALLS.contains(&title.trim()),
        id => BROWSERS.contains(&id) && is_meeting_of_meet(title),
    }
}

/// "Meet - abc-defg-hij": the name, and the code that every meeting has in its address.
fn is_meeting_of_meet(title: &str) -> bool {
    // Chrome and its kin add a loudspeaker while something in the window can be heard.
    let title = title.trim_end_matches(|c: char| c.is_whitespace() || c == '🔊' || c == '🔇');
    let code = title.strip_prefix("Meet - ").or_else(|| title.strip_prefix("Meet – ")).unwrap_or_default();
    let is_letters = |part: &str| part.bytes().all(|letter| letter.is_ascii_lowercase());
    code.split('-').all(is_letters) && code.split('-').map(str::len).eq([3, 4, 3])
}

#[cfg(test)]
mod tests {
    use super::*;

    const ZOOM: &str = "us.zoom.xos";
    const CHROME: &str = "com.google.Chrome";

    fn window(id: u32, bundle: &str, title: &str) -> WindowInfo {
        WindowInfo { id, bundle: bundle.into(), title: title.into(), width: 1200.0, height: 800.0, is_on_screen: true }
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
        let facetime = "com.apple.FaceTime";
        assert_eq!(found(&windows(facetime, &["Ann"]), facetime), Some(1));
        // Controls and previews do not count, and neither do other programs.
        let more = [windows(facetime, &["Ann"]), vec![small(window(2, facetime, "Controls"))], windows(CHROME, &["News"])].concat();
        assert_eq!(found(&more, facetime), Some(1));
        assert_eq!(found(&windows(facetime, &["Ann", "Recent"]), facetime), None);
        assert_eq!(found(&[], facetime), None);

        // While Zoom has a call, that has a window with a title of its own. Without one this is where the chats are.
        for title in ["Zoom Workplace", "Zoom", "Ann", ""] {
            assert_eq!(found(&windows(ZOOM, &[title]), ZOOM), None, "{title}");
        }
        for bundle in ["Cisco-Systems.Spark", "com.webex.meetingmanager", "com.microsoft.teams2", "com.tinyspeck.slackmacgap", "com.hnc.Discord", "net.whatsapp.WhatsApp", "ru.keepcoder.Telegram"] {
            for title in ["Ann", "Webex", "Meeting | Microsoft Teams", "Huddle", "Call", "Zoom Meeting", ""] {
                assert_eq!(found(&windows(bundle, &[title]), bundle), None, "{bundle}: {title}");
            }
        }
        assert_eq!(found(&windows(CHROME, &["News"]), CHROME), None, "a browser can have anything in its only window");
    }

    #[test]
    fn of_all_pages_in_a_browser_only_a_running_meeting_of_meet_is_the_call() {
        let page = |title: &str| found(&windows(CHROME, &["News", title]), CHROME) == Some(2);
        // Chrome and its kin add a loudspeaker while somebody is heard.
        for title in ["Meet - abc-defg-hij", "Meet – abc-defg-hij", "Meet - abc-defg-hij 🔊", "Meet - abc-defg-hij 🔇"] {
            assert!(page(title), "{title}");
        }
        for title in [
            // Meet's start page, and a meeting with the name of its event, which looks like any page about meeting somebody.
            "Google Meet",
            "Meet",
            "Meet – Haftalık toplantı",
            "Meet - Facebook",
            "Meet - DuckDuckGo",
            // Not the form of a code.
            "Meet - abc-defg",
            "Meet - abcd-efg-hij",
            "Meet - ABC-DEFG-HIJ",
            "Meet - abc-def1-hij",
            "Meet - çok-uzun-söz",
            "Meet - abc-defg-hij-klm",
            // A search for the code, and a mail about it.
            "abc-defg-hij",
            "Meet - abc-defg-hij - Google Search",
            "Re: Meet - abc-defg-hij - Gmail",
            // The chats, the lists and the calls of these services end in the same words.
            "Sohbet | Ann | Microsoft Teams",
            "Proje durumu | Microsoft Teams",
            "My Meetings - Zoom",
            "Haftalık görüşme - Zoom",
            "Zoom Meeting",
            "Zoom Toplantısı",
            "Webex",
            "Weekly - Webex",
            "",
        ] {
            assert!(!page(title), "{title}");
        }
        assert_eq!(found(&windows(CHROME, &["Meet - abc-defg-hij", "Meet - klm-nopq-rst"]), CHROME), None);
        // The window belongs to the program that has the microphone, which can be a helper.
        assert_eq!(found(&windows(CHROME, &["Inbox", "Meet - abc-defg-hij"]), "com.google.Chrome.helper"), Some(2));
        assert_eq!(found(&windows("com.apple.Safari", &["Meet - abc-defg-hij"]), "com.apple.WebKit.GPU"), Some(1));
        // The title is Meet's own only in a browser.
        let slack = "com.tinyspeck.slackmacgap";
        assert_eq!(found(&windows(slack, &["Meet - abc-defg-hij"]), slack), None);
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
