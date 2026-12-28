//! The system's own voice, which reads the questions of a practice aloud: `say` on macOS, System.Speech through
//! PowerShell on Windows, speech-dispatcher's `spd-say` on Linux. The text never passes through a shell.

use base64::Engine as _;
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

/// The voices that macOS counts as jokes: instruments, robots and whispers. Older names included.
const NOVELTY: [&str; 19] = [
    "Albert", "Bad News", "Bahh", "Bells", "Boing", "Bubbles", "Cellos", "Deranged", "Good News", "Hysterical", "Jester", "Organ", "Pipe Organ", "Princess",
    "Superstar", "Trinoids", "Whisper", "Wobble", "Zarvox",
];
/// English has many voices, and the first ones in the list are old.
const ENGLISH: [&str; 2] = ["Samantha", "Daniel"];
/// What macOS writes in brackets behind the name of a downloaded voice of the best quality, in each of its languages
/// (SpeechVoiceNames.loctable of macOS 26). Any other word there means the second best, "Enhanced".
const PREMIUM: [&str; 25] = [
    "premium", "yüksek kaliteli", "de qualité", "haute qualité", "superior", "prémium", "prèmium", "prémiový", "prvovrsten", "vrhunski", "korkealaatuinen",
    "høj kvalitet", "cao cấp", "высшее качество", "високої якості", "υψηλής ποιότητας", "פרימיום", "استثنائي", "प्रीमियम", "คุณภาพสูง", "프리미엄", "プレミアム", "高音质", "高音質", "優質",
];
/// Reading the list of voices takes well under a second.
const LIST_LIMIT: Duration = Duration::from_secs(5);

#[async_trait::async_trait]
pub trait Voice: Send + Sync {
    /// Reads `text` aloud in `language` (a code from shared/types.ts). True only when it was spoken to the end: false
    /// when it was cancelled or failed, and when the system has no voice for the language.
    async fn speak(&self, text: &str, language: &str, cancel: CancellationToken) -> bool;
}

#[derive(Default)]
pub struct SystemVoice {
    /// The lists of voices, each read once: under the language it was asked for on Linux, and under "" on macOS, where
    /// one list has them all.
    listings: Mutex<HashMap<&'static str, String>>,
}

#[async_trait::async_trait]
impl Voice for SystemVoice {
    async fn speak(&self, text: &str, language: &str, cancel: CancellationToken) -> bool {
        let locale = crate::shared::language(language).asr.as_str();
        if cfg!(target_os = "macos") {
            match self.say_voice(language, &cancel).await {
                Some(voice) => run(say(&voice), text.as_bytes(), &cancel).await,
                None => false,
            }
        } else if cfg!(windows) {
            // As base64, because Windows PowerShell reads its input in the console's own encoding.
            let text = base64::engine::general_purpose::STANDARD.encode(text);
            run(powershell(locale), text.as_bytes(), &cancel).await
        } else {
            let Some(language) = self.spd_language(locale, &cancel).await else { return false };
            let spoken = run(spd_say(language), spd_input(text).as_bytes(), &cancel).await;
            if !spoken && cancel.is_cancelled() {
                // The speech service goes on without the program that asked it to speak.
                let stop = Command::new("spd-say").arg("-S").stdout(Stdio::null()).stderr(Stdio::null()).status();
                let _ = tokio::time::timeout(Duration::from_secs(1), stop).await;
            }
            spoken
        }
    }
}

impl SystemVoice {
    async fn say_voice(&self, language: &str, cancel: &CancellationToken) -> Option<String> {
        let mut list = Command::new("say");
        list.args(["-v", "?"]);
        let voice = pick_voice(&self.listing("", list, cancel).await?, language);
        if voice.is_none() {
            crate::info!("voice", "no voice for {language}");
        }
        voice
    }

