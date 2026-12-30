//! Making text fit a model with a small context: how much room it takes, cutting it into parts, and shortening it.
//! It knows no app types.

use regex::Regex;
use std::sync::LazyLock;

/// Tokens of a model's context that stay free for the instructions and the reply.
pub const RESERVED_TOKENS: usize = 1500;

const CHARS_PER_TOKEN: usize = 3;
const GAP: &str = " … ";

/// Chinese, Japanese and Korean, their punctuation included: one token for each character.
fn is_dense(c: char) -> bool {
    matches!(c, '\u{1100}'..='\u{11ff}' | '\u{2e80}'..='\u{9fff}' | '\u{a960}'..='\u{a97f}' | '\u{ac00}'..='\u{d7ff}' | '\u{f900}'..='\u{faff}' | '\u{ff00}'..='\u{ffef}' | '\u{20000}'..='\u{3ffff}')
}

/// Characters by kind. Unlike tokens, sizes of neighbouring texts can be added up.
#[derive(Clone, Copy, Default)]
struct Size {
    dense: usize,
    other: usize,
}

impl Size {
    fn of(text: &str) -> Size {
        text.chars().fold(Size::default(), Size::with)
    }

    fn with(self, c: char) -> Size {
        if is_dense(c) {
            Size { dense: self.dense + 1, ..self }
        } else {
            Size { other: self.other + 1, ..self }
        }
    }

    fn plus(self, next: Size) -> Size {
        Size { dense: self.dense + next.dense, other: self.other + next.other }
    }

    fn tokens(self) -> usize {
        self.dense + self.other.div_ceil(CHARS_PER_TOKEN)
    }

    fn chars(self) -> usize {
        self.dense + self.other
    }
}

/// How many tokens a text takes, estimated on the safe side for most languages.
pub fn estimate_tokens(text: &str) -> usize {
    Size::of(text).tokens()
}

/// The sentence that names the language, such as "Respond in Turkish (Türkçe): natural, …", in a request of `budget`
/// tokens. How the language is to be written is left out when it would take more than an eighth of them.
pub fn language_in(instruction: &str, budget: usize) -> std::borrow::Cow<'_, str> {
    match instruction.split_once(": ") {
        Some((name, _)) if estimate_tokens(instruction) > budget / 8 => format!("{name}.").into(),
        _ => instruction.into(),
    }
}

/// Up to the end of each sentence, with the white space after it. Notes can have the number of their line behind the full
/// stop, "Ann sends it. [12]", and that belongs to the sentence as well.
fn sentences(text: &str) -> Vec<&str> {
    static END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"[.!?…]["'»”’)\]]*(?:(?:\s*\[[0-9][0-9 ,–-]*\])+\s*|\s+)|[。！？]["'»”’)\]」』）]*(?:\s*\[[0-9][0-9 ,–-]*\])*\s*"#).unwrap());
    let mut from = 0;
    let ends: Vec<usize> = END.find_iter(text).map(|m| m.end()).chain([text.len()]).collect();
    ends.into_iter().map(|end| &text[std::mem::replace(&mut from, end)..end]).filter(|s| !s.is_empty()).collect()
}

/// Stretches of one word that is too long for a part.
fn chunks(word: &str, max_tokens: usize) -> Vec<&str> {
    let (mut out, mut from, mut size) = (vec![], 0, Size::default());
    for (at, c) in word.char_indices() {
        size = size.with(c);
        if at > from && size.tokens() > max_tokens {
            out.push(&word[from..at]);
            (from, size) = (at, Size::default().with(c));
        }
    }
    out.push(&word[from..]);
    out
}

/// Consecutive pieces that each fit, as large as possible: whole lines, else sentences, else words, else chunks.
fn pieces(text: &str, max_tokens: usize) -> Vec<&str> {
    let fits = |s: &str| estimate_tokens(s.trim()) <= max_tokens;
    let mut out = vec![];
    for line in text.split_inclusive('\n') {
        if fits(line) {
            out.push(line);
            continue;
        }
        for sentence in sentences(line) {
            if fits(sentence) {
                out.push(sentence);
                continue;
            }
            for word in sentence.split_inclusive(char::is_whitespace) {
                if fits(word) {
                    out.push(word);
                } else {
                    out.extend(chunks(word, max_tokens));
                }
            }
        }
    }
    out
}

