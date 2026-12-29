//! Where the points of a report come from. The model gets the transcript in numbered lines and ends each point with the
//! numbers of the lines it is from, like [12]. Such a mark is taken out of the text here, and its lines become places in the
//! recording. A model can also name a line that says something else, so the words of a point are looked for at its places.
//! That goes by the words alone, on this computer: no model is asked.

#[cfg(test)]
mod pairs;
mod spoken_numbers;
#[cfg(test)]
mod tests;

use crate::archive::{Line, Place};
use crate::meeting_questions::best_place;
use crate::reports::SECTIONS;
use crate::search::Telling;
use regex::{Captures, Regex};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use spoken_numbers::numbers;
use std::cmp::Reverse;
use std::collections::HashSet;
use std::ops::{Range, RangeInclusive};
use std::sync::LazyLock;

const MAX_PLACES: usize = 3;
/// What is said so close to a line can belong to it, in ms.
const NEAR: f64 = 20_000.0;
/// In a meeting whose lines have no times, so many lines to each side.
const NEAR_LINES: usize = 2;
/// "[2027]" is a year, unless a line has that number.
const YEARS: RangeInclusive<usize> = 1900..=2100;

/// Words that are in every meeting and say nothing about what a point is from, beside FILLERS of search.rs. The Turkish ones
/// stand for all their forms. Numbers are compared as numbers (spoken_numbers.rs).
const COMMON_TURKISH: &str = "
    yap et ol şey kendi gerek gerekiyor lazım evet hayır tamam yani işte hani şimdi bence belki zaten sadece ama fakat ancak çünkü eğer
    diye diyelim diyorum diyoruz dedim dedik olarak olan olur olabilir olsun göre değil galiba herhalde aslında falan filan mesela biraz
    hep hemen artık hiç herkes hepsi hepimiz tüm bütün bazı birkaç birçok aynı aynen böyle şöyle öyle burada orada şurada
    ben beni bana benim bende sen seni sana senin sende bizi bize bizim sizi size sizin ondan ona onda bunun buna bundan bunda şu şunu şuna
    iyi güzel bey hanım arkadaş merhaba teşekkür
    iki üç dört beş altı yedi sekiz dokuz on yirmi otuz kırk elli altmış yetmiş seksen doksan yüz bin";
const COMMON_ENGLISH: &str = "
    i me my mine you your yours it its we us our is am had not no yes ok okay so just let lets s t ll re ve m d going go gone get got gonna
    want wants need needs there here then than as at an if but because too also very well really know mean like one on can may might must
    shall now up out all any some more only thing things hello hi thanks thank";

/// What stands behind a point of a report.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Proof {
    /// One to three, in the order of the meeting.
    pub places: Vec<Place>,
    /// Nothing of the point is heard at any of them.
    pub unsure: bool,
}

/// What a stored report has beside its texts: the evidence of every list, and who does its tasks. Null where there is none, as in
/// a report from before it, and where it does not fit the texts, which can come from another computer.
pub fn stored(report: &Value) -> (Value, Value) {
    let texts = |section: &str| report[section].as_array().map_or(0, |list| list.iter().filter(|text| text.is_string()).count());
    let fits = |section: &str| Vec::<Option<Proof>>::deserialize(&report["evidence"][section]).is_ok_and(|proofs| proofs.len() == texts(section));
    let owners = Vec::<Option<String>>::deserialize(&report["owners"]).is_ok_and(|owners| owners.len() == texts("actionItems"));
    let or_null = |field: &str, fits: bool| if fits { report[field].clone() } else { Value::Null };
    (or_null("evidence", SECTIONS[2..].iter().all(|(section, _)| fits(section))), or_null("owners", owners))
}

/// The report without them and without the note that it is not whole, as the account has always got it.
pub fn texts_only(report: &Value) -> Value {
    let mut texts = report.clone();
    if let Some(fields) = texts.as_object_mut() {
        fields.retain(|field, _| !["evidence", "owners", "cut"].contains(&field.as_str()));
    }
    texts
}

