//! Whether two words are forms of one Turkish word: what follows their common stem must be endings that Turkish puts
//! there. A word comes folded (search.rs: ı is i, ş is s and so on) and as it was written.
//! Measured with word_pairs.rs. The usual stemmer for Turkish (Snowball) got 143 of the 182 pairs, this gets 176: that one
//! cuts "ürün" to "ür" and "hata" to "ha".

use regex::Regex;
use std::sync::LazyLock;

/// Little words that look like a stem with an ending, or like the stem of longer words, and are neither.
const NO_STEMS: [&str; 12] = ["ana", "ben", "bir", "her", "icin", "ile", "ise", "iste", "on", "sana", "sen", "with"];
/// These take e and i although their vowel is a.
const LIGHT_ENDINGS: [&str; 4] = ["hal", "harf", "kalb", "saat"];
/// These lose the vowel before their last letter when an ending starts with one: şehir, şehri.
const LOSE_A_VOWEL: [&str; 37] = [
    "agiz", "akil", "azim", "beyin", "boyun", "burun", "cisim", "devir", "emir", "fikir", "gogus", "gonul", "hacim", "hapis", "hukum", "ilim", "isim", "izin",
    "kayit", "kesir", "keyif", "kisim", "metin", "nakit", "nehir", "nesil", "ogul", "omur", "resim", "sabir", "sahis", "sehir", "sekil", "tavir", "vakit",
    "zehir", "zihin",
];

/// The shortest noun that makes a verb with -la-: "onayladı" is of "onay", but "başladı" is not of "baş".
const LA_VERB_LETTERS: usize = 4;

struct Endings {
    after_consonant: Regex,
    after_vowel: Regex,
    la_verb: Regex,
    of_verbs: Regex,
}

static ENDINGS: LazyLock<Endings> = LazyLock::new(|| {
    // A stands for a and e, I for ı, i, u and ü.
    let regex = |pattern: &str| Regex::new(&format!("^(?:{})$", pattern.replace('A', "[ae]").replace('I', "[iu]"))).unwrap();
    // iş: işi, işe, işin, işte, işten, işteki, işle; işini, işine, işinde, işiyle; işimiz, işiniz, işim and their cases
    let case = "(?:I|A|In|InkI|[dt]A|[dt]An|[dt]AkI|lA)";
    let his = "I(?:nI|nA|nIn|ndA|ndAn|ndAkI|ylA|dIr)?";
    let some = format!("(?:{case}|{his}|(?:Im|ImIz|InIz){case}?)");
    // hata: hatayı, hataya, hatanın, hatada, hatayla; hatası, hatasını; hatamız, hatanız
    let some_v = format!("(?:yI|yA|nIn|nInkI|dA|dAn|dAkI|ylA|s{his}|(?:mIz|nIz){case}?)");
    let many = format!("lAr(?:{some}|dIr)?");
    // haftalı, hatasız, haftalık
    let made = format!("(?:lI(?:{some_v}|{many}|dIr)?|sIz(?:{some}|{many}|dIr)?|lI[kg](?:{some}|{many}|tIr)?)");
    // After the verb's own vowel, which it loses before -yor: bekledik, bekliyoruz.
    let verb = |d: &str| {
        format!("(?:{d}I(?:m|n|k|nIz|lAr)?|{d}I[kg][a-z]*|I?yor[a-z]*|y?AcA[kg][a-z]*|mIs[a-z]*|mAk|mA(?:{some_v}|{many})?|y?An(?:{many})?|y?Ip)")
    };
    Endings {
        after_consonant: regex(&format!("{some}|{many}|{made}|[dt]Ir|[dt]I")),
        after_vowel: regex(&format!("{some_v}|{many}|{made}|dIr|ydI")),
        la_verb: regex(&format!("lA(?:n|s|t|stIr|ndIr)?{}", verb("[dt]"))),
        of_verbs: regex(&format!("{}|A{}", verb("[dt]"), verb("d"))),
    }
});

/// Whether this can be what stands behind the apostrophe of a name.
pub fn is_ending(folded: &str) -> bool {
    ENDINGS.after_consonant.is_match(folded) || ENDINGS.after_vowel.is_match(folded)
}

/// A word of the query or of a text.
#[derive(Clone, Copy)]
pub struct Word<'a> {
    pub folded: &'a str,
    pub written: &'a str,
}

