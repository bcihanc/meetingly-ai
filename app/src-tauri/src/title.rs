//! The title of a meeting before it has a report: its first sentence that says something.

use crate::i18n::{lower, t};
use std::collections::HashSet;
use std::sync::LazyLock;

const MIN_CHARS: usize = 6;
const MAX_CHARS: usize = 60;
/// A longer sentence is cut to this, and "…" follows.
const CUT_CHARS: usize = 57;

/// A name follows these, so their point never ends a sentence.
const BEFORE_A_NAME: [&str; 9] = ["av", "bkz", "doç", "dr", "ltd", "prof", "sn", "yrd", "örn"];
/// These end a sentence only when the next one starts with a capital.
const OFTEN_LAST: [&str; 4] = ["vb", "vd", "vs", "şti"];
/// The words that Turkish calls begin with: greetings, whether everybody is there and can hear, and the recording. A
/// sentence made of nothing else says nothing about the meeting.
const OPENING: &str = "
    merhaba merhabalar selam selamlar günaydın tünaydın iyi günler akşamlar geceler sabahlar haftalar çalışmalar hoş geldin geldiniz bulduk buldum
    herkese hepinize hepiniz herkes hepimiz arkadaşlar arkadaşları beyler hanımlar dostlar nasıl nasılsın nasılsınız gidiyor iyiyim iyiyiz
    teşekkür teşekkürler ederim ederiz sağ sağol sağolun ol olun var çok şükür rica kolay gelsin kusura bakma bakmayın özür dilerim geç kaldım kaldık
    tanıştığımıza memnun oldum olduk buyurun buyrun efendim alo evet hayır tamam tamamdır peki hı hıhı tekrar ben biz sen siz sizler sizin beni bizi seni sizi
    size bana için de da o bir lütfen
    ses sesi sesim sesimi sesin sesini sesiniz sesinizi geliyor gelmiyor geldi gelmedi duyuyor duyuyorum duyuyoruz duyabiliyor duyabiliyorum duyamıyorum
    duyamıyoruz duyuluyor görüyor görüyorum görüyoruz görebiliyor görebiliyorum göremiyorum görünüyor görünmüyor ekran ekranı ekranım ekranımı ekranınız
    ekranınızı kamera kameram kameramı kameranız kameranızı mikrofon mikrofonum mikrofonumu mikrofonunuz mikrofonunuzu açık kapalı açar açabilir açtım
    açıyorum kapatır kapatabilir paylaşıyorum paylaşayım şu an şimdi net mı mi mu mü mısın misin musun mısınız misiniz musunuz mıyım miyim muyum
    birkaç iki üç beş dakika saniye daha biraz bekleyelim bekliyoruz diğer diğerleri diğerlerini katılsın katıldı burada tam başlayalım başlıyoruz
    başlıyorum başlayabiliriz hazır hazırız hazırsanız hazırsak isterseniz zaman
    kayıt kaydı alıyorum alıyoruz alabilir başlattım başlatıyorum kaydediyorum kaydediyoruz toplantıyı sorun sakıncası olur değil uygun uygunsa
";
/// These follow a name.
const TITLES: [&str; 2] = ["hanım", "bey"];

