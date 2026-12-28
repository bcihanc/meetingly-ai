//! Speech model files (port of electron/services/asrModel.ts and refine.ts): found in <userData>/models or
//! downloaded once (Hugging Face first, then the project's server), resumable, checked against their SHA-256.
//! The model that tells people apart (people_worker.rs) is a set of files, which only Hugging Face has.

use crate::asr::ffi::{BACKEND_CPU, BACKEND_METAL};
use crate::disk;
use crate::i18n::t;
use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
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
        let received = percents(self.spec.bytes, |p| self.progress(p));
        for url in self.spec.urls() {
            match fetch(&url, &self.path(), self.spec.bytes, self.spec.sha256, &received).await {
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
}

/// Tells how much of the whole has come, each percent once.
fn percents(whole: u64, tell: impl Fn(u8)) -> impl Fn(u64) {
    let last = AtomicU8::new(255);
    move |received| {
        let percent = ((received as f64 / whole as f64) * 100.0).floor().min(100.0) as u8;
        if last.swap(percent, Ordering::Relaxed) != percent {
            tell(percent);
        }
    }
}

/// Downloads one file and checks it. `on_received` hears how many bytes of it are here.
async fn fetch(url: &str, path: &Path, bytes: u64, sha256: &str, on_received: &(impl Fn(u64) + Send + Sync)) -> Result<(), Failed> {
    let part = PathBuf::from(format!("{}.part", path.display()));
    // Resume a partial download when the server supports ranges.
    let mut have = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
    if have >= bytes {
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
    let mut stream = res.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| Failed::Network(e.to_string()))?;
        hash.update(&chunk);
        out.write_all(&chunk)?;
        received += chunk.len() as u64;
        on_received(received);
    }
    out.flush()?;
    drop(out);
    if received != bytes {
        return Err(Failed::Network(format!("incomplete download ({received} of {bytes} bytes)")));
    }
    let digest = format!("{:x}", hash.finalize());
    if digest != sha256 {
        let _ = std::fs::remove_file(&part);
        return Err(Failed::Network("checksum mismatch".into()));
    }
    Ok(std::fs::rename(&part, path)?)
}

/// A model of many files, all from one revision of a repository at Hugging Face. The project's own server does not have
/// them.
pub struct ModelSet {
    /// Its folder in the models folder. The files lie in it as they do in the repository.
    pub folder: &'static str,
    pub repo: &'static str,
    pub revision: &'static str,
    /// Path, size and SHA-256 of each.
    pub files: &'static [(&'static str, u64, &'static str)],
    /// Folders in which nothing is read, but which have to be there.
    pub empty: &'static [&'static str],
}

