//! Speech model files (port of electron/services/asrModel.ts and refine.ts): found in <userData>/models or
//! downloaded once (Hugging Face first, then the project's server), resumable, checked against their SHA-256.

use crate::asr::ffi::{BACKEND_CPU, BACKEND_METAL};
use crate::disk;
use crate::i18n::t;
use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug)]
pub struct ModelSpec {
    pub file: &'static str,
    pub repo: &'static str,
    pub bytes: u64,
    pub sha256: &'static str,
}

impl ModelSpec {
    fn urls(&self) -> [String; 2] {
        [format!("https://huggingface.co/handy-computer/{}/resolve/main/{}", self.repo, self.file), format!("https://meetinglyai.com/download/models/{}", self.file)]
    }
}

/// NVIDIA Nemotron 3.5 ASR Streaming 0.6B, 5-bit (OpenMDW-1.1): the live model.
pub const ASR_MODEL: ModelSpec = ModelSpec {
    file: "nemotron-3.5-asr-streaming-0.6b-Q5_K_M.gguf",
    repo: "nemotron-3.5-asr-streaming-0.6b-gguf",
    bytes: 559_647_200,
    sha256: "86429e8c4f7fdcf9b3312269ad1ca6669478ba7805331c4aea7a2e33e9910d65",
};
/// Parakeet Ultra (25 European languages) and Qwen3-ASR 0.6B (zh, ja, ko, vi, and tr where Whisper is too slow): the
/// second pass, chosen by measurement (see asrModel.ts for the numbers).
pub const PARAKEET: ModelSpec = ModelSpec {
    file: "parakeet-ultra-Q5_K_M.gguf",
    repo: "parakeet-ultra-gguf",
    bytes: 549_800_864,
    sha256: "f6e3d8172547a3bb468e92ff395696e6d2e0371a9e52690a27741b4e8561c997",
};
pub const QWEN: ModelSpec = ModelSpec {
    file: "Qwen3-ASR-0.6B-Q5_K_M.gguf",
    repo: "Qwen3-ASR-0.6B-gguf",
    bytes: 645_356_192,
    sha256: "062a7bcb18675c2fe5ffd0e8b354eac6a1ceada9b2af9ef7168746ae16b54358",
};

/// Whisper large-v3-turbo (MIT): the second pass for Turkish, see docs/turkish-speech.md.
pub const WHISPER: ModelSpec = ModelSpec {
    file: "whisper-large-v3-turbo-Q5_K_M.gguf",
    repo: "whisper-large-v3-turbo-gguf",
    bytes: 619_628_096,
    sha256: "06fc9923c09fb3ae878ea12c34d1be3ed18fad039ab14b4b045c7b6c40af56b2",
};

/// A second-pass model and the part of the computer it runs on (BACKEND_* in asr/ffi.rs).
pub struct Refine {
    pub model: &'static ModelSpec,
    pub backend: i32,
    /// Sentences are cut by their sound, so that the second pass also gets those that the live model does not hear
    /// (asr/speech_gate.rs). Only where the second model was measured with it.
    pub by_sound: bool,
}

/// Which model writes each finished utterance again, per meeting language; the others keep the live text.
pub fn refine_model_for(language: &str) -> Option<Refine> {
    let model = match language {
        // On the graphics chip Whisper needs 0.6 s for a Turkish sentence, on a processor 10 s. There, Qwen is the best
        // that keeps up.
        "tr" if cfg!(all(target_os = "macos", target_arch = "aarch64")) => return Some(Refine { model: &WHISPER, backend: BACKEND_METAL, by_sound: true }),
        "tr" => &QWEN,
        "en" | "bg" | "hr" | "cs" | "da" | "nl" | "et" | "fi" | "fr" | "de" | "hu" | "it" | "pl" | "pt" | "ro" | "ru" | "sk" | "es" | "sv" | "uk" => &PARAKEET,
        "zh" | "ja" | "ko" | "vi" => &QWEN,
        _ => return None,
    };
    Some(Refine { model, backend: BACKEND_CPU, by_sound: false })
}

type Progress = Arc<dyn Fn(u8) + Send + Sync>;

/// Why a file did not arrive. The words of the network are for the log only.
enum Failed {
    Network(String),
    Disk(std::io::Error),
}

impl From<std::io::Error> for Failed {
    fn from(e: std::io::Error) -> Failed {
        Failed::Disk(e)
    }
}

/// How the download of a model goes.
#[derive(Clone, Debug, PartialEq)]
pub enum Download {
    Percent(u8),
    Ready,
    /// In words for the user.
    Failed(String),
}

