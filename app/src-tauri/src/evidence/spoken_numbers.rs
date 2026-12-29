//! The numbers of a text, in digits and in Turkish words: "%10" and "yüzde on", "20.000" and "yirmi bin", "3. çeyrek" and
//! "üçüncü çeyrek". Fractions are read as two numbers.

use crate::i18n::lower;
use crate::search::{each_word, is_ending};
use std::collections::HashSet;

/// Words that nothing else begins like, so they are read with every ending.
const WITH_ENDINGS: [(&str, u64); 15] = [
    ("iki", 2), ("üç", 3), ("dört", 4), ("dörd", 4), ("beş", 5), ("sekiz", 8), ("dokuz", 9), ("yirmi", 20), ("otuz", 30), ("elli", 50), ("altmış", 60),
    ("yetmiş", 70), ("seksen", 80), ("doksan", 90), ("milyon", 1_000_000),
];
/// The others, with the forms that are not another word: "altında" is under, "ona" to them, and "yüzde" percent.
const AS_THEY_ARE: [(&str, u64); 16] = [
    ("bir", 1), ("altı altıda altıya altıdan altısı altısında altısına", 6), ("yedi yedide yediye yediden yedisi yedisinde yedisine", 7),
    ("on onunda onuna onundan", 10), ("kırk kırka kırkta", 40), ("yüz", 100), ("bin bine", 1000), ("milyar", 1_000_000_000), ("ikinci", 2), ("üçüncü", 3),
    ("dördüncü", 4), ("beşinci", 5), ("altıncı", 6), ("yedinci", 7), ("sekizinci", 8), ("dokuzuncu", 9),
];

/// The number that a word stands for, and whether another one can follow in the same number: not after an ending.
fn value(folded: &str, written: &str) -> Option<(u64, bool)> {
    let word = lower(written);
    if let Some((forms, value)) = AS_THEY_ARE.iter().find(|(forms, _)| forms.split(' ').any(|form| form == word)) {
        return Some((*value, forms.split(' ').next() == Some(&word)));
    }
    WITH_ENDINGS.iter().find_map(|(stem, value)| {
        word.strip_prefix(stem)?;
        let ending = &folded[folded.char_indices().nth(stem.chars().count()).map_or(folded.len(), |(at, _)| at)..];
        (ending.is_empty() || is_ending(ending)).then_some((*value, ending.is_empty()))
    })
}

/// A number while it is read.
#[derive(Default)]
struct Reading {
    /// The thousands and more, and what is still smaller than that.
    large: u64,
    small: Option<u64>,
    /// The small part is in digits, which only a scale can follow: "20 bin".
    in_digits: bool,
}

impl Reading {
    /// The number so far, as the next one begins.
    fn end(&mut self) -> Option<u64> {
        let number = self.large + self.small.unwrap_or(0);
        *self = Reading::default();
        // "bir" is in every second sentence.
        Some(number).filter(|number| *number > 1)
    }

    /// Whether this word goes on with it, as "beş" does after "yirmi" and "yirmi" does not after "beş".
    fn takes(&self, value: u64) -> bool {
        let small = self.small.unwrap_or(0);
        match value {
            1..=9 => !self.in_digits && small % 10 == 0,
            10..=99 => !self.in_digits && small % 100 == 0,
            100 => !self.in_digits && small < 10,
            scale => self.large % (scale * 1000) == 0 && small < 1000,
        }
    }

    fn add(&mut self, value: u64) {
        match value {
            1..=99 => self.small = Some(self.small.unwrap_or(0) + value),
            100 => self.small = Some(self.small.unwrap_or(1) * 100),
            scale => self.large += self.small.take().unwrap_or(1) * scale,
        }
        self.in_digits = false;
    }
}

pub fn numbers(text: &str, turkish: bool) -> HashSet<u64> {
    let mut found = HashSet::new();
    let mut reading = Reading::default();
    let mut end = 0;
    each_word(text, |folded, at| {
        // Pairs of Chinese and Japanese characters overlap.
        let (between, before) = (text.get(end..at.start).unwrap_or(""), end);
        end = at.end;
        if let Ok(digits) = folded.parse::<u64>() {
            // 20.000 and 20,000
            if reading.in_digits && before > 0 && matches!(between, "." | ",") && folded.len() == 3 {
                reading.small = reading.small.and_then(|small| small.checked_mul(1000)?.checked_add(digits));
                return true;
            }
            found.extend(reading.end());
            reading = Reading { small: Some(digits), in_digits: true, ..Default::default() };
            return true;
        }
        let word = if turkish { value(folded, &text[at]) } else { None };
        let Some((value, goes_on)) = word else {
            found.extend(reading.end());
            return true;
        };
        if !between.trim().is_empty() || !reading.takes(value) {
            found.extend(reading.end());
        }
        reading.add(value);
        if !goes_on {
            found.extend(reading.end());
        }
        true
    });
    found.extend(reading.end());
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str) -> Vec<u64> {
        let mut found: Vec<u64> = numbers(text, true).into_iter().collect();
        found.sort_unstable();
        found
    }

    #[test]
    fn numbers_in_digits_and_in_words_are_the_same() {
        for (digits, words, number) in [
            ("%10 indirim", "yüzde on indirim", vec![10]),
            ("15 gün", "on beş gün", vec![15]),
            ("20.000 lira", "yirmi bin lira", vec![20_000]),
            ("20 bin lira", "yirmi bin lira", vec![20_000]),
            ("1.250.000", "bir milyon iki yüz elli bin", vec![1_250_000]),
            ("2027’de", "iki bin yirmi yedide", vec![2027]),
            ("3. çeyrek", "üçüncü çeyrek", vec![3]),
            ("ayın 10’unda", "ayın onunda", vec![10]),
            ("15’ine kadar", "on beşine kadar", vec![15]),
            ("saat 10:30", "saat on otuz", vec![10, 30]),
            ("150 kişi", "yüz elli kişi", vec![150]),
            ("1.000 adet", "bin adet", vec![1000]),
            ("6 ay", "altı ay", vec![6]),
        ] {
            assert_eq!((found(digits), found(words)), (number.clone(), number), "{digits}, {words}");
        }
        assert_eq!(found("üç dört kişi"), [3, 4]);
        assert_eq!(found("beş on dakika"), [5, 10]);
        assert_eq!(found("10.30 ile 12.5 arası"), [5, 10, 12, 30]);
    }

    #[test]
    fn words_that_only_look_like_a_number_are_none() {
        for text in ["masanın altında", "ona söyledim, onu aradım, onun işi", "yüzde kaç", "yüzünden", "binaya girdim", "yedik içtik", "kırıldı", "sekreter", "beşik", "bir de", "tek", "üçgen"] {
            assert!(found(text).is_empty(), "{text}: {:?}", found(text));
        }
        assert!(numbers("on time", false).is_empty(), "in another language only digits are read");
        assert_eq!(numbers("on 12 May", false), HashSet::from([12]));
        assert_eq!(numbers("予算会議は12時から", false), HashSet::from([12]));
    }
}
