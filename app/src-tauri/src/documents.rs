//! The user's own documents (CV, project notes) as background for answers: text extraction from PDF, DOCX, TXT
//! and MD files, and the store in documents.json. The files themselves are not kept, only their text.

use crate::i18n::t;
use crate::search;
use base64::Engine;
use quick_xml::events::Event;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, VecDeque};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

pub const MAX_FILE_BYTES: usize = 10 * 1024 * 1024;
/// How much of the documents goes along with one answer.
pub const ANSWER_CHARS: usize = 12_000;
/// What a DOCX's text part may unpack to.
const MAX_XML_BYTES: u64 = 20 * 1024 * 1024;
const MAX_TEXT_CHARS: usize = 1_000_000;
const MAX_NAME_CHARS: usize = 200;
const PASSAGE_CHARS: usize = 500;
/// A file not read within this time is given up.
const EXTRACT_LIMIT: Duration = Duration::from_secs(30);
/// What is read back from the extraction process: the longest text in UTF-8, and a little around it.
const MAX_OUTPUT_BYTES: u64 = MAX_TEXT_CHARS as u64 * 4 + 1024;
/// The extraction process's exit code when the last line it wrote says why a file cannot be used.
const REFUSED: i32 = 2;

fn unreadable() -> String {
    t("This file could not be read.")
}

fn too_large() -> String {
    t("The file is larger than 10 MB.")
}

fn no_text() -> String {
    t("There is no text in this file.")
}

/// The bytes of a file the page sends as base64. One too large by its length alone is not decoded.
pub fn from_base64(data: &str) -> Result<Vec<u8>, String> {
    if data.len() > MAX_FILE_BYTES.div_ceil(3) * 4 {
        return Err(too_large());
    }
    base64::engine::general_purpose::STANDARD.decode(data).map_err(|_| unreadable())
}

/// The kind of a file, told by its ending.
fn kind_of(name: &str) -> Result<&'static str, String> {
    let ending = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    ["pdf", "docx", "txt", "md"].into_iter().find(|kind| *kind == ending).ok_or_else(|| t("Use a PDF, DOCX, TXT or MD file."))
}

/// The text of a PDF, DOCX, TXT or MD file.
pub fn extract(name: &str, bytes: Vec<u8>) -> Result<String, String> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(too_large());
    }
    let kind = kind_of(name)?;
    let raw = match kind {
        "pdf" => pdf_extract::extract_text_from_mem(&bytes).map_err(|_| unreadable())?,
        "docx" => docx_text(bytes)?,
        _ => plain_text(&bytes)?,
    };
    let text = clean(&raw);
    if text.is_empty() {
        return Err(if kind == "pdf" { t("This PDF has no text in it. It is probably a scan.") } else { no_text() });
    }
    checked_length(&text)?;
    Ok(text)
}

fn checked_length(text: &str) -> Result<(), String> {
    if text.chars().count() > MAX_TEXT_CHARS {
        return Err(t("The text of this file is too long. Split it into smaller files."));
    }
    Ok(())
}

/// `extract` in a process of its own: a damaged PDF can overflow the stack of the PDF library or never leave it,
/// and neither may take the app along.
pub async fn extract_apart(name: String, bytes: Vec<u8>) -> Result<String, String> {
    let kind = kind_of(&name)?;
    let app = std::env::current_exe().map_err(|_| unreadable())?;
    apart(worker_command(app, kind), bytes, EXTRACT_LIMIT).await
}

/// The file's own name stays out of it: other users of the computer can read a command line.
fn worker_command(app: PathBuf, kind: &str) -> Command {
    let mut command = Command::new(app);
    command.arg("--extract-text").arg(format!("file.{kind}"));
    command
}

/// Gives the file to the worker and takes its answer. It is killed at the limit, or when the call is dropped.
async fn apart(mut command: Command, bytes: Vec<u8>, limit: Duration) -> Result<String, String> {
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let answer = async {
        let mut child = command.spawn().ok()?;
        let mut stdin = child.stdin.take()?;
        let mut stdout = child.stdout.take()?.take(MAX_OUTPUT_BYTES + 1);
        let mut out = String::new();
        // At once, so that neither side waits on a full pipe. Dropping stdin ends the input.
        let (sent, read) = tokio::join!(async move { stdin.write_all(&bytes).await }, stdout.read_to_string(&mut out));
        if read.ok()? as u64 > MAX_OUTPUT_BYTES {
            return None;
        }
        match child.wait().await.ok()?.code()? {
            0 if sent.is_ok() => Some(Ok(out)),
            // The worker knows no interface language: its line is the English text, which is the key.
            REFUSED => Some(Err(t(out.lines().last()?))),
            _ => None,
        }
    };
    match tokio::time::timeout(limit, answer).await {
        Ok(Some(result)) => result,
        _ => Err(unreadable()),
    }
}

