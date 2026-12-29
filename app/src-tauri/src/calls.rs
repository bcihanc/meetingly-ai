//! Which program is in a call: one that people have calls with, for as long as it uses the microphone. Core Audio lists
//! the programs that do (calls/core_audio.rs, macOS 14.4 and newer). The list has no sound in it, and macOS asks nobody
//! for a permission.
//!
//! The log gets the id of a program ("zoom"), when a call begins and when it ends.

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod core_audio;

use crate::shared::SHARED;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The bundle ids of each program. What begins with one and a dot is a helper of it: browsers and the programs that are
/// made like one record in a helper. Checked in December 2026, in the installed programs and in the casks of Homebrew.
const PROGRAMS: [(&str, &[&str]); 18] = [
    ("zoom", &["us.zoom"]),
    // The new one and the classic one.
    ("teams", &["com.microsoft.teams2", "com.microsoft.teams"]),
    // macOS itself runs its calls, and those that an iPhone hands on, in avconferenced.
    ("facetime", &["com.apple.FaceTime", "com.apple.avconferenced"]),
    ("slack", &["com.tinyspeck.slackmacgap"]),
    ("webex", &["Cisco-Systems.Spark", "com.cisco.webexmeetingsapp", "com.webex.meetingmanager"]),
    ("discord", &["com.hnc.Discord", "com.hnc.DiscordPTB", "com.hnc.DiscordCanary"]),
    ("whatsapp", &["net.whatsapp.WhatsApp"]),
    ("telegram", &["ru.keepcoder.Telegram", "com.tdesktop.Telegram", "org.telegram.desktop"]),
    // Every program with a page of WebKit in it records in WebKit's process, and nothing public says for which one that is.
    // Safari is by far the likeliest. Orion is one of the others.
    ("safari", &["com.apple.Safari", "com.apple.WebKit.GPU"]),
    ("chrome", &["com.google.Chrome"]),
    // The helpers of Dia have the ids of Arc's, so a call in Dia has Arc's name.
    ("arc", &["company.thebrowser.Browser"]),
    ("edge", &["com.microsoft.edgemac"]),
    ("brave", &["com.brave.Browser"]),
    ("firefox", &["org.mozilla.firefox", "org.mozilla.plugincontainer"]),
    ("opera", &["com.operasoftware.Opera", "com.operasoftware.OperaGX"]),
    ("vivaldi", &["com.vivaldi.Vivaldi"]),
    ("comet", &["ai.perplexity.comet"]),
    // The program is com.citrolabs.ego.lite, and its helpers are com.citrolabs.ego.helper.
    ("ego", &["com.citrolabs.ego"]),
];

/// It has the microphone for so long before it is a call. A page that only asks for it, or a voice message, is shorter.
const CALL_AFTER: Duration = Duration::from_secs(5);
/// It is without the microphone for so long before the call is over. Some let go of it for a moment.
const OVER_AFTER: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Program {
    /// In the settings, in the log and in CALL_PROGRAMS (shared/types.ts).
    pub id: &'static str,
    pub name: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CallEvent {
    Began(Program),
    /// It had the microphone from the first moment to the second.
    Ended(Program, Instant, Instant),
}

/// The program that this bundle id belongs to, or its helper. None for all others: dictation, Siri, a recorder, this app
/// itself, and what has no bundle id.
pub fn program(bundle_id: &str) -> Option<Program> {
    // Not every program writes its own id always in the same way.
    let is_of = |known: &&str| {
        let (start, rest) = bundle_id.split_at_checked(known.len()).unwrap_or_default();
        start.eq_ignore_ascii_case(known) && (rest.is_empty() || rest.starts_with('.'))
    };
    let (id, _) = PROGRAMS.iter().find(|(_, ids)| ids.iter().any(|known| is_of(known)))?;
    Some(Program { id, name: SHARED.call_programs.get(*id)? })
}

/// The bundle ids of the programs that use a microphone at this moment.
pub trait Microphones: Send + Sync {
    fn holders(&self) -> Vec<String>;
}

/// A program that uses the microphone, or did a moment ago.
struct Held {
    program: Program,
    since: Instant,
    last: Instant,
    is_call: bool,
}

/// The calls, from one look at the microphones to the next.
#[derive(Default)]
pub struct Calls {
    held: Vec<Held>,
    looked: Option<Instant>,
}

impl Calls {
    /// What has changed. One change for each look: a second one comes with the next.
    pub fn look(&mut self, now: Instant, holders: &[String]) -> Option<CallEvent> {
        self.looked = Some(now);
        for program in holders.iter().filter_map(|id| program(id)) {
            match self.held.iter_mut().find(|held| held.program == program) {
                Some(held) => held.last = now,
                None => self.held.push(Held { program, since: now, last: now, is_call: false }),
            }
        }
        // What lets go of it before it is a call begins again from nothing.
        self.held.retain(|held| held.is_call || held.last == now);
        if let Some(begun) = self.held.iter_mut().find(|held| !held.is_call && now - held.since >= CALL_AFTER) {
            begun.is_call = true;
            return Some(CallEvent::Began(begun.program));
        }
        // Whoever has just taken the microphone is perhaps the program in which the same call goes on. So no call is over
        // before that is clear.
        if self.is_unclear() {
            return None;
        }
        let over = self.held.iter().position(|held| now - held.last >= OVER_AFTER)?;
        let over = self.held.remove(over);
        Some(CallEvent::Ended(over.program, over.since, over.last))
    }

    /// A program has had the microphone for a moment, and nobody knows yet whether that is a call.
    pub fn is_unclear(&self) -> bool {
        self.held.iter().any(|held| !held.is_call)
    }

    /// The program that has the microphone and took it last, also when that is no call yet.
    pub fn newest_holder(&self) -> Option<Program> {
        self.held.iter().filter(|held| Some(held.last) == self.looked).map(|held| held.program).last()
    }

    /// Somebody who knows it says that this one is in a call, so it need not wait to be one.
    pub fn is_a_call(&mut self, program: Program) {
        self.held.iter_mut().filter(|held| held.program == program).for_each(|held| held.is_call = true);
    }

    /// Whether this program is in a call. It is until that has ended (`CallEvent::Ended`).
    pub fn has(&self, program: Program) -> bool {
        self.held.iter().any(|held| held.is_call && held.program == program)
    }

    /// The calls that had the microphone at the last look, each with the moment when it took it. The first one first.
    pub fn going_on(&self) -> impl Iterator<Item = (Program, Instant)> + '_ {
        self.held.iter().filter(|held| held.is_call && Some(held.last) == self.looked).map(|held| (held.program, held.since))
    }
}

