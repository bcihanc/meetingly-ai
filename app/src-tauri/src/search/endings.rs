//! Whether two words are forms of one Turkish word: what follows their common stem must be endings that Turkish puts
//! there. A word comes folded (search.rs: ı is i, ş is s and so on) and as it was written. Only for Turkish texts.
//! Measured with word_pairs.rs and reviewed_pairs.txt. The usual stemmer for Turkish (Snowball) cuts "ürün" to "ür" and
//! "hata" to "ha".

use regex::Regex;
use std::sync::LazyLock;

/// Little words that look like the stem of longer words, or like a stem with an ending, and are neither.
const NO_STEMS: [&str; 12] = ["ana", "ben", "bir", "her", "için", "ile", "ise", "işte", "on", "sana", "sen", "with"];
/// Common words that look like a shorter word with an ending: "bugün" is not of "bug", "canlı" not of "can". They have
/// endings of their own, but they are never the form of a shorter word.
const WHOLE_WORDS: [&str; 64] = [
    "alan", "altın", "bakan", "banka", "basın", "başlık", "belli", "bilgisayar", "boya", "böyle", "bugün", "canlı", "elli", "emin", "gelir", "gider",
    "giderek", "güçlük", "güvenli", "güvenlik", "hakkında", "hâlâ", "hasta", "hata", "hatta", "hisse", "ihracat", "izin", "kalın", "kanun", "kapı",
    "kendi", "kesin", "kısa", "kimlik", "kişi", "koli", "kontrat", "kurulu", "lisans", "müşterek", "oyun", "öyle", "pazarlama", "pazartesi",
    "personel", "projeksiyon", "salı", "sayın", "sevgili", "sıra", "sorun", "sözlük", "şöyle", "tahsis", "toplam", "toplum", "toptan", "üstün",
    "varlık", "yakın", "yasa", "yeni", "yerli",
];
/// Forms of these that are also a form of a shorter word: "sorunun" is of the problem and of the question, "altında" in
/// the gold and under.
const TWO_READINGS: [(&str, &[&str]); 4] =
    [("altın", &["a", "i", "in", "da", "dan", "daki"]), ("sayın", &["in"]), ("sorun", &["un"]), ("üstün", &["e", "u", "un", "de", "den", "deki"])];
/// The same for verbs: "başla" is not of "baş".
const WHOLE_VERBS: [&str; 9] = ["bağla", "başla", "dinle", "hazırla", "kazan", "sağla", "söyle", "topla", "yolla"];
/// These take e and i although their vowel is a.
const LIGHT_ENDINGS: [&str; 10] = ["deal", "hal", "harf", "kalb", "lead", "leak", "lean", "saat", "stream", "team"];
/// These lose the vowel before their last letter when an ending starts with one: şehir, şehri.
const LOSE_A_VOWEL: [&str; 37] = [
    "agiz", "akil", "azim", "beyin", "boyun", "burun", "cisim", "devir", "emir", "fikir", "gogus", "gonul", "hacim", "hapis", "hukum", "ilim", "isim", "izin",
    "kayit", "kesir", "keyif", "kisim", "metin", "nakit", "nehir", "nesil", "ogul", "omur", "resim", "sabir", "sahis", "sehir", "sekil", "tavir", "vakit",
    "zehir", "zihin",
];
/// These double their last letter when an ending starts with a vowel: zam, zammı.
const DOUBLE_A_LETTER: [(&str, &str); 8] =
    [("af", "aff"), ("hak", "hakk"), ("hat", "hatt"), ("his", "hiss"), ("ret", "redd"), ("sir", "sirr"), ("tip", "tibb"), ("zam", "zamm")];
/// These take -ki: dün, dünkü.
const TIMES: [&str; 12] = ["aksam", "ay", "bugun", "dun", "gun", "hafta", "once", "sabah", "simdi", "sonra", "yarin", "yil"];
/// Short verbs. The first are no nouns too, so "veri" is not of "ver" and "satın" not of "sat".
const VERBS: [&str; 17] = ["ac", "al", "bak", "bil", "bul", "cik", "et", "gel", "git", "gor", "kal", "koy", "ol", "sat", "sor", "ver", "yap"];
/// Of the first, the ones with alır, gelir; the others have yapar.
const WITH_IR: [&str; 8] = ["al", "bil", "bul", "gel", "gor", "kal", "ol", "ver"];
const VERBS_AND_NOUNS: [&str; 11] = ["at", "bin", "cek", "coz", "gec", "ic", "in", "kes", "kur", "sec", "yaz"];

