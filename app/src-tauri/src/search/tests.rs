use super::word_pairs::*;
use super::*;

/// Whether a search for the one word finds a text that holds only the other.
fn finds(wanted: &str, word: &str, turkish: bool) -> bool {
    rank(wanted, &[(word, turkish)]).len() == 1
}

/// Whether it found one when a word was its first five letters, in every language.
fn found_by_five_letters(wanted: &str, word: &str) -> bool {
    finds(wanted, word, false)
}

/// How many of the pairs that belong together are found, how many of the others are kept apart, and all that go wrong.
fn right(rule: impl Fn(&str, &str) -> bool, same: &[(&str, &str)], other: &[(&str, &str)]) -> (usize, usize, Vec<String>) {
    let wrong = |pairs: &[(&str, &str)], same: bool| pairs.iter().filter(|(a, b)| rule(a, b) != same).map(|(a, b)| format!("{a}/{b}")).collect::<Vec<_>>();
    let (missed, false_ones) = (wrong(same, true), wrong(other, false));
    (same.len() - missed.len(), other.len() - false_ones.len(), [missed, false_ones].concat())
}

type Pairs = Vec<(&'static str, &'static str)>;

/// One part of reviewed_pairs.txt: the pairs that belong together, and the others.
fn reviewed(part: &str) -> (Pairs, Pairs) {
    let (mut same, mut other) = (vec![], vec![]);
    let text = include_str!("reviewed_pairs.txt").split(&format!("[{part}]\n")).nth(1).unwrap();
    for (word, forms) in text.lines().take_while(|line| !line.starts_with('[')).filter_map(|line| line.split_once(':')) {
        let (belong, stand_apart) = forms.split_once('|').unwrap_or((forms, ""));
        same.extend(belong.split_whitespace().map(|form| (word, form)));
        other.extend(stand_apart.split_whitespace().map(|form| (word, form)));
    }
    (same, other)
}

/// Right are, of the pairs that belong together and of the others:
///
/// | | Pairs | First five letters | Turkish rule |
/// |---|---|---|---|
/// | word_pairs.rs, Turkish | 104 + 81 | 31 + 76 | 104 + 79 |
/// | reviewed_pairs.txt, Turkish | 585 + 449 | 268 + 420 | 575 + 420 |
/// | reviewed_pairs.txt, second review | 156 + 88 | 75 + 86 | 156 + 83 |
/// | reviewed_pairs.txt, verbs | 95 + 3 | 23 + 3 | 95 + 3 |
/// | word_pairs.rs, English | 22 + 37 | 18 + 33 | not used |
/// | reviewed_pairs.txt, English | 57 + 74 | 21 + 71 | not used |
///
/// Some of the lists of words in endings.rs were made after reading both, so they say what the rule can do and not how
/// good it is with words that nobody has thought of.
#[test]
fn turkish_words_are_found_in_all_their_forms_and_other_languages_as_before() {
    let turkish_rule = |wanted: &str, word: &str| finds(wanted, word, true);
    let count = |rule: &dyn Fn(&str, &str) -> bool, (same, other): &(Pairs, Pairs)| {
        let (found, apart, wrong) = right(rule, same, other);
        println!("{wrong:?}");
        ((found, same.len()), (apart, other.len()))
    };
    let own = (TURKISH_SAME.to_vec(), TURKISH_OTHER.to_vec());
    assert_eq!(count(&found_by_five_letters, &own), ((31, 104), (76, 81)));
    assert_eq!(count(&turkish_rule, &own), ((104, 104), (79, 81)));
    assert_eq!(count(&found_by_five_letters, &reviewed("Turkish")), ((268, 585), (420, 449)));
    assert_eq!(count(&turkish_rule, &reviewed("Turkish")), ((575, 585), (420, 449)));
    assert_eq!(count(&found_by_five_letters, &reviewed("Turkish, second review")), ((75, 156), (86, 88)));
    assert_eq!(count(&turkish_rule, &reviewed("Turkish, second review")), ((156, 156), (83, 88)));
    assert_eq!(count(&found_by_five_letters, &reviewed("Turkish verbs")), ((23, 95), (3, 3)));
    assert_eq!(count(&turkish_rule, &reviewed("Turkish verbs")), ((95, 95), (3, 3)));
    assert_eq!(count(&found_by_five_letters, &(ENGLISH_SAME.to_vec(), ENGLISH_OTHER.to_vec())), ((18, 22), (33, 37)));
    assert_eq!(count(&found_by_five_letters, &reviewed("English")), ((21, 57), (71, 74)));
}

