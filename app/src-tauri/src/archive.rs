//! What the Meetings tab shows of the stored meetings: the list, one meeting in numbered lines, and search.
//! No state and no I/O. The full transcript leaves only through `view`, one meeting at a time.

use crate::meetings::Meeting;
use crate::reports::SECTIONS;
use crate::search::{each_term, terms};
use crate::session::segment_label;
use regex::Regex;
use serde_json::{json, Map, Value};
use std::sync::LazyLock;

/// Longest transcript line, in characters.
const LINE_CHARS: usize = 400;
const SNIPPET_CHARS: usize = 160;
/// Characters of the snippet that come before the match.
const SNIPPET_LEAD: usize = 60;

/// One line of a transcript. `n` is its place in the list: search results and citations point to it.
#[derive(serde::Serialize, Clone, Debug, PartialEq)]
pub struct Line {
    pub n: usize,
    /// "You", "Them", "Speaker 2" or empty; the page translates it.
    pub label: String,
    pub text: String,
    /// When it was said, in ms since 1970 (the meeting's start when the record does not say).
    pub at: f64,
}

/// The text cut into stretches of at most LINE_CHARS characters, at a space where there is one.
fn pieces(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = text.trim();
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let cut = match rest.char_indices().nth(LINE_CHARS) {
            None => rest.len(),
            // A space just past the limit still counts.
            Some((limit, c)) => rest[..limit + c.len_utf8()].rfind(char::is_whitespace).filter(|&at| at > 0).unwrap_or(limit),
        };
        let (piece, after) = rest.split_at(cut);
        rest = after.trim_start();
        Some(piece.trim_end())
    })
}

/// Splits "Them: hi" as format_transcript wrote it; a line without such a start has no label.
pub(crate) fn labelled(line: &str) -> (&str, &str) {
    static LABEL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(You|Them|Speaker \d+|Unknown):").unwrap());
    match LABEL.captures(line) {
        Some(c) => (c.get(1).unwrap().as_str(), &line[c.get(0).unwrap().end()..]),
        None => ("", line),
    }
}

/// The transcript in numbered lines. The same record always gives the same lines.
pub fn lines(m: &Meeting) -> Vec<Line> {
    let mut out: Vec<Line> = vec![];
    let mut push = |label: &str, text: &str, at: f64| out.push(Line { n: out.len(), label: label.into(), text: text.into(), at });
    if m.transcript.is_empty() {
        for line in m.full_transcript_text.lines() {
            let (label, text) = labelled(line);
            for piece in pieces(text) {
                push(label, piece, m.start_time);
            }
        }
        return out;
    }
    let named = m.transcript.iter().any(|s| s.channel.is_some() || s.speaker.is_some());
    // The line being filled, and its length in characters.
    let mut open: Option<(String, String, f64)> = None;
    let mut length = 0;
    for segment in &m.transcript {
        let label = if named { segment_label(segment).unwrap_or_else(|| "Unknown".into()) } else { String::new() };
        for piece in pieces(&segment.text) {
            let chars = piece.chars().count();
            match &mut open {
                Some((current, text, _)) if *current == label && length + 1 + chars <= LINE_CHARS => {
                    text.push(' ');
                    text.push_str(piece);
                    length += 1 + chars;
                }
                _ => {
                    if let Some((label, text, at)) = open.replace((label.clone(), piece.into(), segment.timestamp)) {
                        push(&label, &text, at);
                    }
                    length = chars;
                }
            }
        }
    }
    if let Some((label, text, at)) = open {
        push(&label, &text, at);
    }
    out
}

/// Every text of the report, in the order the sections are shown. Of a practice's feedback it is the overview.
pub(crate) fn report_texts(m: &Meeting) -> impl Iterator<Item = &str> {
    SECTIONS.iter().filter_map(|(key, _)| m.summary.as_ref()?.get(*key)).flat_map(|v| match v {
        Value::Array(list) => list.iter().filter_map(Value::as_str).collect(),
        v => v.as_str().into_iter().collect::<Vec<_>>(),
    })
}

/// What the model said in a practice's feedback: what worked, what to improve, and the stronger answers.
pub(crate) fn feedback_texts(feedback: &Value) -> impl Iterator<Item = &str> {
    let points = ["worked", "improve"].into_iter().filter_map(|key| feedback[key].as_array()).flatten();
    let better = feedback["answers"].as_array().into_iter().flatten().map(|answer| &answer["better"]);
    points.chain(better).filter_map(Value::as_str).filter(|text| !text.trim().is_empty())
}