/// Verbs that end in a or e, unlike nouns such as "kira" and "süre". Longer ones with -la and -le need no entry.
const VERBS_IN_A: [&str; 16] = ["anla", "ara", "boya", "dene", "ekle", "iste", "işle", "izle", "kapa", "oyna", "öde", "önle", "sına", "tara", "uğra", "yaşa"];

/// The shortest noun that makes a verb with -la-: "onayladı" is of "onay", but "başladı" is not of "baş".
const LA_VERB_LETTERS: usize = 4;

struct Endings {
    after_consonant: Regex,
    after_vowel: Regex,
    la_verb: Regex,
    of_verbs: Regex,
    with_ar: Regex,
    with_ir: Regex,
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
    let made = format!("(?:lI(?:{some_v}|{many}|dIr)?|sIz(?:{some}|{many}|dIr)?|(?:lI|sIz)?lI[kg](?:{some}|{many}|tIr)?)");
    // yaptık, yapıyoruz, yapacak, yapmış, yapmak, yapma, yapan, yapıp, yapalım; yapıldı, yapmadık, yapmıyoruz
    let verb = |d: &str| {
        let past = |d: &str| format!("{d}I(?:m|n|k|nIz|lAr)?|{d}I[kg][a-z]*");
        let rest = format!("I?yor[a-z]*|y?AcA[kg][a-z]*|mIs[a-z]*|mAk|mA(?:{some_v}|{many})?|y?An(?:{many})?|y?Ip|y?AlIm");
        format!("(?:{}|{rest}|(?:I?[ln]|mA|I?[ln]mA)(?:{}|{rest})|mIyor[a-z]*)", past(d), past("d"))
    };
    // yapar, yaparız, yapardı, yaparsa; yapmaz; yapsın
    let habit = |vowel: &str| regex(&format!("(?:{vowel}r|mAz)(?:Iz|Im|lAr|sIn[a-z]*|dI[a-z]*|sA[a-z]*)?|sIn(?:lAr)?"));
    Endings {
        with_ar: habit("A"),
        with_ir: habit("I"),
        after_consonant: regex(&format!("{some}|{many}|{made}|[dt]Ir|[dt]I|mIs")),
        after_vowel: regex(&format!("{some_v}|{many}|{made}|dIr|ydI|ymIs")),
        la_verb: regex(&format!("lA(?:n|s|t|stIr|ndIr)?{}", verb("[dt]"))),
        // With the verb's own vowel, which it loses before -yor: bekledik, bekliyoruz.
        of_verbs: regex(&format!("{}|A{}", verb("[dt]"), verb("d"))),
    }
});

/// Whether this can be what stands behind the apostrophe of a name.
pub fn is_ending(folded: &str) -> bool {
    ENDINGS.after_consonant.is_match(folded) || ENDINGS.after_vowel.is_match(folded)
}

/// Whether the noun `stem` can have this ending, by its last letter alone.
fn fits_noun(stem: &str, ending: &str) -> bool {
    let endings = if stem.bytes().last().is_some_and(vowel) { &ENDINGS.after_vowel } else { &ENDINGS.after_consonant };
    ending.is_empty() || takes_ki(stem, ending) || endings.is_match(ending)
}