/// Who spoke when: the segmentation and voice prints of pyannote community-1 (CC-BY-4.0), made for Core ML by the speakrs
/// project, at the revision that speakrs 0.8.1 names itself. These are the files that it reads with one window at a time
/// (docs/turkish-speakers.md). For four more bundles it only checks that their folders exist.
pub const PEOPLE_MODEL: ModelSet = ModelSet {
    folder: "speakrs-67f963b6",
    repo: "avencera/speakrs-models",
    revision: "67f963b6a1d94fcd4678948237b3cc8bd69bf1d8",
    files: &[
        ("plda_lda.npy", 131_200, "e20c9b012bebd1aabda5a38a127e63a43cf35debdc502715fc143e2fb6bc3c4b"),
        ("plda_mean1.npy", 2_176, "e424c0c352182aa8e0f555dec1f3b30e29a20b9ed6b25d339f112af92e51e36f"),
        ("plda_mean2.npy", 640, "6f6fb708a2037197b5b84ffeaa8f140cb878088fbecd6ab042ad26a7691bd2cf"),
        ("plda_mu.npy", 1_152, "d286d48acf99bbc1ed1502fed0a3e361ae5626ce1870c8be9f7397c5e47886c6"),
        ("plda_psi.npy", 1_152, "d7128c9ed2f28a9781971805131129f077c04f948e2df12e52dcdb99f2b4e5f5"),
        ("plda_tr.npy", 131_200, "e700b68cb319de3fafb5fa093eb9222c23c447084741f8d3a533640d425510ee"),
        ("wespeaker-voxceleb-resnet34.min_num_samples.txt", 4, "e4df891c484d7abb985dadf539fa1883a646dab6337af5cae4159c587b7050cc"),
        ("segmentation-3.0.mlmodelc/analytics/coremldata.bin", 243, "129d4f2316a01d29c2636cb72fea64880086685250918bd6a89ea2b770286e68"),
        ("segmentation-3.0.mlmodelc/coremldata.bin", 439, "ac710fb9bcd0310d0c40fd82f2350ca5287b18596da33470bf5185be148aad81"),
        ("segmentation-3.0.mlmodelc/model.mil", 37_089, "cb2ee400e54e7cd1ba1dfac3d60dc36c3d01f0152e5d4a559f7873eb7715d96f"),
        ("segmentation-3.0.mlmodelc/weights/weight.bin", 5_959_360, "c3189a64946c75bc24fcb98afe89ad78c52bdbadfdf65e857fb1b81e2cc9fbb2"),
        ("wespeaker-chunk-emb-p1s-w21.mlmodelc/analytics/coremldata.bin", 243, "1387900f3e56403c2f81861c3b93ec69028cb9a29fe73ad2fbc03433a4003e5b"),
        ("wespeaker-chunk-emb-p1s-w21.mlmodelc/coremldata.bin", 170, "31e3299dfb25d8165c0e7783f753d323572f988406dda7970310b9cc8f9d313f"),
        ("wespeaker-chunk-emb-p1s-w21.mlmodelc/model.mil", 114_391, "61f48809599ce8e7ebbb6bbd02c5298d61089e4f092f764c8b066e5988da169f"),
        ("wespeaker-chunk-emb-p1s-w21.mlmodelc/weights/weight.bin", 27_185_408, "a2e7c10340339c18bb7bddeb952f9b36b081d09bb15b372d6003a46667fb7d7e"),
        ("wespeaker-chunk-emb-p1s-w36.mlmodelc/analytics/coremldata.bin", 243, "7a5a434d7a10e7903a8a4ccd52227139870f41dc5a76e907d6a83ca7ba24779e"),
        ("wespeaker-chunk-emb-p1s-w36.mlmodelc/coremldata.bin", 170, "a16ac9accd7f945b02d03cd3b15885152d698cdb87e4ac3641350882d308f87c"),
        ("wespeaker-chunk-emb-p1s-w36.mlmodelc/model.mil", 114_293, "1c9618aba9457b30e095f6fbbeed9b40787d415854150146b7ec1f91e048edf2"),
        ("wespeaker-chunk-emb-p1s-w36.mlmodelc/weights/weight.bin", 27_644_672, "35c2339da4c98b2f76140611c549608b3087277cd0de4e81456e55b0d4c15cd3"),
        ("wespeaker-chunk-emb-p1s-w51.mlmodelc/analytics/coremldata.bin", 243, "9b46b26429aa1b0f585cf919335995bfa272c49398d5f06bf8e882ff446cb2a9"),
        ("wespeaker-chunk-emb-p1s-w51.mlmodelc/coremldata.bin", 172, "d67e24cf8b151090f18a99031511f4a7fe8185b32503afcdadbb986b12f0c901"),
        ("wespeaker-chunk-emb-p1s-w51.mlmodelc/model.mil", 114_489, "9390b75222de14826f908633fe3d5cf5cb17f37069edf94d5c66e903aeb0d047"),
        ("wespeaker-chunk-emb-p1s-w51.mlmodelc/weights/weight.bin", 28_122_176, "c4cd6f10933cf89fbcc6e2c7b5060b584e33cd7f446dadfbcabca3cea6ada4ee"),
        ("wespeaker-chunk-emb-p1s-w81.mlmodelc/analytics/coremldata.bin", 243, "2c6ee3bf20d79830dafbf6c082d6183ab9487684896549ccc0db3f4a866edf79"),
        ("wespeaker-chunk-emb-p1s-w81.mlmodelc/coremldata.bin", 172, "420854829b005a33bb865bfe9f7796124f7c4b368c440302155f94764e365b97"),
        ("wespeaker-chunk-emb-p1s-w81.mlmodelc/model.mil", 114_525, "ad8a5a72c351a532d30dde0cf13c9e951c1e7cab5bbfc43c18bf7cc174fd6878"),
        ("wespeaker-chunk-emb-p1s-w81.mlmodelc/weights/weight.bin", 29_058_880, "a7b2228cae71118b65b325492fc7a8d4c3120913d532ef234ad2857c2f5a82c1"),
        ("wespeaker-chunk-emb-p1s-w111.mlmodelc/analytics/coremldata.bin", 243, "0182f87233c3333be26446c1134f21145d0dc7c8a0ea97e09fb88fdafdcffce4"),
        ("wespeaker-chunk-emb-p1s-w111.mlmodelc/coremldata.bin", 172, "7ca6093680e486d7c0a9c13bfdf21fafd77dc08ec345a43981aa0ac1131e54a1"),
        ("wespeaker-chunk-emb-p1s-w111.mlmodelc/model.mil", 114_574, "46f7ede43705b74e626693fc7d01b7cc21652bf0fdf95888f388374932d9ee34"),
        ("wespeaker-chunk-emb-p1s-w111.mlmodelc/weights/weight.bin", 29_995_520, "b4c0cb7d03b8fd43923a3a4c002321d381113789a27273aa070da4eae693f3c7"),
        ("wespeaker-fbank.mlmodelc/analytics/coremldata.bin", 243, "b4a6a692403029bf4d417d17ba0e43ab89482e9d862d4ed7d897b309d7455910"),
        ("wespeaker-fbank.mlmodelc/coremldata.bin", 168, "4241bd2543b6face59368f98e9cb7a049c46db8cc5ebd70a12814d3382324ede"),
        ("wespeaker-fbank.mlmodelc/model.mil", 7_997, "acee98c155b533afa6a7eb3d5e2158cb4005f85999be06f12276f94c7fab9d34"),
        ("wespeaker-fbank.mlmodelc/weights/weight.bin", 1_778_432, "27396cb0afdd09164a9d6b2dbd10688bed15230948b3e0a6692ec490c03ae4d7"),
        ("wespeaker-fbank-30s.mlmodelc/analytics/coremldata.bin", 243, "413a9d484295f712f6a496624abd9a663e72149d2fe43f8ad101dc1dc09981d0"),
        ("wespeaker-fbank-30s.mlmodelc/coremldata.bin", 153, "d52fb49c6521e14c9366e0194e1e91f4550d8ba39d31e03e72bfe014b1e826fe"),
        ("wespeaker-fbank-30s.mlmodelc/model.mil", 7_131, "34a76696a6318312ce0557b93e0d4defabfdbc540a682ae5dfbdc80d1f52f52d"),
        ("wespeaker-fbank-30s.mlmodelc/weights/weight.bin", 1_778_432, "27396cb0afdd09164a9d6b2dbd10688bed15230948b3e0a6692ec490c03ae4d7"),
    ],
    empty: &["wespeaker-fbank-b32.mlmodelc", "wespeaker-multimask-tail-b32.mlmodelc", "wespeaker-voxceleb-resnet34-tail.mlmodelc", "wespeaker-voxceleb-resnet34-tail-b3.mlmodelc"],
};

