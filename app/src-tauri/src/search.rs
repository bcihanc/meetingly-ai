//! Word search: what counts as a word, which words of a text fit a searched one, and how texts rank against a query
//! (BM25). It knows no app types.
//!
//! In a Turkish text a word fits when it is the same word with other endings (endings.rs) or starts with the same five
//! letters. ş and s, ı and i and so on are the same letter there, because many people type without them; a word in the
//! letters of the query comes first. In any other text the first five letters decide alone.

mod endings;

pub use endings::is_ending;

use endings::{may_belong, same_word, starts_with_vowel, Word};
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

/// A Turkish letter as it is typed on another keyboard, in lowercase.
fn fold(c: char) -> char {
    match c {
        'ı' | 'İ' | 'î' | 'Î' => 'i',
        'ş' | 'Ş' => 's',
        'ç' | 'Ç' => 'c',
        'ğ' | 'Ğ' => 'g',
        'ü' | 'Ü' | 'û' | 'Û' => 'u',
        'ö' | 'Ö' => 'o',
        'â' | 'Â' => 'a',
        c => c.to_ascii_lowercase(),
    }
}

/// The first letters of a word as texts in other languages are compared: lowercase, and one i for I, İ and ı.
fn beginning(written: &str) -> String {
    let lower = |c: char| match c {
        'ı' | 'İ' => 'i'.to_lowercase(),
        c => c.to_lowercase(),
    };
    written.chars().filter(|c| *c != '\u{307}').take(BEGINNING).flat_map(lower).collect()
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
            if c.is_ascii() {
                word.push(c.to_ascii_lowercase());
            } else {
                word.extend(fold(c).to_lowercase());
            }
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

/// A word that is searched for.
struct Wanted {
    folded: String,
    written: String,
    beginning: String,
}

impl Wanted {
    fn as_word(&self) -> Word<'_> {
        Word { folded: &self.folded, written: &self.written }
    }

    /// `unfinished`: it may still be being typed.
    fn fit(&self, unfinished: bool, found: Word, turkish: bool) -> Option<Fit> {
        if !turkish {
            let start = beginning(found.written);
            return (start == self.beginning || (unfinished && start.starts_with(&self.beginning))).then_some(Fit::Word);
        }
        let wanted = self.as_word();
        let good = if same_word(wanted, found) {
            Fit::Word
        } else if unfinished && found.folded.starts_with(wanted.folded) {
            Fit::Unfinished
        } else {
            let start = wanted.folded.char_indices().nth(BEGINNING - 1).map(|(at, c)| &wanted.folded[..at + c.len_utf8()]);
            let alike = start.is_some_and(|start| found.folded.starts_with(start));
            return may_belong(wanted, found, alike).then_some(Fit::Beginning);
        };
        Some(if same_letters(wanted, found) { good } else { Fit::OtherLetters })
    }
}

/// The words of a query, to be looked for in many texts. It remembers how each word fitted, because the same words
/// come again and again.
pub struct Query {
    words: Vec<Wanted>,
    /// The last word may still be being typed.
    unfinished: bool,
    /// The folded beginnings that can fit at all: the first letter and the second, unless the word has only one.
    beginnings: Vec<(char, Option<char>)>,
    /// The words seen so far, in other texts and in Turkish ones.
    seen: [HashMap<String, usize>; 2],
    /// What `seen` points to.
    fits: Vec<Vec<(usize, Fit)>>,
}

fn first_two(word: &str) -> (char, Option<char>) {
    let mut letters = word.chars();
    (letters.next().unwrap_or_default(), letters.next())
}

impl Query {
    fn new(text: &str, unfinished: bool) -> Query {
        let mut words: Vec<Wanted> = vec![];
        let mut end = 0;
        each_word(text, |folded, at| {
            // "Ayşe'nin" is searched as "Ayşe".
            let ending = !words.is_empty() && matches!(text.get(end..at.start), Some("'" | "’")) && is_ending(folded);
            end = at.end;
            if !ending {
                let written = &text[at];
                words.push(Wanted { folded: folded.into(), written: written.into(), beginning: beginning(written) });
            }
            true
        });
        let mut beginnings: Vec<_> = words.iter().map(|word| first_two(&word.folded)).collect();
        // The one word whose second letter changes: etmek, ediyoruz.
        if beginnings.iter().any(|two| matches!(two, ('e', Some('t' | 'd')))) {
            beginnings.extend([('e', Some('t')), ('e', Some('d'))]);
        }
        beginnings.sort_unstable();
        beginnings.dedup();
        Query { words, unfinished, beginnings, seen: Default::default(), fits: vec![] }
    }