fn takes_ki(stem: &str, ending: &str) -> bool {
    matches!(ending, "ki" | "ku") && TIMES.contains(&stem)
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

    /// Whether it can start with a word of the lists. "başın" does not with "basın", but "basin" may, typed without marks.
    fn starts_with(&self, listed: &str) -> bool {
        let same = |(wanted, letter): (char, char)| wanted == letter || (letter.is_ascii() && super::fold(wanted) == super::fold(letter));
        self.folded.len() >= listed.chars().count() && listed.chars().zip(self.letters()).all(same)
    }

    /// Whether it is this word of a list, as it is written or typed without marks.
    pub fn is(&self, listed: &str) -> bool {
        self.folded.chars().count() == listed.chars().count() && self.starts_with(listed)
    }

    /// The one of WHOLE_WORDS that it is, or is a form of.
    fn whole_word(&self) -> Option<&'static str> {
        WHOLE_WORDS.iter().copied().find(|whole| {
            self.starts_with(whole) && {
                let (stem, ending) = self.folded.split_at(whole.chars().count());
                let two_readings = TWO_READINGS.iter().any(|(word, endings)| word == whole && endings.contains(&ending));
                // "kendini" and "pazartesinden" have endings that others do not have. Nothing else starts like the long ones.
                !two_readings && (stem == "kendi" || stem.len() > 7 || fits_noun(stem, ending))
            }
        })
    }

    fn whole_verb(&self) -> Option<&'static str> {
        WHOLE_VERBS.iter().copied().find(|whole| {
            let length = whole.chars().count();
            if self.starts_with(whole) {
                let (stem, ending) = self.folded.split_at(length);
                return fits_noun(stem, ending) || ENDINGS.of_verbs.is_match(ending);
            }
            // başlıyoruz
            whole.strip_suffix(vowel_letter).is_some_and(|start| self.starts_with(start)) && loses_its_vowel(&self.folded[length - 1..])
        })
    }

    /// Whether it is a verb as it stands before -mek, one that ends in a or e. "yasa" (law) is rather not "yaşa" without
    /// its mark.
    fn is_verb_in_a(&self) -> bool {
        let listed = |verb: &str| self.letters().eq(verb.chars()) || (verb.chars().count() == self.folded.len() && self.starts_with(verb) && self.whole_word().is_none());
        (self.folded.len() > 4 && (self.folded.ends_with("la") || self.folded.ends_with("le"))) || VERBS_IN_A.iter().any(|verb| listed(verb))
    }

    /// With its marks, because "iste" (ask for) is not "işte".
    fn is_little(&self) -> bool {
        NO_STEMS.iter().any(|little| self.letters().eq(little.chars()))
    }
}

/// Whether this follows a verb without its last vowel: "başl" and "ıyoruz".
fn loses_its_vowel(ending: &str) -> bool {
    ending.starts_with(['i', 'u']) && ending[1..].starts_with("yor")
}

