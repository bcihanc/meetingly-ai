//! The user's own documents (CV, project notes) as background for answers: text extraction from PDF, DOCX, TXT
//! and MD files, and the store in documents.json. The files themselves are not kept, only their text.

use crate::i18n::t;
use crate::search;
use base64::Engine;
use quick_xml::events::Event;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io::Read;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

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

/// The text of a PDF, DOCX, TXT or MD file, told apart by the file's ending.
pub fn extract(name: &str, bytes: Vec<u8>) -> Result<String, String> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(too_large());
    }
    let ending = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    let raw = match ending.as_str() {
        "pdf" => pdf_extract::extract_text_from_mem(&bytes).map_err(|_| unreadable())?,
        "docx" => docx_text(bytes)?,
        "txt" | "md" => plain_text(&bytes)?,
        _ => return Err(t("Use a PDF, DOCX, TXT or MD file.")),
    };
    let text = clean(&raw);
    if text.is_empty() {
        return Err(if ending == "pdf" { t("This PDF has no text in it. It is probably a scan.") } else { no_text() });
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

/// `extract` on a thread of its own: the PDF library can panic or hang on a damaged file.
pub async fn extract_apart(name: String, bytes: Vec<u8>) -> Result<String, String> {
    apart(EXTRACT_LIMIT, move || extract(&name, bytes)).await
}

async fn apart(limit: Duration, work: impl FnOnce() -> Result<String, String> + Send + 'static) -> Result<String, String> {
    // A thread that hangs cannot be stopped: it is left to run, and only its result is given up.
    match tokio::time::timeout(limit, tokio::task::spawn_blocking(work)).await {
        Ok(Ok(result)) => result,
        _ => Err(unreadable()),
    }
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
        self.persist(&documents);
        Ok(())
    }

    pub fn set_enabled(&self, id: &str, enabled: bool) {
        let mut documents = self.documents.lock().unwrap();
        if let Some(d) = documents.iter_mut().find(|d| d.document.id == id) {
            d.document.enabled = enabled;
            self.persist(&documents);
        }
    }

    pub fn remove(&self, id: &str) {
        let mut documents = self.documents.lock().unwrap();
        let before = documents.len();
        documents.retain(|d| d.document.id != id);
        if documents.len() != before {
            self.persist(&documents);
        }
    }

    /// What the switched-on documents hold for this question, at most `max_chars` characters. All of their text
    /// when it fits; otherwise the passages that share words with the question, in reading order.
    pub fn for_question(&self, question: &str, max_chars: usize) -> String {
        let documents = self.documents.lock().unwrap();
        let on: Vec<&Loaded> = documents.iter().filter(|d| d.document.enabled).collect();
        // Each name brings ":\n", and each document after the first an empty line.
        let whole: usize = on.iter().map(|d| d.document.name.chars().count() + 2 + d.chars + 2).sum::<usize>().saturating_sub(2);
        if whole <= max_chars {
            return on.iter().map(|d| format!("{}:\n{}", d.document.name, d.document.text)).collect::<Vec<_>>().join("\n\n");
        }

        let all: Vec<(usize, &str)> = on.iter().enumerate().flat_map(|(i, d)| d.passages.iter().map(move |p| (i, p.as_str()))).collect();
        let texts: Vec<&str> = all.iter().map(|p| p.1).collect();
        let (mut chosen, mut named) = (BTreeSet::new(), BTreeSet::new());
        let mut used = 0;
        for (at, _) in search::rank(question, &texts) {
            let (document, passage) = all[at];
            // A new document brings its name, a further passage of one only a line break.
            let around = if named.contains(&document) { 1 } else { on[document].document.name.chars().count() + 2 + if named.is_empty() { 0 } else { 2 } };
            let cost = around + passage.chars().count();
            if used + cost > max_chars {
                break;
            }
            used += cost;
            named.insert(document);
            chosen.insert(at);
        }

        let mut out = String::new();
        let mut last = None;
        for at in chosen {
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

    fn persist(&self, documents: &[Loaded]) {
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
        if let Err(e) = result {
            crate::error!("documents", "failed to write store: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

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

    /// A valid one-page PDF with nothing on the page, like a scan without its picture.
    fn blank_pdf() -> Vec<u8> {
        let objects = [
            "<</Type/Catalog/Pages 2 0 R>>",
            "<</Type/Pages/Kids[3 0 R]/Count 1>>",
            "<</Type/Page/Parent 2 0 R/MediaBox[0 0 100 100]/Resources<<>>/Contents 4 0 R>>",
            "<</Length 0>>\nstream\n\nendstream",
        ];
        let mut pdf = String::from("%PDF-1.4\n");
        let mut offsets = vec![];
        for (i, object) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            pdf += &format!("{} 0 obj\n{object}\nendobj\n", i + 1);
        }
        let xref = pdf.len();
        pdf += "xref\n0 5\n0000000000 65535 f \n";
        for at in offsets {
            pdf += &format!("{at:010} 00000 n \n");
        }
        pdf += &format!("trailer\n<</Size 5/Root 1 0 R>>\nstartxref\n{xref}\n%%EOF\n");
        pdf.into_bytes()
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

    #[tokio::test]
    async fn a_crash_or_a_hang_while_reading_becomes_an_error() {
        let second = Duration::from_secs(1);
        assert_eq!(apart(second, || panic!("inside the PDF library")).await.unwrap_err(), UNREADABLE);
        let slow = apart(Duration::from_millis(20), || {
            std::thread::sleep(Duration::from_millis(300));
            Ok("late".into())
        });
        assert_eq!(slow.await.unwrap_err(), UNREADABLE);
        assert_eq!(extract_apart("a.txt".into(), b"Ada".to_vec()).await.unwrap(), "Ada");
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
        store.set_enabled(&list[0].id, false);
        store.remove(&list[1].id);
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
        assert_eq!(store.for_question("broken", 12_000), "");
        store.set_enabled("nothing", true);
        store.remove("nothing");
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
            assert_eq!(store.for_question(question, 12_000), whole);
        }
        // The names count too.
        assert_eq!(store.for_question("", whole.chars().count()), whole);
        assert_eq!(store.for_question("", whole.chars().count() - 1), "");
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
        store.set_enabled(&store.list()[1].id, false);
        let out = store.for_question("Kubernetes deneyimin var mı?", 12_000);
        assert!(out.chars().count() <= 12_000 && out.starts_with("cv.pdf:\n"), "{out}");
        assert!(!out.contains("off.md"), "a switched-off document never appears");
        assert_eq!(out.matches("kubernetes").count(), 6, "{out}");
        assert!(out.find("kubernetes 000").unwrap() < out.find("kubernetes 090").unwrap() && out.find("kubernetes 180").unwrap() < out.find("notes.md:\n").unwrap());
        assert_eq!(store.for_question("tamamen alakasız", 12_000), "");
        assert_eq!(store.for_question("", 12_000), "");
        // A smaller limit holds too, names included.
        let small = store.for_question("kubernetes", 600);
        assert!(!small.is_empty() && small.chars().count() <= 600, "{small}");
    }

    #[test]
    fn many_matching_passages_stop_at_the_limit_and_the_best_are_kept() {
        let store = DocumentStore::new(tmp("limit"));
        let weak = "Rust is one of many words in this sentence about other things entirely. ".repeat(420);
        store.add("weak.txt", &weak).unwrap();
        store.add("strong.txt", "Rust Rust Rust.").unwrap();
        let out = store.for_question("rust", 3_000);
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