/// Gets the name of the model's file.
pub type OnDownload = Arc<dyn Fn(&'static str, Download) + Send + Sync>;

/// Finds or downloads one model. One download at a time; callers share it.
pub struct AsrModel {
    dir: PathBuf,
    pub spec: &'static ModelSpec,
    download: tokio::sync::Mutex<()>,
    listeners: Mutex<Vec<(u64, Progress)>>,
    next_listener: Mutex<u64>,
}

impl AsrModel {
    pub fn new(dir: PathBuf, spec: &'static ModelSpec) -> Arc<AsrModel> {
        Arc::new(AsrModel { dir, spec, download: tokio::sync::Mutex::new(()), listeners: Default::default(), next_listener: Mutex::new(0) })
    }

    pub fn path(&self) -> PathBuf {
        self.dir.join(self.spec.file)
    }

    /// Present and complete (size check; the checksum is verified when downloading).
    pub fn is_ready(&self) -> bool {
        std::fs::metadata(self.path()).map(|m| m.len() == self.spec.bytes).unwrap_or(false)
    }

    pub fn on_progress(&self, f: impl Fn(u8) + Send + Sync + 'static) -> u64 {
        let mut n = self.next_listener.lock().unwrap();
        *n += 1;
        self.listeners.lock().unwrap().push((*n, Arc::new(f)));
        *n
    }

    pub fn off_progress(&self, id: u64) {
        self.listeners.lock().unwrap().retain(|(i, _)| *i != id);
    }

    fn progress(&self, p: u8) {
        let ls: Vec<Progress> = self.listeners.lock().unwrap().iter().map(|(_, f)| f.clone()).collect();
        for f in ls {
            f(p);
        }
    }

    pub async fn ensure(&self) -> Result<PathBuf, String> {
        if self.is_ready() {
            return Ok(self.path());
        }
        let _guard = self.download.lock().await;
        if self.is_ready() {
            return Ok(self.path()); // another caller finished it meanwhile
        }
        let saving = |e: std::io::Error| format!("{} {}", t("The speech model could not be saved."), disk::why(&e));
        std::fs::create_dir_all(&self.dir).map_err(saving)?;
        for url in self.spec.urls() {
            match self.fetch_from(&url).await {
                Ok(()) => return Ok(self.path()),
                Err(Failed::Network(e)) => crate::warn!("asr-model", "download failed from {url} - {e}"),
                Err(Failed::Disk(e)) => {
                    crate::warn!("asr-model", "the model cannot be written: {e}");
                    return Err(saving(e));
                }
            }
        }
        Err(t("The speech model could not be downloaded. Check your internet connection and press Listen again."))
    }

    async fn fetch_from(&self, url: &str) -> Result<(), Failed> {
        let part = PathBuf::from(format!("{}.part", self.path().display()));
        // Resume a partial download when the server supports ranges.
        let mut have = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        if have >= self.spec.bytes {
            let _ = std::fs::remove_file(&part);
            have = 0;
        }
        let client = reqwest::Client::new();
        let mut req = client.get(url);
        if have > 0 {
            req = req.header("Range", format!("bytes={have}-"));
        }
        let res = req.send().await.map_err(|e| Failed::Network(e.to_string()))?;
        let status = res.status().as_u16();
        if status == 200 && have > 0 {
            have = 0; // server ignored the range: start over
        } else if status != 200 && status != 206 {
            return Err(Failed::Network(format!("HTTP {status}")));
        }
        let mut hash = Sha256::new();
        if have > 0 {
            // Hash the bytes already here so the checksum covers the whole file.
            let mut f = std::fs::File::open(&part)?;
            let mut buf = vec![0u8; 1 << 20];
            loop {
                let n = f.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                hash.update(&buf[..n]);
            }
        }
        let mut out = std::fs::OpenOptions::new().create(true).write(true).append(have > 0).truncate(have == 0).open(&part)?;
        let mut received = have;
        let mut last_percent = 255u8;
        let mut stream = res.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| Failed::Network(e.to_string()))?;
            hash.update(&chunk);
            out.write_all(&chunk)?;
            received += chunk.len() as u64;
            let percent = ((received as f64 / self.spec.bytes as f64) * 100.0).floor().min(100.0) as u8;
            if percent != last_percent {
                last_percent = percent;
                self.progress(percent);
            }
        }
        out.flush()?;
        drop(out);
        if received != self.spec.bytes {
            return Err(Failed::Network(format!("incomplete download ({received} of {} bytes)", self.spec.bytes)));
        }
        let digest = format!("{:x}", hash.finalize());
        if digest != self.spec.sha256 {
            let _ = std::fs::remove_file(&part);
            return Err(Failed::Network("checksum mismatch".into()));
        }
        Ok(std::fs::rename(&part, self.path())?)
    }
}