/// Whether two reports say the same, whatever else they have.
pub fn same_texts(a: &Value, b: &Value) -> bool {
    SECTIONS.iter().all(|(section, _)| a[*section] == b[*section])
}

/// What joins two marks: "[12] ve [13]".
const JOINED: &str = r"\s*(?:,\s*(?:ve|and)|[,;、，&–—-]|ve|and|ile)\s*";
/// A mark as models write it: [12], [12, 14-16], **[12]**, `[12]`, ([12]), 【12】, [satır 12]. The group `round` is one in round
/// brackets alone: (line 12), (12. satır). "(12)" and "[Ek 3]" are none.
static MARK: LazyLock<Regex> = LazyLock::new(|| {
    let word = r"(?:(?:sat[ıi]r|kaynak)[a-zçğıöşü]*|lines?|sources?|bkz\.?|see)\s*:?\s*";
    let number = format!(r"(?:{word})?[#L]?[0-9]{{1,4}}\.?");
    let list = format!(r"{number}(?:(?:\s*(?:[,;、，&–—-]|\.\.+|ve|and|ile)\s*|\s+){number})*");
    let square = format!(r"[\[【［]\s*{list}(?:\s*{word})?\s*[\]】］]");
    let bare = format!(r"(?:[(（]\s*(?:{word})?{square}(?:(?:{JOINED}|\s*){square})*\s*[)）]|{square})");
    let marked = format!(r"(?:\*\*|`+){bare}(?:(?:{JOINED}|\s*){bare})*(?:\*\*|`+)");
    let round = format!(r"[(（]\s*(?:{word}{list}|(?:[0-9]{{1,4}}\.?(?:{JOINED}|\s+))*[0-9]{{1,4}}\.\s*sat[ıi]r[a-zçğıöşü]*)\s*[)）]");
    Regex::new(&format!(r"(?i)[ \t]*(?:{marked}|{bare}|(?P<round>{round}(?:{JOINED}{round})*))")).unwrap()
});

/// The numbers of the lines that a mark names, without those that no line has. None when it is no mark but a year.
fn named(mark: &str, lines: usize) -> Option<Vec<usize>> {
    static NUMBERS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)([0-9]+)\.?(?:\s*(?:[–—-]|\.\.+)\s*[#L]?([0-9]+))?").unwrap());
    let (mut written, mut named) = (vec![], vec![]);
    for range in NUMBERS.captures_iter(mark) {
        // Four digits at most.
        let number = |digits: &str| digits.parse::<usize>().unwrap_or(0);
        let first = number(&range[1]);
        let last = range.get(2).map_or(first, |last| number(last.as_str()));
        written.extend([first, last]);
        named.extend(first.min(last).max(1)..=first.max(last).min(lines));
    }
    (!named.is_empty() || !written.iter().all(|n| YEARS.contains(n))).then_some(named)
}

/// Puts something else in the place of each mark: what `put` makes of the mark and of the lines that it names. Those can be
/// none, when no line has its number. "(satır 40)" can also be about the lines of a table, so it is a mark only at an end of
/// what is said, and only where no real one is on the same line.
fn each_mark(text: &str, lines: usize, mut put: impl FnMut(&str, &[usize]) -> String) -> String {
    // "Kaynak: [12]", when these words say no more than the mark.
    static LABEL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)(?P<before>^[\s*•–—-]*|[.!?;…]\s+|\s[–—-]\s+)(?:(?:kaynak(?:lar)?|sat[ıi]r(?:lar)?|sources?|lines?)\s*:|(?:bkz\.?|see)\s*:?)$|\sbkz\.?:?$").unwrap()
    });
    static JOINS: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!("(?i)^{JOINED}$")).unwrap());
    let in_line = |line: &str| {
        let is_round = |mark: &Captures| mark.name("round").is_some();
        let has_real = || MARK.captures_iter(line).any(|mark| !is_round(&mark) && named(&mark[0], lines).is_some());
        let at_an_end = |mark: Range<usize>| {
            let says = |text: &str| text.contains(char::is_alphanumeric);
            let (before, after) = (line[..mark.start].trim_end(), &line[mark.end..]);
            !says(before) || before.ends_with(['.', '!', '?', '…']) || !says(after) || after.starts_with(['.', '!', '?', ';', '…'])
        };
        // `gone`: the mark before this one, and with it the word that joins the two.
        let (mut out, mut end, mut gone) = (String::new(), 0, false);
        for mark in MARK.captures_iter(line) {
            let at = mark.get(0).unwrap().range();
            let Some(named) = named(&mark[0], lines).filter(|_| !is_round(&mark) || (at_an_end(at.clone()) && !has_real())) else { continue };
            let (between, instead) = (&line[end..at.start], put(&mark[0], &named));
            if !(end > 0 && (gone || instead.is_empty()) && JOINS.is_match(between)) {
                out += between;
            }
            gone = instead.is_empty();
            if gone {
                out = LABEL.replace(&out, "$before").into_owned();
            }
            out += &instead;
            end = at.end;
        }
        out + &line[end..]
    };
    text.split_inclusive('\n').map(in_line).collect()
}

