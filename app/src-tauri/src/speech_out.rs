//! The system's own voice, which reads the questions of a practice aloud: `say` on macOS, System.Speech through
//! PowerShell on Windows, speech-dispatcher's `spd-say` on Linux. The text never passes through a shell.

use base64::Engine as _;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::sync::OnceCell;
use tokio_util::sync::CancellationToken;

/// The voices that macOS counts as jokes: instruments, robots and whispers. Older names included.
const NOVELTY: [&str; 19] = [
    "Albert", "Bad News", "Bahh", "Bells", "Boing", "Bubbles", "Cellos", "Deranged", "Good News", "Hysterical", "Jester", "Organ", "Pipe Organ", "Princess",
    "Superstar", "Trinoids", "Whisper", "Wobble", "Zarvox",
];
/// English has many voices, and the first ones in the list are old.
const ENGLISH: [&str; 2] = ["Samantha", "Daniel"];

#[async_trait::async_trait]
pub trait Voice: Send + Sync {
    /// Reads `text` aloud in `language` (a code from shared/types.ts). True only when it was spoken to the end: false
    /// when it was cancelled or failed, and when the system has no voice for the language.
    async fn speak(&self, text: &str, language: &str, cancel: CancellationToken) -> bool;
}

#[derive(Default)]
pub struct SystemVoice {
    /// What `say -v ?` printed (macOS). Read once.
    voices: OnceCell<String>,
}

#[async_trait::async_trait]
impl Voice for SystemVoice {
    async fn speak(&self, text: &str, language: &str, cancel: CancellationToken) -> bool {
        let locale = &crate::shared::language(language).asr;
        if cfg!(target_os = "macos") {
            match self.voice_for(language).await {
                Some(voice) => run(say(&voice), text.as_bytes(), &cancel).await,
                None => {
                    crate::info!("voice", "no voice for {language}");
                    false
                }
            }
        } else if cfg!(windows) {
            // As base64, because Windows PowerShell reads its input in the console's own encoding.
            let text = base64::engine::general_purpose::STANDARD.encode(text);
            run(powershell(locale), text.as_bytes(), &cancel).await
        } else {
            let spoken = run(spd_say(locale, text), b"", &cancel).await;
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
    async fn voice_for(&self, language: &str) -> Option<String> {
        let read = || async {
            match Command::new("say").args(["-v", "?"]).stdin(Stdio::null()).output().await {
                Ok(out) if out.status.success() => Ok(String::from_utf8_lossy(&out.stdout).into_owned()),
                other => Err(crate::warn!("voice", "cannot list the voices: {:?}", other.map(|out| out.status))),
            }
        };
        // A failure is not kept: the next question tries again.
        pick_voice(self.voices.get_or_try_init(read).await.ok()?, language)
    }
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
        // The first of the best ones. Names with brackets, such as "Eddy (…)", are characters that speak many languages.
        .min_by_key(|(name, locale)| {
            let known = ENGLISH.iter().position(|v| v == name).unwrap_or(ENGLISH.len());
            (NOVELTY.contains(name), name.contains('('), known, *locale != wanted)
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
        Sort-Object {{ $_.VoiceInfo.Culture.Name -ne '{locale}' }} | Select-Object -First 1; \
        if (-not $voice) {{ exit 2 }}; \
        $synth.SelectVoice($voice.VoiceInfo.Name); \
        $synth.Speak($text)"
    );
    let mut command = Command::new("powershell.exe");
    command.args(["-NoProfile", "-NonInteractive", "-Command"]).arg(script);
    command
}

/// Takes the text as an argument, waits for the end, and does not tell whether there is a voice for the language.
fn spd_say(locale: &str, text: &str) -> Command {
    let language = locale.split('-').next().unwrap_or(locale);
    let mut command = Command::new("spd-say");
    command.args(["-w", "-l", language, "--", text]);
    command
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

    fn arguments(command: &Command) -> Vec<String> {
        command.as_std().get_args().map(|a| a.to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn the_text_is_never_part_of_a_command_line_that_is_interpreted() {
        assert_eq!(arguments(&say("Bad News")), ["-v", "Bad News", "-f", "-"]);
        // spd-say takes the text as one argument; after "--" it cannot be an option.
        assert_eq!(arguments(&spd_say("nb-NO", "--stop $(reboot)")), ["-w", "-l", "nb", "--", "--stop $(reboot)"]);

        let args = arguments(&powershell("tr-TR"));
        assert_eq!(args[..3], ["-NoProfile", "-NonInteractive", "-Command"]);
        assert_eq!(args.len(), 4);
        let script = &args[3];
        assert!(script.contains("-eq 'tr'") && script.contains("'tr-TR'"), "{script}");
        assert!(script.contains("$input") && script.contains("[Text.Encoding]::UTF8"), "{script}");
        assert!(!script.contains('"'), "quotes would have to be escaped once more: {script}");
    }

    #[tokio::test]
    async fn a_language_without_a_voice_is_not_spoken() {
        if !cfg!(target_os = "macos") {
            return;
        }
        let voice = SystemVoice { voices: OnceCell::new_with(Some("Samantha            en_US    # Hello\n".into())) };
        assert!(!voice.speak("Merhaba", "tr", CancellationToken::new()).await);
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
            let alive = std::process::Command::new("/bin/kill").args(["-0", pid.trim()]).output().unwrap().status.success();
            assert!(!alive, "process {pid} still runs");
            let _ = std::fs::remove_file(&file);

            // Cancelled before it began: nothing is started.
            assert!(!run(sh("echo > \"$1\"", &file), b"text", &cancel).await);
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
            let voice = system.voice_for(language).await.expect("a voice for the language");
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