/// The lines that a question finds, best first.
fn lines<'a>(question: &str, lines: &[&'a str], turkish: bool) -> Vec<&'a str> {
    let texts: Vec<Text> = lines.iter().map(|line| (*line, turkish)).collect();
    rank(question, &texts).into_iter().map(|(i, _)| lines[i]).collect()
}

#[test]
fn a_question_finds_its_lines_before_those_with_a_similar_word() {
    let bugs = [
        "Bugün gündemimizde üç konu var.", "Bugünkü demo iyi geçti.", "Teklifi bugün göndereceğiz.", "Ödeme ekranındaki bug'ı Mehmet çözecek.",
        "Müşteri bugün geri dönüş yapacak.", "Bugün sunucuda yavaşlık vardı.", "Giriş sayfasındaki bug bu sürüme yetişmiyor.",
    ];
    assert_eq!(lines("Hangi bug'lar hâlâ açık?", &bugs, true), [bugs[3], bugs[6]]);
    let can = ["Yeni sürüm salı günü canlıya çıkıyor.", "Canlı ortamda hata yok.", "Canlıda test ettik.", "Can cuma gününe kadar dökümanı yazacak."];
    assert_eq!(lines("Can ne söz verdi?", &can, true), [can[3]]);
    let zam = ["Personel zammı yüzde otuz olarak konuşuldu.", "Rapor yarına kalsın.", "Zaman kalmadı."];
    assert_eq!(lines("Zam ne kadar?", &zam, true), [zam[0]]);
    // An English meeting: "time" is not "Tim" with a Turkish ending.
    let tim = ["We have time until Friday.", "It takes time to test.", "Tim will send the contract on Monday.", "The last time it failed."];
    assert_eq!(lines("What did Tim promise?", &tim, false), [tim[2]]);
}

fn words(text: &str) -> Vec<String> {
    let mut words = vec![];
    each_word(text, |word, _| {
        words.push(word.to_string());
        true
    });
    words
}

#[test]
fn words_are_compared_without_capitals_and_turkish_letters() {
    assert_eq!(words("İSTANBUL'daki fiyatları"), ["istanbul", "daki", "fiyatlari"]);
    assert_eq!(words("IŞIK ışık"), ["isik", "isik"]); // I, İ and ı all become i
    assert_eq!(words("ÇAĞRI Öğün, kâr"), ["cagri", "ogun", "kar"]);
    // Letters whose marks are written separately.
    assert_eq!(words("I\u{307}zmir, 2026! mu\u{308}s\u{327}teri dag\u{306}"), ["izmir", "2026", "musteri", "dag"]);
    assert_eq!(words("Встреча naïve"), ["встреча", "naïve"]);
}

#[test]
fn a_word_comes_with_its_place() {
    let text = "Şu I\u{307}ş, 価格交渉";
    let mut found = vec![];
    each_word(text, |_, at| {
        found.push(text[at].to_string());
        true
    });
    assert_eq!(found, ["Şu", "I\u{307}ş", "価格", "格交", "交渉"]);
}

#[test]
fn chinese_and_japanese_are_cut_into_pairs_and_korean_keeps_its_words() {
    assert_eq!(words("価格交渉"), ["価格", "格交", "交渉"]);
    assert_eq!(words("ab価cd"), ["ab", "価", "cd"]);
    assert_eq!(words("コーヒー"), ["コー", "ーヒ", "ヒー"]);
    assert_eq!(words("가격 협상"), ["가격", "협상"]);
}