/// A text without its marks, and the numbers of the lines they name, out of so many.
pub fn take(text: &str, lines: usize) -> (String, Vec<usize>) {
    static LEFT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(?:[:,.;–—-]+\s+)?|[\s,;:–—-]+$").unwrap());
    let (mut cited, mut marks) = (vec![], 0);
    let left = each_mark(text, lines, |_, named| {
        marks += 1;
        for n in named {
            if !cited.contains(n) {
                cited.push(*n);
            }
        }
        String::new()
    });
    // What stood between a mark and the text goes with it.
    if marks == 0 { (text.to_string(), cited) } else { (LEFT.replace_all(&left, "").into_owned(), cited) }
}

/// The transcript as a request has it, each line with its number, from 1. What was said in square brackets gets round ones, so
/// that only the numbers of the app look like this.
pub fn numbered(lines: &[Line]) -> String {
    let round = |mark: &str, _: &[usize]| mark.replace(['[', '【', '［'], "(").replace([']', '】', '］'], ")");
    let row = |line: &Line| {
        let text = each_mark(&line.text.split_whitespace().collect::<Vec<_>>().join(" "), lines.len(), round);
        if line.label.is_empty() { format!("[{}] {text}", line.n + 1) } else { format!("[{}] {}: {text}", line.n + 1, line.label) }
    };
    lines.iter().map(row).collect::<Vec<_>>().join("\n")
}

/// The numbers that a request named, which are all that its answer can know: those before the lines of a transcript, or those
/// in notes on it.
pub fn known(request: &str, lines: usize) -> HashSet<usize> {
    take(request, lines).1.into_iter().collect()
}

/// The notes on a part of the transcript, or on other notes, without the numbers that the part does not have.
pub fn keep_known(notes: &str, part: &str, lines: usize) -> String {
    let known = known(part, lines);
    each_mark(notes, lines, |mark, named| {
        let mut named: Vec<usize> = named.iter().copied().filter(|n| known.contains(n)).collect();
        named.sort_unstable();
        named.dedup();
        let ranges = named.chunk_by(|a, b| a + 1 == *b).map(|run| if run.len() > 2 { format!("{}-{}", run[0], run[run.len() - 1]) } else { run.iter().map(usize::to_string).collect::<Vec<_>>().join(", ") });
        let ranges = ranges.collect::<Vec<_>>().join(", ");
        let space = &mark[..mark.len() - mark.trim_start().len()];
        if ranges.is_empty() { ranges } else { format!("{space}[{ranges}]") }
    })
}

/// What a point says, to be looked for in what was said.
struct Point {
    words: Telling,
    numbers: HashSet<u64>,
    turkish: bool,
}

impl Point {
    fn new(text: &str, turkish: bool) -> Point {
        Point { words: Telling::new(text, if turkish { COMMON_TURKISH } else { COMMON_ENGLISH }, turkish), numbers: numbers(text, turkish), turkish }
    }

