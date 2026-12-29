//! What the Meetings tab shows of the stored meetings: the list, one meeting in numbered lines, and search.
//! No state and no I/O. The full transcript leaves only through `view`, one meeting at a time.

use crate::evidence;
use crate::meeting_event;
use crate::meetings::{Meeting, Person, Segment};
use crate::owners::{as_read, voices, with_voices};
use crate::reports::SECTIONS;
use crate::search::{each_word, Fit, Query};
use crate::speakers::{folded, has_speakers, label, who, Reader, Who};
use crate::transcript_files::print_of;
use crate::who_spoke::clips;
use regex::Regex;
use serde_json::{json, Map, Value};
use std::borrow::Cow;
use std::collections::HashSet;
use std::sync::LazyLock;

/// Longest transcript line, in characters.
const LINE_CHARS: usize = 400;
const SNIPPET_CHARS: usize = 160;
/// Characters of the snippet that come before the match.
const SNIPPET_LEAD: usize = 60;

/// One line of a transcript. `n` is its place in the list, which changes when people are found, named or mended: whatever
/// is kept about a line has a `Place`.
#[derive(serde::Serialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Line {
    pub n: usize,
    /// The places of its first and its last segment in `Meeting::transcript`. None in a meeting without segments.
    pub seg: Option<usize>,
    pub last_seg: Option<usize>,
    /// "You", "Them", "Speaker 2" or empty; the page translates it, unless it is a name.
    pub label: String,
    pub is_name: bool,
    /// Whose line it is among `Meeting::people`. None for the user, and as long as the label is "Them".
    pub speaker: Option<i64>,
    pub text: String,
    /// When it was said, in ms since 1970 (the meeting's start when the record does not say).
    pub at: f64,
    /// Where it begins in the recording, in ms: the beginning of its first segment that has one.
    pub from: Option<f64>,
    /// What it is put together from. Empty in a meeting without segments.
    pub parts: Vec<Part>,
}

/// A segment in a line, or the piece of a long one, and where it was heard, in ms.
#[derive(serde::Serialize, Clone, Debug, Default, PartialEq)]
pub struct Part {
    pub seg: usize,
    pub from: Option<f64>,
    pub to: Option<f64>,
    /// Where its words begin in the text of the line, in bytes.
    #[serde(skip)]
    pub start: usize,
}

/// A sentence of a stored transcript, for whatever points to it from outside: a source, a search result. The page finds
/// the line that has it now (`lineOf` in src/lib/player.ts). What was heard at a moment stays the same when lines are put
/// together in another way and when a sentence is cut, so `from` decides, on the side that it is on. Meetings without such
/// moments keep their segments, and those without segments their lines.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Place {
    pub n: usize,
    pub seg: Option<usize>,
    pub from: Option<f64>,
    pub you: bool,
}

impl Line {
    /// The words of each part.
    pub(crate) fn texts(&self) -> impl Iterator<Item = &str> {
        let ends = self.parts.iter().skip(1).map(|part| part.start).chain([self.text.len()]);
        self.parts.iter().zip(ends).map(|(part, end)| self.text[part.start..end].trim_end())
    }