#[test]
fn little_words_are_not_taken_for_a_stem() {
    for (wanted, word) in [("iş", "işte"), ("iş", "ise"), ("iç", "için"), ("il", "ile"), ("birim", "bir"), ("sanayi", "sana"), ("yan", "yani"), ("geç", "gece"), ("soru", "sorun"), ("kat", "kadın"), ("yok", "yoğun"),
        ("hak", "hakkında"), ("his", "hisse"), ("su", "sunum"), ("kaza", "kazandık"), ("kent", "kendini"), ("oy", "öyle"), ("sat", "satın"), ("ver", "veri")] {
        assert!(!finds(wanted, word, true) && !finds(word, wanted, true), "{wanted}/{word}");
    }
    // The letters that stand for others when typed without them do not get in the way.
    for (wanted, word) in [("guc", "gücü"), ("suc", "suçu"), ("yil", "yılı"), ("plan", "plani"), ("urun", "urunler"), ("ürün", "urunleri"),
        ("hak", "hakkını"), ("sır", "sırrı"), ("ret", "reddi"), ("dün", "dünkü"), ("lead", "leadler"), ("etmek", "ediyoruz"), ("ödedi", "ödüyor"), ("kaz", "kazlar")] {
        assert!(finds(wanted, word, true), "{wanted}/{word}");
    }
}

#[test]
fn words_with_two_readings_belong_to_both() {
    for (one, other, word) in [("soru", "sorun", "sorunun"), ("sayı", "sayın", "sayının"), ("alt", "altın", "altında"), ("üst", "üstün", "üstünde")] {
        assert!(finds(one, word, true) && finds(other, word, true), "{word}");
        assert!(!finds(one, other, true) && !finds(other, one, true), "{one}/{other}");
    }
}

#[test]
fn a_noun_that_ends_like_a_verb_is_none() {
    for (noun, verb) in [
        ("kira", "kırıyor"), ("yasa", "yaşıyoruz"), ("yasa", "yaşadık"), ("göre", "görüyoruz"), ("bile", "biliyoruz"), ("bina", "biniyor"), ("süre", "sürüyor"),
        ("yaka", "yakıyor"), ("para", "parıyor"), ("kasa", "kasıyor"),
    ] {
        assert!(!finds(noun, verb, true) && !finds(verb, noun, true), "{noun}/{verb}");
    }
    for (verb, form) in [
        ("ara", "arıyoruz"), ("öde", "ödedik"), ("iste", "istiyoruz"), ("bekle", "bekliyoruz"), ("onayla", "onayladık"), ("dene", "deniyoruz"), ("yaşa", "yaşıyoruz"),
        ("almak", "alır"), ("vermek", "versin"), ("olmak", "olmaz"), ("yapmak", "yapar"), ("etmek", "eder"), ("bakmak", "bakarız"),
    ] {
        assert!(finds(verb, form, true) && finds(form, verb, true), "{verb}/{form}");
    }
    // These look like forms of short verbs and are nouns.
    for (verb, noun) in [("gel", "gelir"), ("git", "gider"), ("sat", "satır"), ("bak", "bakır"), ("ver", "versiyon"), ("git", "gitar")] {
        assert!(!finds(verb, noun, true), "{verb}/{noun}");
    }
}

#[test]
fn words_made_of_a_word_that_is_never_cut_shorter_are_found_last() {
    let texts = [("Kişisel veriler", true), ("Kişiler geldi", true), ("Kış geldi", true)];
    assert_eq!(rank("kişi", &texts).iter().map(|r| r.0).collect::<Vec<_>>(), [1, 0]);
    for (word, made) in [("ihracat", "ihracatçılar"), ("banka", "bankacılık"), ("toplum", "toplumsal"), ("yasa", "yasal"), ("oyun", "oyuncu"), ("kısa", "kısaltma")] {
        assert!(finds(word, made, true) && finds(made, word, true), "{word}/{made}");
    }
}

