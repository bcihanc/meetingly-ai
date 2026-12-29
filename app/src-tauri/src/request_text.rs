//! What a text of somebody else must not have in it when a request quotes it.

use crate::speakers::visible;
use regex::Regex;
use std::sync::LazyLock;

/// A text as a request quotes it: on one line and without the capitalised `marks` that the request is built from, so
/// that it cannot pass for another part of the request.
pub(crate) fn without_marks(text: &str, marks: &[&str]) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    marks.iter().fold(line, |line, mark| line.replace(mark, &mark.to_lowercase()))
}

/// The text without mail addresses, on one line. What only looks a little like one goes too.
pub(crate) fn without_addresses(text: &str) -> String {
    static ADDRESS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\s*[<(\[]?\s*(?:mailto:)?[^\s<>()\[\],;:]*(?:[@＠﹫]|%40)[^\s<>()\[\],;]*\s*[>)\]]?").unwrap());
    let text = visible(text);
    let rest = ADDRESS.replace_all(&text, " ");
    let line = rest.split_whitespace().collect::<Vec<_>>().join(" ").replace(" ,", ",");
    if rest == text { line } else { line.trim_matches([' ', ',', ';', ':', '-', '–', '|']).into() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_found_however_it_is_written() {
        for (said, left) in [
            ("Görüşme ayse@firma.com", "Görüşme"),
            ("Görüşme: ayse@firma.com", "Görüşme"),
            ("Görüşme (ayse@firma.com) 3. çeyrek", "Görüşme 3. çeyrek"),
            ("Ayşe Yılmaz <ayse.yilmaz@firma.com.tr>, Can", "Ayşe Yılmaz, Can"),
            ("mailto:ayse@firma.com görüşmesi", "görüşmesi"),
            ("ayse＠firma.com ve can%40firma.com", "ve"),
            ("ay\u{200b}se@\u{200b}firma.com", ""),
            ("Bütçe 12.000 @ 14:30", "Bütçe 12.000 14:30"),
            ("Bütçe – 3. çeyrek", "Bütçe – 3. çeyrek"),
        ] {
            assert_eq!(without_addresses(said), left, "{said}");
        }
    }
}