impl Word<'_> {
    /// Its letters as they were written, in lowercase. A capital I stays, because it can be ı or i.
    pub fn letters(&self) -> impl Iterator<Item = char> + '_ {
        let lower = |c: char| match c {
            'I' => 'I',
            'İ' => 'i',
            c => c.to_lowercase().next().unwrap_or(c),
        };
        self.written.chars().filter(|c| !super::is_mark(*c)).map(lower)
    }
}

fn vowel(c: u8) -> bool {
    matches!(c, b'a' | b'e' | b'i' | b'o' | b'u')
}

pub fn starts_with_vowel(text: &str) -> bool {
    text.bytes().next().is_some_and(vowel)
}

/// The consonant that p, t and k turn into before a vowel. ç turns into c, which is the same folded letter.
fn soft(c: u8) -> Option<u8> {
    match c {
        b'p' => Some(b'b'),
        b't' => Some(b'd'),
        b'k' => Some(b'g'),
        _ => None,
    }
}

/// Two words that start with the same `length` letters. `changed` when the last one is hard in the one word and soft in
/// the other.
struct Pair<'a> {
    words: [Word<'a>; 2],
    length: usize,
    changed: bool,
}

impl Pair<'_> {
    fn parts(&self, i: usize) -> (&str, &str) {
        self.words[i].folded.split_at(self.length)
    }

    /// Whether the stem takes e (true) or a (false) in its endings; None when the letters do not tell. A plain o, u or i
    /// may stand for ö, ü or ı where somebody typed without them, so it counts only when little else speaks for the
    /// ending: "use" is not of "us", nor "note" of "not".
    fn light(&self, stem: &str, ending: &str) -> Option<bool> {
        let at = stem.bytes().rposition(vowel)?;
        let written = |wanted: &[char]| self.words.iter().any(|word| word.letters().nth(at).is_some_and(|c| wanted.contains(&c)));
        match stem.as_bytes()[at] {
            _ if LIGHT_ENDINGS.contains(&stem) => None,
            b'a' => Some(false),
            b'e' => Some(true),
            _ if written(&['ö', 'ü']) => Some(true),
            _ if written(&['ı']) => Some(false),
            c if starts_with_vowel(ending) && !written(&['I']) => Some(c == b'i'),
            _ => None,
        }
    }

    /// The vowels of an ending follow the stem's last one.
    fn in_harmony(&self, i: usize) -> bool {
        let (stem, ending) = self.parts(i);
        let mut light = self.light(stem, ending);
        // "yani" is not of "yan". In a longer stem it is rather typed without ı.
        if self.length == 3 && light == Some(false) && ending == "i" && stem.as_bytes()[1] == b'a' && self.words[i].letters().nth(3) == Some('i') {
            return false;
        }
        ending.bytes().all(|c| {
            let fits = !matches!((c, light), (b'a', Some(true)) | (b'e', Some(false)));
            light = match c {
                b'a' | b'o' => Some(false),
                b'e' => Some(true),
                _ => light,
            };
            fits
        })
    }

    /// d after a voiced sound, t after the others.
    fn voiced_alike(&self, i: usize) -> bool {
        let (stem, ending) = self.parts(i);
        let hard = stem.ends_with(['c', 'f', 'h', 'k', 'p', 's', 't']);
        if hard { !ending.starts_with('d') } else { !ending.starts_with('t') }
    }

    fn of_a_noun(&self, i: usize) -> bool {
        let (stem, ending) = self.parts(i);
        if ending.is_empty() {
            return true;
        }
        // "birim", "dilim" and "sürüm" are words of their own; "işimiz" is not.
        let mine = ending.starts_with(['i', 'u']) && ending[1..].starts_with('m') && !ending[1..].contains('z');
        if (mine && self.length < 4) || !self.voiced_alike(i) || !self.in_harmony(i) {
            return false;
        }
        let endings = if stem.bytes().last().is_some_and(vowel) { &ENDINGS.after_vowel } else { &ENDINGS.after_consonant };
        endings.is_match(ending) || (self.length >= LA_VERB_LETTERS && ENDINGS.la_verb.is_match(ending))
    }

    fn of_a_verb(&self, i: usize) -> bool {
        self.voiced_alike(i) && self.in_harmony(i) && ENDINGS.of_verbs.is_match(self.parts(i).1)
    }

    /// "yok" and "yoğun", "kat" and "kadın", "geç" and "gece" are different words. In words this short only p changes,
    /// and the ç of "güç".
    fn changes_too_much(&self, stem: &str) -> bool {
        let last = |i: usize| self.words[i].letters().nth(2);
        let c_changes = (0..2).any(|i| self.parts(i).1.is_empty() && last(i) == Some('ç') && last(1 - i) == Some('c'));
        self.length == 3 && ((self.changed && !stem.ends_with(['p', 'b'])) || (c_changes && stem != "guc"))
    }

    fn same_word(&self) -> bool {
        let ((stem, end_a), (_, end_b)) = (self.parts(0), self.parts(1));
        if NO_STEMS.contains(&stem) {
            return false;
        }
        let both = |fits: &dyn Fn(usize) -> bool| fits(0) && fits(1);
        let bare = end_a.is_empty() || end_b.is_empty();
        let letters = stem.as_bytes();
        if self.length == 2 {
            // iş, ev, ay
            return bare && vowel(letters[0]) && !vowel(letters[1]) && both(&|i| self.of_a_noun(i));
        }
        if !bare {
            // yaptık, yapacağız; of the last letters only t changes: gitti, gidiyor
            if (!self.changed || stem.ends_with(['t', 'd'])) && both(&|i| self.of_a_verb(i)) {
                return true;
            }
            // No word stands alone here, so the stem may be none: "soru" and "sorun" have no "sor" in common, and
            // "bilgi" and "bilge" no "bilg".
            let own_vowel = |ending: &str| starts_with_vowel(ending) && !matches!(ending, "in" | "un");
            let short = self.length == 3 && (own_vowel(end_a) || own_vowel(end_b) || (starts_with_vowel(end_a) && starts_with_vowel(end_b)));
            let no_word = !self.changed && !vowel(letters[self.length - 2]) && stem.ends_with(['b', 'd', 'g', 'l', 'n', 'r', 'v', 'y', 'z']);
            if short || no_word {
                return false;
            }
        }
        !self.changes_too_much(stem) && both(&|i| self.of_a_noun(i))
    }
}

