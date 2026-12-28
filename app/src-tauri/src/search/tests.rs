use super::word_pairs::*;
use super::*;

/// Whether a search for the one word finds a text that holds only the other.
fn finds(wanted: &str, word: &str) -> bool {
    rank(wanted, &[word]).len() == 1
}

/// How many of the pairs the search gets right, and the others.
fn right(same: &[(&str, &str)], other: &[(&str, &str)]) -> (usize, Vec<String>) {
    let all = same.iter().map(|pair| (pair, true)).chain(other.iter().map(|pair| (pair, false)));
    let wrong: Vec<String> = all.filter(|((a, b), same)| finds(a, b) != *same).map(|((a, b), _)| format!("{a}/{b}")).collect();
    (same.len() + other.len() - wrong.len(), wrong)
}

/// Right are 176 of the 182 Turkish pairs and 48 of the 56 English ones. When a word was its first five letters, it was
/// 105 and 48. The six Turkish pairs that are still wrong are "altın" (gold), which can also be of "alt", "hata", which
/// looks like "hat" with an ending, and four with the same first five letters, such as "toplantı" and "toplam".
#[test]
fn turkish_words_are_found_in_all_their_forms_and_english_ones_as_before() {
    let (turkish, wrong) = right(TURKISH_SAME, TURKISH_OTHER);
    assert_eq!((turkish, TURKISH_SAME.len() + TURKISH_OTHER.len()), (176, 182), "{wrong:?}");
    assert!(wrong.iter().all(|pair| TURKISH_OTHER.iter().any(|(a, b)| *pair == format!("{a}/{b}"))), "a form is not found: {wrong:?}");
    let (english, wrong) = right(ENGLISH_SAME, ENGLISH_OTHER);
    assert_eq!((english, ENGLISH_SAME.len() + ENGLISH_OTHER.len()), (48, 56), "{wrong:?}");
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
    for (wanted, word) in [("iş", "işte"), ("iş", "ise"), ("iç", "için"), ("il", "ile"), ("birim", "bir"), ("sanayi", "sana"), ("yan", "yani"), ("geç", "gece"), ("soru", "sorun"), ("kat", "kadın"), ("yok", "yoğun")] {
        assert!(!finds(wanted, word) && !finds(word, wanted), "{wanted}/{word}");
    }
    // The letters that stand for others when typed without them do not get in the way.
    for (wanted, word) in [("guc", "gücü"), ("suc", "suçu"), ("yil", "yılı"), ("plan", "plani"), ("urun", "urunler"), ("ürün", "urunleri")] {
        assert!(finds(wanted, word), "{wanted}/{word}");
    }
}

fn fit_of(wanted: &str, word: &str) -> Option<Fit> {
    let mut query = Query::typed(wanted);
    let mut best = None;
    each_word(word, |folded, at| {
        best = query.fits(folded, &word[at]).first().map(|(_, fit)| *fit);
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
        ("toplantı", "toplam", Some(Beginning)),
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
    assert_eq!(rank("fiyat teklifi", &["hava güzel", "yeni fiyatı teklif ettik"])[0].0, 1);
    let texts = ["budget budget and the schedule", "the weather", "the budget, the price and the schedule", "the lunch"];
    let ranked = rank("price budget", &texts);
    assert_eq!(ranked.iter().map(|r| r.0).collect::<Vec<_>>(), [2, 0]); // the rare word counts for more
    assert!(ranked[0].1 > ranked[1].1 && ranked[1].1 > 0.0);
    assert!(rank("   ", &texts).is_empty() && rank("price", &[]).is_empty());
}

#[test]
fn the_same_letters_rank_first_and_other_letters_are_still_found() {
    let order = |query: &str, texts: &[&str]| rank(query, texts).iter().map(|r| r.0).collect::<Vec<_>>();
    assert_eq!(order("açı", &["acı biber", "açı ölçer"]), [1, 0]);
    assert_eq!(order("aci", &["acı biber", "açı ölçer"]), [0, 1], "typed without Turkish letters it can be either");
    // Forms of one word in a question count once.
    let score = |query: &str| rank(query, &["ürün hazır", "hava güzel"])[0].1;
    assert_eq!(score("ürün ürünler ürünleri"), score("ürün"));
}

#[test]
fn the_marks_are_on_the_typed_letters_or_on_the_whole_word() {
    let marked = |query: &str, text: &str| Query::typed(query).marks(text).into_iter().map(|at| text[at].to_string()).collect::<Vec<_>>();
    assert_eq!(marked("the pric", "Pricing and repricing: the PRICE"), ["Pric", "the", "PRIC"]);
    assert_eq!(marked("ürün", "Ürünleri, ÜRÜN ve üretim"), ["Ürün", "ÜRÜN"]);
    assert_eq!(marked("kitap", "Kitabı ve kitapları"), ["Kitabı", "kitap"]);
    assert_eq!(marked("musteri", "yeni müşterimiz"), ["müşteri"]);
    // A word with the same beginning is marked only where there is no better one.
    assert_eq!(marked("toplantı", "toplam toplantılar"), ["toplantı"]);
    assert_eq!(marked("toplantı", "toplam kâr"), ["toplam"]);
    assert_eq!(marked("価格交渉", "新価格交渉中"), ["価格交渉"]);
    assert_eq!(marked("mu\u{308}s\u{327}", "Müşteri"), ["Müş"]);
    assert_eq!(marked("(now) ?", "what (now)?"), ["now"]);
    assert!(marked("  ", "abc").is_empty());
}

#[test]
fn an_ending_behind_an_apostrophe_is_not_a_word_of_the_query() {
    let words = |query: &str| Query::typed(query).words.into_iter().map(|w| w.0).collect::<Vec<_>>();
    assert_eq!(words("Ayşe'nin raporu, Şubat’ta"), ["ayse", "raporu", "subat"]);
    assert_eq!(words("SAP'ye geçiş"), ["sap", "gecis"]);
    // Other languages keep what stands there.
    assert_eq!(words("l'argent John's"), ["l", "argent", "john", "s"]);
    assert_eq!(words("'da' ve de"), ["da", "ve", "de"]);
    assert_eq!(rank("Ayşe'nin raporu", &["Bora'nın notu", "Ayşe raporu bitirdi"]).iter().map(|r| r.0).collect::<Vec<_>>(), [1]);
}