    /// Of the part that holds this byte of the text.
    pub(crate) fn place(&self, at: usize) -> Place {
        let part = self.parts.iter().rev().find(|part| part.start <= at);
        Place { n: self.n, seg: part.map(|part| part.seg), from: part.and_then(|part| part.from), you: self.label == "You" && !self.is_name }
    }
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

/// Where a piece of this segment begins in the recording, when `before` characters of it come first. Between its ends
/// that is an estimate, as if every character took the same time.
fn begins(segment: &Segment, before: usize) -> Option<f64> {
    match (segment.from, segment.to) {
        (Some(from), Some(to)) if before > 0 => Some(from + (to - from) * before as f64 / segment.text.chars().count() as f64),
        (from, _) => from,
    }
}

/// The transcript in numbered lines. The same record always gives the same lines, with the same numbers for every reader.
pub fn lines(m: &Meeting, reader: Reader) -> Vec<Line> {
    let mut out: Vec<Line> = vec![];
    if m.transcript.is_empty() {
        for line in m.full_transcript_text.lines() {
            let (label, text) = labelled(line);
            out.extend(pieces(text).map(|piece| Line { label: label.into(), text: piece.into(), at: m.start_time, ..Default::default() }));
        }
    }
    let has_speakers = has_speakers(m);
    // Of the last line: whose it is, and how many characters it has.
    let (mut last, mut length) = (None, 0);
    for (seg, segment) in m.transcript.iter().enumerate() {
        let now = has_speakers.then(|| who(m, segment));
        let mut before = 0;
        let mut pieces = pieces(&segment.text).peekable();
        while let Some(piece) = pieces.next() {
            let (chars, from) = (piece.chars().count(), begins(segment, before));
            before += chars;
            let to = if pieces.peek().is_some() { begins(segment, before) } else { segment.to };
            let part = |start: usize| Part { seg, from, to, start };
            match out.last_mut() {
                Some(line) if last == now && length + 1 + chars <= LINE_CHARS => {
                    line.text.push(' ');
                    line.parts.push(part(line.text.len()));
                    line.text.push_str(piece);
                    line.last_seg = Some(seg);
                    line.from = line.from.or(from);
                    length += 1 + chars;
                }
                _ => {
                    let label = now.map(|who| label(m, who, reader)).unwrap_or_default();
                    let speaker = match now {
                        Some(Who::Speaker(n) | Who::Named(n)) => m.people.iter().find(|p| p.speaker == n).map(|p| p.speaker),
                        _ => None,
                    };
                    out.push(Line { seg: Some(seg), last_seg: Some(seg), label: label.text, is_name: label.is_name, speaker, text: piece.into(), at: segment.timestamp, from, parts: vec![part(0)], ..Default::default() });
                    (last, length) = (now, chars);
                }
            }
        }
    }
    out.iter_mut().enumerate().for_each(|(n, line)| line.n = n);
    out
}

/// Whether the words of the transcript are to be searched as Turkish.
pub(crate) fn speaks_turkish(m: &Meeting) -> bool {
    m.language == "tr"
}

/// The same for the title and the report, which can be in another language than the meeting.
pub(crate) fn reports_in_turkish(m: &Meeting) -> bool {
    m.summary.as_ref().and_then(|report| report["language"].as_str()).unwrap_or(&m.language) == "tr"
}

/// Every text of the report, in the order the sections are shown. Of a practice's feedback it is the overview.
pub(crate) fn report_texts(m: &Meeting) -> impl Iterator<Item = &str> {
    SECTIONS.iter().filter_map(|(key, _)| m.summary.as_ref()?.get(*key)).flat_map(|v| match v {
        Value::Array(list) => list.iter().filter_map(Value::as_str).collect(),
        v => v.as_str().into_iter().collect::<Vec<_>>(),
    })
}

/// The same as the page shows them: "You" before a task and "Speaker 2" anywhere are translated there.
fn report_on_the_page(m: &Meeting) -> impl Iterator<Item = Cow<'_, str>> {
    let tasks = m.summary.iter().filter_map(|report| Some((report["actionItems"].as_array()?, report["owners"].as_array()?)));
    let owners: Vec<(&Value, &Value)> = tasks.flat_map(|(tasks, owners)| tasks.iter().zip(owners)).collect();
    let voices = voices([m]);
    report_texts(m).map(move |text| match owners.iter().find(|(task, _)| *task == text) {
        Some((_, owner)) => as_read(text, owner.as_str(), &voices),
        None => with_voices(text, &voices),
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
    out.insert("generatedAt".into(), json!(written_at(stored)));
    out.insert("language".into(), json!(stored["language"].as_str().unwrap_or(&m.language)));
    let (evidence, owners) = evidence::stored(stored);
    out.insert("evidence".into(), evidence);
    out.insert("owners".into(), owners);
    if stored["cut"] == true {
        out.insert("cut".into(), json!(true));
    }
    Value::Object(out)
}

/// When a report was written, which also tells it from the next one.
pub fn written_at(report: &Value) -> f64 {
    report["generatedAt"].as_f64().unwrap_or(0.0)
}

/// A meeting in the list.
pub fn item(m: &Meeting) -> Value {
    json!({
        "id": m.id, "title": m.title, "startTime": m.start_time, "duration": m.duration, "status": m.status,
        "hasReport": has_report(m), "localOnly": m.is_local_only(), "kind": m.kind
    })
}

/// The names in the report that nobody in the meeting certainly has now, each once: a guess, and also a name that the user
/// has taken away or changed since.
pub fn open_names(m: &Meeting) -> Vec<&str> {
    // As the request had them, and so the report.
    let mut known: HashSet<String> = m.people.iter().filter(|p| p.confirmed).map(|p| folded(&label(m, Who::Named(p.speaker), Reader::Model).text)).collect();
    let in_report = m.reported.iter().filter(|_| has_report(m)).flat_map(|reported| &reported.names);
    in_report.filter(|name| known.insert(folded(name))).map(String::as_str).collect()
}

/// The names that the user has confirmed in these meetings, each once, that of the newest meeting first.
pub fn names_given(all: &[Meeting]) -> Vec<&str> {
    let mut newest: Vec<&Meeting> = all.iter().collect();
    newest.sort_by(|a, b| b.start_time.total_cmp(&a.start_time));
    let mut known = HashSet::new();
    newest.into_iter().flat_map(|m| &m.people).filter(|p| p.confirmed).filter_map(|p| p.name.as_deref()).filter(|name| known.insert(folded(name))).collect()
}

/// Whether the transcript says something else by now than the one that the report was written from, or a guest whom it knows
/// has nothing to do with the meeting any more. An event that is chosen later asks for no new report, and neither does the
/// guess that comes with it.
fn report_outdated(m: &Meeting) -> bool {
    if !has_report(m) {
        return false;
    }
    let without_guess = meeting_event::without_guess(m);
    let Some(reported) = &m.reported else {
        // From before a report could know who spoke. One person without a name is "Them", as before.
        return m.people.len() > 1 || without_guess.people.iter().any(|p| p.name.is_some());
    };
    let is_in_it = |m: &Meeting| reported.print == print_of(m.text(Reader::Model).as_bytes());
    let guests = meeting_event::names_for_the_report(m);
    let names: HashSet<String> = guests.iter().chain(m.people.iter().filter_map(|p| p.name.as_ref())).map(|name| folded(name)).collect();
    !(is_in_it(m) || is_in_it(&without_guess)) || !reported.guests.iter().all(|guest| names.contains(&folded(guest)))
}

/// One opened meeting: the list entry, the report (of a practice: the feedback) or why it failed, the people on the other
/// side, and the numbered transcript.
pub fn view(m: &Meeting) -> Value {
    let mut out = item(m);
    out["summary"] = if m.is_practice() { Value::Null } else { report(m) };
    out["feedback"] = feedback(m);
    out["reportError"] = json!(m.report_error);
    out["unfinished"] = json!(m.unfinished == Some(true));
    // Whoever knows fills these in (app.rs), and of the people whether they are remembered and who is offered.
    out["recording"] = Value::Null;
    out["findingPeople"] = json!(false);
    // Nothing of it is shown where there is no calendar, so which_event.rs says it.
    (out["event"], out["guests"], out["canChooseEvent"]) = (Value::Null, json!([]), json!(false));
    let person = |p: &Person| json!({ "speaker": p.speaker, "name": p.name, "confirmed": p.confirmed, "remembered": false, "offered": [], "clips": clips(m, p.speaker) });
    out["people"] = m.people.iter().map(person).collect();
    out["openNames"] = json!(open_names(m));
    out["reportOutdated"] = json!(report_outdated(m));
    out["reminded"] = json!(m.reminded);
    out["lines"] = json!(lines(m, Reader::Page));
    out
}

/// What one meeting holds of a query.
struct Matches<'a> {
    query: &'a mut Query,
    /// How well each word of the query was found so far.
    best: Vec<Option<Fit>>,
}

impl Matches<'_> {
    /// Whether no more text can make it better.
    fn perfect(&self) -> bool {
        self.best.iter().all(|fit| *fit == Some(Fit::Word))
    }