pub fn title_from_transcript(text: &str) -> String {
    let clean = text.trim();
    if clean.is_empty() {
        return t("Untitled meeting");
    }
    let mut rest = clean;
    loop {
        let (sentence, after) = first_sentence(rest);
        if !is_opening(sentence) {
            break;
        }
        if after.chars().count() < MIN_CHARS {
            // Nothing better follows.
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

/// Whether a sentence is only what a Turkish call begins with. Behind the first word it can also hold names: the ones
/// before "Hanım" and "Bey", and one other word with a capital.
fn is_opening(sentence: &str) -> bool {
    static WORDS: LazyLock<HashSet<&str>> = LazyLock::new(|| OPENING.split_whitespace().collect());
    let words: Vec<&str> = sentence.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).collect();
    // A capital I is ı in Turkish.
    let small = |word: &str| lower(&word.replace('I', "ı"));
    let known: Vec<bool> = words.iter().map(|word| WORDS.contains(small(word).as_str())).collect();
    if !known.first().is_some_and(|first| *first) {
        return false;
    }
    let mut others: Vec<usize> = (1..words.len()).filter(|i| !known[*i]).collect();
    if let Some(title) = others.iter().position(|i| TITLES.contains(&small(words[*i]).as_str())) {
        // "Mehmet Ali Bey": up to two names, right before it.
        let at = others[title];
        others.retain(|i| *i > at || *i + 2 < at);
        return others.is_empty();
    }
    match others[..] {
        [] => true,
        [name] => words[name].starts_with(char::is_uppercase),
        _ => false,
    }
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

    /// How ordinary meetings begin.
    const OPENINGS: [&str; 36] = [
        "Merhaba Ayşe Hanım, hoş geldiniz.",
        "Günaydın arkadaşlar, hoş geldiniz.",
        "Merhaba Mehmet Ali Bey, nasılsınız?",
        "İyi günler Selin Hanım.",
        "Selam Ahmet.",
        "Merhaba, ben Ahmet.",
        "Hoş bulduk.",
        "İyiyim, teşekkürler. Siz nasılsınız?",
        "İyiyiz, çok teşekkür ederiz.",
        "Kolay gelsin.",
        "Sağ olun, siz nasılsınız?",
        "Alo, sesim geliyor mu?",
        "Sesim geliyor mu?",
        "Beni duyuyor musunuz?",
        "Beni duyabiliyor musunuz arkadaşlar?",
        "Evet, duyuyorum.",
        "Sizi duyamıyorum, mikrofonunuz kapalı.",
        "Ekranı görebiliyor musunuz?",
        "Ekranım görünüyor mu?",
        "Ekranımı paylaşıyorum.",
        "Kameranızı açabilir misiniz?",
        "Birkaç dakika bekleyelim.",
        "İki dakika daha bekleyelim, diğer arkadaşlar gelsin.",
        "Herkes geldi mi?",
        "Herkes burada mı?",
        "Ses kaydı alıyorum, sorun olur mu?",
        "Toplantıyı kaydediyorum, sizin için uygun mu?",
        "Kusura bakmayın, geç kaldım.",
        "Tamam, başlayalım o zaman.",
        "Hazırsanız başlayalım.",
        "Evet arkadaşlar, başlıyoruz.",
        "Hı hı.",
        "Evet. Evet. Tamam.",
        "TÜNAYDIN HERKESE!",
        "Rica ederim.",
        "Tanıştığımıza memnun oldum.",
    ];

    #[test]
    fn the_first_words_of_a_call_are_no_title() {
        for opening in OPENINGS {
            assert_eq!(title_from_transcript(&format!("{opening} Bütçe taslağını konuşalım. Sonra sürüm.")), "Bütçe taslağını konuşalım", "{opening}");
        }
        assert_eq!(title_from_transcript(&(OPENINGS.join(" ") + " Bütçe taslağını konuşalım.")), "Bütçe taslağını konuşalım");
        // Alone they are better than nothing.
        assert_eq!(title_from_transcript("Sesim geliyor mu? Evet, duyuyorum."), "Sesim geliyor mu");
    }

    #[test]
    fn a_sentence_with_a_subject_stays_a_title() {
        for title in [
            "Merhaba, bütçe için toplandık",
            "Merhaba Ayşe Hanım, sözleşme taslağı hazır",
            "Sesli yanıt sistemini konuşalım",
            "Ekranı Ahmet Bey tasarladı",
            "İki dakika kuralını kaldırıyoruz",
            "Kayıt sistemi çalışmıyor",
            "Herkes için yeni izin düzeni",
            "Mikrofon siparişi geldi mi",
            "Ahmet Bey sunumu hazırladı",
        ] {
            assert_eq!(title_from_transcript(&format!("{title}. Tamam.")), title);
        }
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