/// Cuts a text into parts of at most `max_tokens`, in order and with nothing lost but the white space at the cuts.
/// It cuts between lines. A line that does not fit is cut between sentences, a sentence between words, and only a
/// word that does not fit alone is cut inside.
pub fn split_to_fit(text: &str, max_tokens: usize) -> Vec<String> {
    let mut parts: Vec<String> = vec![];
    let (mut from, mut at, mut size) = (0, 0, Size::default());
    for piece in pieces(text, max_tokens) {
        if size.plus(Size::of(piece.trim_end())).tokens() > max_tokens {
            parts.push(text[from..at].trim().to_string());
            (from, size) = (at, Size::default());
        }
        at += piece.len();
        size = size.plus(Size::of(piece));
    }
    parts.push(text[from..].trim().to_string());
    parts.retain(|p| !p.is_empty());
    parts
}

/// The same, in as many parts, and none of them much shorter than the others: the last one can otherwise be a mere rest.
pub fn split_evenly(text: &str, max_tokens: usize) -> Vec<String> {
    let parts = split_to_fit(text, max_tokens).len().max(1);
    // The smallest size that needs no more parts.
    let (mut low, mut size) = (estimate_tokens(text) / parts, max_tokens);
    while low < size {
        let half = (low + size) / 2;
        if split_to_fit(text, half).len() > parts { low = half + 1 } else { size = half }
    }
    split_to_fit(text, size)
}

/// Lines from the whole text, as many as fit and each of them whole. Only one of more than 100 tokens is cut, as a part is.
pub fn fewer_lines(text: &str, max_tokens: usize) -> String {
    let lines: Vec<String> = text.lines().flat_map(|line| split_to_fit(line, 100.min(max_tokens))).collect();
    let evenly = |n: usize| (0..n).map(|i| lines[(2 * i + 1) * lines.len() / (2 * n)].as_str()).collect::<Vec<_>>().join("\n");
    // From twice as many as fit when all are as long as each other.
    let some = (2 * lines.len() * max_tokens / estimate_tokens(text).max(1)).clamp(1, lines.len().max(1));
    (1..=some).rev().map(evenly).find(|kept| estimate_tokens(kept) <= max_tokens).unwrap_or_default()
}

/// The longest start of the characters that measures at most `max`, in bytes, at the end of a word if there is one in
/// its second half.
fn reach(chars: impl Iterator<Item = char>, max: usize, measure: fn(Size) -> usize) -> usize {
    let (mut size, mut end, mut word_end, mut whole) = (Size::default(), 0, 0, true);
    for c in chars {
        size = size.with(c);
        if c.is_whitespace() {
            word_end = end;
        }
        if measure(size) > max {
            whole = false;
            break;
        }
        end += c.len_utf8();
    }
    if !whole && word_end * 2 > end { word_end } else { end }
}

fn shorten(text: &str, max: usize, measure: fn(Size) -> usize) -> String {
    if measure(Size::of(text)) <= max {
        return text.to_string();
    }
    let room = max.saturating_sub(measure(Size::of(GAP)));
    let start = reach(text.chars(), room.div_ceil(2), measure);
    let end = text.len() - reach(text.chars().rev(), room / 2, measure);
    format!("{}{GAP}{}", text[..start].trim_end(), text[end..].trim_start())
}

/// A text of at most `max_tokens`: one that is too long keeps its start and its end, with " … " for the gap.
pub fn shorten_to_fit(text: &str, max_tokens: usize) -> String {
    shorten(text, max_tokens, Size::tokens)
}