/// The `--extract-text <file name>` process: the file on stdin, its text on stdout. A file that cannot be used ends
/// it with code 2 and one line saying why. Nothing of the app is started, and nothing else is written.
pub fn worker(name: &str) -> ! {
    let mut bytes = vec![];
    let result = std::io::stdin()
        .lock()
        .take(MAX_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| unreadable())
        .and_then(|_| extract(name, bytes));
    let (output, code) = match result {
        Ok(text) => (text, 0),
        Err(why) => (why, REFUSED),
    };
    let mut stdout = std::io::stdout().lock();
    let written = stdout.write_all(output.as_bytes()).and_then(|_| stdout.flush());
    std::process::exit(if written.is_ok() { code } else { 1 })
}

/// UTF-8, UTF-16 with its mark, and otherwise Windows-1254, which old Turkish text files are in.
fn plain_text(bytes: &[u8]) -> Result<String, String> {
    let encoding = match encoding_rs::Encoding::for_bom(bytes) {
        Some((marked, _)) => marked,
        None if std::str::from_utf8(bytes).is_ok() => encoding_rs::UTF_8,
        None => encoding_rs::WINDOWS_1254,
    };
    let text = encoding.decode(bytes).0.into_owned();
    // A PDF, a zip or another binary file under a text ending.
    if bytes.starts_with(b"%PDF-") || bytes.starts_with(b"PK\x03\x04") || text.contains('\0') {
        return Err(unreadable());
    }
    Ok(text)
}

fn docx_text(bytes: Vec<u8>) -> Result<String, String> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|_| unreadable())?;
    let mut xml = String::new();
    zip.by_name("word/document.xml")
        .map_err(|_| unreadable())?
        .take(MAX_XML_BYTES + 1)
        .read_to_string(&mut xml)
        .map_err(|_| unreadable())?;
    if xml.len() as u64 > MAX_XML_BYTES {
        return Err(unreadable());
    }

    let mut reader = quick_xml::Reader::from_str(&xml);
    let mut out = String::new();
    // Inside w:t; and inside parts that hold no text of their own: tab stop settings, and the copy of a text box
    // kept for old programs.
    let (mut in_text, mut hidden) = (false, 0usize);
    let skipped = |name: &str| name == "w:tabs" || name == "mc:Fallback";
    loop {
        match reader.read_event().map_err(|_| unreadable())? {
            Event::Start(e) => match e.name().as_ref() {
                "w:t" => in_text = hidden == 0,
                name if skipped(name) => hidden += 1,
                _ => {}
            },
            Event::Empty(e) if hidden == 0 => match e.name().as_ref() {
                "w:p" | "w:br" => out.push('\n'),
                "w:tab" => out.push('\t'),
                _ => {}
            },
            Event::End(e) => match e.name().as_ref() {
                "w:t" => in_text = false,
                "w:p" if hidden == 0 => out.push('\n'),
                name if skipped(name) => hidden = hidden.saturating_sub(1),
                _ => {}
            },
            Event::Text(e) if in_text => out.push_str(&e.xml10_content()),
            Event::GeneralRef(e) if in_text => match e.resolve_char_ref().map_err(|_| unreadable())? {
                Some(c) => out.push(c),
                None => out.push_str(quick_xml::escape::resolve_xml_entity(&e).ok_or_else(unreadable)?),
            },
            Event::Eof => return Ok(out),
            _ => {}
        }
    }
}

/// Joined letters split (search would miss "oﬁsi"), line ends trimmed, at most one empty line in a row.
fn clean(text: &str) -> String {
    let mut split = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            'ﬀ' => split.push_str("ff"),
            'ﬁ' => split.push_str("fi"),
            'ﬂ' => split.push_str("fl"),
            'ﬃ' => split.push_str("ffi"),
            'ﬄ' => split.push_str("ffl"),
            c => split.push(c),
        }
    }
    let split = split.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::with_capacity(split.len());
    let mut empty = false;
    for line in split.split('\n').map(str::trim_end) {
        if line.is_empty() {
            empty = true;
            continue;
        }
        if !out.is_empty() {
            out.push_str(if empty { "\n\n" } else { "\n" });
        }
        out.push_str(line);
        empty = false;
    }
    out
}

/// Pieces of at most 500 characters, cut at a line or sentence end where there is one, else between words.
fn passages(text: &str) -> Vec<String> {
    let mut out = vec![];
    let mut rest = text.trim();
    while let Some((limit, _)) = rest.char_indices().nth(PASSAGE_CHARS) {
        // One character past the limit shows whether a sentence or a word ends right at it.
        let head = &rest[..limit + rest[limit..].chars().next().map_or(0, char::len_utf8)];
        let mut end = None;
        let mut space = None;
        let mut before = ' ';
        for (i, c) in head.char_indices() {
            if c.is_whitespace() && i > 0 {
                space = Some(i);
                if c == '\n' || matches!(before, '.' | '?' | '!' | '…') {
                    end = Some(i);
                }
            } else if matches!(c, '。' | '？' | '！') && i < limit {
                end = Some(i + c.len_utf8());
            }
            before = c;
        }
        let cut = end.or(space).unwrap_or(limit);
        out.push(rest[..cut].trim_end().to_string());
        rest = rest[cut..].trim_start();
    }
    if !rest.is_empty() {
        out.push(rest.to_string());
    }
    out
}