    /// Looks for the words in one more text: how well the best one fits, and where the first of those is.
    fn scan(&mut self, text: &str, turkish: bool) -> Option<(Fit, usize)> {
        let mut first: Option<(Fit, usize)> = None;
        each_word(text, |word, at| {
            for &(i, fit) in self.query.fits(word, &text[at.clone()], turkish) {
                self.best[i] = self.best[i].max(Some(fit));
                if first.is_none_or(|(before, _)| fit > before) {
                    first = Some((fit, at.start));
                }
            }
            first.is_none_or(|(fit, _)| fit < Fit::Word) || !self.perfect()
        });
        first
    }
}

/// Up to SNIPPET_CHARS characters of the text around the place `at` (in bytes).
fn snippet(text: &str, at: usize) -> String {
    let start = text[..at].chars().count().saturating_sub(SNIPPET_LEAD).min(text.chars().count().saturating_sub(SNIPPET_CHARS));
    text.chars().skip(start).take(SNIPPET_CHARS).map(|c| if c.is_whitespace() { ' ' } else { c }).collect::<String>().trim().to_string()
}

/// The snippet in parts: { text, mark }, with the words of the query marked.
fn parts(snippet: &str, turkish: bool, query: &mut Query) -> Vec<Value> {
    let mut out = vec![];
    let mut push = |text: &str, mark: bool| {
        if !text.is_empty() {
            out.push(json!({ "text": text, "mark": mark }));
        }
    };
    let mut done = 0;
    for at in query.marks(snippet, turkish) {
        push(&snippet[done..at.start], false);
        push(&snippet[at.clone()], true);
        done = at.end;
    }
    push(&snippet[done..], false);
    out
}

/// The hit of one meeting, and how well its worst word was found. A word that is still being typed counts like a whole
/// one, or every key would put the meetings in another order.
fn hit(m: &Meeting, query: &mut Query) -> Option<(Fit, Value)> {
    let (said_in_turkish, reported_in_turkish) = (speaks_turkish(m), reports_in_turkish(m));
    let mut matches = Matches { best: vec![None; query.len()], query };
    // Where the report or the title matched best: shown when no transcript line does as well. The report comes first,
    // because the list shows the title anyway.
    let mut outside: Option<(Fit, String)> = None;
    for text in report_on_the_page(m).chain([m.title.as_str().into()]) {
        if let Some((fit, at)) = matches.scan(&text, reported_in_turkish) {
            if outside.as_ref().is_none_or(|(before, _)| fit > *before) {
                outside = Some((fit, snippet(&text, at)));
            }
        }
    }
    // The people whose names the query has, as the page writes them.
    let mut who: Vec<(Fit, String)> = vec![];
    for name in m.people.iter().map(|p| label(m, Who::Named(p.speaker), Reader::Page)).filter(|name| name.is_name) {
        who.extend(matches.scan(&name.text, said_in_turkish).map(|(fit, _)| (fit, name.text)));
    }
    let is_named = who.iter().any(|(fit, _)| *fit > Fit::Beginning);
    who.retain(|(fit, _)| *fit > Fit::Beginning || !is_named);

    let mut said: Option<(Fit, Place, String)> = None;
    for line in lines(m, Reader::Page) {
        if said.as_ref().is_some_and(|(fit, ..)| *fit == Fit::Word) && matches.perfect() {
            break;
        }
        if let Some((fit, at)) = matches.scan(&line.text, said_in_turkish) {
            if said.as_ref().is_none_or(|(before, ..)| fit > *before) {
                said = Some((fit, line.place(at), snippet(&line.text, at)));
            }
        }
    }
    let whole = |fit: Fit| if fit == Fit::Unfinished { Fit::Word } else { fit };
    let worst = matches.best.iter().map(|fit| fit.map(whole)).collect::<Option<Vec<Fit>>>()?.into_iter().min()?;
    let better_outside = matches!((&outside, &said), (Some((fit, _)), Some((line, ..))) if fit > line);
    let (place, snippet, turkish) = match said {
        Some((_, place, text)) if !better_outside => (json!(place), text, said_in_turkish),
        // Nothing, when the query is only a name.
        _ => (Value::Null, outside.map(|(_, text)| text).unwrap_or_default(), reported_in_turkish),
    };
    let who = who.into_iter().map(|(_, name)| name).collect::<Vec<_>>().join(", ");
    Some((worst, json!({ "id": m.id, "place": place, "who": parts(&who, said_in_turkish, matches.query), "snippet": parts(&snippet, turkish, matches.query) })))
}