    /// What the user has typed so far.
    pub fn typed(text: &str) -> Query {
        Query::new(text, true)
    }

    /// How many words it has.
    pub fn len(&self) -> usize {
        self.words.len()
    }

    /// Which words of the query a word fits, and how well. `turkish`: the text it stands in is.
    pub fn fits(&mut self, folded: &str, written: &str, turkish: bool) -> &[(usize, Fit)] {
        let (first, second) = first_two(folded);
        if !self.beginnings.iter().any(|(a, b)| *a == first && (b.is_none() || *b == second)) {
            return &[];
        }
        let seen = &mut self.seen[usize::from(turkish)];
        if let Some(&at) = seen.get(written) {
            return &self.fits[at];
        }
        let last = self.words.len() - 1;
        let fit = |(i, word): (usize, &Wanted)| Some((i, word.fit(self.unfinished && i == last, Word { folded, written }, turkish)?));
        seen.insert(written.to_string(), self.fits.len());
        self.fits.push(self.words.iter().enumerate().filter_map(fit).collect());
        &self.fits[self.fits.len() - 1]
    }

    /// The places in a text to mark: the typed letters where a word starts with them, else the whole word. A word that
    /// only starts like the searched one is left out where there is a better one.
    pub fn marks(&mut self, text: &str, turkish: bool) -> Vec<Range<usize>> {
        let mut found: Vec<(usize, Fit, Range<usize>)> = vec![];
        each_word(text, |folded, at| {
            for (i, fit) in self.fits(folded, &text[at.clone()], turkish).to_vec() {
                let typed = self.words[i].folded.chars().count();
                let letters = text[at.clone()].char_indices().filter(|(_, c)| !is_mark(*c)).nth(typed);
                let end = letters.filter(|_| folded.starts_with(&self.words[i].folded)).map_or(at.end, |(next, _)| at.start + next);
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

/// Words of a question that can never be what it asks about, in Turkish and in English. When one of them is wrong here, the
/// only topic of a question can be lost; when one is missing, a few lines too many are read. So these are not in the list:
/// nouns that often do not matter (toplantı, özet, zaman, neden, olur, en, meeting, talk), English words that are another
/// word in Turkish, also when that is typed without its own letters (is: iş, on: ön, at, it, his, an, had), "şu", which is
/// "su" then, and names (Can, Ben, Will, Said).
const FILLERS: &str = "
    ne neler neyi neye neyin neydi nedir niye nasıl kim kime kimi kimin kimler hangi hangisi kaç kadar nerede mi mı mu mü
    dedi dediler dediği dediğini dedikleri demiş demişti diyor diyordu der denildi söyledi söylediler söylediği söylemiş söylüyor söyler söylendi
    anlattı anlatmış anlatıyor konuştu konuştular konuştuk konuşuldu konuşulan konuşmuş konuşuyor bahsetti bahsedildi belirtti sordu sormuş
    hakkında hakkındaki ilgili ilişkin dair üzerine konusunda konuda için ile ve veya ya da de ki bu bunu o onu onun onlar biz siz bir her
    çok daha gibi sonra önce var yok oldu olacak olmuş acaba peki lütfen özetle toplantıda toplantılarda
    what which who whom whose when where why how did do does done are was were be been has have would could should
    say says saying tell tells told talked talking mention mentioned speak speaks spoke spoken think thinks thought
    about regarding of in to for from with by and or the a that this he she they her their him them there please summarize";

fn is_filler(word: Word) -> bool {
    FILLERS.split_whitespace().any(|listed| word.is(listed))
}

/// What a word of a question is there for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Role {
    Topic,
    /// It is, or can be, the name of somebody.
    Name,
    Filler,
}

/// Which of these names a question has, and what each of its words is there for. The names can have Turkish endings, because
/// that goes by the language of the question and not by that of the meeting.
pub fn roles(query: &str, names: &[&str]) -> (Vec<bool>, Vec<Role>) {
    let mut query = Query::new(query, false);
    let mut roles: Vec<Role> = query.words.iter().map(|word| if is_filler(word.as_word()) { Role::Filler } else { Role::Topic }).collect();
    let is_named = |name: &&str| {
        let mut found = false;
        each_word(name, |folded, at| {
            for &(i, fit) in query.fits(folded, &name[at.clone()], true) {
                if fit > Fit::Beginning && roles[i] != Role::Filler {
                    (roles[i], found) = (Role::Name, true);
                }
            }
            true
        });
        found
    };
    let is_named = names.iter().map(is_named).collect();
    (is_named, roles)
}

/// The words of a text that say something, to be looked for in others. FILLERS and `common` do not, in Turkish with all
/// forms of these, nor do numbers in digits.
pub struct Telling {
    query: Query,
    counts: Vec<bool>,
    turkish: bool,
}

impl Telling {
    pub fn new(text: &str, common: &str, turkish: bool) -> Telling {
        let query = Query::new(text, false);
        let common = Query::new(common, false).words;
        let is_common = |word: &Wanted| {
            let word = word.as_word();
            is_filler(word) || common.iter().any(|listed| if turkish { same_word(listed.as_word(), word) && same_letters(listed.as_word(), word) } else { listed.folded == word.folded })
        };
        let counts = query.words.iter().map(|word| !is_common(word) && !word.folded.bytes().all(|c| c.is_ascii_digit())).collect();
        Telling { query, counts, turkish }
    }

    pub fn is_empty(&self) -> bool {
        !self.counts.contains(&true)
    }

    /// How many of them another text has.
    pub fn found_in(&mut self, text: &str) -> usize {
        let mut found = vec![false; self.counts.len()];
        each_word(text, |folded, at| {
            for &(i, fit) in self.query.fits(folded, &text[at], self.turkish) {
                // "on" is not "ön". In longer words another letter is rather a slip.
                found[i] |= self.counts[i] && (fit != Fit::OtherLetters || folded.len() >= BEGINNING);
            }
            true
        });
        found.into_iter().filter(|found| *found).count()
    }
}

/// A text to rank, and whether it is Turkish.
pub type Text<'a> = (&'a str, bool);

/// A text that shares a word with the query.
pub struct Ranked {
    pub text: usize,
    pub score: f32,
    /// What each word of the query has given to the score.
    pub by_word: Vec<f32>,
}

/// The texts that share a word with the query, as (index, score), best first.
pub fn rank(query: &str, texts: &[Text]) -> Vec<(usize, f32)> {
    ranked(query, texts).into_iter().map(|found| (found.text, found.score)).collect()
}

/// The same with what each word has done for it (BM25).
pub fn ranked(query: &str, texts: &[Text]) -> Vec<Ranked> {
    const K1: f32 = 1.2;
    const B: f32 = 0.75;
    // By Fit: the same beginning, other letters, unfinished (not here), the word.
    const WEIGHTS: [f32; 4] = [0.5, 0.5, 1.0, 1.0];
    let mut query = Query::new(query, false);
    // How often each word of the query occurs in each text (empty for never), and each text's length in words.
    let docs: Vec<(Vec<f32>, f32)> = texts
        .iter()
        .map(|&(text, turkish)| {
            let (mut counts, mut length) = (vec![], 0.0);
            each_word(text, |folded, at| {
                length += 1.0;
                let words = query.len();
                // A word counts for one word of the query, the first that it fits best, because a question can hold
                // several forms of one word.
                let fits = query.fits(folded, &text[at], turkish);
                if let Some((i, fit)) = fits.iter().rev().max_by_key(|(_, fit)| *fit) {
                    counts.resize(words, 0.0);
                    counts[*i] += WEIGHTS[*fit as usize];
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
    let by_word = |counts: &[f32], length: f32| -> Vec<f32> { counts.iter().zip(&weights).map(|(n, weight)| weight * n * (K1 + 1.0) / (n + K1 * (1.0 - B + B * length / average))).collect() };
    let holding = docs.iter().enumerate().filter(|(_, (counts, _))| !counts.is_empty()).map(|(text, (counts, length))| (text, by_word(counts, *length)));
    let mut ranked: Vec<Ranked> = holding.map(|(text, by_word)| Ranked { text, score: by_word.iter().sum(), by_word }).collect();
    ranked.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.text.cmp(&b.text)));
    ranked
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod word_pairs;