/// "şehri" as "şehiri", so that it starts like "şehir".
fn with_lost_vowel(word: &str) -> Option<String> {
    LOSE_A_VOWEL.iter().find_map(|full| {
        let (start, end) = full.split_at(full.len() - 2);
        let rest = word.strip_prefix(start)?;
        let (lost, last) = (&end[..1], end.as_bytes()[1]);
        let goes_on = rest.bytes().next().is_some_and(|c| c == last || soft(last) == Some(c)) && starts_with_vowel(&rest[1..]);
        goes_on.then(|| format!("{start}{lost}{rest}"))
    })
}

/// Whether two words are forms of the same Turkish word.
pub fn same_word(a: Word, b: Word) -> bool {
    if a.folded == b.folded {
        return true;
    }
    let unlike = |word: &str| !word.is_ascii() || word.len() < 2 || NO_STEMS.contains(&word);
    if unlike(a.folded) || unlike(b.folded) || a.folded[..2] != b.folded[..2] {
        return false;
    }
    let (full_a, full_b) = (with_lost_vowel(a.folded), with_lost_vowel(b.folded));
    // The letters of a word that got its vowel back no longer stand where they were written.
    let a = full_a.as_deref().map_or(a, |full| Word { folded: full, written: full });
    let b = full_b.as_deref().map_or(b, |full| Word { folded: full, written: full });
    let common = a.folded.bytes().zip(b.folded.bytes()).take_while(|(x, y)| x == y).count();
    // kitap and kitabı: the hard letter ends the word or stands before a consonant, the soft one before a vowel.
    let turns = |hard: &str, into: &str| {
        let letter = |word: &str| word.as_bytes().get(common).copied();
        letter(hard).and_then(soft).is_some_and(|c| letter(into) == Some(c)) && !starts_with_vowel(&hard[common + 1..]) && starts_with_vowel(&into[common + 1..])
    };
    let pair = |length, changed| Pair { words: [a, b], length, changed }.same_word();
    ((turns(a.folded, b.folded) || turns(b.folded, a.folded)) && pair(common + 1, true)) || (2..=common).rev().any(|length| pair(length, false))
}
