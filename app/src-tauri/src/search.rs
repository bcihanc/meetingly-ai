//! Word search: what counts as a word, which words of a text fit a searched one, and how texts rank against a query
//! (BM25). It knows no app types.
//!
//! A word fits when it is the same word with other endings (Turkish, endings.rs) or starts with the same five letters
//! (every language). ş and s, ı and i and so on are the same letter here, because many people type without them; a word
//! in the letters of the query comes first.

mod endings;

use endings::{is_ending, same_word, starts_with_vowel, Word};
use std::collections::HashMap;
use std::ops::Range;

/// Words with the same first five letters fit, so that endings do not keep two forms apart.
const BEGINNING: usize = 5;

/// The marks of ğ, i, ü, ç and â when they are written as signs of their own, as in text from some PDF files.
fn is_mark(c: char) -> bool {
    matches!(c, '\u{302}' | '\u{306}' | '\u{307}' | '\u{308}' | '\u{327}')
}

/// Chinese and Japanese write no spaces between words.
fn unspaced(c: char) -> bool {
    matches!(c, '\u{3005}' | '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{ff66}'..='\u{ff9f}' | '\u{20000}'..='\u{3ffff}')
}

/// Adds a letter as it is compared: lowercase, and the Turkish ones as they are typed on another keyboard.
fn fold_onto(word: &mut String, c: char) {
    match c {
        c if c.is_ascii() => word.push(c.to_ascii_lowercase()),
        'ı' | 'İ' | 'î' | 'Î' => word.push('i'),
        'ş' | 'Ş' => word.push('s'),
        'ç' | 'Ç' => word.push('c'),
        'ğ' | 'Ğ' => word.push('g'),
        'ü' | 'Ü' | 'û' | 'Û' => word.push('u'),
        'ö' | 'Ö' => word.push('o'),
        'â' | 'Â' => word.push('a'),
        c => word.extend(c.to_lowercase()),
    }
}

/// Calls `found` with every word of the text, folded, and its place in it (in bytes), until it returns false. A word
/// is a run of letters and digits. A run of Chinese or Japanese is read as overlapping pairs, a single character as
/// itself.
pub fn each_word(text: &str, mut found: impl FnMut(&str, Range<usize>) -> bool) {
    let mut word = String::new();
    let mut start = 0;
    // The last character of the current Chinese or Japanese run, and whether it is part of a pair already.
    let mut run: Option<(char, usize, bool)> = None;
    let mut pair = String::new();
    // One step past the end closes the last word.
    for (i, c) in text.char_indices().chain([(text.len(), ' ')]) {
        let alnum = c.is_alphanumeric();
        if !alnum && is_mark(c) {
            continue;
        }
        let in_run = alnum && unspaced(c);
        if !word.is_empty() && (!alnum || in_run) {
            if !found(&word, start..i) {
                return;
            }
            word.clear();
        }
        if in_run {
            if let Some((before, at, _)) = run {
                pair.clear();
                pair.extend([before, c]);
                if !found(&pair, at..i + c.len_utf8()) {
                    return;
                }
            }
            run = Some((c, i, run.is_some()));
            continue;
        }
        if let Some((alone, at, false)) = run {
            if !found(alone.encode_utf8(&mut [0; 4]), at..i) {
                return;
            }
        }
        run = None;
        if alnum {
            if word.is_empty() {
                start = i;
            }
            fold_onto(&mut word, c);
        }
    }
}

/// How well a word of a text fits a searched one, the better the greater.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Fit {
    /// Only the first letters are the same: "toplam" for "toplantı".
    Beginning,
    /// It is written with other letters: "müşteri" for "musteri".
    OtherLetters,
    /// It goes on after what has been typed so far.
    Unfinished,
    /// The word or a form of it.
    Word,
}

/// Whether the words have the same letters as far as their folded forms agree. The c of "ağacı" stands for the ç of
/// "ağaç", and a capital I for both ı and i.
fn same_letters(a: Word, b: Word) -> bool {
    let common = a.folded.chars().zip(b.folded.chars()).take_while(|(x, y)| x == y).count();
    let vowel_next = |word: Word| word.folded.get(common..).is_some_and(starts_with_vowel);
    a.letters().zip(b.letters()).take(common).enumerate().all(|(i, pair)| match pair {
        (x, y) if x == y => true,
        ('I', 'ı' | 'i') | ('ı' | 'i', 'I') => true,
        ('ç', 'c') => i + 1 == common && !vowel_next(a) && vowel_next(b),
        ('c', 'ç') => i + 1 == common && vowel_next(a) && !vowel_next(b),
        _ => false,
    })
}

fn fit(wanted: Word, unfinished: bool, found: Word) -> Option<Fit> {
    let good = if same_word(wanted, found) {
        Fit::Word
    } else if unfinished && found.folded.starts_with(wanted.folded) {
        Fit::Unfinished
    } else {
        let beginning = |word: &str| word.char_indices().nth(BEGINNING - 1).map(|(at, c)| at + c.len_utf8());
        let same = beginning(wanted.folded).is_some_and(|end| found.folded.starts_with(&wanted.folded[..end]));
        return same.then_some(Fit::Beginning);
    };
    Some(if same_letters(wanted, found) { good } else { Fit::OtherLetters })
}

/// The words of a query, to be looked for in many texts. It remembers how each word fitted, because the same words
/// come again and again.
pub struct Query {
    /// Folded, and as they were typed.
    words: Vec<(String, String)>,
    /// The last word may still be being typed.
    unfinished: bool,
    /// The folded beginnings that can fit at all: the first letter and the second, unless the word has only one.
    beginnings: Vec<(char, Option<char>)>,
    seen: HashMap<String, usize>,
    /// What `seen` points to.
    fits: Vec<Vec<(usize, Fit)>>,
}

