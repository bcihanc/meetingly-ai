//! Line-oriented log file (port of electron/services/logger.ts), so a failed session can be diagnosed afterwards.
//! Appended and flushed per line: a crash keeps everything up to it. Same file as the Electron app:
//! <userData>/logs/meetingly.log, rotated at 5 MB, 3 kept.
//!
//! People open the folder and paste lines into bug reports, so no line holds words of a meeting, a question, an answer,
//! a prompt or a document, nor a file name made from a title or the name of a sound device: log counts, folders and
//! kinds. A server's own words go through own_key::log_refusal. Keys are hidden here, whatever a line says.

use regex::Regex;
use serde_json::Value;
use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, OnceLock, RwLock};

const MAX_BYTES: u64 = 5 * 1024 * 1024;
const KEEP_ROTATIONS: u32 = 3;

#[derive(Clone, Copy, PartialEq, PartialOrd, Debug)]
pub enum Level {
    Debug = 10,
    Info = 20,
    Warn = 30,
    Error = 40,
}

impl Level {
    pub fn parse(s: &str) -> Level {
        match s {
            "debug" => Level::Debug,
            "warn" => Level::Warn,
            "error" => Level::Error,
            _ => Level::Info,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Level::Debug => "DEBUG",
            Level::Info => "INFO ",
            Level::Warn => "WARN ",
            Level::Error => "ERROR",
        }
    }
}

pub struct Logger {
    pub file: PathBuf,
    min: Level,
    out: Mutex<Option<(File, u64)>>,
}

static GLOBAL: OnceLock<Logger> = OnceLock::new();

/// The keys that this run has used, the longest first. A server can repeat one of any form in its answer.
static KEYS: RwLock<BTreeSet<(Reverse<usize>, String)>> = RwLock::new(BTreeSet::new());

/// From now on this key appears in no line.
pub fn hide(key: &str) {
    let key = key.trim();
    // Shorter ones are words such as "none", which local servers take for a key.
    if key.len() >= 6 {
        KEYS.write().unwrap().insert((Reverse(key.len()), key.to_string()));
    }
}

/// Keys and tokens must never reach the log file: those that were used here, and whatever looks like one.
pub fn redact(text: &str) -> String {
    static RULES: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
        let rules = [
            (r"\b(sk-[A-Za-z0-9_-]{8})[A-Za-z0-9_-]+", "$1…"),
            // Groq, xAI, Perplexity, Hugging Face, NVIDIA, Google and others.
            (r"\b((?:gsk|csk|xai|pplx|hf|nvapi|r8|fw|tgp|glhf|ghp|pk|rk)[_-][A-Za-z0-9]{2})[A-Za-z0-9_-]{8,}", "$1…"),
            (r"\b(AIza[A-Za-z0-9]{2})[A-Za-z0-9_-]{8,}", "$1…"),
            (r"\b(igpt_v1_[A-Za-z0-9]{4})[A-Za-z0-9]+", "$1…"),
            (r"(?i)\b(Bearer\s+[A-Za-z0-9_-]{6})[A-Za-z0-9_.-]+", "$1…"),
            (r"(?i)\b(Token\s+[A-Za-z0-9]{6})[A-Za-z0-9]+", "$1…"),
            // "API key provided: abc", "?api_key=abc" and "https://name:password@host".
            (r#"(?i)((?:key|token|secret|password)["']?(?:\s+\w+){0,2}\s*[:=]\s*["']?)[^\s"',&…]{6,}"#, "$1…"),
            (r"(://)[^/\s@]+@", "$1…@"),
        ];
        rules.map(|(rule, with)| (Regex::new(rule).unwrap(), with)).into()
    });
    let mut out = text.to_string();
    for (_, key) in KEYS.read().unwrap().iter() {
        out = out.replace(key.as_str(), "…");
    }
    for (re, rep) in RULES.iter() {
        out = re.replace_all(&out, *rep).into_owned();
    }
    out
}