/// Whether this computer says which programs use a microphone.
pub fn is_possible() -> bool {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    return core_audio::is_possible();
    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    false
}

/// The microphones of this computer. For a trial without a call, `MEETINGLY_MICROPHONES` names a file with the bundle ids
/// that take their place, one in each line. It is read at every look, so a call ends when its line goes.
pub fn of_this_computer() -> Arc<dyn Microphones> {
    if let Ok(file) = std::env::var("MEETINGLY_MICROPHONES") {
        return Arc::new(MadeUp(file.into()));
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    if is_possible() {
        return Arc::new(core_audio::CoreAudio);
    }
    Arc::new(Nobody)
}

/// Where nothing says who uses a microphone.
struct Nobody;

impl Microphones for Nobody {
    fn holders(&self) -> Vec<String> {
        vec![]
    }
}

struct MadeUp(PathBuf);

impl Microphones for MadeUp {
    fn holders(&self) -> Vec<String> {
        std::fs::read_to_string(&self.0).unwrap_or_default().lines().map(String::from).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Looks at the microphones at the given seconds, and says when a call began or ended.
    struct Trial {
        calls: Calls,
        start: Instant,
    }

    impl Trial {
        fn new() -> Trial {
            Trial { calls: Calls::default(), start: Instant::now() }
        }

        fn at(&self, second: u64) -> Instant {
            self.start + Duration::from_secs(second)
        }

        fn look(&mut self, second: u64, holders: &[&str]) -> Option<String> {
            let holders: Vec<String> = holders.iter().map(|id| id.to_string()).collect();
            self.calls.look(self.at(second), &holders).map(|event| match event {
                CallEvent::Began(program) => format!("{} began", program.id),
                CallEvent::Ended(program, ..) => format!("{} ended", program.id),
            })
        }

        /// The same holders at several times. Only what was told.
        fn over(&mut self, seconds: impl IntoIterator<Item = u64>, holders: &[&str]) -> Vec<String> {
            seconds.into_iter().filter_map(|second| self.look(second, holders).map(|what| format!("{second}: {what}"))).collect()
        }
    }

    const ZOOM: &str = "us.zoom.xos";

    #[test]
    fn four_seconds_are_no_call_and_five_are() {
        let mut t = Trial::new();
        assert_eq!(t.over([0, 2, 4], &[ZOOM]), [""; 0]);
        assert_eq!(t.over([5, 7, 9, 3600], &[ZOOM]), ["5: zoom began"], "and it is told once");
        // A page that asks for the microphone and lets go of it, again and again.
        let mut t = Trial::new();
        for begins in [0, 6, 12, 18] {
            assert_eq!(t.over([begins, begins + 2, begins + 4], &["com.google.Chrome.helper"]), [""; 0]);
            assert_eq!(t.look(begins + 5, &[]), None);
        }
    }

    #[test]
    fn nine_seconds_without_the_microphone_do_not_end_a_call_and_ten_do() {
        let mut t = Trial::new();
        t.over([0, 5], &[ZOOM]);
        assert_eq!(t.over([7, 9, 14], &[]), [""; 0]);
        assert_eq!(t.over([14, 16], &[ZOOM]), [""; 0], "the same call goes on");
        assert_eq!(t.over([18, 20, 25], &[]), [""; 0]);
        assert_eq!(t.over([26, 28, 60], &[]), ["26: zoom ended"]);
        assert_eq!(t.over([61, 66], &[ZOOM]), ["66: zoom began"], "and this is another one");
    }

    #[test]
    fn a_helper_counts_for_its_program() {
        let is = |id: &str| program(id).map(|p| p.name);
        for (id, name) in [
            ("us.zoom.xos", "Zoom"),
            ("us.zoom.caphost", "Zoom"),
            ("com.microsoft.teams2", "Teams"),
            ("com.microsoft.teams2.modulehost", "Teams"),
            ("com.microsoft.teams.helper", "Teams"),
            ("com.google.Chrome", "Chrome"),
            ("com.google.Chrome.helper", "Chrome"),
            ("com.apple.WebKit.GPU", "Safari"),
            ("com.apple.avconferenced", "FaceTime"),
            ("com.hnc.Discord.helper.Renderer", "Discord"),
            ("Cisco-Systems.Spark", "Webex"),
            // Arc writes its own name in two ways.
            ("company.thebrowser.browser.helper", "Arc"),
            ("ai.perplexity.comet.helper", "Comet"),
            ("com.citrolabs.ego.lite", "ego lite"),
            ("com.citrolabs.ego.helper", "ego lite"),
        ] {
            assert_eq!(is(id), Some(name), "{id}");
        }
        // Two processes of one program are one call.
        let mut t = Trial::new();
        assert_eq!(t.over([0, 5, 7], &["com.google.Chrome", "com.google.Chrome.helper"]), ["5: chrome began"]);
        assert_eq!(t.over([9, 30], &["com.google.Chrome.helper"]), [""; 0]);
    }

    #[test]
    fn what_is_no_program_for_calls_is_no_call() {
        // Dictation and Siri, this app, a terminal's program without a bundle id, and names that only begin alike.
        let others = ["com.apple.corespeechd", "com.apple.assistantd", "com.apple.DictationIM", "com.apple.WebKit.WebContent", "com.meetingly.app", "", "com.apple.VoiceMemos", "com.google.ChromeRemoteDesktop", "us.zoomer.app", "us"];
        assert_eq!(others.map(program), [None; 10]);
        assert_eq!(Trial::new().over(0..20, &others), [""; 0]);
    }

    #[test]
    fn a_call_that_was_there_before_the_app_is_told_once() {
        let mut t = Trial::new();
        assert_eq!(t.over((0..600).step_by(2), &[ZOOM]), ["6: zoom began"]);
    }

    #[test]
    fn a_call_is_not_over_while_another_program_has_just_taken_the_microphone() {
        let mut t = Trial::new();
        t.over([0, 5], &[ZOOM]);
        assert_eq!(t.over([7, 9], &[]), [""; 0]);
        assert_eq!(t.over([11, 13, 15], &["com.google.Chrome"]), [""; 0], "ten seconds are over");
        assert_eq!(t.over([16, 18], &["com.google.Chrome"]), ["16: chrome began", "18: zoom ended"]);
        // It was no call.
        let mut t = Trial::new();
        t.over([0, 5, 7], &[ZOOM]);
        assert_eq!(t.over([13, 15, 17], &["com.google.Chrome"]), [""; 0]);
        assert_eq!(t.over([18], &[]), ["18: zoom ended"]);
    }

    #[test]
    fn of_two_programs_at_the_same_moment_none_is_lost() {
        let mut t = Trial::new();
        assert_eq!(t.over([0, 5, 7, 9], &[ZOOM, "com.hnc.Discord"]), ["5: zoom began", "7: discord began"]);
        assert_eq!(t.over([11, 19, 21, 23], &[]), ["19: zoom ended", "21: discord ended"]);
    }

    #[test]
    fn a_call_goes_on_while_its_program_has_the_microphone_and_began_when_it_took_it() {
        let mut t = Trial::new();
        let going_on = |t: &Trial| t.calls.going_on().map(|(program, since)| (program.id, (since - t.start).as_secs())).collect::<Vec<_>>();
        t.over([0, 5], &["com.hnc.Discord"]);
        t.over([100, 104], &["com.hnc.Discord", ZOOM]);
        assert_eq!(going_on(&t), [("discord", 0)], "the other one is no call yet");
        t.look(106, &["com.hnc.Discord", ZOOM]);
        assert_eq!(going_on(&t), [("discord", 0), ("zoom", 100)], "it had the microphone before it was a call");
        // Whoever has let go of it is not in a call any more, also while nobody knows whether it comes back.
        t.look(108, &["com.hnc.Discord"]);
        assert_eq!(going_on(&t), [("discord", 0)]);
        t.look(110, &[]);
        assert_eq!(going_on(&t), []);
    }

    #[test]
    fn every_program_has_its_name_and_the_page_knows_no_other() {
        let ids: Vec<_> = PROGRAMS.iter().map(|(id, _)| *id).collect();
        let mut named: Vec<_> = SHARED.call_programs.keys().map(String::as_str).collect();
        named.sort_by_key(|name| ids.iter().position(|id| id == name));
        assert_eq!(named, ids);
    }
}