#[derive(Serialize, Deserialize, Clone)]
struct Document {
    id: String,
    name: String,
    text: String,
    enabled: bool,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct DocumentInfo {
    pub id: String,
    pub name: String,
    pub chars: usize,
    pub enabled: bool,
}

struct Loaded {
    document: Document,
    chars: usize,
    /// Cut once, not on every answer.
    passages: Vec<String>,
}

impl Loaded {
    fn new(document: Document) -> Loaded {
        Loaded { chars: document.text.chars().count(), passages: passages(&document.text), document }
    }
}

/// The passages that go along with a question, by their place among all of them.
struct Choice {
    /// Characters that are still free.
    room: usize,
    passages: BTreeSet<usize>,
    /// Characters of each document; 0 when nothing of it goes along yet.
    taken: Vec<usize>,
}

impl Choice {
    /// False when the passage does not fit any more.
    fn take(&mut self, at: usize, passage: &str, document: usize, name: &str) -> bool {
        // A new document brings its name, a further passage of one only a line break.
        let around = if self.taken[document] > 0 { 1 } else { name.chars().count() + 2 + if self.passages.is_empty() { 0 } else { 2 } };
        let cost = around + passage.chars().count();
        if cost > self.room {
            return false;
        }
        self.room -= cost;
        self.taken[document] += cost;
        self.passages.insert(at)
    }
}

pub struct DocumentStore {
    file: PathBuf,
    documents: Mutex<Vec<Loaded>>,
}

impl DocumentStore {
    pub fn new(file: PathBuf) -> DocumentStore {
        // A file that cannot be read stays as it is until the user changes something.
        let stored: Vec<Document> = match std::fs::read_to_string(&file) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
                crate::error!("documents", "failed to read store: {e}");
                vec![]
            }),
            Err(e) => {
                if e.kind() != std::io::ErrorKind::NotFound {
                    crate::error!("documents", "failed to read store: {e}");
                }
                vec![]
            }
        };
        DocumentStore { file, documents: Mutex::new(stored.into_iter().map(Loaded::new).collect()) }
    }

    pub fn list(&self) -> Vec<DocumentInfo> {
        let documents = self.documents.lock().unwrap();
        documents
            .iter()
            .map(|d| DocumentInfo { id: d.document.id.clone(), name: d.document.name.clone(), chars: d.chars, enabled: d.document.enabled })
            .collect()
    }

    pub fn add(&self, name: &str, text: &str) -> Result<(), String> {
        let name: String = name.trim().chars().take(MAX_NAME_CHARS).collect();
        let text = text.trim();
        if name.is_empty() || text.is_empty() {
            return Err(no_text());
        }
        checked_length(text)?;
        let added = Loaded::new(Document { id: uuid::Uuid::new_v4().simple().to_string(), name, text: text.to_string(), enabled: true });
        let mut documents = self.documents.lock().unwrap();
        documents.push(added);
        self.persist(&documents).inspect_err(|_| {
            documents.pop();
        })
    }

    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<(), String> {
        let mut documents = self.documents.lock().unwrap();
        let Some(at) = documents.iter().position(|d| d.document.id == id) else { return Ok(()) };
        let before = std::mem::replace(&mut documents[at].document.enabled, enabled);
        self.persist(&documents).inspect_err(|_| documents[at].document.enabled = before)
    }

    pub fn remove(&self, id: &str) -> Result<(), String> {
        let mut documents = self.documents.lock().unwrap();
        let Some(at) = documents.iter().position(|d| d.document.id == id) else { return Ok(()) };
        let removed = documents.remove(at);
        self.persist(&documents).inspect_err(|_| documents.insert(at, removed))
    }

    /// What the switched-on documents hold for this question, at most `max_chars` characters, in reading order. All of
    /// their text when it fits. Otherwise the passages that share words with the question, and in the room that these
    /// leave the beginning of each document: "Tell me about yourself" shares no word with a CV. Nobody says what language
    /// a document is in, so `language` is the one of the answer.
    pub fn for_question(&self, question: &str, max_chars: usize, language: &str) -> String {
        let documents = self.documents.lock().unwrap();
        let on: Vec<&Loaded> = documents.iter().filter(|d| d.document.enabled).collect();
        // Each name brings ":\n", and each document after the first an empty line.
        let whole: usize = on.iter().map(|d| d.document.name.chars().count() + 2 + d.chars + 2).sum::<usize>().saturating_sub(2);
        if whole <= max_chars {
            return on.iter().map(|d| format!("{}:\n{}", d.document.name, d.document.text)).collect::<Vec<_>>().join("\n\n");
        }

        let all: Vec<(usize, &str)> = on.iter().enumerate().flat_map(|(i, d)| d.passages.iter().map(move |p| (i, p.as_str()))).collect();
        let texts: Vec<(&str, bool)> = all.iter().map(|p| (p.1, language == "tr")).collect();
        let mut choice = Choice { room: max_chars, passages: BTreeSet::new(), taken: vec![0; on.len()] };
        let take = |choice: &mut Choice, at: usize| {
            let (document, passage) = all[at];
            choice.take(at, passage, document, &on[document].document.name)
        };
        for (at, _) in search::rank(question, &texts) {
            if !take(&mut choice, at) {
                break;
            }
        }
        let mut rest: Vec<VecDeque<usize>> = vec![VecDeque::new(); on.len()];
        for at in (0..all.len()).filter(|at| !choice.passages.contains(at)) {
            rest[all[at].0].push_back(at);
        }
        // The next passage is for the document that has the least so far.
        while let Some(document) = (0..on.len()).filter(|d| !rest[*d].is_empty()).min_by_key(|d| choice.taken[*d]) {
            let next = rest[document].pop_front();
            if !next.is_some_and(|at| take(&mut choice, at)) {
                rest[document].clear();
            }
        }

        let mut out = String::new();
        let mut last = None;
        for at in choice.passages {
            let (document, passage) = all[at];
            if last == Some(document) {
                out.push('\n');
            } else {
                if last.is_some() {
                    out.push_str("\n\n");
                }
                out.push_str(&on[document].document.name);
                out.push_str(":\n");
                last = Some(document);
            }
            out.push_str(passage);
        }
        out
    }

    fn persist(&self, documents: &[Loaded]) -> Result<(), String> {
        let result = (|| -> std::io::Result<()> {
            if let Some(dir) = self.file.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let tmp = self.file.with_extension("json.tmp");
            let all: Vec<&Document> = documents.iter().map(|d| &d.document).collect();
            std::fs::write(&tmp, serde_json::to_string_pretty(&all)?)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
            }
            std::fs::rename(&tmp, &self.file)
        })();
        result.map_err(|e| {
            crate::error!("documents", "failed to write store: {e}");
            t("The document could not be saved.")
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UNREADABLE: &str = "This file could not be read.";

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures").join(name)).unwrap()
    }

    fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("meetingly-documents-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("documents.json")
    }

    fn zipped(entry: &str, content: &[u8]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(vec![]));
        let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        zip.start_file(entry, options).unwrap();
        zip.write_all(content).unwrap();
        zip.finish().unwrap().into_inner()
    }

    fn docx(body: &str) -> Vec<u8> {
        let xml = format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?><w:document xmlns:w=\"w\"><w:body>{body}</w:body></w:document>");
        zipped("word/document.xml", xml.as_bytes())
    }

    /// A valid PDF of these objects, the first of them the catalog.
    fn pdf(objects: &[&str]) -> Vec<u8> {
        let mut pdf = String::from("%PDF-1.4\n");
        let mut offsets = vec![];
        for (i, object) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            pdf += &format!("{} 0 obj\n{object}\nendobj\n", i + 1);
        }
        let (xref, size) = (pdf.len(), objects.len() + 1);
        pdf += &format!("xref\n0 {size}\n0000000000 65535 f \n");
        for at in offsets {
            pdf += &format!("{at:010} 00000 n \n");
        }
        pdf += &format!("trailer\n<</Size {size}/Root 1 0 R>>\nstartxref\n{xref}\n%%EOF\n");
        pdf.into_bytes()
    }

    /// One page with nothing on it, like a scan without its picture.
    fn blank_pdf() -> Vec<u8> {
        pdf(&[
            "<</Type/Catalog/Pages 2 0 R>>",
            "<</Type/Pages/Kids[3 0 R]/Count 1>>",
            "<</Type/Page/Parent 2 0 R/MediaBox[0 0 100 100]/Resources<<>>/Contents 4 0 R>>",
            "<</Length 0>>\nstream\n\nendstream",
        ])
    }

    /// A page with a drawing that draws itself: the PDF library follows it until its stack overflows.
    fn self_drawing_pdf() -> Vec<u8> {
        pdf(&[
            "<</Type/Catalog/Pages 2 0 R>>",
            "<</Type/Pages/Kids[3 0 R]/Count 1>>",
            "<</Type/Page/Parent 2 0 R/MediaBox[0 0 100 100]/Resources<</XObject<</X 5 0 R>>>>/Contents 4 0 R>>",
            "<</Length 5>>\nstream\n/X Do\nendstream",
            "<</Type/XObject/Subtype/Form/BBox[0 0 10 10]/Resources<</XObject<</X 5 0 R>>>>/Length 5>>\nstream\n/X Do\nendstream",
        ])
    }

    #[test]
    fn a_turkish_cv_is_read_from_pdf_and_docx_with_words_that_search_can_find() {
        let raw = pdf_extract::extract_text_from_mem(&fixture("cv-tr.pdf")).unwrap();
        assert!(raw.contains('ﬁ'), "the fixture must hold a joined letter, or cleaning goes untested: {raw:?}");
        for f in ["cv-tr.pdf", "cv-tr.docx"] {
            let text = extract(f, fixture(f)).unwrap();
            for w in ["Çağrı Işık", "müşteri", "ölçeklenebilir", "ofisi", "Ar-Ge & ürün", "<"] {
                assert!(text.contains(w), "{f}: {w}: {text:?}");
            }
            assert!(!text.contains('ﬁ') && !text.contains("\n\n\n"), "{f}: {text:?}");
            assert!(text.lines().all(|l| l == l.trim_end()), "{f}: {text:?}");
        }
    }

    #[test]
    fn joined_letters_are_split_and_empty_lines_and_line_ends_are_cut() {
        let text = extract("a.txt", "\n\noﬀ ﬁt ﬂow oﬃce waﬄe   \r\n\r\n \r\n\r\nson\t\r\n\n".into()).unwrap();
        assert_eq!(text, "off fit flow office waffle\n\nson");
    }

    #[test]
    fn a_file_that_cannot_be_used_says_why() {
        let why = |name: &str, bytes: Vec<u8>| extract(name, bytes).unwrap_err();
        assert_eq!(why("a.pdf", b"not a pdf".to_vec()), UNREADABLE);
        assert_eq!(why("a.docx", vec![]), UNREADABLE);
        assert_eq!(why("a.docx", b"\xD0\xCF\x11\xE0 a locked Word file".to_vec()), UNREADABLE);
        assert_eq!(why("a.docx", zipped("xl/workbook.xml", b"<workbook/>")), UNREADABLE, "a spreadsheet by another name");
        assert_eq!(why("a.docx", docx("<w:p><w:t>cut off</w:p>")), UNREADABLE);
        assert_eq!(why("a.pdf", fixture("cv-tr.docx")), UNREADABLE);
        assert_eq!(why("a.docx", fixture("cv-tr.pdf")), UNREADABLE);
        for wrong in ["cv-tr.pdf", "cv-tr.docx"] {
            assert_eq!(why("a.txt", fixture(wrong)), UNREADABLE, "{wrong} as text");
            assert_eq!(why("a.md", fixture(wrong)), UNREADABLE, "{wrong} as text");
        }
        assert_eq!(why("a.txt", b"%PDF-1.4 all of it plain letters".to_vec()), UNREADABLE);
        for name in ["a.exe", "a", "pdf"] {
            assert_eq!(why(name, b"MZ".to_vec()), "Use a PDF, DOCX, TXT or MD file.", "{name}");
        }
        assert_eq!(why("big.txt", vec![b'a'; MAX_FILE_BYTES + 1]), "The file is larger than 10 MB.");
        assert_eq!(why("long.md", vec![b'a'; 1_000_001]), "The text of this file is too long. Split it into smaller files.");
        assert_eq!(extract("long.md", vec![b'a'; 1_000_000]).unwrap().len(), 1_000_000);
        assert_eq!(why("a.txt", b" \n\n ".to_vec()), "There is no text in this file.");
        assert_eq!(why("a.docx", docx("<w:p/>")), "There is no text in this file.");
        assert_eq!(why("scan.pdf", blank_pdf()), "This PDF has no text in it. It is probably a scan.");
        assert_eq!(extract("CV.TXT", b"Ada".to_vec()).unwrap(), "Ada", "the ending counts in any case");
    }

    #[test]
    fn a_docx_that_unpacks_to_more_than_20_mb_is_refused() {
        let bomb = docx(&format!("<w:p><w:r><w:t>start</w:t></w:r></w:p>{}", " ".repeat(21 * 1024 * 1024)));
        assert!(bomb.len() < 100_000);
        assert_eq!(extract("a.docx", bomb).unwrap_err(), UNREADABLE);
    }

    #[test]
    fn a_docx_keeps_its_lines_and_tabs_and_takes_only_what_is_written() {
        let body = "<w:p><w:pPr><w:tabs><w:tab w:val=\"left\" w:pos=\"100\"/></w:tabs></w:pPr><w:r><w:t>Ad</w:t><w:tab/><w:t xml:space=\"preserve\">Ada &amp; &#x15E;ule</w:t></w:r></w:p>\
            <w:p><w:r><w:instrText>HYPERLINK x</w:instrText><w:delText>gone</w:delText><w:t>a &lt; b &gt; c</w:t><w:br/><w:t>&quot;d&apos;</w:t></w:r></w:p>\
            <w:p><mc:AlternateContent><mc:Choice><w:t>in a box</w:t></mc:Choice><mc:Fallback><w:t>in a box</w:t></mc:Fallback></mc:AlternateContent></w:p>";
        assert_eq!(extract("a.docx", docx(body)).unwrap(), "Ad\tAda & Şule\na < b > c\n\"d'\nin a box");
    }

    #[test]
    fn old_and_utf16_text_files_are_read() {
        let utf16 = |bom: [u8; 2], le: bool| {
            let mut out = bom.to_vec();
            out.extend("Çağ 1".encode_utf16().flat_map(|u| if le { u.to_le_bytes() } else { u.to_be_bytes() }));
            out
        };
        for bytes in [
            "Çağ 1".as_bytes().to_vec(),
            "\u{feff}Çağ 1".as_bytes().to_vec(),
            utf16([0xff, 0xfe], true),
            utf16([0xfe, 0xff], false),
            vec![0xc7, b'a', 0xf0, b' ', b'1'], // Windows-1254
        ] {
            assert_eq!(extract("a.txt", bytes.clone()).unwrap(), "Çağ 1", "{bytes:?}");
        }
    }

    #[test]
    fn an_upload_is_decoded_and_one_too_long_is_refused_before_that() {
        assert_eq!(from_base64("QWRh").unwrap(), b"Ada");
        // Not base64 at all: refused for its length alone.
        assert_eq!(from_base64(&"!".repeat(14_000_000)).unwrap_err(), "The file is larger than 10 MB.");
        assert_eq!(from_base64("!!!!").unwrap_err(), UNREADABLE);
    }

    const WORKER: &str = "MEETINGLY_TEST_EXTRACT";
    /// What the test harness writes before the test it runs.
    const HARNESS: &str = "\nrunning 1 test\n";

    /// Not a test: `cargo test --lib` builds no app executable, so the tests below start their own as the worker.
    #[test]
    #[ignore]
    fn worker_entry() {
        let Ok(name) = std::env::var(WORKER) else { return };
        if let Some(mark) = name.strip_prefix("hang:") {
            std::fs::write(format!("{mark}.started"), "").unwrap();
            std::thread::sleep(Duration::from_secs(4));
            std::fs::write(format!("{mark}.survived"), "").unwrap();
            std::process::exit(0);
        }
        worker(&name)
    }

    fn test_worker(name: &str) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["documents::tests::worker_entry", "--exact", "--ignored"]).env(WORKER, name);
        command
    }

    async fn through_worker(name: &str, bytes: Vec<u8>) -> Result<String, String> {
        let out = apart(test_worker(name), bytes, Duration::from_secs(30)).await?;
        Ok(out.strip_prefix(HARNESS).unwrap_or_else(|| panic!("{out:?}")).to_string())
    }

    #[tokio::test]
    async fn the_worker_process_gives_the_same_text_and_the_same_messages() {
        for f in ["cv-tr.pdf", "cv-tr.docx"] {
            assert_eq!(through_worker(f, fixture(f)).await, extract(f, fixture(f)), "{f}");
        }
        // More than a pipe holds, both ways.
        let long = "ğ".repeat(1_000_000);
        assert_eq!(through_worker("a.txt", long.clone().into_bytes()).await, Ok(long));
        for (name, bytes) in [("a.exe", b"MZ".to_vec()), ("scan.pdf", blank_pdf()), ("a.txt", vec![b' '; MAX_FILE_BYTES + 10])] {
            let here = extract(name, bytes.clone()).unwrap_err();
            assert_eq!(through_worker(name, bytes).await, Err(here), "{name}");
        }
    }

    #[tokio::test]
    async fn a_pdf_that_crashes_the_reader_fails_only_that_import() {
        // It does crash the process that reads it, rather than being refused by it.
        let mut child = test_worker("a.pdf").into_std();
        let mut child = child.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(&self_drawing_pdf()).unwrap();
        let status = child.wait().unwrap();
        assert!(!matches!(status.code(), Some(0 | REFUSED)), "{status}");

        assert_eq!(through_worker("a.pdf", self_drawing_pdf()).await.unwrap_err(), UNREADABLE);
    }

    #[tokio::test]
    async fn a_worker_that_never_ends_is_killed_at_the_limit() {
        let mark = tmp("hang").with_file_name("worker");
        let name = format!("hang:{}", mark.display());
        let result = apart(test_worker(&name), b"x".to_vec(), Duration::from_secs(2)).await;
        assert_eq!(result.unwrap_err(), UNREADABLE);
        assert!(mark.with_extension("started").exists(), "the worker must have run");
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(!mark.with_extension("survived").exists(), "it was left running");
    }

    #[test]
    fn the_app_executable_is_started_as_the_worker_without_the_file_s_name() {
        let command = worker_command("meetingly".into(), kind_of("Ada’nın özgeçmişi.v2.PDF").unwrap());
        assert_eq!(command.as_std().get_args().collect::<Vec<_>>(), ["--extract-text", "file.pdf"]);
        for name in ["Ada", "a.exe", "a.Ada’nın özgeçmişi"] {
            assert_eq!(kind_of(name).unwrap_err(), "Use a PDF, DOCX, TXT or MD file.");
        }
    }

    #[test]
    fn documents_are_kept_switched_and_removed() {
        let file = tmp("keep");
        let store = DocumentStore::new(file.clone());
        store.add("cv.pdf", "Ada Lovelace").unwrap();
        store.add("cv.pdf", "second").unwrap();
        store.add(&"n".repeat(300), "third").unwrap();
        assert!(store.add(" ", "text").is_err() && store.add("a.txt", " \n ").is_err());
        assert!(store.add("a.txt", &"a".repeat(1_000_001)).is_err());
        let list = store.list();
        assert_eq!(list.iter().map(|d| (d.name.len(), d.chars, d.enabled)).collect::<Vec<_>>(), [(6, 12, true), (6, 6, true), (200, 5, true)]);
        assert_ne!(list[0].id, list[1].id);
        store.set_enabled(&list[0].id, false).unwrap();
        store.remove(&list[1].id).unwrap();
        let again = DocumentStore::new(file.clone()).list();
        assert_eq!(again.iter().map(|d| (d.id.clone(), d.enabled)).collect::<Vec<_>>(), [(list[0].id.clone(), false), (list[2].id.clone(), true)]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn a_broken_store_reads_as_empty_and_is_left_alone_until_a_change() {
        let file = tmp("broken");
        std::fs::write(&file, "[{broken").unwrap();
        let store = DocumentStore::new(file.clone());
        assert!(store.list().is_empty());
        assert_eq!(store.for_question("broken", 12_000, "tr"), "");
        store.set_enabled("nothing", true).unwrap();
        store.remove("nothing").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "[{broken");
        store.add("a.txt", "new").unwrap();
        assert_eq!(DocumentStore::new(file).list().len(), 1);
    }

    #[test]
    fn documents_that_fit_go_whole_under_their_names() {
        let store = DocumentStore::new(tmp("whole"));
        store.add("cv.pdf", &"a".repeat(2_500)).unwrap();
        store.add("notes.md", &"b".repeat(2_500)).unwrap();
        let whole = format!("cv.pdf:\n{}\n\nnotes.md:\n{}", "a".repeat(2_500), "b".repeat(2_500));
        for question in ["", "something else"] {
            assert_eq!(store.for_question(question, 12_000, "tr"), whole);
        }
        // The names count too: one character less, and the last passage of a document stays out.
        assert_eq!(store.for_question("", whole.chars().count(), "tr"), whole);
        let cut = store.for_question("", whole.chars().count() - 1, "tr");
        assert_eq!((cut.matches('a').count(), cut.matches('b').count()), (2_500, 2_000), "{cut}");
    }

    /// Lines of 60 characters, each with its number.
    fn numbered(word: &str, chars: usize) -> String {
        (0..chars / 61).map(|i| format!("{:.<60}\n", format!("{word} {i:03} "))).collect()
    }

    #[test]
    fn a_question_that_shares_no_word_gets_the_beginning_of_every_document() {
        // A CV and a job advertisement, together just over the limit, and the most usual questions of an interview.
        let store = DocumentStore::new(tmp("beginnings"));
        store.add("cv.pdf", &numbered("deneyim", 3_900)).unwrap();
        store.add("off.md", &numbered("kapalı", 3_900)).unwrap();
        store.set_enabled(&store.list()[1].id, false).unwrap();
        store.add("ilan.docx", &numbered("aranan", 9_300)).unwrap();
        for question in ["Kendinizden bahseder misiniz?", "Güçlü yönleriniz neler?", "Tell me about yourself.", ""] {
            let out = store.for_question(question, 12_000, "tr");
            assert!(out.starts_with("cv.pdf:\ndeneyim 000") && out.contains("\n\nilan.docx:\naranan 000"), "{question}: {out}");
            assert!((11_400..=12_000).contains(&out.chars().count()) && !out.contains("kapalı"), "{question}: {}", out.chars().count());
            assert!(out.contains("deneyim 062"), "the shorter one goes whole: {out}");
        }
        // In a small room both get the same share, and none is a piece of the middle.
        let small = store.for_question("Neden ayrılmak istiyorsunuz?", 2_600, "tr");
        let lines = |word: &str| small.matches(word).count();
        assert!(small.chars().count() <= 2_600 && lines("deneyim").abs_diff(lines("aranan")) <= 8 && lines("aranan") >= 14, "{small}");
        assert!(small.contains(&format!("deneyim {:03}", lines("deneyim") - 1)), "{small}");
    }

    #[test]
    fn what_matches_goes_first_and_the_document_with_less_gets_the_rest() {
        let store = DocumentStore::new(tmp("rest"));
        store.add("cv.pdf", &numbered("deneyim", 6_000)).unwrap();
        store.add("ilan.docx", &(numbered("aranan", 9_000) + "Maaş 90.000 lira.\n" + &numbered("sonra", 3_000))).unwrap();
        let out = store.for_question("Maaş ne kadar?", 3_000, "tr");
        assert!(out.contains("Maaş 90.000 lira.") && out.chars().count() <= 3_000, "{out}");
        assert!(out.matches("deneyim").count() > 15 && out.contains("deneyim 000"), "{out}");
        assert!(out.find("deneyim 000") < out.find("ilan.docx") && out.find("ilan.docx") < out.find("Maaş"), "in reading order: {out}");
    }

    #[test]
    fn a_change_that_cannot_be_written_is_refused_and_not_kept() {
        let file = tmp("unwritable");
        let store = DocumentStore::new(file.clone());
        store.add("cv.pdf", "Ada").unwrap();
        let before = store.list();
        // A folder where the temporary file goes makes every write fail.
        std::fs::create_dir(file.with_extension("json.tmp")).unwrap();
        let refused = Err("The document could not be saved.".to_string());
        assert_eq!(store.add("notes.md", "Rust"), refused);
        assert_eq!(store.set_enabled(&before[0].id, false), refused);
        assert_eq!(store.remove(&before[0].id), refused);
        assert_eq!(store.list(), before);
        assert_eq!(store.for_question("", 12_000, "tr"), "cv.pdf:\nAda");
    }

    /// 10,000 characters in lines of 50, with a marked line at the start, the middle and the end.
    fn long_text(mark: &str) -> String {
        (0..200).map(|i| if i % 90 == 0 { format!("{mark} {i:03} {:.<w$}\n", "", w = 44 - mark.chars().count()) } else { format!("{:ş<49}\n", i) }).collect()
    }

    #[test]
    fn long_documents_give_the_passages_that_match_within_the_limit_in_reading_order() {
        let store = DocumentStore::new(tmp("long"));
        store.add("cv.pdf", &long_text("kubernetes")).unwrap();
        store.add("off.md", &long_text("kubernetes")).unwrap();
        store.add("notes.md", &long_text("kubernetes")).unwrap();
        store.set_enabled(&store.list()[1].id, false).unwrap();
        let out = store.for_question("Kubernetes deneyimin var mı?", 12_000, "tr");
        assert!(out.chars().count() <= 12_000 && out.starts_with("cv.pdf:\n"), "{out}");
        assert!(!out.contains("off.md"), "a switched-off document never appears");
        assert_eq!(out.matches("kubernetes").count(), 6, "{out}");
        assert!(out.find("kubernetes 000").unwrap() < out.find("kubernetes 090").unwrap() && out.find("kubernetes 180").unwrap() < out.find("notes.md:\n").unwrap());

        // A smaller limit holds too, names included.
        let small = store.for_question("kubernetes", 600, "tr");
        assert!(!small.is_empty() && small.chars().count() <= 600, "{small}");
    }

    #[test]
    fn many_matching_passages_stop_at_the_limit_and_the_best_are_kept() {
        let store = DocumentStore::new(tmp("limit"));
        let weak = "Rust is one of many words in this sentence about other things entirely. ".repeat(420);
        store.add("weak.txt", &weak).unwrap();
        store.add("strong.txt", "Rust Rust Rust.").unwrap();
        let out = store.for_question("rust", 3_000, "tr");
        assert!(out.chars().count() <= 3_000 && out.chars().count() > 2_000, "{}", out.chars().count());
        assert!(out.contains("strong.txt:\nRust Rust Rust."), "{out}");
    }

    #[test]
    fn passages_are_about_500_characters_and_end_at_line_or_sentence_ends() {
        let sentences = "Bu cümle tam olarak burada biter. ".repeat(100);
        let lines = "kısa bir satır\n".repeat(100);
        for (text, end) in [(&sentences, "biter."), (&lines, "satır")] {
            let cut = passages(text);
            assert!(cut.len() > 2);
            assert!(cut.iter().all(|p| p.chars().count() <= 500 && p.ends_with(end)), "{cut:?}");
            assert_eq!(cut.join(" ").split_whitespace().count(), text.split_whitespace().count());
        }
        // Without any such end it is cut between words, and a single endless word where it must be.
        assert!(passages(&"söz ".repeat(400)).iter().all(|p| p.ends_with("söz")));
        assert_eq!(passages(&"ğ".repeat(1_200)).iter().map(|p| p.chars().count()).collect::<Vec<_>>(), [500, 500, 200]);
    }
}