/// The text with only those of its quotations for which `keep` says so.
pub fn keep_quotes(text: &str, keep: impl Fn(&str) -> bool) -> String {
    static QUOTED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""([^"]*)"?|“([^”]*)”?|`([^`]*)`?|\B'([^']*)'?"#).unwrap());
    QUOTED
        .replace_all(text, |c: &regex::Captures| {
            let inside = c.iter().skip(1).flatten().next().map_or("", |m| m.as_str());
            if keep(inside) { c[0].to_string() } else { "“…”".to_string() }
        })
        .into_owned()
}

/// A name in a program or of a model, and nothing that somebody says.
pub fn is_code(text: &str) -> bool {
    static CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_$.:/\-\[\]()]*$").unwrap());
    CODE.is_match(text)
}

/// An error of the page can quote the text that it stumbled over (`Unexpected token 'A', "Anna said"… is not valid
/// JSON`), so of what stands in quotation marks only code stays.
pub fn without_quotes(text: &str) -> String {
    keep_quotes(text, is_code)
}

/// Earlier versions wrote words from meetings into the log. Their files are deleted once; the mark beside them says that
/// this was done.
pub fn delete_old_files(file: &Path) {
    let mark = file.with_file_name("older-logs-deleted.txt");
    if mark.exists() {
        return;
    }
    let mut gone = true;
    for i in 0..=KEEP_ROTATIONS {
        let old = if i == 0 { file.to_path_buf() } else { PathBuf::from(format!("{}.{i}", file.display())) };
        // One that another program still holds open is tried again at the next start.
        gone &= std::fs::remove_file(old).map_or_else(|e| e.kind() == std::io::ErrorKind::NotFound, |_| true);
    }
    if gone {
        let _ = file.parent().map(std::fs::create_dir_all);
        let _ = std::fs::write(mark, "Earlier versions of Meetingly could write words from meetings into the log files of this folder. Those files were deleted.\n");
    }
}

/// Logs where the app panicked. The panic's own text can quote what was being worked on, as `unwrap` does with an error,
/// so only a development build prints it.
pub fn log_panics() {
    let print = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        crate::error!("panic", "at {}", panic.location().map(ToString::to_string).unwrap_or_default());
        if cfg!(debug_assertions) {
            print(panic);
        }
    }));
}

fn rotate(file: &Path) {
    for i in (1..KEEP_ROTATIONS).rev() {
        let from = PathBuf::from(format!("{}.{i}", file.display()));
        if from.exists() {
            let _ = std::fs::rename(&from, format!("{}.{}", file.display(), i + 1));
        }
    }
    if file.exists() {
        let _ = std::fs::rename(file, format!("{}.1", file.display()));
    }
}

fn open(file: &Path, force_rotate: bool) -> Option<(File, u64)> {
    let size = std::fs::metadata(file).map(|m| m.len()).unwrap_or(0);
    let size = if force_rotate || size >= MAX_BYTES {
        rotate(file);
        0
    } else {
        size
    };
    OpenOptions::new().create(true).append(true).open(file).ok().map(|f| (f, size))
}

impl Logger {
    pub fn new(file: PathBuf, min: Level) -> Logger {
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let out = open(&file, false);
        Logger { file, min, out: Mutex::new(out) }
    }

    /// Installs the app-wide logger used by the `log_*` functions.
    pub fn install(self) {
        let _ = GLOBAL.set(self);
    }

    pub fn write(&self, level: Level, scope: &str, message: &str, data: Option<&Value>) {
        if level < self.min {
            return;
        }
        let line = line(level, scope, message, data);
        if cfg!(debug_assertions) {
            print!("{line}");
        }
        let mut out = self.out.lock().unwrap();
        if let Some((f, bytes)) = out.as_mut() {
            if f.write_all(line.as_bytes()).is_ok() {
                *bytes += line.len() as u64;
            }
            if *bytes > MAX_BYTES {
                *out = None;
                *out = open(&self.file, true);
            }
        }
    }
}

fn line(level: Level, scope: &str, message: &str, data: Option<&Value>) -> String {
    let now = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ");
    let extra = match data {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => format!(" {s}"),
        Some(v) => format!(" {v}"),
    };
    redact(&format!("{now} {} [{scope}] {message}{extra}\n", level.label()))
}

pub fn log(level: Level, scope: &str, message: &str, data: Option<&Value>) {
    #[cfg(test)]
    LINES.lock().unwrap().push(line(level, scope, message, data));
    match GLOBAL.get() {
        Some(l) => l.write(level, scope, message, data),
        None => eprintln!("[{scope}] {message} {}", data.map(|d| d.to_string()).unwrap_or_default()),
    }
}

/// Every line that the tests have logged. They run side by side, so a test looks for its own words.
#[cfg(test)]
static LINES: Mutex<Vec<String>> = Mutex::new(vec![]);

#[cfg(test)]
pub fn lines() -> Vec<String> {
    LINES.lock().unwrap().clone()
}

pub fn log_file() -> Option<PathBuf> {
    GLOBAL.get().map(|l| l.file.clone())
}

