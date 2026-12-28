//! The title of a meeting before it has a report: its first sentence that says something.

use crate::i18n::{lower, t};

const MIN_CHARS: usize = 6;
const MAX_CHARS: usize = 60;
/// A longer sentence is cut to this, and "…" follows.
const CUT_CHARS: usize = 57;

/// A name follows these, so their point never ends a sentence.
const BEFORE_A_NAME: [&str; 9] = ["av", "bkz", "doç", "dr", "ltd", "prof", "sn", "yrd", "örn"];
/// These end a sentence only when the next one starts with a capital.
const OFTEN_LAST: [&str; 4] = ["vb", "vd", "vs", "şti"];
/// Turkish sentences made of nothing else are greetings.
const GREETING: [&str; 24] = [
    "akşamlar", "alo", "arkadaşlar", "bulduk", "çalışmalar", "evet", "geceler", "geldin", "geldiniz", "günaydın", "günler", "hepinize", "herkese", "hoş",
    "iyi", "iyiyim", "merhaba", "merhabalar", "nasılsın", "nasılsınız", "sabahlar", "selam", "selamlar", "tekrar",
];

pub fn title_from_transcript(text: &str) -> String {
    let clean = text.trim();
    if clean.is_empty() {
        return t("Untitled meeting");
    }
    let mut rest = clean;
    loop {
        let (sentence, after) = first_sentence(rest);
        if !is_greeting(sentence) {
            break;
        }
        if after.chars().count() < MIN_CHARS {
            // Nothing but greetings.
            rest = clean;
            break;
        }
        rest = after;
    }
    let (sentence, _) = first_sentence(rest);
    if (MIN_CHARS..=MAX_CHARS).contains(&sentence.chars().count()) {
        return sentence.to_string();
    }
    if rest.chars().count() > MAX_CHARS { cut(rest) } else { rest.to_string() }
}

/// The first sentence without its mark, and what follows it.
fn first_sentence(text: &str) -> (&str, &str) {
    let ends = |(i, c): (usize, char)| matches!(c, '!' | '?') || (c == '.' && is_end(&text[..i], &text[i + 1..]));
    match text.char_indices().find(|at| ends(*at)) {
        Some((end, _)) => (text[..end].trim(), text[end..].trim_start_matches(['.', '!', '?', '"', '”', '»', ')']).trim_start()),
        None => (text, ""),
    }
}

/// Whether a point between these two ends a sentence. It does not in "12.000", "3. çeyrek" and "Dr. Ayşe".
fn is_end(before: &str, after: &str) -> bool {
    match after.chars().next() {
        None => return true,
        Some(c) if c.is_whitespace() || matches!(c, '.' | '!' | '?' | '"' | '”' | '»' | ')') => {}
        // A forgotten space, unlike "14.30", "A.Ş." and "example.com".
        Some(c) => return c.is_uppercase() && before.ends_with(char::is_lowercase),
    }
    let word = lower(before.rsplit(char::is_whitespace).next().unwrap_or("").trim_start_matches(['(', '"', '“']));
    if BEFORE_A_NAME.contains(&word.as_str()) {
        return false;
    }
    let goes_on = after.trim_start().starts_with(char::is_lowercase);
    let ordinal = !word.is_empty() && word.chars().all(|c| c.is_ascii_digit());
    let initials = word.contains('.') && word.split('.').all(|part| part.chars().count() == 1);
    !(goes_on && (ordinal || initials || OFTEN_LAST.contains(&word.as_str())))
}

fn is_greeting(sentence: &str) -> bool {
    let text = lower(sentence);
    let mut words = text.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).peekable();
    words.peek().is_some() && words.all(|word| GREETING.contains(&word))
}

