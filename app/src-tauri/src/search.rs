//! Word search: what counts as a word, and how texts rank against a query (BM25). It knows no app types.

use std::collections::{HashMap, HashSet};

/// Letters of a word that count, so that endings (Turkish ones above all) do not keep two forms apart.
const WORD_LETTERS: usize = 5;

/// Chinese and Japanese write no spaces between words.
fn unspaced(c: char) -> bool {
    matches!(c, '\u{3005}' | '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{ff66}'..='\u{ff9f}' | '\u{20000}'..='\u{3ffff}')
}

/// Calls `found` with every word of the text and the place (in characters) where it starts, until it returns false.
/// A word is a run of letters and digits, lowercased (I, İ and ı all become i) and cut to its first 5 letters.
/// A run of Chinese or Japanese is read as overlapping pairs, a single character as itself.
pub fn each_term(text: &str, mut found: impl FnMut(&str, usize) -> bool) {
    let mut word = String::new();
    let (mut letters, mut start) = (0, 0);
    // The last character of the current Chinese or Japanese run, and whether it is part of a pair already.
    let mut run: Option<(char, usize, bool)> = None;
    let mut pair = String::new();
    // One step past the end closes the last word.
    for (i, c) in text.chars().chain([' ']).enumerate() {
        // The dot of a decomposed İ belongs to the letter before it.
        if c == '\u{307}' {
            continue;
        }
        let alnum = c.is_alphanumeric();
        let in_run = alnum && unspaced(c);
        if letters > 0 && (!alnum || in_run) {
            if !found(&word, start) {
                return;
            }
            word.clear();
            letters = 0;
        }
        if in_run {
            if let Some((before, at, _)) = run {
                pair.clear();
                pair.extend([before, c]);
                if !found(&pair, at) {
                    return;
                }
            }
            run = Some((c, i, run.is_some()));
            continue;
        }
        if let Some((alone, at, false)) = run {
            if !found(alone.encode_utf8(&mut [0; 4]), at) {
                return;
            }
        }
        run = None;
        if alnum {
            if letters == 0 {
                start = i;
            }
            if letters < WORD_LETTERS {
                word.extend(c.to_lowercase().filter(|l| *l != '\u{307}').map(|l| if l == 'ı' { 'i' } else { l }));
            }
            letters += 1;
        }
    }
}

/// The words of a text, ready to compare.
pub fn terms(text: &str) -> Vec<String> {
    let mut out = vec![];
    each_term(text, |term, _| {
        out.push(term.to_string());
        true
    });
    out
}

/// The texts that share a word with the query, as (index, score), best first (BM25).
pub fn rank(query: &str, texts: &[&str]) -> Vec<(usize, f32)> {
    const K1: f32 = 1.2;
    const B: f32 = 0.75;
    let wanted: HashSet<String> = terms(query).into_iter().collect();
    // How often each wanted word occurs in each text, and each text's length in words.
    let docs: Vec<(HashMap<&str, f32>, f32)> = texts
        .iter()
        .map(|text| {
            let (mut counts, mut length) = (HashMap::new(), 0.0);
            each_term(text, |term, _| {
                length += 1.0;
                if let Some(word) = wanted.get(term) {
                    *counts.entry(word.as_str()).or_insert(0.0) += 1.0;
                }
                true
            });
            (counts, length)
        })
        .collect();
    let average = docs.iter().map(|d| d.1).sum::<f32>() / docs.len().max(1) as f32;
    let weights: HashMap<&str, f32> = wanted
        .iter()
        .map(|word| {
            let holding = docs.iter().filter(|d| d.0.contains_key(word.as_str())).count() as f32;
            (word.as_str(), (1.0 + (docs.len() as f32 - holding + 0.5) / (holding + 0.5)).ln())
        })
        .collect();
    let mut ranked: Vec<(usize, f32)> = docs
        .iter()
        .enumerate()
        .filter(|(_, (counts, _))| !counts.is_empty())
        .map(|(i, (counts, length))| (i, counts.iter().map(|(word, n)| weights[word] * n * (K1 + 1.0) / (n + K1 * (1.0 - B + B * length / average))).sum()))
        .collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    ranked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turkish_capitals_and_endings_fold_to_one_form() {
        assert_eq!(terms("İSTANBUL'daki fiyatları"), ["istan", "daki", "fiyat"]);
        assert_eq!(terms("IŞIK ışık"), ["işik", "işik"]); // I, İ and ı all become i
        assert_eq!(terms("I\u{307}zmir, 2026!"), ["izmir", "2026"]); // a dot written separately
    }

    #[test]
    fn chinese_and_japanese_are_cut_into_pairs_and_korean_keeps_its_words() {
        assert_eq!(terms("価格交渉"), ["価格", "格交", "交渉"]);
        assert_eq!(terms("ab価cd"), ["ab", "価", "cd"]);
        assert_eq!(terms("コーヒー"), ["コー", "ーヒ", "ヒー"]);
        assert_eq!(terms("가격 협상"), ["가격", "협상"]);
    }

    #[test]
    fn ranks_by_shared_words_and_leaves_out_texts_without_any() {
        assert_eq!(rank("fiyat teklifi", &["hava güzel", "yeni fiyatı teklif ettik"])[0].0, 1);
        let texts = ["budget budget and the schedule", "the weather", "the budget, the price and the schedule", "the lunch"];
        let ranked = rank("price budget", &texts);
        assert_eq!(ranked.iter().map(|r| r.0).collect::<Vec<_>>(), [2, 0]); // the rare word counts for more
        assert!(ranked[0].1 > ranked[1].1 && ranked[1].1 > 0.0);
        assert!(rank("   ", &texts).is_empty() && rank("price", &[]).is_empty());
    }
}