#[macro_export]
macro_rules! info {
    ($scope:expr, $($arg:tt)*) => { $crate::logger::log($crate::logger::Level::Info, $scope, &format!($($arg)*), None) };
}
#[macro_export]
macro_rules! warn {
    ($scope:expr, $($arg:tt)*) => { $crate::logger::log($crate::logger::Level::Warn, $scope, &format!($($arg)*), None) };
}
#[macro_export]
macro_rules! error {
    ($scope:expr, $($arg:tt)*) => { $crate::logger::log($crate::logger::Level::Error, $scope, &format!($($arg)*), None) };
}
#[macro_export]
macro_rules! debug {
    ($scope:expr, $($arg:tt)*) => { $crate::logger::log($crate::logger::Level::Debug, $scope, &format!($($arg)*), None) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_lines_and_redacts_secrets() {
        let dir = std::env::temp_dir().join(format!("meetingly-log-{}", std::process::id()));
        let file = dir.join("logs").join("meetingly.log");
        let logger = Logger::new(file.clone(), Level::Info);
        logger.write(Level::Info, "test", "key sk-abcdefgh12345678901234 and Bearer abcdef123456789", None);
        logger.write(Level::Debug, "test", "hidden", None);
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("[test] key sk-abcdefgh… and Bearer abcdef…"), "{text}");
        assert!(!text.contains("hidden"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn keys_of_every_kind_are_hidden() {
        for (told, written) in [
            ("Incorrect API key provided: 7f3AbCdEfGh.12345678", "Incorrect API key provided: …"),
            ("the model needs xai-AbCdEfGh12345678 here", "the model needs xai-Ab… here"),
            ("no project for AIzaSyAbCdEfGh12345678", "no project for AIzaSy…"),
            ("GET https://ann:hunter22@llm.example.com/v1?api_key=0123456789abcdef&x=1", "GET https://…@llm.example.com/v1?api_key=…&x=1"),
            (r#"{"token":"0123456789"}"#, r#"{"token":"…"}"#),
        ] {
            assert_eq!(redact(told), written);
        }
        // One that looks like nothing, which a server repeats: hidden because it was used, and the longer one first.
        let told = "no account for 9f1c77e2-walnut-9f1c77e2 here";
        assert_eq!(redact(told), told);
        hide("9f1c77e2");
        hide("9f1c77e2-walnut-9f1c77e2");
        hide("none");
        assert_eq!(redact(told), "no account for … here");
        let harmless = "none: listen = CommandOrControl+L, whisper-large-v3-turbo-Q5_K_M.gguf ready, HTTP 404, meeting_1798466700000_ab12cd";
        assert_eq!(redact(harmless), harmless);
    }

    #[test]
    fn an_error_of_the_page_keeps_its_code_and_loses_what_it_quotes() {
        for (told, written) in [
            ("TypeError: undefined is not an object (evaluating 'a.b.map')", "TypeError: undefined is not an object (evaluating 'a.b.map')"),
            ("Unexpected token 'A', \"Ayşe gidiyor\"... is not valid JSON", "Unexpected token 'A', “…”... is not valid JSON"),
            ("JSON Parse error: Unexpected identifier \"Ayşe\"", "JSON Parse error: Unexpected identifier “…”"),
            ("Cannot read 'our secret plan", "Cannot read “…”"),
            ("The page can't open the microphone", "The page can't open the microphone"),
        ] {
            assert_eq!(without_quotes(told), written);
        }
    }

    #[test]
    fn a_panic_is_logged_with_its_place_and_without_its_text() {
        log_panics();
        let panic = std::thread::spawn(|| "HAZELNUT".parse::<u8>().map_err(|_| "HAZELNUT is no number").unwrap()).join().unwrap_err();
        assert!(panic.downcast_ref::<String>().unwrap().contains("HAZELNUT"));
        let lines = lines();
        assert!(lines.iter().any(|l| l.contains("[panic] at src/logger.rs:")), "{lines:?}");
        assert!(!lines.iter().any(|l| l.contains("HAZELNUT")));
    }

    #[test]
    fn log_files_from_before_are_deleted_once() {
        let dir = std::env::temp_dir().join(format!("meetingly-oldlog-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("meetingly.log");
        let names = || {
            let mut names: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|f| f.unwrap().file_name().into_string().unwrap()).collect();
            names.sort();
            names
        };
        for name in ["meetingly.log", "meetingly.log.1", "meetingly.log.3", "mine.txt"] {
            std::fs::write(dir.join(name), "what somebody said").unwrap();
        }
        delete_old_files(&file);
        assert_eq!(names(), ["mine.txt", "older-logs-deleted.txt"]);
        std::fs::write(&file, "new").unwrap();
        delete_old_files(&file);
        assert_eq!(names(), ["meetingly.log", "mine.txt", "older-logs-deleted.txt"], "from now on the log stays");
        // A new installation has no folder yet.
        let _ = std::fs::remove_dir_all(&dir);
        delete_old_files(&file);
        assert_eq!(names(), ["older-logs-deleted.txt"]);
        // One that cannot be deleted now is tried again: a folder is not removed like a file.
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("meetingly.log.1")).unwrap();
        delete_old_files(&file);
        assert_eq!(names(), ["meetingly.log.1"]);
        let _ = std::fs::remove_dir_all(dir);
    }
}
