//! The report of a meeting as a PDF on A4: title, date, length, people, and the points with their times. The transcript is
//! not in it. It is laid out as HTML of our own, in which every text of the meeting is escaped, and printed by a web view
//! that nobody sees, in a process of its own (report_pdf/web_view.rs).

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod page_numbers;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub mod web_view;

use crate::archive::{lines, open_names, Line, Place};
use crate::evidence::{self, Proof};
use crate::i18n::{locale, t, tv};
use crate::meetings::Meeting;
use crate::owners::{as_others_read, name_of_user, voices, with_voices};
use crate::reports::PROMISES;
use crate::speakers::{label, Reader, Who};
use crate::transcript_files::{date, speaker, transcript_file_name};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs::File;
use std::io::{ErrorKind, Write};
use std::path::Path;

/// Prints HTML into a PDF. The tests have a made-up one, because a web view needs the main thread of a running app.
#[async_trait::async_trait]
pub trait Printer: Send + Sync {
    /// None when it did not work. The log says why.
    async fn pdf(&self, title: &str, html: String) -> Option<Vec<u8>>;
}

/// Helvetica Neue and no ligatures, so that the words of the PDF can be found and copied: with the system's own font every i
/// of a Turkish text is lost there.
///
/// WebKit does not keep a heading together with what follows it (`break-after: avoid`). So a heading takes up the height of
/// three lines more and gives them back: it goes to the next page when they do not fit under it.
const STYLE: &str = r#"
body { margin: 0; color: #000; font: 11pt/1.45 "Helvetica Neue", Helvetica, Arial, sans-serif; font-variant-ligatures: none; overflow-wrap: anywhere; orphans: 2; widows: 2; }
h1 { margin: 0 0 4pt; font-size: 18pt; line-height: 1.25; }
h2 { margin: 16pt 0 4pt; font-size: 12.5pt; line-height: 1.3; break-inside: avoid; }
h2::after { content: ""; display: block; height: 52pt; margin-bottom: -52pt; }
p { margin: 0 0 4pt; }
ul { margin: 0; padding-left: 15pt; }
li { margin: 0 0 3pt; }
.about { color: #333; }
.notes { margin: 10pt 0 0; padding: 5pt 8pt 2pt; border: 0.75pt solid #888; font-size: 9pt; break-inside: avoid; }
.notes p { margin: 0 0 3pt; }
.source { font-size: 9pt; color: #333; }
.time { white-space: nowrap; }
"#;

/// "2026-12-28 14-05 Haftalık toplantı.pdf", as the text file of the meeting is called.
pub fn file_name(m: &Meeting) -> String {
    let name = transcript_file_name(m.start_time, &m.title);
    format!("{}.pdf", name.strip_suffix(".txt").unwrap_or(&name))
}

/// A text as it stands between two tags or in an attribute.
fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out += "&amp;",
            '<' => out += "&lt;",
            '>' => out += "&gt;",
            '"' => out += "&quot;",
            '\'' => out += "&#39;",
            c if c.is_control() && !c.is_whitespace() => {}
            c => out.push(c),
        }
    }
    out
}

/// "0:05", "12:30", "1:02:03", as the page shows it (`clock` in src/lib/player.ts).
fn clock(ms: f64) -> String {
    let total = (ms / 1000.0) as u64;
    let (h, m, s) = (total / 3600, total % 3600 / 60, total % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

/// When a place was heard: in the recording, or by the clock on the wall where nobody kept that. None when nobody knows.
fn place_time(lines: &[Line], place: &Place) -> Option<String> {
    if let Some(from) = place.from {
        return Some(clock(from));
    }
    let line = lines.iter().find(|line| line.parts.iter().any(|part| Some(part.seg) == place.seg))?;
    Some(chrono::DateTime::from_timestamp_millis(line.at as i64)?.with_timezone(&chrono::Local).format("%H:%M").to_string())
}

/// Which marks stand behind the points, so that the head of the document explains only those.
#[derive(Default)]
struct Marks {
    /// Counted from the beginning of the recording.
    times: bool,
    unsure: bool,
    unsourced: bool,
}

/// What stands behind a point: its times, with a question mark where its words were not found, or that it has no source.
fn mark(proof: Option<&Proof>, lines: &[Line], marks: &mut Marks) -> String {
    let Some(proof) = proof else {
        marks.unsourced = true;
        return format!(" <i class=\"source\">({})</i>", escaped(&t("No source found in the transcript")));
    };
    let unsure = if proof.unsure { "?" } else { "" };
    let times: Vec<String> = proof.places.iter().filter_map(|place| place_time(lines, place)).map(|time| time + unsure).collect();
    marks.times |= proof.places.iter().any(|place| place.from.is_some());
    marks.unsure |= proof.unsure;
    match times.join(", ") {
        times if !times.is_empty() => format!(" <span class=\"source time\">({times})</span>"),
        _ if proof.unsure => " <span class=\"source\">(?)</span>".into(),
        _ => String::new(),
    }
}

/// A list of the report under its heading. Empty without points.
fn list(heading: &str, key: &str, report: &Value, lines: &[Line], (user, voices): (&str, &BTreeSet<i64>), marks: &mut Marks) -> String {
    let (evidence, owners) = evidence::stored(report);
    let texts = report[key].as_array().into_iter().flatten().filter_map(Value::as_str).enumerate();
    let point = |(i, text): (usize, &str)| {
        let text = if key == "actionItems" { as_others_read(text, owners[i].as_str(), user, voices) } else { with_voices(text, voices) };
        let proof = Option::<Proof>::deserialize(&evidence[key][i]).unwrap_or_default();
        // Without evidence nobody knows. And a point that promises nothing has no time then, and no more.
        let says_nothing = evidence.is_null() || (proof.is_none() && !PROMISES.contains(&key));
        let mark = if says_nothing { String::new() } else { mark(proof.as_ref(), lines, marks) };
        format!("<li dir=\"auto\">{}{mark}</li>\n", escaped(&text))
    };
    let points: String = texts.map(point).collect();
    if points.is_empty() { points } else { format!("<h2>{}</h2>\n<ul>\n{points}</ul>\n", escaped(heading)) }
}

/// The names on the other side, those that nobody has confirmed with a question mark. Whoever has none is "Speaker 2", as in
/// the tasks. The user comes first, once they have entered a name. Empty when nobody has a name.
fn people(m: &Meeting, user: &str) -> Vec<String> {
    if user.is_empty() && m.people.iter().all(|p| p.name.is_none()) {
        return vec![];
    }
    let others = m.people.iter().map(|p| label(m, Who::Named(p.speaker), Reader::File)).filter(|label| label.is_name || label.text != "Them");
    let others = others.map(|label| if label.is_name { label.text } else { speaker(&locale(), &label.text) });
    [user.to_string()].into_iter().filter(|user| !user.is_empty()).chain(others).collect()
}

fn length(ms: f64) -> String {
    if ms < 60_000.0 {
        return tv("{s}s", &[("s", ((ms / 1000.0) as u64).to_string())]);
    }
    tv("{minutes} min", &[("minutes", ((ms / 60_000.0).round() as u64).to_string())])
}

/// `user` is the name that the user goes by, or empty.
pub fn html(m: &Meeting, user: &str) -> String {
    let nothing = Value::Null;
    let report = m.summary.as_ref().unwrap_or(&nothing);
    let (lines, language, voices) = (lines(m, Reader::Page), locale(), voices([m]));
    // Two people with one name could not be told apart.
    let you = t("You");
    let user = if name_of_user(user, m).is_empty() && !user.is_empty() { &you } else { user };
    let paragraph = |class: &str, text: &str| format!("<p{class} dir=\"auto\">{}</p>\n", escaped(text));

    let overview = report["overview"].as_str().unwrap_or("").lines().map(str::trim).filter(|text| !text.is_empty());
    let overview: String = overview.map(|text| paragraph("", &with_voices(text, &voices))).collect();
    let mut points = if overview.is_empty() { overview } else { format!("<h2>{}</h2>\n{overview}", escaped(&t("Summary"))) };
    let mut marks = Marks::default();
    // In the order of the page (`reportSections` in src/lib/meetings.ts).
    for (heading, key) in [
        (t("Decisions"), "decisions"),
        (t("Action items"), "actionItems"),
        (t("Next steps"), "nextSteps"),
        (t("Key points"), "keyPoints"),
        (t("Follow-up questions"), "followUpQuestions"),
        (t("Topics"), "topics"),
    ] {
        points += &list(&heading, key, report, &lines, (user, &voices), &mut marks);
    }

    let title = if m.title.trim().is_empty() { t("Untitled meeting") } else { m.title.clone() };
    let people = match people(m, user) {
        names if names.is_empty() => String::new(),
        names => paragraph(" class=\"about\"", &format!("{}: {}", t("People"), names.join(", "))),
    };
    let open = open_names(m);
    // The first note says it already about those that are in the report.
    let is_other_guess = m.people.iter().any(|p| !p.confirmed && p.name.as_deref().is_some_and(|name| !open.contains(&name)));
    let notes: String = [
        (report["cut"] == true, t("This report is not complete: the model's answer was cut off.")),
        (!open.is_empty(), tv("This report uses names that nobody has confirmed: {names}", &[("names", open.join(", "))])),
        (!open.is_empty(), t("When the names are right, the report can be written again.")),
        (is_other_guess, t("Nobody has confirmed yet that a name with a question mark is right.")),
        (marks.times, t("The time behind a point says when it was said, counted from the beginning of the recording.")),
        (marks.unsure, t("A time with a question mark: none of the words in the point were found there. Check it before you rely on it.")),
        (marks.unsourced, t("“No source found in the transcript”: nothing that was said stands behind this point. Check it before you rely on it.")),
    ]
    .into_iter()
    .filter(|(is_there, _)| *is_there)
    .map(|(_, note)| paragraph("", &note))
    .collect();
    let notes = if notes.is_empty() { notes } else { format!("<div class=\"notes\">\n{notes}</div>\n") };
    format!(
        "<!doctype html>\n<html lang=\"{language}\">\n<head>\n<meta charset=\"utf-8\">\n<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'\">\n<title>{title}</title>\n<style>{STYLE}</style>\n</head>\n<body>\n<h1 dir=\"auto\">{title}</h1>\n{}{people}{notes}{points}</body>\n</html>\n",
        paragraph(" class=\"about\"", &format!("{} · {}", date(m.start_time, &language), length(m.duration))),
        title = escaped(&title),
    )
}

/// Writes the file where the user wants it. Not beside it first, as disk.rs does: macOS lets the app write to the place that
/// was chosen in its dialog, and would ask the user about another file in that folder.
pub fn store(file: &Path, pdf: &[u8]) -> std::io::Result<()> {
    replace(file, |out| out.write_all(pdf).and_then(|_| crate::disk::sync(out)))
}

/// When writing fails, on a full disk or a network drive that has gone, the file that was there before comes back.
fn replace(file: &Path, write: impl FnOnce(&mut File) -> std::io::Result<()>) -> std::io::Result<()> {
    let old = match std::fs::read(file) {
        Ok(old) => Some(old),
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let written = write(&mut File::create(file)?);
    if written.is_err() {
        let undone = old.map_or_else(|| std::fs::remove_file(file), |old| std::fs::write(file, old));
        if let Err(e) = undone {
            crate::warn!("pdf", "the file from before could not be put back: {e}");
        }
    }
    written
}

#[cfg(test)]
mod tests;