/// The same with a limit in characters, which is the same length in every script.
pub fn shorten_to_chars(text: &str, max_chars: usize) -> String {
    shorten(text, max_chars, Size::chars)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Everything but the white space, to see that a split loses nothing and adds nothing.
    fn solid(text: &str) -> String {
        text.split_whitespace().collect()
    }

    fn assert_split(text: &str, max: usize) -> Vec<String> {
        let parts = split_to_fit(text, max);
        assert!(parts.iter().all(|p| estimate_tokens(p) <= max && !p.trim().is_empty()), "{parts:?}");
        assert_eq!(solid(&parts.join(" ")), solid(text));
        parts
    }

    #[test]
    fn a_small_model_is_told_only_the_name_of_the_language() {
        let turkish = &crate::shared::language("tr").instruction;
        assert_eq!(language_in(turkish, 4096 - RESERVED_TOKENS), *turkish);
        assert_eq!(language_in(turkish, 2048 - RESERVED_TOKENS), "Respond in Turkish (Türkçe).");
        assert_eq!(language_in("Respond in German (Deutsch).", 1), "Respond in German (Deutsch).");
    }

    #[test]
    fn a_token_is_three_characters_or_one_chinese_japanese_or_korean() {
        assert_eq!(estimate_tokens(""), 0);
        assert_eq!(estimate_tokens("abcdef"), 2);
        assert_eq!(estimate_tokens("abcdefg"), 3);
        assert_eq!(estimate_tokens("会議"), 2);
        assert_eq!(estimate_tokens("カナ、가격。"), 6);
        assert_eq!(estimate_tokens("会議 ok"), 3);
        assert_eq!(estimate_tokens("şğıçöü"), 2); // characters, not bytes
    }

    #[test]
    fn an_hour_from_one_speaker_splits_between_words() {
        let one_line = format!("Them: {}", "word ".repeat(11_000)); // an hour from one speaker
        let parts = split_to_fit(&one_line, 2596);
        assert!(parts.iter().all(|p| estimate_tokens(p) <= 2596));
        assert_eq!(parts.join(" ").split_whitespace().count(), 11_001); // nothing lost, no word cut
        assert_eq!(parts.len(), 55_006 / 3 / 2596 + 1, "the parts are filled");
    }

    #[test]
    fn it_cuts_between_lines_then_sentences_then_words() {
        assert_eq!(assert_split("Them: one two\nYou: three\nThem: four", 9), ["Them: one two\nYou: three", "Them: four"]);
        // The second line fits a part of its own, so it stays whole.
        assert_eq!(assert_split("You: ok\nThem: one two three", 8), ["You: ok", "Them: one two three"]);
        // This one does not: its first sentence still goes with the line before it.
        assert_eq!(assert_split("You: ok\nThem: Yes. We ship it in May. Is that all?", 9), ["You: ok\nThem: Yes.", "We ship it in May.", "Is that all?"]);
        assert_eq!(assert_split("one two three four five", 3), ["one two", "three", "four five"]);
        assert_eq!(assert_split("会議です。次は価格の話です。", 9), ["会議です。", "次は価格の話です。"]);
        assert_eq!(assert_split("He said \"stop.\" Then he left.", 6), ["He said \"stop.\"", "Then he left."]);
        assert_eq!(assert_split("version 1.25 is out", 4), ["version 1.25", "is out"]); // no sentence ends there
    }

    #[test]
    fn even_parts_are_no_more_and_none_is_a_rest() {
        let text = "Them: one two three\n".repeat(100);
        let sizes = |parts: Vec<String>| parts.iter().map(|part| estimate_tokens(part)).collect::<Vec<_>>();
        assert_eq!(sizes(split_to_fit(&text, 320)), [320, 320, 27]);
        let even = split_evenly(&text, 320);
        assert_eq!(solid(&even.join(" ")), solid(&text));
        let even = sizes(even);
        assert!(even.len() == 3 && even.iter().all(|size| (210..=230).contains(size)), "{even:?}");
        assert_eq!(split_evenly("one line", 320), ["one line"]);
        assert!(split_evenly("", 320).is_empty());
    }

    #[test]
    fn fewer_lines_are_whole_and_come_from_the_whole_text() {
        let text: String = (0..100).map(|i| format!("- Point {i} of all\n\n")).collect();
        let kept = fewer_lines(&text, 60);
        assert!(estimate_tokens(&kept) <= 60 && estimate_tokens(&kept) > 50, "{kept}");
        let points: Vec<usize> = kept.lines().map(|line| line.strip_prefix("- Point ").unwrap().strip_suffix(" of all").unwrap().parse().unwrap()).collect();
        assert!(points[0] < 12 && points.windows(2).all(|two| two[1] - two[0] <= 12) && points[points.len() - 1] >= 88, "{points:?}");
        // Somebody who writes no lines still says something about every part.
        let long = format!("{}\n\n{}", "It starts in May. ".repeat(100), "It ends in June. ".repeat(100));
        let kept = fewer_lines(&long, 250);
        assert!(estimate_tokens(&kept) <= 250 && kept.contains("May") && kept.contains("June"), "{kept}");
        assert_eq!(fewer_lines("- a\n- b", 100), "- a\n- b");
    }

    /// In front of the next sentence it would say that somebody else's words are the source.
    #[test]
    fn a_line_number_behind_the_full_stop_stays_with_its_sentence() {
        for (text, first) in [
            ("Ann sends it. [12] Ben calls. [15]", "Ann sends it. [12]"),
            ("Ann sends it. [12][13] Ben calls. [15]", "Ann sends it. [12][13]"),
            ("Ann sends it. [1, 3-5] Ben calls. [15]", "Ann sends it. [1, 3-5]"),
            ("Ann sends it.[12]Ben calls.[15]", "Ann sends it.[12]"),
            ("Ann said \"yes.\" [12] Ben calls. [15]", "Ann said \"yes.\" [12]"),
            ("Ann sends it [12]. Ben calls [15].", "Ann sends it [12]."),
            ("安が送る。[12]弁が電話する。[15]", "安が送る。[12]"),
        ] {
            assert_eq!(assert_split(text, 10), [first, text[first.len()..].trim()]);
        }
        // Only a number is one.
        assert_eq!(assert_split("Ann sends it. [laughs] Ben calls.", 7), ["Ann sends it.", "[laughs] Ben calls."]);

        // Notes in one paragraph that lose points.
        let notes: String = (0..200).map(|n| format!("Point {n} is settled now. [{n}] ")).collect();
        let kept = fewer_lines(&notes, 500);
        let said: Vec<(&str, &str)> = kept.split("Point ").skip(1).map(|point| point.trim().split_once(" is settled now. ").unwrap()).collect();
        assert!(kept.starts_with("Point ") && said.len() > 30 && said.iter().all(|(n, mark)| *mark == format!("[{n}]")), "{kept}");
    }

    #[test]
    fn only_a_word_longer_than_a_part_is_cut() {
        assert_eq!(assert_split("a verylongword b", 3), ["a", "verylongw", "ord b"]);
        assert_eq!(assert_split(&"価".repeat(25), 10).len(), 3);
        assert_eq!(assert_split(&"🙂é".repeat(20), 1).len(), 14);
    }

    #[test]
    fn a_text_that_fits_stays_as_it_is_and_an_empty_one_has_no_parts() {
        assert_eq!(split_to_fit("Them: hello\n\nYou: hi", 100), ["Them: hello\n\nYou: hi"]);
        assert!(split_to_fit(" \n ", 100).is_empty() && split_to_fit("", 0).is_empty());
        assert_eq!(split_to_fit("ab", 0).concat(), "ab"); // no room at all: still an end
    }

    #[test]
    fn shortening_keeps_the_start_and_the_end() {
        assert_eq!(shorten_to_fit("short enough", 4), "short enough");
        let text = (1..=1000).map(|n| n.to_string()).collect::<Vec<_>>().join(" ");
        let short = shorten_to_fit(&text, 100);
        assert!(estimate_tokens(&short) <= 100 && estimate_tokens(&short) > 90, "{short}");
        let (start, end) = short.split_once(" … ").unwrap();
        assert!(text.starts_with(&format!("{start} ")) && text.ends_with(&format!(" {end}")), "whole words: {short}");
        assert!(start.len().abs_diff(end.len()) < 10);

        for text in [text.as_str(), "会議の価格は".repeat(300).as_str(), "会議 and words ".repeat(200).trim()] {
            let short = shorten_to_chars(text, 800);
            assert!((760..=800).contains(&short.chars().count()) && short.contains(" … "), "{}", short.chars().count());
            assert!(text.starts_with(short.split(" … ").next().unwrap()) && text.ends_with(short.split(" … ").last().unwrap()));
        }
        assert_eq!(shorten_to_chars("価格は80です", 8), "価格は80です");

        for max in 0..12 {
            for text in ["会議の価格はまだ決まっていません", "averyveryverylongwordwithoutanyspaces", "a b c d e f g h i j k l m n o p q r s t"] {
                let short = shorten_to_fit(text, max);
                assert!(estimate_tokens(&short) <= max.max(1), "{max}: {short}");
            }
        }
    }
}