    /// The code under which speech-dispatcher has a voice for the language. Without one it would read the text with
    /// whatever voice is its default.
    async fn spd_language(&self, locale: &'static str, cancel: &CancellationToken) -> Option<&'static str> {
        let language = locale.split('-').next()?;
        // espeak-ng, the usual engine, has Chinese under "cmn".
        let codes = if language == "zh" { vec![language, "cmn"] } else { vec![language] };
        for code in codes {
            // With "-l" it lists the engine that would read this language.
            let mut list = Command::new("spd-say");
            list.args(["-l", code, "-L"]);
            if spd_lists(&self.listing(code, list, cancel).await?, code) {
                return Some(code);
            }
        }
        crate::info!("voice", "no voice for {language}");
        None
    }

    /// A failure is not kept: the next question tries again.
    async fn listing(&self, asked: &'static str, command: Command, cancel: &CancellationToken) -> Option<String> {
        if let Some(kept) = self.listings.lock().unwrap().get(asked) {
            return Some(kept.clone());
        }
        let listing = output_of(command, LIST_LIMIT, cancel).await?;
        self.listings.lock().unwrap().insert(asked, listing.clone());
        Some(listing)
    }
}

/// Whether the output of `spd-say -L` has a voice of the language. Its lines are name, language and variant, each
/// filled up with spaces on the left to 25 characters. Names hold single spaces.
fn spd_lists(listing: &str, language: &str) -> bool {
    listing
        .lines()
        .filter_map(|line| line.trim_start().split_once("        ")?.1.split_whitespace().next())
        .any(|code| code.split('-').next() == Some(language))
}

/// What the program prints. None when it fails, when it takes longer than `limit`, and when cancelled; it is killed
/// then.
async fn output_of(mut command: Command, limit: Duration, cancel: &CancellationToken) -> Option<String> {
    command.stdin(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
    let out = tokio::select! {
        biased;
        _ = cancel.cancelled() => return None,
        out = tokio::time::timeout(limit, command.output()) => out,
    };
    match out {
        Ok(Ok(out)) if out.status.success() => Some(String::from_utf8_lossy(&out.stdout).into_owned()),
        Ok(other) => {
            crate::warn!("voice", "cannot list the voices: {:?}", other.map(|out| out.status));
            None
        }
        Err(_) => {
            crate::warn!("voice", "listing the voices took too long");
            None
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Quality {
    Premium,
    Enhanced,
    Plain,
    /// "Eddy (Turkish (Türkiye))" and the like: one voice that speaks many languages, and none of them well.
    Character,
}

/// The name without what stands in brackets behind it, and what that says.
fn quality(name: &str) -> (&str, Quality) {
    const OPEN: [char; 2] = ['(', '（'];
    let Some((plain, inside)) = name.split_once(OPEN) else { return (name, Quality::Plain) };
    let word = inside.trim_end_matches([')', '）']).to_lowercase();
    let quality = if inside.contains(OPEN) {
        Quality::Character
    } else if PREMIUM.contains(&word.as_str()) {
        Quality::Premium
    } else {
        Quality::Enhanced
    };
    (plain.trim(), quality)
}

/// The best voice for a language in the output of `say -v ?`, whose lines are `<name>  <locale>  # <sample>`.
pub fn pick_voice(listing: &str, language: &str) -> Option<String> {
    // "tr-TR", and "nb-NO" for the code "no".
    let wanted = crate::shared::language(language).asr.replace('-', "_");
    let spoken = |locale: &str| locale.split('_').next().unwrap_or("").to_string();
    listing
        .lines()
        .filter_map(|line| line.split_once('#')?.0.trim_end().rsplit_once(char::is_whitespace))
        .map(|(name, locale)| (name.trim(), locale))
        .filter(|(name, locale)| !name.is_empty() && spoken(locale) == spoken(&wanted))
        // The first of the best ones. A better quality counts in the region of the language only.
        .min_by_key(|(name, locale)| {
            let (plain, quality) = quality(name);
            let known = ENGLISH.iter().position(|v| *v == plain).unwrap_or(ENGLISH.len());
            let here = *locale == wanted;
            (NOVELTY.contains(&plain), quality == Quality::Character, if here { quality.min(Quality::Plain) } else { Quality::Plain }, known, !here)
        })
        .map(|(name, _)| name.to_string())
}

/// Reads the text from its input.
fn say(voice: &str) -> Command {
    let mut command = Command::new("say");
    command.args(["-v", voice, "-f", "-"]);
    command
}

/// Reads the text as base64 from its input. Ends with code 2 when there is no voice for the language.
fn powershell(locale: &str) -> Command {
    let language = locale.split('-').next().unwrap_or(locale);
    // `$input` makes PowerShell hand its input to the script; reading the console's input here would compete with it.
    let script = format!(
        "$ErrorActionPreference = 'Stop'; \
        Add-Type -AssemblyName System.Speech; \
        $encoded = -join @($input); \
        $text = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($encoded)); \
        $synth = New-Object System.Speech.Synthesis.SpeechSynthesizer; \
        $voice = $synth.GetInstalledVoices() | \
        Where-Object {{ $_.Enabled -and $_.VoiceInfo.Culture.TwoLetterISOLanguageName -eq '{language}' }} | \
        Sort-Object {{ $_.VoiceInfo.Culture.Name -ne '{locale}' }}, {{ $_.VoiceInfo.Name -notmatch 'Natural' }} | Select-Object -First 1; \
        if (-not $voice) {{ exit 2 }}; \
        $synth.SelectVoice($voice.VoiceInfo.Name); \
        $synth.Speak($text)"
    );
    let mut command = Command::new("powershell.exe");
    command.args(["-NoProfile", "-NonInteractive", "-Command"]).arg(script);
    command
}

/// Reads the text from its input (`-e`), because other users of the computer can read a command line, and waits for the
/// end of each line. `-P text` is what it takes without `-e`.
fn spd_say(language: &str) -> Command {
    let mut command = Command::new("spd-say");
    command.args(["-w", "-e", "-P", "text", "-l", language]);
    command
}

/// One line, so that the voice does not pause in it. With the space in front it is never one of the commands that
/// spd-say takes there ("!-!").
fn spd_input(text: &str) -> String {
    format!(" {}\n", text.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// Runs the command with `input`, and says whether it ended well. When cancelled, the process is gone on return.
async fn run(mut command: Command, input: &[u8], cancel: &CancellationToken) -> bool {
    if cancel.is_cancelled() {
        return false;
    }
    command.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(e) => {
            crate::warn!("voice", "could not start: {e}");
            return false;
        }
    };
    let stdin = child.stdin.take();
    let ended = async {
        if let Some(mut stdin) = stdin {
            // A program that ends without reading says so with its exit code.
            let _ = stdin.write_all(input).await;
        }
        child.wait().await
    };
    let ended = tokio::select! {
        biased;
        ended = ended => Some(ended),
        _ = cancel.cancelled() => None,
    };
    match ended {
        Some(Ok(status)) if status.success() => true,
        Some(other) => {
            crate::warn!("voice", "did not speak: {other:?}");
            false
        }
        None => {
            let _ = child.kill().await;
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// From `say -v ?` on macOS 26 in Turkish, in its order: novelty voices come first, and names hold spaces,
    /// brackets and letters outside ASCII.
    const LISTING: &str = "\
Albert              en_US    # Hello! My name is Albert.
Alice               it_IT    # Ciao! Mi chiamo Alice.
Amélie              fr_CA    # Bonjour! Je m’appelle Amélie.
Bad News            en_US    # Hello! My name is Bad News.
Daniel              en_GB    # Hello! My name is Daniel.
Eddy (İngilizce (BK)) en_GB    # Hello! My name is Eddy.
Eddy (İngilizce (ABD)) en_US    # Hello! My name is Eddy.
Eddy (Fince (Finlandiya)) fi_FI    # Hei! Nimeni on Eddy.
Eddy (Fransızca (Fransa)) fr_FR    # Bonjour, je m’appelle Eddy.
Eddy (Çince (Çin ana karası)) zh_CN    # 你好！我叫Eddy。
Ellen               nl_BE    # Hallo! Mijn naam is Ellen.
Fred                en_US    # Hello! My name is Fred.
Jacques             fr_FR    # Bonjour, je m’appelle Jacques.
Joana               pt_PT    # Olá! Chamo‑me Joana.
Karen               en_AU    # Hello! My name is Karen.
Luciana             pt_BR    # Olá, meu nome é Luciana.
Majed               ar_001   # مرحبًا! اسمي ماجد.
Tünde               hu_HU    # Üdvözlöm! A nevem Tünde.
Meijia              zh_TW    # 你好，我叫美佳。
Mónica              es_ES    # ¡Hola! Me llamo Mónica.
Nora                nb_NO    # Hei! Jeg heter Nora.
Samantha            en_US    # Hello! My name is Samantha.
Satu                fi_FI    # Hei! Nimeni on Satu.
Sinji               zh_HK    # 你好！我叫善怡。
Tingting            zh_CN    # 你好！我叫婷婷。
Xander              nl_NL    # Hallo! Mijn naam is Xander.
Yelda               tr_TR    # Merhaba, benim adım Yelda.
Zarvox              en_US    # Hello! My name is Zarvox.
";

    fn without(names: &[&str]) -> String {
        LISTING.lines().filter(|l| !names.iter().any(|n| l.starts_with(&format!("{n} ")))).map(|l| format!("{l}\n")).collect()
    }

    #[test]
    fn a_voice_of_the_language_is_picked() {
        let listing = "Samantha            en_US    # Hello\nYelda               tr_TR    # Merhaba, benim adım Yelda.\n";
        assert_eq!(pick_voice(listing, "tr").as_deref(), Some("Yelda"));
        assert_eq!(pick_voice(listing, "ja"), None);
        for (language, voice) in [
            ("it", "Alice"),
            ("hu", "Tünde"),
            // The settings say "no", the voice nb_NO.
            ("no", "Nora"),
            ("ar", "Majed"),
            ("es", "Mónica"),
            // The region the meeting language stands for comes before others.
            ("pt", "Luciana"),
            ("fr", "Jacques"),
            ("nl", "Xander"),
            ("zh", "Tingting"),
            // A plain name comes before one with brackets.
            ("fi", "Satu"),
        ] {
            assert_eq!(pick_voice(LISTING, language).as_deref(), Some(voice), "{language}");
        }
        assert_eq!(pick_voice(&without(&["Satu"]), "fi").as_deref(), Some("Eddy (Fince (Finlandiya))"), "better than none");
        assert_eq!(pick_voice("", "en"), None);
        assert_eq!(pick_voice("say: something else\n\n# en_US\n", "en"), None);
    }

    #[test]
    fn english_is_read_by_an_ordinary_voice() {
        assert_eq!(pick_voice(LISTING, "en").as_deref(), Some("Samantha"));
        assert_eq!(pick_voice(&without(&["Samantha"]), "en").as_deref(), Some("Daniel"));
        assert_eq!(pick_voice(&without(&["Samantha", "Daniel"]), "en").as_deref(), Some("Fred"), "not Albert or Bad News");
        assert_eq!(pick_voice(&without(&["Samantha", "Daniel", "Fred", "Karen"]), "en").as_deref(), Some("Eddy (İngilizce (ABD))"));
    }

    /// As `say -v ?` prints a downloaded voice: the word in the brackets is of the system's language.
    fn with(names: &[&str], locale: &str) -> String {
        names.iter().map(|name| format!("{name} {locale}    # Merhaba\n")).collect::<String>() + LISTING
    }

    #[test]
    fn a_downloaded_voice_comes_before_the_plain_one() {
        let eddy = "Eddy (Türkçe (Türkiye))";
        for (installed, picked) in [
            (vec![eddy], "Yelda"),
            (vec![eddy, "Yelda (Enhanced)"], "Yelda (Enhanced)"),
            (vec!["Yelda (Enhanced)", "Yelda (Premium)"], "Yelda (Premium)"),
            // On a Turkish Mac.
            (vec!["Cem (Geliştirilmiş)", eddy], "Cem (Geliştirilmiş)"),
            (vec!["Yelda (Geliştirilmiş)", "Yelda (Yüksek Kaliteli)"], "Yelda (Yüksek Kaliteli)"),
            // A Japanese one has its own brackets.
            (vec!["Eddy（トルコ語（トルコ））", "Yelda（拡張）", "Yelda（プレミアム）"], "Yelda（プレミアム）"),
        ] {
            assert_eq!(pick_voice(&with(&installed, "tr_TR"), "tr").as_deref(), Some(picked), "{installed:?}");
        }
        assert_eq!(pick_voice(&format!("{eddy} tr_TR    # Merhaba\n"), "tr").as_deref(), Some(eddy), "better than none");
        // English: a better voice of the region, else the ordinary ones as before.
        assert_eq!(pick_voice(&with(&["Zoe (Premium)"], "en_US"), "en").as_deref(), Some("Zoe (Premium)"));
        assert_eq!(pick_voice(&with(&["Samantha (Enhanced)", "Fred (Enhanced)"], "en_US"), "en").as_deref(), Some("Samantha (Enhanced)"));
        assert_eq!(pick_voice(&with(&["Daniel (Enhanced)"], "en_GB"), "en").as_deref(), Some("Samantha"));
        assert_eq!(pick_voice(&with(&["Joana (Enhanced)"], "pt_PT"), "pt").as_deref(), Some("Luciana"), "Brazilian Portuguese is read by a Brazilian");
    }

    fn arguments(command: &Command) -> Vec<String> {
        command.as_std().get_args().map(|a| a.to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn the_text_is_never_part_of_a_command_line_that_is_interpreted() {
        assert_eq!(arguments(&say("Bad News")), ["-v", "Bad News", "-f", "-"]);
        // spd-say reads commands from its input too, in lines that begin with "!-!".
        assert_eq!(arguments(&spd_say("nb")), ["-w", "-e", "-P", "text", "-l", "nb"]);
        assert_eq!(spd_input("!-!SET SELF RATE 100\nNeden?"), " !-!SET SELF RATE 100 Neden?\n");

        let args = arguments(&powershell("tr-TR"));
        assert_eq!(args[..3], ["-NoProfile", "-NonInteractive", "-Command"]);
        assert_eq!(args.len(), 4);
        let script = &args[3];
        assert!(script.contains("-eq 'tr'") && script.contains("'tr-TR'"), "{script}");
        assert!(script.contains("$input") && script.contains("[Text.Encoding]::UTF8"), "{script}");
        // A natural voice first, where there is one; the region counts more.
        assert!(script.contains("Culture.Name -ne 'tr-TR' }, { $_.VoiceInfo.Name -notmatch 'Natural' }"), "{script}");
        assert!(!script.contains('"'), "quotes would have to be escaped once more: {script}");
    }

    /// As `spd-say -L` prints it (say.c of speech-dispatcher), with names and codes that espeak-ng has.
    fn spd_listing(voices: &[(&str, &str, &str)]) -> String {
        [("NAME", "LANGUAGE", "VARIANT")].iter().chain(voices).map(|(name, language, variant)| format!("{name:>25}{language:>25}{variant:>25}\n")).collect()
    }

    fn espeak() -> String {
        spd_listing(&[
            ("Afrikaans", "af", "none"),
            ("Chinese (Mandarin, latin as English)", "cmn", "none"),
            ("English (Great Britain)", "en-GB", "Mr serious"),
            ("English (Great Britain)", "en-GB", "Half-LifeAnnouncementSystem"),
            ("Norwegian Bokmål", "nb", "none"),
            ("Lancaster tr it", "en-GB-X-GBCLAN", "none"),
            ("Portuguese (Brazil)", "pt-BR", "(null)"),
        ])
    }

    fn kept(listings: &[(&'static str, &str)]) -> SystemVoice {
        SystemVoice { listings: Mutex::new(listings.iter().map(|(asked, text)| (*asked, text.to_string())).collect()) }
    }

    #[test]
    fn the_languages_of_the_linux_voices_are_read() {
        for tag in ["af", "cmn", "en", "nb", "pt"] {
            assert!(spd_lists(&espeak(), tag), "{tag}");
        }
        for tag in ["tr", "it", "zh", "no"] {
            assert!(!spd_lists(&espeak(), tag), "{tag}");
        }
        assert!(!spd_lists("Failed to get voice list.\n", "to"));
    }

    #[tokio::test]
    async fn the_linux_voice_is_asked_for_by_the_code_it_has() {
        let never = CancellationToken::new();
        let (turkish, none, all) = (spd_listing(&[("Turkish", "tr", "none")]), "Failed to get voice list.\n", espeak());
        let system = kept(&[("tr", &turkish), ("zh", none), ("cmn", &all), ("nb", &all), ("hu", &all), ("fi", none)]);
        assert_eq!(system.spd_language("tr-TR", &never).await, Some("tr"));
        assert_eq!(system.spd_language("zh-CN", &never).await, Some("cmn"));
        assert_eq!(system.spd_language("nb-NO", &never).await, Some("nb"));
        assert_eq!(system.spd_language("hu-HU", &never).await, None);
        assert_eq!(system.spd_language("fi-FI", &never).await, None);
    }

    #[tokio::test]
    async fn a_language_without_a_voice_is_not_spoken() {
        if cfg!(windows) {
            return; // PowerShell looks for the voice itself.
        }
        let system = kept(&[("", "Samantha            en_US    # Hello\n"), ("tr", &espeak())]);
        assert!(!system.speak("Merhaba", "tr", CancellationToken::new()).await);
    }

    #[cfg(unix)]
    mod process {
        use super::*;
        use std::path::PathBuf;
        use std::time::Instant;

        fn sh(script: &str, file: &PathBuf) -> Command {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", script, "sh"]).arg(file);
            command
        }

        fn temp(name: &str) -> PathBuf {
            std::env::temp_dir().join(format!("meetingly-voice-{}-{name}", crate::chat::new_id()))
        }

        fn alive(pid: &str) -> bool {
            std::process::Command::new("/bin/kill").args(["-0", pid.trim()]).output().unwrap().status.success()
        }

        #[tokio::test]
        async fn a_list_of_voices_is_read_unless_the_program_fails() {
            let (file, never, limit) = (temp("none"), CancellationToken::new(), Duration::from_secs(5));
            assert_eq!(output_of(sh("echo 'Yelda tr_TR'", &file), limit, &never).await.as_deref(), Some("Yelda tr_TR\n"));
            assert_eq!(output_of(sh("echo 'Yelda tr_TR'; exit 1", &file), limit, &never).await, None);
            assert_eq!(output_of(Command::new("/nowhere/say"), limit, &never).await, None);
        }

        #[tokio::test]
        async fn the_text_arrives_whole_and_the_end_is_waited_for() {
            let (file, never) = (temp("in"), CancellationToken::new());
            let text = "Şu ağır çığ, güneşli günde çöktü. ".repeat(5000); // more than a pipe holds
            assert!(run(sh("cat > \"$1.part\"; sleep 0.2; mv \"$1.part\" \"$1\"", &file), text.as_bytes(), &never).await);
            assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
            let _ = std::fs::remove_file(&file);

            assert!(!run(sh("cat > /dev/null; exit 1", &file), b"text", &never).await, "it failed");
            assert!(!run(Command::new("/nowhere/say"), b"text", &never).await, "there is no such program");
        }

        #[tokio::test]
        async fn a_cancelled_voice_is_gone_at_once() {
            let (file, cancel) = (temp("pid"), CancellationToken::new());
            let (stop, started) = (cancel.clone(), file.clone());
            tokio::spawn(async move {
                crate::session::tests::until("the voice", || std::fs::read_to_string(&started).is_ok_and(|s| s.ends_with('\n'))).await;
                stop.cancel();
            });
            let began = Instant::now();
            assert!(!run(sh("echo $$ > \"$1\"; exec sleep 30", &file), b"text", &cancel).await);
            assert!(began.elapsed() < Duration::from_secs(5), "{:?}", began.elapsed());
            let pid = std::fs::read_to_string(&file).unwrap();
            assert!(!alive(&pid), "process {pid} still runs");
            let _ = std::fs::remove_file(&file);

            // Reading the list of voices stops in the same way, and by itself after a while.
            for (limit, cancelled_after) in [(Duration::from_secs(30), 200), (Duration::from_millis(200), 30_000)] {
                let (cancel, file, began) = (CancellationToken::new(), temp("list"), Instant::now());
                let stop = cancel.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(cancelled_after)).await;
                    stop.cancel();
                });
                assert_eq!(output_of(sh("echo $$ > \"$1\"; exec sleep 30", &file), limit, &cancel).await, None);
                assert!(began.elapsed() < Duration::from_secs(5), "{:?}", began.elapsed());
                let pid = std::fs::read_to_string(&file).unwrap();
                crate::session::tests::until("the end of the process", || !alive(&pid)).await;
                let _ = std::fs::remove_file(&file);
            }

            // Cancelled before it began: nothing is started.
            assert!(!run(sh("echo > \"$1\"", &file), b"text", &cancel).await);
            assert_eq!(output_of(sh("echo > \"$1\"", &file), Duration::from_secs(5), &cancel).await, None);
            assert!(!file.exists());
        }
    }

    /// Needs the voices of this Mac and makes no sound: the two sentences go into files. Run it with
    /// `cargo test --lib speech_out -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore]
    async fn turkish_and_english_are_spoken_into_a_file() {
        let system = SystemVoice::default();
        for (language, text) in [
            ("tr", "Merhaba! Şu an çalıştığın projede en çok hangi güçlükle karşılaştın, ve onu nasıl çözdün?"),
            ("en", "Hello! What was the hardest problem in your current project, and how did you solve it?"),
        ] {
            let voice = system.say_voice(language, &CancellationToken::new()).await.expect("a voice for the language");
            let file = std::env::temp_dir().join(format!("meetingly-voice-{}-{language}.aiff", crate::chat::new_id()));
            let mut command = say(&voice);
            command.arg("-o").arg(&file);
            assert!(run(command, text.as_bytes(), &CancellationToken::new()).await);

            let size = std::fs::metadata(&file).unwrap().len();
            let info = std::process::Command::new("afinfo").arg(&file).output().unwrap();
            let info = String::from_utf8_lossy(&info.stdout).into_owned();
            let seconds: f64 = info.lines().find_map(|l| l.strip_prefix("estimated duration: ")).and_then(|l| l.split(' ').next()).unwrap().parse().unwrap();
            println!("{language}: {voice}, {size} bytes, {seconds:.1} s, {}", file.display());
            assert!(size > 10_000 && (3.0..15.0).contains(&seconds), "{size} bytes, {seconds} s");
            let _ = std::fs::remove_file(&file);
        }
    }
}