/// One hit per meeting that holds every word of the query (in its title, report, transcript and names together). Those that
/// hold the words as they were typed come first (Fit in search.rs), and equal ones from the newest on. The last word
/// may still be being typed.
pub fn find(meetings: &[Meeting], query: &str) -> Vec<Value> {
    let mut query = Query::typed(query);
    if query.len() == 0 {
        return vec![];
    }
    let mut newest: Vec<&Meeting> = meetings.iter().collect();
    newest.sort_by(|a, b| b.start_time.total_cmp(&a.start_time));
    let mut hits: Vec<(Fit, Value)> = newest.into_iter().filter_map(|m| hit(m, &mut query)).collect();
    hits.sort_by_key(|(fit, _)| std::cmp::Reverse(*fit));
    hits.into_iter().map(|(_, hit)| hit).collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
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
        lines(m, Reader::Page).into_iter().map(|l| (l.label, l.text)).collect()
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    #[test]
    fn a_speaker_s_words_join_up_to_400_characters_with_numbers_that_stay() {
        let long = words(50); // 249 characters
        let m = meeting("a", 0.0, vec![said("them", "Hello", 1.0), said("them", "there", 2.0), said("you", &long, 3.0), said("you", &long, 4.0), said("them", "Bye", 5.0)]);
        let all = lines(&m, Reader::Page);
        assert_eq!(all.iter().map(|l| (l.n, l.label.as_str(), l.at)).collect::<Vec<_>>(), [(0, "Them", 1.0), (1, "You", 3.0), (2, "You", 4.0), (3, "Them", 5.0)]);
        assert_eq!(all[0].text, "Hello there");
        assert_eq!(all, lines(&m, Reader::Page));
    }

    #[test]
    fn a_line_says_which_segments_it_is_and_where_in_the_recording_it_begins() {
        let heard = |channel: &str, text: &str, from: Option<f64>| Segment { from, to: from.map(|from| from + 1000.0), ..said(channel, text, 1.0) };
        let places = |m: &Meeting| lines(m, Reader::Page).iter().map(|l| (l.seg, l.last_seg, l.from)).collect::<Vec<_>>();
        let mut m = meeting("a", 0.0, vec![heard("them", "Hello", None), heard("them", "there", Some(2000.0)), heard("them", "all", Some(4000.0)), heard("you", "Hi", Some(5500.0)), heard("them", "Bye", None)]);
        // The engine did not tell where the first one was, so the line begins with the next one that has a place.
        assert_eq!(places(&m), [(Some(0), Some(2), Some(2000.0)), (Some(3), Some(3), Some(5500.0)), (Some(4), Some(4), None)]);
        // Nothing was heard in an empty segment, but it has its place.
        m.transcript[1].text = " ".into();
        assert_eq!(places(&m)[0], (Some(0), Some(2), Some(4000.0)));
        assert_eq!(view(&m)["lines"][1], json!({ "n": 1, "seg": 3, "lastSeg": 3, "label": "You", "isName": false, "speaker": null, "text": "Hi", "at": 1.0, "from": 5500.0, "parts": [{ "seg": 3, "from": 5500.0, "to": 6500.0 }] }));
        assert_eq!(places(&imported("Them: hi")), [(None, None, None)]);
    }

    #[test]
    fn the_rest_of_a_long_segment_begins_where_its_words_are() {
        // 700 characters in 28 seconds: the second line has the last 301 of them and the next segment.
        let long = Segment { from: Some(10_000.0), to: Some(38_000.0), ..said("them", &words(140), 1.0) };
        let m = meeting("a", 0.0, vec![long, Segment { from: Some(39_000.0), ..said("them", "Right", 2.0) }]);
        let all = lines(&m, Reader::Page);
        assert_eq!(all.iter().map(|l| (l.seg, l.last_seg)).collect::<Vec<_>>(), [(Some(0), Some(0)), (Some(0), Some(1))]);
        assert_eq!(all[0].from, Some(10_000.0));
        assert!((all[1].from.unwrap() - 26_000.0).abs() < 200.0, "{:?}", all[1].from);
    }

    #[test]
    fn the_page_does_not_hear_where_the_text_file_is() {
        let known = Some(crate::meetings::TextFile { path: "/x/a.txt".into(), print: "0".into(), renaming: None });
        assert!(!view(&Meeting { text_file: known, ..meeting("a", 1.0, vec![]) }).to_string().contains("/x/a.txt"));
    }

    #[test]
    fn a_long_stretch_is_cut_at_spaces() {
        let m = meeting("a", 0.0, vec![said("them", &words(300), 1.0)]);
        let old = imported(&format!("Them: {}", words(300)));
        for all in [lines(&m, Reader::Page), lines(&old, Reader::Page)] {
            assert_eq!(all.len(), 4);
            assert!(all.iter().all(|l| l.label == "Them" && l.text.chars().count() <= 400 && l.text.starts_with("word") && l.text.ends_with("word")));
            assert_eq!(all.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join(" "), words(300));
        }
        // No space to cut at.
        let lengths: Vec<usize> = lines(&imported(&"あ".repeat(900)), Reader::Page).iter().map(|l| l.text.chars().count()).collect();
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

    /// Ayşe, whose name is a guess, and somebody without a name.
    fn with_people() -> Meeting {
        let them = |speaker, text: &str, from: f64| Segment { speaker, from: Some(from), to: Some(from + 4000.0), one_voice: speaker.is_some(), ..said("them", text, 1.0) };
        let mut m = meeting("a", 1.0, vec![them(Some(0), "Hello", 0.0), them(Some(0), "everybody", 5000.0), them(Some(1), "Hi", 10_000.0), them(None, "Yes", 15_000.0), said("you", "Fine", 1.0)]);
        m.people = vec![Person { name: Some("Ayşe".into()), ..Default::default() }, Person { speaker: 1, ..Default::default() }];
        m
    }

    #[test]
    fn a_line_says_who_of_the_people_it_is_and_whether_that_is_a_name() {
        let m = with_people();
        let all = lines(&m, Reader::Page);
        let told: Vec<_> = all.iter().map(|l| (l.label.as_str(), l.is_name, l.speaker, l.seg, l.last_seg)).collect();
        assert_eq!(told, [("Ayşe?", true, Some(0), Some(0), Some(1)), ("Speaker 2", false, Some(1), Some(2), Some(2)), ("Them", false, None, Some(3), Some(3)), ("You", false, None, Some(4), Some(4))]);
        assert_eq!(view(&m)["lines"][0]["isName"], true);
        // A question cites a line by the number that the page has for it.
        let for_a_model = lines(&m, Reader::Model);
        assert_eq!((for_a_model[0].label.as_str(), for_a_model.len()), ("Ayşe", all.len()));
        assert!(for_a_model.iter().zip(&all).all(|(a, b)| (a.n, a.seg, &a.text) == (b.n, b.seg, &b.text)));
        // The number of an engine that hears both sides as one is none of the people.
        let deepgram = meeting("b", 0.0, vec![Segment { text: "hi".into(), speaker: Some(1), ..Default::default() }]);
        assert_eq!((lines(&deepgram, Reader::Page)[0].label.as_str(), lines(&deepgram, Reader::Page)[0].speaker), ("Speaker 2", None));
    }

    #[test]
    fn an_opened_meeting_has_its_people_with_what_to_hear_of_them() {
        let v = view(&with_people());
        let clip = |from: f64| json!({ "from": from, "to": from + 4000.0 });
        assert_eq!(v["people"], json!([
            { "speaker": 0, "name": "Ayşe", "confirmed": false, "remembered": false, "offered": [], "clips": [clip(0.0), clip(5000.0)] },
            { "speaker": 1, "name": null, "confirmed": false, "remembered": false, "offered": [], "clips": [clip(10_000.0)] },
        ]));
        assert_eq!(view(&meeting("b", 0.0, vec![]))["people"], json!([]));
    }

    /// What was said at a place, found as the page does it (`lineOf` in src/lib/player.ts).
    pub(crate) fn words_at(m: &Meeting, place: &Place) -> String {
        let all = lines(m, Reader::Page);
        let has = |part: &&Part| part.from.zip(part.to).is_some_and(|(from, to)| Some(from) == place.from || (Some(from) < place.from && place.from < Some(to)));
        let parts = all.iter().filter(|line| (line.label == "You") == place.you).flat_map(|line| &line.parts).filter(has);
        parts.max_by(|a, b| a.from.unwrap().total_cmp(&b.from.unwrap())).map_or(String::new(), |part| m.transcript[part.seg].text.clone())
    }

    #[test]
    fn a_name_that_a_saved_voice_has_suggested_is_open_as_any_other_guess() {
        let person = |name: &str, confirmed: bool, saved: Option<&str>| Person { name: Some(name.into()), confirmed, person_id: saved.map(String::from), ..Default::default() };
        let in_report = |names: &[&str], people: Vec<Person>| {
            let reported = Some(crate::meetings::Reported { names: names.iter().map(|name| name.to_string()).collect(), guests: vec![], print: String::new() });
            let summary = Some(json!({ "overview": "Plan" }));
            open_names(&Meeting { summary, reported, people, ..Default::default() }).into_iter().map(String::from).collect::<Vec<_>>()
        };
        // A saved voice only suggests a name, until the user says yes.
        assert_eq!(in_report(&["Ayşe", "Elif"], vec![person("Ayşe", true, None), person("Elif", false, Some("1"))]), ["Elif"]);
        assert_eq!(in_report(&["Elif"], vec![person("Elif", true, Some("1"))]), [""; 0]);
        // One that came after the report is not in it.
        assert_eq!(in_report(&["Ayşe"], vec![person("Ayşe", true, None), person("Elif", false, Some("1"))]), [""; 0]);
        // The saved person got another name, which an open guess follows, or was forgotten. The report has the old one.
        assert_eq!(in_report(&["Elif"], vec![person("Elif Kaya", false, Some("1"))]), ["Elif"]);
        assert_eq!(in_report(&["Elif"], vec![Person { offered: vec!["1".into(), "2".into()], ..Default::default() }]), ["Elif"]);
        // Nobody can tell which i a capital I is.
        assert_eq!(in_report(&["ışık"], vec![person("Işık", true, None)]), [""; 0]);
        // A second voice that is taken for somebody who is certainly there.
        assert_eq!(in_report(&["Ayşe"], vec![person("Ayşe", true, Some("1")), person("Ayşe", false, Some("1"))]), [""; 0]);
    }

    #[test]
    fn the_evidence_of_a_report_reaches_the_page_only_when_it_fits_its_texts() {
        let place = json!({ "n": 0, "seg": 0, "from": 0.0, "you": false });
        let proof = json!({ "places": [place], "unsure": true });
        let summary = json!({
            "overview": "Plan", "decisions": ["Taşınıyoruz", "Kapanıyor"], "actionItems": ["You: ara"], "owners": ["You"],
            "evidence": { "keyPoints": [], "decisions": [proof, null], "actionItems": [null], "nextSteps": [], "followUpQuestions": [], "topics": [] }
        });
        let told = |summary: &Value| {
            let report = view(&Meeting { summary: Some(summary.clone()), ..with_people() })["summary"].take();
            (report["evidence"].clone(), report["owners"].clone())
        };
        assert_eq!(told(&summary), (summary["evidence"].clone(), json!(["You"])));
        // From before it, or with texts that somebody else has changed since: then nothing is said about sources.
        for (path, value) in [("/evidence", Value::Null), ("/decisions", json!(["Taşınıyoruz"])), ("/evidence/decisions/0", json!({ "places": "x" })), ("/evidence/topics", Value::Null)] {
            let mut other = summary.clone();
            *other.pointer_mut(path).unwrap() = value;
            assert_eq!(told(&other).0, Value::Null, "{path}");
        }
        let mut other = summary.clone();
        other["actionItems"] = json!(["You: ara", "Ayşe: yaz"]);
        assert_eq!(told(&other), (Value::Null, Value::Null));
    }

    #[test]
    fn a_task_of_the_user_is_found_as_the_page_shows_it() {
        let m = Meeting { summary: Some(json!({ "actionItems": ["Ayşe: teklifi yaz", "You: sözleşmeyi imzala"], "owners": ["Ayşe", "You"], "language": "tr" })), ..with_people() };
        let snippet = |m: &Meeting| crate::i18n::in_language("tr", || find(std::slice::from_ref(m), "sözleşme")[0]["snippet"].as_array().unwrap().iter().map(|part| part["text"].as_str().unwrap()).collect::<String>());
        assert_eq!(snippet(&m), "Siz: sözleşmeyi imzala");
        // One from before the owners stays as it was written.
        let mut old = m.clone();
        old.summary.as_mut().unwrap().as_object_mut().unwrap().remove("owners");
        assert_eq!(snippet(&old), "You: sözleşmeyi imzala");
        let voice = Meeting { summary: Some(json!({ "decisions": ["Speaker 2 sözleşmeyi imzalayacak"], "language": "tr" })), ..with_people() };
        assert_eq!(snippet(&voice), "Konuşmacı 2 sözleşmeyi imzalayacak");
    }

    #[test]
    fn the_page_hears_when_a_report_is_behind_the_meeting() {
        let mut m = with_people();
        let told = |m: &Meeting| view(m)["reportOutdated"] == true;
        assert!(!told(&m), "without a report");
        m.summary = Some(json!({ "overview": "Ayşe'nin planı" }));
        assert!(told(&m), "one from before this was kept knows nobody");
        assert!(!told(&Meeting { people: vec![Person::default()], ..m.clone() }), "and one person without a name changes nothing");
        assert!(!told(&Meeting { people: vec![], ..m.clone() }));
        m.reported = Some(reported(&m, &["Ayşe"]));
        assert!(!told(&m));
        // Confirming changes nothing in what the report says.
        m.people[0].confirmed = true;
        assert!(!told(&m));
        m.people[1].name = Some("Mehmet".into());
        assert!(told(&m), "the report does not know this one");
        m.summary = None;
        assert!(!told(&m));
    }

    fn reported(m: &Meeting, names: &[&str]) -> crate::meetings::Reported {
        crate::meetings::Reported { names: names.iter().map(|name| name.to_string()).collect(), guests: vec![], print: print_of(m.text(Reader::Model).as_bytes()) }
    }

    #[test]
    fn a_name_in_the_report_is_open_until_somebody_certainly_has_it() {
        let mut m = Meeting { summary: Some(json!({ "overview": "Ayşe'nin planı" })), ..with_people() };
        let told = |m: &Meeting| view(m)["openNames"].clone();
        assert_eq!(told(&m), json!([]), "of a report from before this nobody knows");
        m.reported = Some(reported(&m, &["Ayşe", "Mehmet"]));
        m.people[1] = Person { speaker: 1, name: Some("Mehmet".into()), confirmed: true, ..Default::default() };
        assert_eq!(told(&m), json!(["Ayşe"]), "a guess");
        let with = |name: Option<&str>, confirmed| {
            let mut m = m.clone();
            (m.people[0].name, m.people[0].confirmed) = (name.map(String::from), confirmed);
            told(&m)
        };
        assert_eq!(with(Some("Ayşe"), true), json!([]));
        assert_eq!(with(Some("ayşe"), true), json!([]), "it is the same name");
        // The report still says it.
        assert_eq!(with(None, false), json!(["Ayşe"]), "the user has said no");
        assert_eq!(with(Some("Elif"), true), json!(["Ayşe"]));
        let gone = Meeting { people: vec![m.people[1].clone()], ..m.clone() };
        assert_eq!(told(&gone), json!(["Ayşe"]), "all lines went to somebody else");
        assert_eq!(told(&Meeting { summary: None, ..m.clone() }), json!([]));
        // Two voices that are taken for the same person.
        let two = Meeting { reported: Some(reported(&m, &["Ayşe", "Elif", "ayşe"])), ..m.clone() };
        assert_eq!(told(&two), json!(["Ayşe", "Elif"]), "each name once");
        // The request has a name without the signs that could end a quotation, and so has the report.
        m.people[0] = Person { name: Some("Ayşe \"Ayş\" Işık".into()), confirmed: true, ..Default::default() };
        m.reported = Some(reported(&m, &["Ayşe Ayş Işık"]));
        assert_eq!(told(&m), json!([]));
    }

    #[test]
    fn names_that_the_user_has_given_are_offered_again() {
        let person = |name: &str, confirmed| Person { name: Some(name.into()), confirmed, ..Default::default() };
        let held = |id: &str, start: f64, people: Vec<Person>| Meeting { people, ..meeting(id, start, vec![]) };
        let all = [
            held("old", 1.0, vec![person("AYŞE", true), person("Zeynep", true)]),
            held("new", 3.0, vec![person("Mehmet", true), Person::default(), person("Elif", false)]),
            held("between", 2.0, vec![person("Ayşe", true), person("Ayse", true)]),
        ];
        assert_eq!(names_given(&all), ["Mehmet", "Ayşe", "Ayse", "Zeynep"], "a guess is nobody's word");
        assert!(names_given(&[]).is_empty());
    }

    #[test]
    fn a_search_result_points_to_the_segment_with_the_word() {
        let place = |m: &Meeting, query: &str| find(&[m.clone()], query)[0]["place"].clone();
        let m = with_people();
        assert_eq!(place(&m, "hello"), json!({ "n": 0, "seg": 0, "from": 0.0, "you": false }));
        assert_eq!(place(&m, "everybody"), json!({ "n": 0, "seg": 1, "from": 5000.0, "you": false }), "in the middle of a line");
        assert_eq!(place(&m, "fine"), json!({ "n": 3, "seg": 4, "from": null, "you": true }));
        // A long segment has two lines, and the word is in the second one.
        let long = Segment { from: Some(10_000.0), to: Some(38_000.0), ..said("them", &format!("{} needle", words(140)), 1.0) };
        let m = meeting("a", 0.0, vec![long]);
        assert_eq!((place(&m, "needle")["seg"].clone(), &place(&m, "needle")["from"]), (json!(0), &json!(lines(&m, Reader::Page)[1].from)));
        assert_eq!(place(&imported("Them: hi\nYou: hello"), "hello"), json!({ "n": 1, "seg": null, "from": null, "you": true }));
    }

    #[test]
    fn a_line_says_where_each_of_its_parts_was_heard() {
        let v = view(&with_people());
        assert_eq!(v["lines"][0]["parts"], json!([{ "seg": 0, "from": 0.0, "to": 4000.0 }, { "seg": 1, "from": 5000.0, "to": 9000.0 }]));
        assert_eq!(v["lines"][3]["parts"], json!([{ "seg": 4, "from": null, "to": null }]));
        // The two parts of a long segment lie side by side, up to its end.
        let long = Segment { from: Some(10_000.0), to: Some(38_000.0), ..said("them", &words(140), 1.0) };
        let all = lines(&meeting("a", 0.0, vec![long]), Reader::Page);
        assert_eq!((all[0].parts[0].to, all[1].parts[0].to), (all[1].from, Some(38_000.0)));
        assert_eq!(view(&imported("Them: hi"))["lines"][0]["parts"], json!([]));
    }

    /// What a hit says of the people whose names were found, with the marked letters in brackets.
    fn who_was_found(hit: &Value) -> String {
        let part = |part: &Value| if part["mark"] == true { format!("[{}]", part["text"].as_str().unwrap()) } else { part["text"].as_str().unwrap().into() };
        hit["who"].as_array().unwrap().iter().map(part).collect()
    }

    #[test]
    fn a_meeting_is_found_by_the_name_of_somebody_who_spoke_in_it() {
        let mut m = Meeting { language: "tr".into(), ..with_people() };
        let hit = |m: &Meeting, query: &str| find(&[m.clone()], query).pop();
        // Once for the meeting, although she has two sentences, and as the page shows a guess.
        for query in ["Ayşe", "ayse", "Ayşe'nin", "ay"] {
            let hit = hit(&m, query).unwrap_or_else(|| panic!("{query}"));
            assert_eq!((hit["place"].clone(), hit["snippet"].clone()), (Value::Null, json!([])), "{query}");
            assert_eq!(who_was_found(&hit), if query == "ay" { "[Ay]şe?" } else { "[Ayşe]?" });
        }
        // With a word that was said, the hit has both.
        let both = hit(&m, "ayşe everybody").unwrap();
        assert_eq!((both["place"]["seg"].clone(), plain(&both), who_was_found(&both).as_str()), (json!(1), "Hello everybody".into(), "[Ayşe]?"));
        assert_eq!(who_was_found(&hit(&m, "everybody").unwrap()), "", "nobody asked for her");
        (m.people[0].confirmed, m.people[1].name) = (true, Some("Mehmet".into()));
        assert_eq!(who_was_found(&hit(&m, "ayşe mehmet").unwrap()), "[Ayşe], [Mehmet]?");
        assert_eq!(who_was_found(&hit(&m, "mehmet").unwrap()), "[Mehmet]?");
        // The words that the transcript has for people without a name are no names.
        m.people[1].name = None;
        for query in ["them", "you", "speaker", "fatma"] {
            assert!(hit(&m, query).is_none(), "{query}");
        }
    }

    #[test]
    fn a_meeting_without_segments_is_read_from_its_text() {
        let old = imported("Them: hi\nYou: hello");
        assert_eq!(lines(&old, Reader::Page).len(), 2);
        assert_eq!(labels_and_texts(&old), pairs(&[("Them", "hi"), ("You", "hello")]));
        assert_eq!(lines(&old, Reader::Page)[1].at, 7.0);
        let other = imported("Speaker 12: hey\r\n\r\nNote: not a speaker\nUnknowable: no\nUnknown: hm\n");
        assert_eq!(labels_and_texts(&other), pairs(&[("Speaker 12", "hey"), ("", "Note: not a speaker"), ("", "Unknowable: no"), ("Unknown", "hm")]));
        assert_eq!(labels_and_texts(&imported("just some words")), pairs(&[("", "just some words")]));
        assert!(lines(&imported(""), Reader::Page).is_empty());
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
        find(&all(), query).into_iter().map(|h| (h["id"].as_str().unwrap().to_string(), h["place"]["n"].clone())).collect()
    }

    fn expected(list: &[(&str, Value)]) -> Vec<(String, Value)> {
        list.iter().map(|(id, line)| (id.to_string(), line.clone())).collect()
    }

    #[test]
    fn every_word_must_be_somewhere_in_the_meeting_and_the_last_may_be_unfinished() {
        let all = all();
        assert_eq!(find(&all[..1], "pric")[0]["place"]["n"], 3);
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
        let snippet = plain(&find(&[m], "needle")[0]);
        assert!(snippet.contains("needle") && snippet.chars().count() <= 160 && !snippet.contains("Hello"));
        assert_eq!(plain(&find(&all(), "friday")[0]), "Send the offer on Friday");
        assert_eq!(find(&all(), "review")[0]["snippet"], json!([{ "text": "Pricing ", "mark": false }, { "text": "review", "mark": true }]));
    }

    /// A Turkish meeting in which the other side said these things.
    fn turkish(id: &str, start: f64, lines: &[&str]) -> Meeting {
        let transcript = lines.iter().enumerate().map(|(i, text)| said(["them", "you"][i % 2], text, i as f64)).collect();
        Meeting { language: "tr".into(), ..meeting(id, start, transcript) }
    }

    #[test]
    fn turkish_words_are_found_with_their_endings_and_marked() {
        let m = turkish("a", 1.0, &["Merhaba", "Kitabı ve yeni ürünlerimizi Şubat'ta tanıttık"]);
        for (query, marked) in [("ürün", "ürün"), ("urun", "ürün"), ("kitap", "Kitabı"), ("şubat", "Şubat"), ("yeniler", "yeni")] {
            let hits = find(&[m.clone()], query);
            assert_eq!(hits.len(), 1, "{query}");
            let parts = hits[0]["snippet"].as_array().unwrap();
            let on: Vec<&str> = parts.iter().filter(|p| p["mark"] == true).map(|p| p["text"].as_str().unwrap()).collect();
            assert_eq!((hits[0]["place"]["n"].as_u64(), on), (Some(1), vec![marked]), "{query}");
            assert_eq!(plain(&hits[0]), "Kitabı ve yeni ürünlerimizi Şubat'ta tanıttık");
        }
        assert!(find(&[m], "karar").is_empty());
    }

    #[test]
    fn the_word_as_it_was_typed_comes_before_other_words() {
        let order = |meetings: &[Meeting], query: &str| find(meetings, query).iter().map(|h| h["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        let all = [
            turkish("form", 1.0, &["Kullanımda sorun yok"]),
            turkish("word", 2.0, &["Bu kullanım uzun"]),
            turkish("ascii", 3.0, &["kullanim notlari"]),
            turkish("alike", 4.0, &["Kullanıcı sayısı arttı"]),
        ];
        assert_eq!(order(&all, "kullanım"), ["word", "form", "ascii", "alike"]);
        // Without Turkish letters the one in the same letters comes first, then the others from the newest on.
        assert_eq!(order(&all, "kullanim"), ["ascii", "word", "form", "alike"]);
        // Every word of the query counts, and the worst one decides.
        assert_eq!(order(&[turkish("a", 1.0, &["Toplantı bütçesi"]), turkish("b", 2.0, &["Toplantı butcesi"])], "bütçe toplantı"), ["a", "b"]);
        // In other languages words with the same beginning are equal and stay from the newest on.
        let english = [meeting("schedule", 1.0, vec![said("them", "The schedule", 1.0)]), meeting("scheduling", 2.0, vec![said("them", "The scheduling", 1.0)])];
        assert_eq!(order(&english, "schedule"), ["scheduling", "schedule"]);
    }

    #[test]
    fn while_a_word_is_typed_the_newest_meeting_comes_first() {
        let order = |meetings: &[Meeting], query: &str| find(meetings, query).iter().map(|h| h["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        let all = [meeting("old, English", 1.0, vec![said("them", "The product is ready", 1.0)]), turkish("new, Turkish", 2.0, &["Proje bitti"])];
        assert_eq!(order(&all, "pro"), ["new, Turkish", "old, English"]);
        assert_eq!(order(&all, "product"), ["old, English"]);
    }

    #[test]
    fn turkish_endings_count_in_turkish_texts_only() {
        // "now" is the last word, which may be unfinished, so the first one has to fit as it is.
        let found = |m: Meeting, query: &str| find(&[Meeting { title: "now".into(), ..m }], &format!("{query} now")).len();
        let english = meeting("a", 1.0, vec![said("them", "We have time, and ürünler", 1.0)]);
        assert_eq!([found(english.clone(), "tim"), found(english.clone(), "ürün"), found(english.clone(), "time")], [0, 0, 1]);
        assert_eq!([found(turkish("b", 1.0, &["Yeni ürünler"]), "ürün"), found(turkish("b", 1.0, &["Yeni ürünler"]), "urun")], [1, 1]);
        // The report says which language it is in.
        let with_report = |m: &Meeting, overview: &str, language: &str| Meeting { summary: Some(json!({ "overview": overview, "language": language })), ..m.clone() };
        assert_eq!(found(with_report(&english, "Yeni siparişler ve kitabı", "tr"), "kitap"), 1);
        assert_eq!(found(with_report(&english, "Yeni siparişler ve kitabı", "en"), "kitap"), 0);
        assert_eq!(found(with_report(&turkish("b", 1.0, &["Merhaba"]), "We have time", "en"), "tim"), 0);
    }

    #[test]
    fn the_best_line_is_shown() {
        let line = |m: &Meeting, query: &str| find(&[m.clone()], query)[0]["place"]["n"].clone();
        let m = turkish("a", 1.0, &["Bir işaret koyalım", "İyi olur", "Bu işler yarına kalsın", "İş bitti"]);
        assert_eq!(line(&m, "iş"), 2);
        assert_eq!(line(&m, "işa"), 0);
        // The title holds the word itself, the transcript only one that starts like it.
        let titled = Meeting { title: "Aylık kullanım".into(), ..turkish("b", 1.0, &["Kullanıcı sayısı"]) };
        assert_eq!(line(&titled, "kullanım"), Value::Null);
        assert_eq!(line(&Meeting { title: "Kullanıcı sayısı".into(), ..turkish("c", 1.0, &["Kullanım arttı"]) }, "kullanım"), 0);
    }

    /// The snippet of a hit without its marks.
    fn plain(hit: &Value) -> String {
        hit["snippet"].as_array().unwrap().iter().map(|part| part["text"].as_str().unwrap()).collect()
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
        assert_eq!(v["lines"], json!([{ "n": 0, "seg": null, "lastSeg": null, "label": "Them", "isName": false, "speaker": null, "text": "hi", "at": 0.0, "from": null, "parts": [] }]));
        assert_eq!(find(&[old], "hi")[0]["place"]["n"], 0);
    }

    #[test]
    fn a_report_counts_only_when_it_has_text_and_opens_with_every_section() {
        let mut m = meeting("a", 1.0, vec![]);
        m.language = "tr".into();
        m.summary = Some(json!({ "title": "", "overview": "", "keyPoints": [], "generatedAt": 5, "language": "en" }));
        assert_eq!((item(&m)["hasReport"].clone(), view(&m)["summary"].clone()), (json!(false), Value::Null));
        m.summary = Some(json!({ "decisions": ["Ship it"] }));
        m.local_only = Some(true);
        m.reminded = vec![0, 2];
        let v = view(&m);
        assert_eq!(v["reminded"], json!([0, 2]));
        assert_eq!((v["hasReport"].clone(), v["localOnly"].clone(), v["feedback"].clone()), (json!(true), json!(true), Value::Null));
        assert_eq!(v["summary"], json!({ "title": "", "overview": "", "keyPoints": [], "decisions": ["Ship it"], "actionItems": [], "nextSteps": [], "followUpQuestions": [], "topics": [], "generatedAt": 0.0, "language": "tr", "evidence": null, "owners": null }));
        // Only one that was cut off has a word about it.
        m.summary = Some(json!({ "decisions": ["Ship it"], "cut": true }));
        assert_eq!(view(&m)["summary"]["cut"], true);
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
        assert_eq!(plain(&find(&[m.clone()], "numbers")[0]), "Clear; Add numbers");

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
        const VOCABULARY: [&str; 12] = ["toplantı", "fiyat", "schedule", "müşteri", "the", "budget", "İstanbul", "teklif", "and", "release", "hafta", "about"];
        const ENDINGS: [&str; 30] = [
            "", "", "", "", "lar", "ler", "ları", "leri", "da", "de", "dan", "den", "a", "e", "ı", "i", "ya", "ye", "yı", "yi", "nın", "nin", "sı", "si", "mız", "miz",
            "larda", "lerde", "lik", "la",
        ];
        let meetings: Vec<Meeting> = (0..200)
            .map(|i| {
                let (mut segments, mut chars, mut k) = (vec![], 0, i);
                while chars < 54_000 {
                    let word = |k: usize| format!("{}{}", VOCABULARY[(k + k / 11) % VOCABULARY.len()], ENDINGS[(k * 13 + k / 7) % ENDINGS.len()]);
                    let text = (0..9).map(|_| { k += 7; word(k) }).collect::<Vec<_>>().join(" ");
                    chars += text.chars().count() + 1;
                    let n = segments.len();
                    let from = n as f64 * 4000.0;
                    let speaker = (n % 3 != 0).then_some((n / 6 % 4) as i64);
                    segments.push(Segment { speaker, from: Some(from), to: Some(from + 3500.0), ..said(if speaker.is_none() { "you" } else { "them" }, &text, n as f64) });
                }
                let named = |(speaker, name): (usize, &str)| Person { speaker: speaker as i64, name: Some(name.into()), ..Default::default() };
                let people = ["Ayşe Yılmaz", "Mehmet", "Elif Şahin", "Ali"].into_iter().enumerate().map(named).collect();
                Meeting { language: "tr".into(), people, ..meeting(&format!("m{i}"), i as f64, segments) }
            })
            .collect();
        // Not there at all, in the text only without its letters, and as the user begins to type.
        for query in ["zzzz", "budget zzzz", "budget release", "musteriler", "toplantı fiyatı teklifi", "t", "ayşe", "ayşe bütçe"] {
            let started = std::time::Instant::now();
            let hits = find(&meetings, query).len();
            println!("SEARCH_SPEED {query:?}: {hits} hits in {:?}", started.elapsed());
        }
        let lines: Vec<Line> = meetings.iter().flat_map(|m| lines(m, Reader::Page)).collect();
        let texts: Vec<(&str, bool)> = lines.iter().map(|l| (l.text.as_str(), true)).collect();
        let started = std::time::Instant::now();
        let found = crate::search::rank("Geçen hafta müşteriyle yaptığımız toplantıda ürünlerin fiyatı ve teklif için ne karar verdik?", &texts).len();
        println!("SEARCH_SPEED a question: {found} of {} lines in {:?}", texts.len(), started.elapsed());
    }
}