/// Whether there is a report, or the feedback of a practice.
pub(crate) fn has_report(m: &Meeting) -> bool {
    if m.is_practice() {
        return m.summary.as_ref().is_some_and(|feedback| feedback_texts(feedback).next().is_some());
    }
    report_texts(m).any(|t| !t.trim().is_empty())
}

/// The feedback of a practice with every field present, whatever the stored record holds.
fn feedback(m: &Meeting) -> Value {
    let Some(stored) = m.summary.as_ref().filter(|_| m.is_practice() && has_report(m)) else { return Value::Null };
    let texts = |key: &str| stored[key].as_array().map(|l| l.iter().filter_map(Value::as_str).collect::<Vec<_>>()).unwrap_or_default();
    let answer = |a: &Value| {
        let text = |key: &str| a[key].as_str().unwrap_or("");
        json!({ "question": text("question"), "said": text("said"), "better": text("better") })
    };
    json!({
        "worked": texts("worked"), "improve": texts("improve"),
        "answers": stored["answers"].as_array().map(|l| l.iter().map(answer).collect::<Vec<_>>()).unwrap_or_default(),
        "shortened": stored["shortened"].as_bool().unwrap_or(false)
    })
}

/// The report with every section present, whatever the stored record holds.
fn report(m: &Meeting) -> Value {
    let Some(stored) = m.summary.as_ref().filter(|_| has_report(m)) else { return Value::Null };
    let mut out = Map::new();
    for (i, (key, _)) in SECTIONS.iter().enumerate() {
        // The first two sections are a text, the others are lists.
        let value = if i < 2 {
            json!(stored[*key].as_str().unwrap_or(""))
        } else {
            json!(stored[*key].as_array().map(|l| l.iter().filter_map(Value::as_str).collect::<Vec<_>>()).unwrap_or_default())
        };
        out.insert(key.to_string(), value);
    }
    out.insert("generatedAt".into(), json!(stored["generatedAt"].as_f64().unwrap_or(0.0)));
    out.insert("language".into(), json!(stored["language"].as_str().unwrap_or(&m.language)));
    Value::Object(out)
}

/// A meeting in the list.
pub fn item(m: &Meeting) -> Value {
    json!({
        "id": m.id, "title": m.title, "startTime": m.start_time, "duration": m.duration, "status": m.status,
        "hasReport": has_report(m), "localOnly": m.is_local_only(), "kind": m.kind
    })
}

/// One opened meeting: the list entry, the report (of a practice: the feedback) or why it failed, and the numbered
/// transcript.
pub fn view(m: &Meeting) -> Value {
    let mut out = item(m);
    out["summary"] = if m.is_practice() { Value::Null } else { report(m) };
    out["feedback"] = feedback(m);
    out["reportError"] = json!(m.report_error);
    out["lines"] = json!(lines(m));
    out
}

/// Which words of a query one meeting holds. The last one may still be being typed, so it matches as a prefix.
struct Matches<'a> {
    words: &'a [String],
    found: Vec<bool>,
}

impl Matches<'_> {
    fn all(&self) -> bool {
        self.found.iter().all(|f| *f)
    }

    /// Looks for the words in one more text; the place of the first one in it, if it has any.
    fn scan(&mut self, text: &str) -> Option<usize> {
        let mut first = None;
        each_term(text, |term, at| {
            for (i, word) in self.words.iter().enumerate() {
                let last = i + 1 == self.words.len();
                if term == word || (last && term.starts_with(word.as_str())) {
                    self.found[i] = true;
                    first.get_or_insert(at);
                }
            }
            first.is_none() || !self.all()
        });
        first
    }
}

/// Up to SNIPPET_CHARS characters of the text around the place `at`.
fn snippet(text: &str, at: usize) -> String {
    let start = at.saturating_sub(SNIPPET_LEAD).min(text.chars().count().saturating_sub(SNIPPET_CHARS));
    text.chars().skip(start).take(SNIPPET_CHARS).map(|c| if c.is_whitespace() { ' ' } else { c }).collect::<String>().trim().to_string()
}

fn hit(m: &Meeting, words: &[String]) -> Option<Value> {
    let mut matches = Matches { words, found: vec![false; words.len()] };
    // Where the report or the title first matched: shown when no transcript line does. The report comes first,
    // because the list shows the title anyway.
    let mut outside = None;
    for text in report_texts(m).chain([m.title.as_str()]) {
        if let Some(at) = matches.scan(text) {
            outside.get_or_insert_with(|| snippet(text, at));
        }
    }
    let mut said = None;
    for line in lines(m) {
        if said.is_some() && matches.all() {
            break;
        }
        if let Some(at) = matches.scan(&line.text) {
            said.get_or_insert_with(|| (line.n, snippet(&line.text, at)));
        }
    }
    if !matches.all() {
        return None;
    }
    let (line, snippet) = match said {
        Some((n, text)) => (json!(n), text),
        None => (Value::Null, outside?),
    };
    Some(json!({ "id": m.id, "line": line, "snippet": snippet }))
}