impl Query {
    fn new(text: &str, unfinished: bool) -> Query {
        let mut words = vec![];
        let mut end = 0;
        each_word(text, |folded, at| {
            // "Ayşe'nin" is searched as "Ayşe".
            let ending = !words.is_empty() && matches!(text.get(end..at.start), Some("'" | "’")) && is_ending(folded);
            end = at.end;
            if !ending {
                words.push((folded.to_string(), text[at].to_string()));
            }
            true
        });
        let mut query = Query { words, unfinished, beginnings: vec![], seen: HashMap::new(), fits: vec![] };
        query.index();
        query
    }

    fn index(&mut self) {
        let first_two = |word: &str| {
            let mut letters = word.chars();
            (letters.next().unwrap_or_default(), letters.next())
        };
        self.beginnings = self.words.iter().map(|(folded, _)| first_two(folded)).collect();
        self.beginnings.sort_unstable();
        self.beginnings.dedup();
    }

    /// What the user has typed so far.
    pub fn typed(text: &str) -> Query {
        Query::new(text, true)
    }

    /// A question or another whole text, with every word once, however many forms of it are there.
    fn whole(text: &str) -> Query {
        let mut query = Query::new(text, false);
        let mut kept: Vec<(String, String)> = vec![];
        for (folded, written) in std::mem::take(&mut query.words) {
            let word = Word { folded: &folded, written: &written };
            if !kept.iter().any(|(folded, written)| fit(Word { folded, written }, false, word).is_some()) {
                kept.push((folded, written));
            }
        }
        query.words = kept;
        query.index();
        query
    }

    /// How many words it has.
    pub fn len(&self) -> usize {
        self.words.len()
    }

    /// Which words of the query a word of a text fits, and how well.
    pub fn fits(&mut self, folded: &str, written: &str) -> &[(usize, Fit)] {
        let mut letters = folded.chars();
        let (first, second) = (letters.next().unwrap_or_default(), letters.next());
        if !self.beginnings.iter().any(|(a, b)| *a == first && (b.is_none() || *b == second)) {
            return &[];
        }
        if let Some(&at) = self.seen.get(written) {
            return &self.fits[at];
        }
        let found = Word { folded, written };
        let last = self.words.len() - 1;
        let one = |(i, (folded, written)): (usize, &(String, String))| Some((i, fit(Word { folded, written }, self.unfinished && i == last, found)?));
        let fits = self.words.iter().enumerate().filter_map(one).collect();
        self.seen.insert(written.to_string(), self.fits.len());
        self.fits.push(fits);
        &self.fits[self.fits.len() - 1]
    }
}

impl Query {
    /// The places in a text to mark: the typed letters where a word starts with them, else the whole word. A word that
    /// only starts like the searched one is left out where there is a better one.
    pub fn marks(&mut self, text: &str) -> Vec<Range<usize>> {
        let mut found: Vec<(usize, Fit, Range<usize>)> = vec![];
        each_word(text, |folded, at| {
            for (i, fit) in self.fits(folded, &text[at.clone()]).to_vec() {
                let typed = self.words[i].0.chars().count();
                let letters = text[at.clone()].char_indices().filter(|(_, c)| !is_mark(*c)).nth(typed);
                let end = letters.filter(|_| folded.starts_with(&self.words[i].0)).map_or(at.end, |(next, _)| at.start + next);
                found.push((i, fit, at.start..end));
            }
            true
        });
        let better: Vec<bool> = (0..self.len()).map(|i| found.iter().any(|(word, fit, _)| *word == i && *fit > Fit::Beginning)).collect();
        let mut marks: Vec<Range<usize>> = vec![];
        for (_, _, at) in found.into_iter().filter(|(i, fit, _)| *fit > Fit::Beginning || !better[*i]) {
            match marks.last_mut() {
                // Overlapping pairs of Chinese and Japanese, and a word that fits two of the query.
                Some(last) if at.start < last.end => last.end = last.end.max(at.end),
                _ => marks.push(at),
            }
        }
        marks
    }
}

/// The texts that share a word with the query, as (index, score), best first (BM25).
pub fn rank(query: &str, texts: &[&str]) -> Vec<(usize, f32)> {
    const K1: f32 = 1.2;
    const B: f32 = 0.75;
    let mut query = Query::whole(query);
    // How often each word of the query occurs in each text (empty for never), and each text's length in words.
    let docs: Vec<(Vec<f32>, f32)> = texts
        .iter()
        .map(|text| {
            let (mut counts, mut length) = (vec![], 0.0);
            each_word(text, |folded, at| {
                length += 1.0;
                let words = query.len();
                for (i, fit) in query.fits(folded, &text[at]) {
                    counts.resize(words, 0.0);
                    counts[*i] += if *fit == Fit::OtherLetters { 0.5 } else { 1.0 };
                }
                true
            });
            (counts, length)
        })
        .collect();
    let average = docs.iter().map(|d| d.1).sum::<f32>() / docs.len().max(1) as f32;
    let weights: Vec<f32> = (0..query.len())
        .map(|i| {
            let holding = docs.iter().filter(|d| d.0.get(i).is_some_and(|n| *n > 0.0)).count() as f32;
            (1.0 + (docs.len() as f32 - holding + 0.5) / (holding + 0.5)).ln()
        })
        .collect();
    let mut ranked: Vec<(usize, f32)> = docs
        .iter()
        .enumerate()
        .filter(|(_, (counts, _))| !counts.is_empty())
        .map(|(i, (counts, length))| (i, counts.iter().zip(&weights).map(|(n, weight)| weight * n * (K1 + 1.0) / (n + K1 * (1.0 - B + B * length / average))).sum()))
        .collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    ranked
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod word_pairs;