/// Finds or downloads such a model. One download at a time.
pub struct SetModel {
    dir: PathBuf,
    set: &'static ModelSet,
    /// The address in front of each file's path.
    from: String,
    download: tokio::sync::Mutex<()>,
}

impl SetModel {
    pub fn new(models_dir: &Path, set: &'static ModelSet) -> SetModel {
        let from = format!("https://huggingface.co/{}/resolve/{}", set.repo, set.revision);
        SetModel { dir: models_dir.join(set.folder), set, from, download: Default::default() }
    }

    /// With its files at another address.
    #[cfg(test)]
    pub fn at(self, from: &str) -> SetModel {
        SetModel { from: from.into(), ..self }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Present and complete (size check; the checksums are verified when downloading).
    pub fn is_ready(&self) -> bool {
        self.set.files.iter().all(|file| self.has(file)) && self.set.empty.iter().all(|folder| self.dir.join(folder).is_dir())
    }

    fn has(&self, (path, bytes, _): &(&str, u64, &str)) -> bool {
        std::fs::metadata(self.dir.join(path)).is_ok_and(|m| m.len() == *bytes)
    }

    /// `progress` gets the percent of the whole.
    pub async fn ensure(&self, progress: impl Fn(u8) + Send + Sync) -> Result<(), String> {
        let _guard = self.download.lock().await;
        if self.is_ready() {
            return Ok(());
        }
        self.fetch_all(progress).await.map_err(|failed| match failed {
            Failed::Network(e) => {
                crate::warn!("asr-model", "download failed from {} - {e}", self.from);
                t("The model that tells people apart could not be downloaded.")
            }
            Failed::Disk(e) => {
                crate::warn!("asr-model", "the model cannot be written: {e}");
                format!("{} {}", t("The model that tells people apart could not be saved."), disk::why(&e))
            }
        })
    }

    async fn fetch_all(&self, progress: impl Fn(u8) + Send + Sync) -> Result<(), Failed> {
        let received = percents(self.set.files.iter().map(|(_, bytes, _)| bytes).sum(), progress);
        for folder in self.set.empty {
            std::fs::create_dir_all(self.dir.join(folder))?;
        }
        let mut done = 0;
        for file in self.set.files {
            let (name, bytes, sha256) = *file;
            if !self.has(file) {
                let path = self.dir.join(name);
                std::fs::create_dir_all(path.parent().unwrap_or(&self.dir))?;
                fetch(&format!("{}/{name}", self.from), &path, bytes, sha256, &|n| received(done + n)).await?;
            }
            done += bytes;
        }
        Ok(())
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
    /// yet, and warms it up. Whether it is being downloaded; then `on_download` hears of the end.
    pub fn prefetch(self: &Arc<Self>, code: &str) -> bool {
        let Some(Refine { model: spec, .. }) = refine_model_for(code) else { return false };
        if Self::off() {
            return false;
        }
        let model = self.model(spec);
        if model.is_ready() {
            self.warm_up(code);
            return false;
        }
        {
            let mut d = self.downloading.lock().unwrap();
            if d.contains(&spec.file) {
                return true;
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
        true
    }
}

#[cfg(test)]
pub(crate) mod tests {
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
    fn it_says_whether_a_second_model_is_on_its_way() {
        let models = models_with(&[&QWEN], Arc::new(|_| {}));
        assert!(!models.prefetch("ja"), "it is here");
        assert!(!models.prefetch("ar"), "there is none");
        // Another change of a setting while it comes.
        models.downloading.lock().unwrap().push(PARAKEET.file);
        assert!(models.prefetch("en"));
        let _ = std::fs::remove_dir_all(&models.qwen.dir);

        // Where its folder should be there is a file, so this one fails before it asks anybody.
        let dir = crate::test_dir::test_dir("models");
        std::fs::create_dir_all(dir.parent().unwrap()).unwrap();
        std::fs::write(&dir, "").unwrap();
        let models = RefineModels::new(dir, Arc::new(|_| {}));
        let (tell, told) = std::sync::mpsc::channel();
        models.on_download(Arc::new(move |file, download| drop(tell.send((file, download)))));
        assert!(models.prefetch("en"));
        let (file, download) = told.recv_timeout(std::time::Duration::from_secs(60)).unwrap();
        assert!(file == PARAKEET.file && matches!(download, Download::Failed(_)), "{file} {download:?}");
        assert!(models.downloading.lock().unwrap().is_empty(), "so that it is tried again");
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

    const SET: ModelSet = ModelSet {
        folder: "people",
        repo: "someone/models",
        revision: "0123abc",
        files: &[
            ("numbers.npy", 5, "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"),
            ("a.mlmodelc/weights/weight.bin", 15, "1fcbcc4bed58dadb6e69661dc767a3edfb9a5cec01f95b84142eb52f7788e29f"),
        ],
        empty: &["b.mlmodelc"],
    };

    /// Answers like a file server, also to a request for the rest of a file, and says which paths it was asked for.
    pub(crate) fn file_server(files: &'static [(&'static str, &'static str)]) -> (String, Arc<Mutex<Vec<String>>>) {
        use std::io::{BufRead, BufReader};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let (url, asked) = (format!("http://{}", listener.local_addr().unwrap()), Arc::new(Mutex::new(vec![])));
        let log = asked.clone();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let head: Vec<String> = BufReader::new(stream.try_clone().unwrap()).lines().map_while(Result::ok).take_while(|line| !line.is_empty()).collect();
                let path = head[0].split(' ').nth(1).unwrap().to_string();
                let from: usize = head.iter().find_map(|line| line.to_lowercase().strip_prefix("range: bytes=")?.strip_suffix('-')?.parse().ok()).unwrap_or(0);
                log.lock().unwrap().push(if from > 0 { format!("{path} from {from}") } else { path.clone() });
                let body = files.iter().find(|(name, _)| path == format!("/{name}")).map(|(_, body)| &body[from..]);
                let status = match body {
                    Some(_) if from > 0 => "206 Partial Content",
                    Some(_) => "200 OK",
                    None => "404 Not Found",
                };
                let body = body.unwrap_or_default();
                let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        (url, asked)
    }

    fn set_from(url: String) -> SetModel {
        SetModel::new(&crate::test_dir::test_dir("set"), &SET).at(&url)
    }

    #[tokio::test]
    async fn a_set_of_files_is_downloaded_into_the_folders_of_its_repository() {
        let (url, asked) = file_server(&[("numbers.npy", "hello"), ("a.mlmodelc/weights/weight.bin", "heavy as a rock")]);
        let model = set_from(url);
        let told = Mutex::new(vec![]);
        assert!(!model.is_ready());
        assert_eq!(model.ensure(|p| told.lock().unwrap().push(p)).await, Ok(()));
        assert!(model.is_ready());
        assert_eq!(std::fs::read_to_string(model.dir().join("a.mlmodelc/weights/weight.bin")).unwrap(), "heavy as a rock");
        assert!(model.dir().join("b.mlmodelc").is_dir());
        // Of the whole, and each number once.
        assert_eq!(*told.lock().unwrap(), [25, 100]);
        assert_eq!(asked.lock().unwrap().len(), 2);
        model.ensure(|_| panic!("everything is here")).await.unwrap();
        assert_eq!(asked.lock().unwrap().len(), 2, "nothing is loaded twice");
    }

    #[tokio::test]
    async fn two_who_want_a_set_at_once_share_one_download() {
        let (url, asked) = file_server(&[("numbers.npy", "hello"), ("a.mlmodelc/weights/weight.bin", "heavy as a rock")]);
        let model = set_from(url);
        assert_eq!(tokio::join!(model.ensure(|_| {}), model.ensure(|_| {})), (Ok(()), Ok(())));
        assert_eq!(asked.lock().unwrap().len(), 2, "each file once");
    }

    #[tokio::test]
    async fn an_interrupted_set_goes_on_where_it_stopped() {
        let (url, asked) = file_server(&[("numbers.npy", "hello"), ("a.mlmodelc/weights/weight.bin", "heavy as a rock")]);
        let model = set_from(url);
        std::fs::create_dir_all(model.dir().join("a.mlmodelc/weights")).unwrap();
        std::fs::write(model.dir().join("numbers.npy"), "hello").unwrap();
        std::fs::write(model.dir().join("a.mlmodelc/weights/weight.bin.part"), "heavy").unwrap();
        assert_eq!(model.ensure(|_| {}).await, Ok(()));
        assert_eq!(*asked.lock().unwrap(), ["/a.mlmodelc/weights/weight.bin from 5"]);
        assert_eq!(std::fs::read_to_string(model.dir().join("a.mlmodelc/weights/weight.bin")).unwrap(), "heavy as a rock");
    }

    #[tokio::test]
    async fn a_set_with_a_changed_or_missing_file_is_not_ready_and_says_why() {
        for files in [&[("numbers.npy", "hallo"), ("a.mlmodelc/weights/weight.bin", "heavy as a rock")][..], &[("numbers.npy", "hello")]] {
            let model = set_from(file_server(files).0);
            assert_eq!(model.ensure(|_| {}).await.unwrap_err(), "The model that tells people apart could not be downloaded.");
            assert!(!model.is_ready());
        }
        // Where its folder should be there is a file.
        let model = set_from(file_server(&[("numbers.npy", "hello")]).0);
        std::fs::create_dir_all(model.dir().parent().unwrap()).unwrap();
        std::fs::write(model.dir(), "").unwrap();
        let why = model.ensure(|_| {}).await.unwrap_err();
        assert!(why.starts_with("The model that tells people apart could not be saved."), "{why}");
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