/// One hit per meeting that holds every word of the query (in its title, report and transcript together), newest
/// first.
pub fn find(meetings: &[Meeting], query: &str) -> Vec<Value> {
    let words = terms(query);
    if words.is_empty() {
        return vec![];
    }
    let mut newest: Vec<&Meeting> = meetings.iter().collect();
    newest.sort_by(|a, b| b.start_time.total_cmp(&a.start_time));
    newest.into_iter().filter_map(|m| hit(m, &words)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meetings::Segment;
    use serde_json::json;

    fn said(channel: &str, text: &str, at: f64) -> Segment {
        Segment { text: text.into(), timestamp: at, channel: Some(channel.into()), ..Default::default() }
    }

    fn words(n: usize) -> String {
        vec!["word"; n].join(" ")
    }

    fn meeting(id: &str, start: f64, transcript: Vec<Segment>) -> Meeting {
        Meeting { id: id.into(), start_time: start, status: "completed".into(), transcript, ..Default::default() }
    }

    fn imported(text: &str) -> Meeting {
        Meeting { id: "old".into(), start_time: 7.0, full_transcript_text: text.into(), ..Default::default() }
    }

    fn labels_and_texts(m: &Meeting) -> Vec<(String, String)> {
        lines(m).into_iter().map(|l| (l.label, l.text)).collect()
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    #[test]
    fn a_speaker_s_words_join_up_to_400_characters_with_numbers_that_stay() {
        let long = words(50); // 249 characters
        let m = meeting("a", 0.0, vec![said("them", "Hello", 1.0), said("them", "there", 2.0), said("you", &long, 3.0), said("you", &long, 4.0), said("them", "Bye", 5.0)]);
        let all = lines(&m);
        assert_eq!(all.iter().map(|l| (l.n, l.label.as_str(), l.at)).collect::<Vec<_>>(), [(0, "Them", 1.0), (1, "You", 3.0), (2, "You", 4.0), (3, "Them", 5.0)]);
        assert_eq!(all[0].text, "Hello there");
        assert_eq!(all, lines(&m));
    }

    #[test]
    fn a_long_stretch_is_cut_at_spaces() {
        let m = meeting("a", 0.0, vec![said("them", &words(300), 1.0)]);
        let old = imported(&format!("Them: {}", words(300)));
        for all in [lines(&m), lines(&old)] {
            assert_eq!(all.len(), 4);
            assert!(all.iter().all(|l| l.label == "Them" && l.text.chars().count() <= 400 && l.text.starts_with("word") && l.text.ends_with("word")));
            assert_eq!(all.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join(" "), words(300));
        }
        // No space to cut at.
        let lengths: Vec<usize> = lines(&imported(&"あ".repeat(900))).iter().map(|l| l.text.chars().count()).collect();
        assert_eq!(lengths, [400, 400, 100]);
    }

    #[test]
    fn speakers_and_unlabelled_segments_are_named_as_in_the_transcript_file() {
        let speaker = |n, text: &str| Segment { text: text.into(), speaker: n, ..Default::default() };
        let m = meeting("a", 0.0, vec![speaker(Some(1), "hi"), speaker(None, "hm")]);
        assert_eq!(labels_and_texts(&m), pairs(&[("Speaker 2", "hi"), ("Unknown", "hm")]));
        let plain = meeting("b", 0.0, vec![speaker(None, "one"), speaker(None, "two")]);
        assert_eq!(labels_and_texts(&plain), pairs(&[("", "one two")]));
    }

    #[test]
    fn a_meeting_without_segments_is_read_from_its_text() {
        let old = imported("Them: hi\nYou: hello");
        assert_eq!(lines(&old).len(), 2);
        assert_eq!(labels_and_texts(&old), pairs(&[("Them", "hi"), ("You", "hello")]));
        assert_eq!(lines(&old)[1].at, 7.0);
        let other = imported("Speaker 12: hey\r\n\r\nNote: not a speaker\nUnknowable: no\nUnknown: hm\n");
        assert_eq!(labels_and_texts(&other), pairs(&[("Speaker 12", "hey"), ("", "Note: not a speaker"), ("", "Unknowable: no"), ("Unknown", "hm")]));
        assert_eq!(labels_and_texts(&imported("just some words")), pairs(&[("", "just some words")]));
        assert!(lines(&imported("")).is_empty());
    }

    fn all() -> Vec<Meeting> {
        let mut a = meeting("a", 1.0, vec![said("them", "Hello", 1.0), said("you", "Hi", 2.0), said("them", "Shall we start", 3.0), said("you", "What is the pricing for İzmir", 4.0)]);
        a.title = "Acme call".into();
        a.summary = Some(json!({ "overview": "A renewal.", "decisions": ["Send the offer on Friday"] }));
        let mut b = meeting("b", 2.0, vec![said("them", "The weather is nice", 1.0)]);
        b.title = "Pricing review".into();
        vec![a, b]
    }

    fn found(query: &str) -> Vec<(String, Value)> {
        find(&all(), query).into_iter().map(|h| (h["id"].as_str().unwrap().to_string(), h["line"].clone())).collect()
    }

    fn expected(list: &[(&str, Value)]) -> Vec<(String, Value)> {
        list.iter().map(|(id, line)| (id.to_string(), line.clone())).collect()
    }

    #[test]
    fn every_word_must_be_somewhere_in_the_meeting_and_the_last_may_be_unfinished() {
        let all = all();
        assert_eq!(find(&all[..1], "pric")[0]["line"], 3);
        assert_eq!(find(&all, "   ").len(), 0);
        // Newest first; "b" matched in the title only.
        assert_eq!(found("pric"), expected(&[("b", Value::Null), ("a", json!(3))]));
        // Title, report and transcript together.
        assert_eq!(found("acme friday izmir"), expected(&[("a", json!(3))]));
        assert_eq!(found("renewal off"), expected(&[("a", Value::Null)]));
        assert_eq!(found("acme weather"), expected(&[]));
        // Only the last word may be unfinished.
        assert_eq!(found("pric acme"), expected(&[]));
        // A finished long word is compared by its first five letters.
        assert_eq!(found("pricings"), found("prici"));
    }

    #[test]
    fn the_snippet_is_around_the_first_match() {
        let text = format!("{} needle {}", words(40), words(100));
        let m = meeting("a", 1.0, vec![said("them", "Hello", 1.0), said("you", &text, 2.0)]);
        let hit = &find(&[m], "needle")[0];
        let snippet = hit["snippet"].as_str().unwrap();
        assert!(snippet.contains("needle") && snippet.chars().count() <= 160 && !snippet.contains("Hello"));
        assert_eq!(find(&all(), "friday")[0]["snippet"], "Send the offer on Friday");
        assert_eq!(find(&all(), "review")[0]["snippet"], "Pricing review");
    }

    #[test]
    fn the_list_and_the_hits_never_carry_the_transcript() {
        let mut m = all().remove(0);
        m.transcript.push(said("them", &words(200), 9.0));
        m.transcript.push(said("them", "the secret ending", 10.0));
        m.full_transcript_text = format!("Them: {} the secret ending", words(200));
        for out in [item(&m).to_string(), json!(find(&[m.clone()], "pricing")).to_string()] {
            assert!(!out.contains("secret") && out.len() < 400, "{out}");
        }
    }

    #[test]
    fn an_old_bare_record_lists_opens_and_searches() {
        let old: Meeting = serde_json::from_value(json!({ "id": "x", "fullTranscriptText": "Them: hi" })).unwrap();
        assert_eq!(item(&old), json!({ "id": "x", "title": "", "startTime": 0.0, "duration": 0.0, "status": "", "hasReport": false, "localOnly": false, "kind": null }));
        let v = view(&old);
        assert_eq!((v["summary"].clone(), v["reportError"].clone()), (Value::Null, Value::Null));
        assert_eq!(v["lines"], json!([{ "n": 0, "label": "Them", "text": "hi", "at": 0.0 }]));
        assert_eq!(find(&[old], "hi")[0]["line"], 0);
    }

    #[test]
    fn a_report_counts_only_when_it_has_text_and_opens_with_every_section() {
        let mut m = meeting("a", 1.0, vec![]);
        m.language = "tr".into();
        m.summary = Some(json!({ "title": "", "overview": "", "keyPoints": [], "generatedAt": 5, "language": "en" }));
        assert_eq!((item(&m)["hasReport"].clone(), view(&m)["summary"].clone()), (json!(false), Value::Null));
        m.summary = Some(json!({ "decisions": ["Ship it"] }));
        m.local_only = Some(true);
        let v = view(&m);
        assert_eq!((v["hasReport"].clone(), v["localOnly"].clone(), v["feedback"].clone()), (json!(true), json!(true), Value::Null));
        assert_eq!(v["summary"], json!({ "title": "", "overview": "", "keyPoints": [], "decisions": ["Ship it"], "actionItems": [], "nextSteps": [], "followUpQuestions": [], "topics": [], "generatedAt": 0.0, "language": "tr" }));
        // Otherwise it is the language the report was written in, not the one that was spoken.
        m.summary = Some(json!({ "decisions": ["Ship it"], "language": "de" }));
        assert_eq!(view(&m)["summary"]["language"], "de");
    }

    #[test]
    fn a_practice_opens_with_its_feedback_instead_of_a_report() {
        let mut m = meeting("a", 1.0, vec![said("them", "Why us?", 1.0), said("you", "I like it", 2.0)]);
        m.kind = Some("practice".into());
        let shown = |m: &Meeting| {
            let v = view(m);
            assert_eq!((v["kind"].clone(), v["summary"].clone()), (json!("practice"), Value::Null));
            (v["hasReport"].clone(), v["feedback"].clone())
        };
        assert_eq!(shown(&m), (json!(false), Value::Null));

        let feedback = json!({ "worked": ["Clear"], "improve": ["Add numbers"], "answers": [{ "question": "Why us?", "said": "I like it", "better": "I use it daily" }], "shortened": true });
        let mut stored = feedback.clone();
        for (key, value) in [("overview", json!("Clear; Add numbers")), ("generatedAt", json!(5)), ("language", json!("en"))] {
            stored[key] = value;
        }
        m.summary = Some(stored);
        assert_eq!(shown(&m), (json!(true), feedback));
        assert_eq!(find(&[m.clone()], "numbers")[0]["snippet"], "Clear; Add numbers");

        // Whatever the record holds, the page gets every field; and what was said is no feedback.
        m.summary = Some(json!({ "answers": [{ "better": "Daily" }, 7] }));
        assert_eq!(shown(&m), (json!(true), json!({ "worked": [], "improve": [], "answers": [{ "question": "", "said": "", "better": "Daily" }, { "question": "", "said": "", "better": "" }], "shortened": false })));
        m.summary = Some(json!({ "overview": "", "worked": [], "answers": [{ "question": "Why us?", "said": "I like it", "better": " " }] }));
        assert_eq!(shown(&m), (json!(false), Value::Null));
    }

    #[test]
    fn what_a_practice_was_about_shows_only_in_its_title() {
        let mut m = meeting("a", 1.0, vec![said("them", "Why us?", 1.0), said("you", "I like it", 2.0)]);
        m.kind = Some("practice".into());
        m.title = "Practice: a job interview".into();
        m.practice = Some(crate::meetings::PracticeAbout { who: "Ada Lovelace".into(), topic: "a job interview about salary".into(), use_documents: true });
        for out in [item(&m), view(&m), json!(find(&[m.clone()], "interview"))] {
            assert!(!out.to_string().contains("Lovelace") && !out.to_string().contains("salary"), "{out}");
        }
        assert_eq!(find(&[m.clone()], "interview").len(), 1, "the title is searched");
        assert!(find(&[m.clone()], "lovelace").is_empty() && find(&[m], "salary").is_empty());
    }

    #[test]
    fn an_opened_meeting_says_why_its_report_failed() {
        let mut m = meeting("a", 1.0, vec![]);
        m.report_error = Some("Cannot reach the server".into());
        assert_eq!(view(&m)["reportError"], "Cannot reach the server");
        assert!(item(&m).get("reportError").is_none(), "the list does without it");
    }

    /// cargo test --release --lib -- --ignored search_speed --nocapture
    #[test]
    #[ignore]
    fn search_speed() {
        const VOCABULARY: [&str; 12] = ["toplantı", "fiyatları", "schedule", "müşteri", "the", "budget", "İstanbul", "teklif", "and", "release", "haftaya", "about"];
        let meetings: Vec<Meeting> = (0..200)
            .map(|i| {
                let (mut segments, mut chars, mut k) = (vec![], 0, i);
                while chars < 54_000 {
                    let text = (0..9).map(|_| { k += 7; VOCABULARY[(k + k / 11) % VOCABULARY.len()] }).collect::<Vec<_>>().join(" ");
                    chars += text.chars().count() + 1;
                    segments.push(said(if segments.len() % 3 == 0 { "you" } else { "them" }, &text, segments.len() as f64));
                }
                meeting(&format!("m{i}"), i as f64, segments)
            })
            .collect();
        for query in ["zzzz", "budget zzzz", "budget release"] {
            let started = std::time::Instant::now();
            let hits = find(&meetings, query).len();
            println!("SEARCH_SPEED {query:?}: {hits} hits in {:?}", started.elapsed());
        }
    }
}