fn fit_of(wanted: &str, word: &str) -> Option<Fit> {
    let mut query = Query::typed(wanted);
    let mut best = None;
    each_word(word, |folded, at| {
        best = query.fits(folded, &word[at], true).first().map(|(_, fit)| *fit);
        false
    });
    best
}

#[test]
fn a_word_in_its_own_letters_fits_better_than_one_in_others() {
    use Fit::*;
    for (wanted, word, fit) in [
        ("toplantı", "toplantıda", Some(Word)),
        ("toplanti", "toplantıda", Some(OtherLetters)),
        ("kullanım", "kullanıcı", Some(Beginning)),
        // They begin alike, but the one is a word that has nothing to do with the other.
        ("toplantı", "toplam", None),
        ("açı", "açısı", Some(Word)),
        ("açı", "acı", Some(OtherLetters)),
        // It is the ending that changes the letter, not the one who typed it.
        ("ağaç", "ağacı", Some(Word)),
        ("ağacı", "AĞAÇLAR", Some(Word)),
        ("suc", "suçu", Some(OtherLetters)),
        ("ışık", "IŞIK", Some(Word)),
        ("istanbul", "İstanbul", Some(Word)),
        // The last word may still be being typed.
        ("müş", "müşteri", Some(Unfinished)),
        ("mus", "müşteri", Some(OtherLetters)),
        ("kitab", "kitabı", Some(Word)),
        ("ürünl", "ürünler", Some(Unfinished)),
        ("kita", "kitap", Some(Unfinished)),
        ("k", "kitap", Some(Unfinished)),
        ("kitabx", "kitabı", Some(Beginning)),
        ("kara", "kitap", None),
    ] {
        assert_eq!(fit_of(wanted, word), fit, "{wanted}/{word}");
    }
}

#[test]
fn ranks_by_shared_words_and_leaves_out_texts_without_any() {
    assert_eq!(rank("fiyat teklifi", &[("hava güzel", true), ("yeni fiyatı teklif ettik", true)])[0].0, 1);
    let texts = ["budget budget and the schedule", "the weather", "the budget, the price and the schedule", "the lunch"].map(|text| (text, false));
    let ranked = rank("price budget", &texts);
    assert_eq!(ranked.iter().map(|r| r.0).collect::<Vec<_>>(), [2, 0]); // the rare word counts for more
    assert!(ranked[0].1 > ranked[1].1 && ranked[1].1 > 0.0);
    assert!(rank("   ", &texts).is_empty() && rank("price", &[]).is_empty());
}

#[test]
fn the_same_letters_rank_first_and_other_letters_are_still_found() {
    let order = |query: &str, texts: &[&str]| rank(query, &texts.iter().map(|text| (*text, true)).collect::<Vec<_>>()).iter().map(|r| r.0).collect::<Vec<_>>();
    assert_eq!(order("açı", &["acı biber", "açı ölçer"]), [1, 0]);
    assert_eq!(order("aci", &["acı biber", "açı ölçer"]), [0, 1], "typed without Turkish letters it can be either");
    // Forms of one word in a question count once.
    let score = |query: &str| rank(query, &[("ürün hazır", true), ("hava güzel", true)])[0].1;
    assert_eq!(score("ürün ürünler ürünleri"), score("ürün"));
}