    /// Whether it has nothing to look for.
    fn is_silent(&self) -> bool {
        self.words.is_empty() && self.numbers.is_empty()
    }

    /// How many of its words and numbers a text has.
    fn found_in(&mut self, text: &str) -> usize {
        self.words.found_in(text) + self.numbers.intersection(&numbers(text, self.turkish)).count()
    }
}

/// Whether a point has nothing that could be looked for: "Bunu yapalım".
pub fn is_silent(point: &str, turkish: bool) -> bool {
    Point::new(point, turkish).is_silent()
}

/// Whether any of the lines has something of the point: a word in any of its forms, a name or a number. A point with nothing
/// to look for is not doubted.
pub fn supports(point: &str, lines: &[&str], turkish: bool) -> bool {
    let mut point = Point::new(point, turkish);
    point.is_silent() || lines.iter().any(|line| point.found_in(line) > 0)
}

/// The lines around one, and itself: the one before and the one after, and all that are heard within NEAR of it.
fn near(lines: &[Line], i: usize) -> Range<usize> {
    let by_sound = lines[i].from.is_some();
    // From when to when, by one clock.
    let span = |line: &Line| match line.from {
        Some(from) => by_sound.then(|| (from, line.parts.iter().filter_map(|part| part.to).fold(from, f64::max))),
        None => (!by_sound && line.seg.is_some()).then_some((line.at, line.at)),
    };
    let here = span(&lines[i]);
    let belongs = |j: &usize| {
        let away = j.abs_diff(i);
        away == 1 || here.zip(span(&lines[*j])).map_or(away <= NEAR_LINES, |(here, there)| there.0 - here.1 <= NEAR && here.0 - there.1 <= NEAR)
    };
    let first = (0..i).rev().take_while(belongs).last().unwrap_or(i);
    let last = (i + 1..lines.len()).take_while(belongs).last().unwrap_or(i);
    first..last + 1
}

/// What stands behind a point that cites these numbers of `lines`, the whole meeting. None when it cites none. A page shows a
/// few places and not half a meeting: lines that follow each other are one place, at the line that has most of the point, and
/// of more than three places those with the most are taken. `same_language`: the report is in that of the meeting. Without
/// that the words can differ in every point, so nothing is unsure.
pub fn proof(point: &str, cited: &[usize], lines: &[Line], turkish: bool, same_language: bool) -> Option<Proof> {
    let mut cited: Vec<usize> = cited.iter().filter(|n| (1..=lines.len()).contains(n)).map(|n| n - 1).collect();
    cited.sort_unstable();
    // The name of who says it counts for the line itself. Close by, most people speak at some time.
    let said = |line: &Line| if line.is_name { format!("{}: {}", line.label, line.text) } else { line.text.clone() };
    let mut words = Point::new(point, turkish);
    let mut best: Vec<(usize, usize)> = vec![];
    let mut before = None;
    for i in cited {
        let found = words.found_in(&said(&lines[i]));
        match best.last_mut() {
            Some(last) if before.is_some_and(|before| i <= before + 1) => {
                if found > last.1 {
                    *last = (i, found);
                }
            }
            _ => best.push((i, found)),
        }
        before = Some(i);
    }
    best.sort_by_key(|(_, found)| Reverse(*found));
    best.truncate(MAX_PLACES);
    best.sort_unstable();
    let around = |i: usize| near(lines, i).map(|j| if j == i { said(&lines[j]) } else { lines[j].text.clone() }).collect::<Vec<_>>();
    let has_words = |&(i, found): &(usize, usize)| found > 0 || supports(point, &around(i).iter().map(String::as_str).collect::<Vec<_>>(), turkish);
    let places: Vec<Place> = best.iter().map(|(i, _)| best_place(&lines[*i], point, turkish)).collect();
    (!places.is_empty()).then(|| Proof { places, unsure: same_language && !best.iter().any(has_words) })
}