/// The second-pass models in the models folder: each downloaded once, the first time a meeting language needs it.
/// MEETINGLY_REFINE=0 turns the second pass off.
pub struct RefineModels {
    parakeet: Arc<AsrModel>,
    qwen: Arc<AsrModel>,
    whisper: Arc<AsrModel>,
    downloading: Mutex<Vec<&'static str>>,
    warm_up: WarmUp,
    warmed_up: Mutex<Vec<&'static str>>,
    on_download: Mutex<Option<OnDownload>>,
}

pub struct RefineOptions {
    pub model_path: PathBuf,
    pub language: String,
    pub backend: i32,
    pub by_sound: bool,
}

impl RefineOptions {
    fn new(refine: &Refine, model_path: PathBuf, language: &str) -> RefineOptions {
        RefineOptions { model_path, language: language.into(), backend: refine.backend, by_sound: refine.by_sound }
    }
}

/// Runs a model once ahead of the first meeting (local_asr::warm_up).
pub type WarmUp = Arc<dyn Fn(&RefineOptions) + Send + Sync>;

impl RefineModels {
    pub fn new(dir: PathBuf, warm_up: WarmUp) -> Arc<RefineModels> {
        let model = |spec| AsrModel::new(dir.clone(), spec);
        Arc::new(RefineModels { parakeet: model(&PARAKEET), qwen: model(&QWEN), whisper: model(&WHISPER), downloading: Default::default(), warm_up, warmed_up: Default::default(), on_download: Default::default() })
    }

    fn model(&self, spec: &ModelSpec) -> Arc<AsrModel> {
        [&self.parakeet, &self.qwen, &self.whisper].into_iter().find(|m| m.spec.file == spec.file).expect("a second-pass model").clone()
    }

    fn off() -> bool {
        std::env::var("MEETINGLY_REFINE").as_deref() == Ok("0")
    }

    pub fn on_download(&self, listener: OnDownload) {
        *self.on_download.lock().unwrap() = Some(listener);
    }

    fn tell(&self, file: &'static str, download: Download) {
        let listener = self.on_download.lock().unwrap().clone();
        if let Some(listener) = listener {
            listener(file, download);
        }
    }

    /// Whether a session that starts now gets a second pass.
    pub fn is_ready(&self, code: &str) -> bool {
        !Self::off() && refine_model_for(code).is_some_and(|refine| self.model(refine.model).is_ready())
    }

    /// The second pass for a meeting language when its model is on disk; otherwise None, and the download starts.
    pub fn for_language(self: &Arc<Self>, code: &str) -> Option<RefineOptions> {
        let refine = refine_model_for(code)?;
        if Self::off() {
            return None;
        }
        let model = self.model(refine.model);
        if model.is_ready() {
            return Some(RefineOptions::new(&refine, model.path(), code));
        }
        self.prefetch(code);
        None
    }

    /// Runs the language's model once, when it uses the graphics chip and this app has not run it yet.
    fn warm_up(&self, code: &str) {
        let Some(refine) = refine_model_for(code).filter(|r| r.backend != BACKEND_CPU) else { return };
        {
            let mut warmed_up = self.warmed_up.lock().unwrap();
            if warmed_up.contains(&refine.model.file) {
                return;
            }
            warmed_up.push(refine.model.file);
        }
        (self.warm_up)(&RefineOptions::new(&refine, self.model(refine.model).path(), code));
    }