fn vowel_letter(c: char) -> bool {
    c.is_ascii() && vowel(c as u8)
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
        if ending.is_empty() || takes_ki(stem, ending) {
            return true;
        }
        // "birim", "dilim" and "sürüm" are words of their own; "işimiz" is not.
        let mine = ending.starts_with(['i', 'u']) && ending[1..].starts_with('m') && !ending[1..].contains('z');
        if (mine && self.length < 4) || !self.voiced_alike(i) || !self.in_harmony(i) {
            return false;
        }
        fits_noun(stem, ending) || (self.length >= LA_VERB_LETTERS && ENDINGS.la_verb.is_match(ending))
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
        if self.words.iter().any(|word| NO_STEMS.iter().any(|little| little.chars().count() == self.length && word.starts_with(little))) {
            return false;
        }
        let both = |fits: &dyn Fn(usize) -> bool| fits(0) && fits(1);
        let bare = end_a.is_empty() || end_b.is_empty();
        // Of the last letters of verbs only t changes: gitti, gidiyor.
        let changes = !self.changed || stem.ends_with(['t', 'd']);
        let root = match stem {
            "ed" => "et",
            "gid" => "git",
            stem => stem,
        };
        let only_verb = VERBS.contains(&root);
        let habit = if WITH_IR.contains(&root) { &ENDINGS.with_ir } else { &ENDINGS.with_ar };
        let of_the_verb = |i: usize| self.parts(i).1.is_empty() || self.of_a_verb(i) || (only_verb && self.in_harmony(i) && habit.is_match(self.parts(i).1));
        if (only_verb || VERBS_AND_NOUNS.contains(&root)) && changes && both(&of_the_verb) {
            return true;
        }
        if only_verb {
            return false;
        }
        let letters = stem.as_bytes();
        if self.length == 2 {
            if self.changed {
                return false;
            }
            // ödedi, ödüyor: the verb has lost its vowel in the one, so its two letters are not the whole of it.
            let lost = |i: usize, j: usize| self.parts(i).1.starts_with(['a', 'e']) && loses_its_vowel(self.parts(j).1);
            if vowel(letters[0]) && !vowel(letters[1]) && (lost(0, 1) || lost(1, 0)) && both(&|i| self.of_a_verb(i)) {
                return true;
            }
            // iş, ev, ay; su, suyu, suyun
            let short = stem == "su" || (vowel(letters[0]) && !vowel(letters[1]));
            return bare && short && both(&|i| self.of_a_noun(i) || (stem == "su" && self.parts(i).1 == "yun"));
        }
        if !bare {
            // yaptık, yapacağız
            if changes && both(&|i| self.of_a_verb(i)) {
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

/// "zammı" as "zamı", so that it starts like "zam".
fn with_single_letter(word: &str) -> Option<String> {
    DOUBLE_A_LETTER.iter().find_map(|(single, double)| {
        let rest = word.strip_prefix(double).filter(|rest| starts_with_vowel(rest))?;
        Some(format!("{single}{rest}"))
    })
}

/// "başla" and "başlıyoruz", "öde" and "ödedik", "gönder" and "gönderdik": a verb without any ending and one with an
/// ending that no noun has.
fn of_a_bare_verb(word: Word, form: &str) -> bool {
    let verb = word.folded;
    if verb.len() > 4 && !verb.ends_with(vowel_letter) {
        return form.strip_prefix(verb).is_some_and(|ending| ENDINGS.of_verbs.is_match(ending));
    }
    let Some(stem) = verb.strip_suffix(['a', 'e']).filter(|_| word.is_verb_in_a()) else { return false };
    if let Some(ending) = form.strip_prefix(verb) {
        let like_a_noun = ending.starts_with('m') && !matches!(ending, "mak" | "mek");
        return !like_a_noun && !ending.starts_with('t') && ENDINGS.of_verbs.is_match(ending);
    }
    form.strip_prefix(stem).is_some_and(loses_its_vowel)
}

/// Whether two words that are no forms of one word may still have to do with each other. `alike`: their first letters
/// are the same. "toplam" has nothing to do with "toplantı", but "toplumsal" has with "toplum".
pub fn may_belong(a: Word, b: Word, alike: bool) -> bool {
    match (a.whole_word(), b.whole_word()) {
        (Some(whole), None) => b.starts_with(whole),
        (None, Some(whole)) => a.starts_with(whole),
        (x, y) => alike && x == y,
    }
}

/// Whether two words are forms of the same Turkish word.
pub fn same_word(a: Word, b: Word) -> bool {
    if a.folded == b.folded {
        return true;
    }
    let unlike = |word: Word| !word.folded.is_ascii() || word.folded.len() < 2 || word.is_little();
    if unlike(a) || unlike(b) || a.folded.as_bytes()[0] != b.folded.as_bytes()[0] {
        return false;
    }
    // The stem of a whole word is not shorter than the word.
    let whole = |word: Word| word.whole_word().or_else(|| word.whole_verb());
    let least = match (whole(a), whole(b)) {
        (Some(x), Some(y)) => return x == y,
        (x, y) => x.or(y).map_or(2, |whole| whole.chars().count()),
    };
    if related(a, b, least) {
        return true;
    }
    let restored = |word: Word| with_lost_vowel(word.folded).or_else(|| with_single_letter(word.folded));
    let (full_a, full_b) = (restored(a), restored(b));
    if full_a.is_none() && full_b.is_none() {
        return false;
    }
    // The letters of a restored word no longer stand where they were written. As a capital, I says nothing about ı and i.
    let (written_a, written_b) = (full_a.as_deref().map(|full| full.replace('i', "I")), full_b.as_deref().map(|full| full.replace('i', "I")));
    let a = full_a.as_deref().zip(written_a.as_deref()).map_or(a, |(folded, written)| Word { folded, written });
    let b = full_b.as_deref().zip(written_b.as_deref()).map_or(b, |(folded, written)| Word { folded, written });
    a.folded == b.folded || related(a, b, least)
}

/// Whether they have a stem of at least `least` letters in common.
fn related(a: Word, b: Word, least: usize) -> bool {
    let common = a.folded.bytes().zip(b.folded.bytes()).take_while(|(x, y)| x == y).count();
    // kitap and kitabı: the hard letter ends the word or stands before a consonant, the soft one before a vowel.
    let turns = |hard: &str, into: &str| {
        let letter = |word: &str| word.as_bytes().get(common).copied();
        letter(hard).and_then(soft).is_some_and(|c| letter(into) == Some(c)) && !starts_with_vowel(&hard[common + 1..]) && starts_with_vowel(&into[common + 1..])
    };
    let pair = |length, changed| length >= least && Pair { words: [a, b], length, changed }.same_word();
    ((turns(a.folded, b.folded) || turns(b.folded, a.folded)) && pair(common + 1, true))
        || (2..=common).rev().any(|length| pair(length, false))
        || [(a, b.folded), (b, a.folded)].into_iter().any(|(verb, form)| verb.folded.len() >= least && of_a_bare_verb(verb, form))
}