/// The beginning of the text up to the last whole word, unless that would leave little of it, as in a text without
/// spaces.
fn cut(text: &str) -> String {
    let end = text.char_indices().nth(CUT_CHARS).map_or(text.len(), |(at, _)| at);
    let head = &text[..end];
    let whole = if text[end..].starts_with(char::is_whitespace) { Some(end) } else { head.rfind(char::is_whitespace) };
    let head = whole.map(|at| &head[..at]).filter(|head| head.chars().count() >= CUT_CHARS / 2).unwrap_or(head);
    format!("{}…", head.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn titles(cases: &[(&str, &str)]) {
        for (text, title) in cases {
            assert_eq!(title_from_transcript(text), *title, "{text}");
        }
    }

    #[test]
    fn a_point_inside_a_sentence_does_not_end_it() {
        titles(&[
            ("Merhaba, 3. çeyrek hedefleri. Sonra bütçe.", "Merhaba, 3. çeyrek hedefleri"),
            ("Merhaba, 3. çeyrek hedefleri", "Merhaba, 3. çeyrek hedefleri"),
            ("12.000 adet sipariş geldi. Harika.", "12.000 adet sipariş geldi"),
            ("Toplam 12.000 adet sipariş. Harika.", "Toplam 12.000 adet sipariş"),
            ("Saat 14.30'da başlıyoruz. Herkes hazır mı?", "Saat 14.30'da başlıyoruz"),
            ("Bugün Dr. Ayşe Hanım katılacak. Başlayalım.", "Bugün Dr. Ayşe Hanım katılacak"),
            ("Dr. Ayşe Hanım katılacak. Başlayalım.", "Dr. Ayşe Hanım katılacak"),
            ("Kalem, defter vb. malzemeler alınacak. Tamam.", "Kalem, defter vb. malzemeler alınacak"),
            ("Kanallar için örn. Şubat kampanyası var. Tamam.", "Kanallar için örn. Şubat kampanyası var"),
            ("Bugün Kaya A.Ş. ile görüştük. İyi geçti.", "Bugün Kaya A.Ş. ile görüştük"),
            ("Version 2.0 is out. Then more", "Version 2.0 is out"),
        ]);
    }

    #[test]
    fn a_point_at_the_end_of_a_sentence_still_ends_it() {
        titles(&[
            ("Kalem, defter vb. Sonra bütçeye bakalım.", "Kalem, defter vb"),
            ("Bütçe 12.000. Sonra sürüme bakalım.", "Bütçe 12.000"),
            // Speech recognition does not always write a capital, or a space.
            ("Hoca yok diye anladım. ama bir sormak lazım", "Hoca yok diye anladım"),
            ("Bütçeyi konuşalım.Sonra sürüme bakalım.", "Bütçeyi konuşalım"),
            ("Bütçeyi konuşalım mı?Sonra sürüme bakalım.", "Bütçeyi konuşalım mı"),
            ("Bu iyi değil ama... Neyse, devam edelim.", "Bu iyi değil ama"),
        ]);
    }

    #[test]
    fn a_greeting_is_the_title_only_when_nothing_better_follows() {
        titles(&[
            ("Merhaba. Bütçeyi konuşalım. Sonra sürüm.", "Bütçeyi konuşalım"),
            ("Herkese günaydın. Sürüm gelecek haftaya kalıyor. Tamam.", "Sürüm gelecek haftaya kalıyor"),
            ("İyi günler! Hoş geldiniz. 3. çeyrek hedefleri var. Tamam.", "3. çeyrek hedefleri var"),
            ("Herkese günaydın.", "Herkese günaydın"),
            ("Merhaba. Günaydın.", "Merhaba"),
            ("Herkese günaydın. Hm.", "Herkese günaydın"),
            // More than a greeting.
            ("Merhaba, Ayşe Hanım da geldi. Başlayalım.", "Merhaba, Ayşe Hanım da geldi"),
        ]);
    }

    #[test]
    fn a_long_sentence_is_cut_behind_a_whole_word() {
        let long = "Bugün önce gelecek çeyreğin bütçesini sonra yeni müşterilerin taleplerini konuşacağız";
        assert_eq!(title_from_transcript(long), "Bugün önce gelecek çeyreğin bütçesini sonra yeni…");
        // The limit falls right behind a word: "aaaaaa " eight times and one more letter.
        let words = "aaaaaa ".repeat(8) + "b" + &" cccccc".repeat(5);
        assert_eq!(title_from_transcript(&words), "aaaaaa ".repeat(8) + "b…");
        // Without spaces there is no word to stop at.
        let title = title_from_transcript(&"価".repeat(80));
        assert_eq!((title.chars().count(), title.ends_with("価…")), (58, true));
        let title = title_from_transcript(&format!("価格 {}", "価".repeat(80)));
        assert_eq!(title.chars().count(), 58, "{title}");
    }

    #[test]
    fn english_titles_stay() {
        titles(&[
            ("Hi. Let's talk about the roadmap for Q3", "Hi. Let's talk about the roadmap for Q3"),
            ("Weekly sync with the data team. Then more", "Weekly sync with the data team"),
            ("Good morning everyone. The release moves to next week.", "Good morning everyone"),
            ("Shall we start? I think so.", "Shall we start"),
            ("  ", "Untitled meeting"),
        ]);
    }
}