    /// Makes the language's second-pass model ready in the background, if it has one: downloads it when it isn't here
    /// yet, and warms it up.
    pub fn prefetch(self: &Arc<Self>, code: &str) {
        let Some(Refine { model: spec, .. }) = refine_model_for(code) else { return };
        if Self::off() {
            return;
        }
        let model = self.model(spec);
        if model.is_ready() {
            return self.warm_up(code);
        }
        {
            let mut d = self.downloading.lock().unwrap();
            if d.contains(&spec.file) {
                return;
            }
            d.push(spec.file);
        }
        let (me, code) = (self.clone(), code.to_string());
        tauri::async_runtime::spawn(async move {
            let logged = Arc::new(Mutex::new(-10i32));
            let l = logged.clone();
            let file = model.spec.file;
            let told = me.clone();
            let id = model.on_progress(move |p| {
                told.tell(file, Download::Percent(p));
                let mut last = l.lock().unwrap();
                if p as i32 >= *last + 10 {
                    *last = p as i32;
                    crate::info!("asr-model", "{file} {p}%");
                }
            });
            let result = model.ensure().await;
            model.off_progress(id);
            me.downloading.lock().unwrap().retain(|f| *f != file);
            match result {
                Ok(_) => {
                    crate::info!("asr-model", "{file} ready");
                    me.tell(file, Download::Ready);
                    me.warm_up(&code);
                }
                Err(e) => {
                    crate::warn!("asr-model", "{file} is not here: {e}");
                    me.tell(file, Download::Failed(e));
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_pass_models_per_language() {
        for code in ["ru", "ja", "en", "ko"] {
            assert!(!refine_model_for(code).unwrap().by_sound, "{code} was only measured with sentences from the live model");
        }
        // Where Whisper writes Turkish, the live model hears nothing in much of a conversation, and what it does not hear
        // would have no sentence: 31 of 100 words are wrong then instead of 20 (docs/turkish-speech.md).
        assert_eq!(refine_model_for("tr").unwrap().by_sound, cfg!(all(target_os = "macos", target_arch = "aarch64")));
        let choice = |code: &str| refine_model_for(code).map(|r| (r.model.file, r.backend));
        assert_eq!(choice("ru"), Some((PARAKEET.file, BACKEND_CPU)));
        assert_eq!(choice("ja"), Some((QWEN.file, BACKEND_CPU)));
        assert!(choice("ar").is_none() && choice("no").is_none());
        // Whisper needs 10 s for a sentence on a processor, and other graphics chips were not measured.
        let apple_chip = cfg!(all(target_os = "macos", target_arch = "aarch64"));
        assert_eq!(choice("tr"), Some(if apple_chip { (WHISPER.file, BACKEND_METAL) } else { (QWEN.file, BACKEND_CPU) }));
    }

    /// A models folder in which these files are complete.
    fn models_with(files: &[&ModelSpec], warm_up: WarmUp) -> Arc<RefineModels> {
        let dir = std::env::temp_dir().join(format!("meetingly-refine-{}-{}", std::process::id(), crate::chat::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        for spec in files {
            std::fs::File::create(dir.join(spec.file)).unwrap().set_len(spec.bytes).unwrap();
        }
        RefineModels::new(dir, warm_up)
    }

    #[test]
    fn each_language_gets_its_own_model_with_its_backend() {
        let models = models_with(&[&PARAKEET, &QWEN, &WHISPER], Arc::new(|_| {}));
        for code in ["en", "ko", "tr"] {
            let (chosen, options) = (refine_model_for(code).unwrap(), models.for_language(code).unwrap());
            assert!(options.model_path.ends_with(chosen.model.file), "{code}: {}", options.model_path.display());
            assert_eq!((options.language.as_str(), options.backend, options.by_sound), (code, chosen.backend, chosen.by_sound));
        }
        let _ = std::fs::remove_dir_all(&models.qwen.dir);
    }

    #[test]
    fn only_a_model_on_the_graphics_chip_is_warmed_up_and_only_once() {
        let warmed = Arc::new(Mutex::new(vec![]));
        let log = warmed.clone();
        let models = models_with(&[&PARAKEET, &QWEN, &WHISPER], Arc::new(move |r| log.lock().unwrap().push((r.language.clone(), r.backend))));
        // At the start of the app, and at every change of a setting.
        for code in ["en", "tr", "ko", "tr", "en", "tr"] {
            models.prefetch(code);
        }
        let expected = if cfg!(all(target_os = "macos", target_arch = "aarch64")) { vec![("tr".to_string(), BACKEND_METAL)] } else { vec![] };
        assert_eq!(*warmed.lock().unwrap(), expected);
        let _ = std::fs::remove_dir_all(&models.qwen.dir);
    }

    #[test]
    fn a_second_model_is_ready_when_its_file_is_there() {
        let models = models_with(&[&QWEN], Arc::new(|_| {}));
        assert_eq!(["ja", "en", "ar"].map(|code| models.is_ready(code)), [true, false, false]);
        std::fs::File::create(models.parakeet.path()).unwrap().set_len(PARAKEET.bytes - 1).unwrap();
        assert!(!models.is_ready("en"), "not all of it");
        std::fs::File::create(models.parakeet.path()).unwrap().set_len(PARAKEET.bytes).unwrap();
        assert!(models.is_ready("en"));
        let _ = std::fs::remove_dir_all(&models.qwen.dir);
    }

    #[test]
    fn hugging_face_comes_first_and_the_project_server_is_the_fallback() {
        let [first, fallback] = ASR_MODEL.urls();
        assert!(first.starts_with("https://huggingface.co/"));
        assert!(fallback.starts_with("https://meetinglyai.com/download/models/"));
    }

    #[test]
    fn a_file_of_the_right_size_is_ready() {
        let dir = std::env::temp_dir().join(format!("meetingly-models-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let m = AsrModel::new(dir.clone(), &ASR_MODEL);
        assert!(!m.is_ready());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::File::create(m.path()).unwrap().set_len(ASR_MODEL.bytes).unwrap();
        assert!(m.is_ready());
        let _ = std::fs::remove_dir_all(dir);
    }
}