#[test]
fn the_marks_are_on_the_typed_letters_or_on_the_whole_word() {
    let marked = |query: &str, text: &str| Query::typed(query).marks(text, true).into_iter().map(|at| text[at].to_string()).collect::<Vec<_>>();
    assert_eq!(marked("the pric", "Pricing and repricing: the PRICE"), ["Pric", "the", "PRIC"]);
    assert_eq!(marked("ürün", "Ürünleri, ÜRÜN ve üretim"), ["Ürün", "ÜRÜN"]);
    assert_eq!(marked("kitap", "Kitabı ve kitapları"), ["Kitabı", "kitap"]);
    assert_eq!(marked("musteri", "yeni müşterimiz"), ["müşteri"]);
    // A word with the same beginning is marked only where there is no better one.
    assert_eq!(marked("kullanım", "kullanıcı kullanımları"), ["kullanım"]);
    assert_eq!(marked("kullanım", "kullanıcı sayısı"), ["kullanıcı"]);
    assert_eq!(marked("価格交渉", "新価格交渉中"), ["価格交渉"]);
    assert_eq!(marked("mu\u{308}s\u{327}", "Müşteri"), ["Müş"]);
    assert_eq!(marked("(now) ?", "what (now)?"), ["now"]);
    assert!(marked("  ", "abc").is_empty());
}

#[test]
fn an_ending_behind_an_apostrophe_is_not_a_word_of_the_query() {
    let words = |query: &str| Query::typed(query).words.into_iter().map(|w| w.folded).collect::<Vec<_>>();
    assert_eq!(words("Ayşe'nin raporu, Şubat’ta"), ["ayse", "raporu", "subat"]);
    assert_eq!(words("SAP'ye geçiş"), ["sap", "gecis"]);
    // Other languages keep what stands there.
    assert_eq!(words("l'argent John's"), ["l", "argent", "john", "s"]);
    assert_eq!(words("'da' ve de"), ["da", "ve", "de"]);
    assert_eq!(rank("Ayşe'nin raporu", &[("Bora'nın notu", true), ("Ayşe raporu bitirdi", true)]).iter().map(|r| r.0).collect::<Vec<_>>(), [1]);
}

#[test]
fn a_question_has_names_topics_and_words_that_ask_for_nothing() {
    use Role::{Filler, Name, Topic};
    let names = ["Ayşe Yılmaz", "Mehmet", "Can", "Kim"];
    let named = |question: &str| {
        let (is_named, roles) = roles(question, &names);
        (names.into_iter().zip(is_named).filter(|(_, is_named)| *is_named).map(|(name, _)| name).collect::<Vec<_>>(), roles)
    };
    assert_eq!(named("Ayşe'nin bütçe için dediği neydi?"), (vec!["Ayşe Yılmaz"], vec![Name, Topic, Filler, Filler, Filler]));
    assert_eq!(named("mehmete ve yilmaza ne kaldi"), (vec!["Ayşe Yılmaz", "Mehmet"], vec![Name, Filler, Name, Filler, Topic]));
    assert_eq!(named("What did Can say about the offer?"), (vec!["Can"], vec![Filler, Filler, Name, Filler, Filler, Filler, Topic]));
    // Kim is "who" in Turkish, and these words only begin like a name.
    assert_eq!(named("Kim ne dedi?").0, [""; 0]);
    assert_eq!(named("Ayşegül canlı yayında mıydı?").0, [""; 0]);
    assert_eq!(named(""), (vec![], vec![]));
    let role = |word: &str| named(word).1[0];
    // As it is written, or without its Turkish letters.
    for word in ["için", "icin", "İçin", "İÇİN", "hakkında", "HAKKINDA", "hakkinda", "söyledi", "soyledi", "kim", "KİM", "KIM", "what"] {
        assert_eq!(role(word), Filler, "{word}");
    }
    // These are the English "is", "on" and "at", or the Turkish "şu", only when nobody looks at the letters. And who types
    // "is" or "on" can mean "iş" or "ön".
    for word in ["iş", "İş", "is", "su", "şu", "ön", "on", "at", "it", "IT", "his", "an", "en", "toplantı", "toplanti", "meeting", "özet", "ozet", "zaman", "talk", "neden", "olur", "Said"] {
        assert_eq!(role(word), Topic, "{word}");
    }
}
