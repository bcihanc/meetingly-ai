use super::*;
use crate::i18n::in_language;
use crate::meetings::{Person, Segment};
use regex::Regex;
use serde_json::json;
use std::collections::BTreeSet;

const START: f64 = 1_798_538_400_000.0;

fn place(from: Option<f64>, seg: usize) -> Value {
    json!({ "n": 0, "seg": seg, "from": from, "you": false })
}

fn proof(from: &[f64], unsure: bool) -> Value {
    json!({ "places": from.iter().map(|from| place(Some(*from), 0)).collect::<Vec<_>>(), "unsure": unsure })
}

/// 42 minutes with Ayşe, who was only recognised, and somebody without a name.
fn meeting() -> Meeting {
    let person = |speaker, name: Option<&str>| Person { speaker, name: name.map(String::from), confirmed: false, ..Default::default() };
    let said = |text: &str, speaker, minute: f64| Segment { text: text.into(), channel: Some("them".into()), speaker: Some(speaker), timestamp: START + minute * 60_000.0, ..Default::default() };
    Meeting {
        id: "m".into(),
        title: "Bütçe görüşmesi".into(),
        language: "tr".into(),
        start_time: START,
        duration: 42.0 * 60_000.0,
        transcript: vec![said("GİZLİ DÖKÜM bütçeyi onaylayalım", 0, 1.0), said("GİZLİ DÖKÜM salonu ayırtırım", 1, 2.0)],
        people: vec![person(0, Some("Ayşe Yılmaz")), person(1, None)],
        summary: Some(json!({
            "title": "Bütçe görüşmesi", "overview": "Yeni yılın bütçesi konuşuldu.\n\nOfis taşınıyor.", "language": "tr",
            "decisions": ["Bütçe onaylandı", "Ofis taşınacak"], "actionItems": ["You: teklifi gönder", "Speaker 2: salonu ayırtır"], "nextSteps": [],
            "keyPoints": ["Kur riski var", "Kira arttı"], "followUpQuestions": [], "topics": ["bütçe"], "owners": ["You", "Speaker 2"],
            "evidence": {
                "decisions": [proof(&[65_000.0, 3_723_000.0], false), null], "actionItems": [proof(&[750_900.0], true), proof(&[5_000.0], false)], "nextSteps": [],
                "keyPoints": [null, proof(&[61_000.0], false)], "followUpQuestions": [], "topics": [null]
            }
        })),
        ..Default::default()
    }
}

/// What somebody reads in the document, line by line.
fn read(html: &str) -> String {
    let body = &html[html.find("<body>").unwrap()..];
    let text = Regex::new("<[^>]*>").unwrap().replace_all(body, "").replace("&#39;", "'").replace("&quot;", "\"");
    text.lines().filter(|line| !line.is_empty()).collect::<Vec<_>>().join("\n")
}

#[test]
fn a_voice_is_named_as_the_user_reads_it_wherever_it_stands() {
    let mut m = meeting();
    let report = m.summary.as_mut().unwrap();
    (report["overview"], report["decisions"][0], report["actionItems"][0]) = (json!("Speaker 2 anlattı."), json!("Speaker 2’nin bütçesi onaylandı"), json!("You: Speaker 2’ye teklif gönder"));
    let text = in_language("tr", || read(&html(&m, "")));
    assert!(["Konuşmacı 2 anlattı.", "Konuşmacı 2’nin bütçesi", "Siz: Konuşmacı 2’ye teklif"].iter().all(|told| text.contains(told)) && !text.contains("Speaker"), "{text}");
}

#[test]
fn the_document_has_the_report_with_its_times_and_no_transcript() {
    let html = in_language("tr", || html(&meeting(), ""));
    let text = read(&html);
    assert!(html.starts_with("<!doctype html>\n<html lang=\"tr\">"));
    let at = |words: &str| text.find(words).unwrap_or_else(|| panic!("{words} is not in it: {text}"));
    let order = [
        "Bütçe görüşmesi",
        " Aralık 2026, ",
        " · 42 dk",
        "Kişiler: Ayşe Yılmaz?, Konuşmacı 2",
        "Özet\nYeni yılın bütçesi konuşuldu.\nOfis taşınıyor.",
        "Kararlar\nBütçe onaylandı (1:05, 1:02:03)\nOfis taşınacak (Dökümde kaynağı bulunamadı)",
        "Siz: teklifi gönder (12:30?)\nKonuşmacı 2: salonu ayırtır (0:05)",
        "Kur riski var\nKira arttı (1:01)",
        "Konular\nbütçe",
    ];
    assert!(order.map(at).is_sorted(), "{text}");
    assert!(!html.contains("GİZLİ DÖKÜM") && !text.contains("Sonraki adımlar"), "{text}");
}

#[test]
fn only_marks_that_are_there_are_explained() {
    let notes = |m: &Meeting| {
        let text = read(&html(m, ""));
        ["Nobody has confirmed", "The time behind a point", "A time with a question mark", "nothing that was said"].map(|note| text.contains(note))
    };
    assert_eq!(notes(&meeting()), [true; 4]);
    let mut m = meeting();
    m.people[0].confirmed = true;
    m.summary.as_mut().unwrap()["evidence"]["decisions"][1] = proof(&[1.0], false);
    m.summary.as_mut().unwrap()["evidence"]["actionItems"][0] = proof(&[1.0], false);
    assert_eq!(notes(&m), [false, true, false, false]);
    // An old report says nothing about its sources, and then neither does the document.
    m.summary.as_mut().unwrap()["evidence"] = Value::Null;
    assert_eq!(notes(&m), [false; 4]);
    assert!(!html(&m, "").contains("class=\"notes\"") && !html(&m, "").contains("No source"));
}

#[test]
fn others_read_that_a_report_is_not_whole() {
    let mut m = meeting();
    let told = |m: &Meeting| in_language("tr", || read(&html(m, ""))).contains("Bu rapor eksik: modelin yanıtı yarıda kesildi.");
    assert!(!told(&m));
    m.summary.as_mut().unwrap()["cut"] = true.into();
    assert!(told(&m));
}

/// After a "No" or another name nobody in the meeting has the old one, but the texts of the report still do.
#[test]
fn a_name_that_was_rejected_or_changed_is_named_as_long_as_the_report_has_it() {
    let warns = |name: Option<&str>, confirmed: bool| {
        let mut m = meeting();
        m.reported = Some(crate::meetings::Reported { names: vec!["Ayşe Yılmaz".into(), "Mehmet Işık".into()], guests: vec![], print: String::new() });
        m.people = vec![Person { speaker: 0, name: name.map(String::from), confirmed, ..Default::default() }, Person { speaker: 1, name: Some("mehmet ışık".into()), confirmed: true, ..Default::default() }];
        let text = read(&html(&m, ""));
        // Mehmet is confirmed, and a capital letter makes no other name.
        let says = text.contains("This report uses names that nobody has confirmed: Ayşe Yılmaz\nWhen the names are right, the report can be written again.");
        assert_eq!(says, text.contains("This report uses names"), "{text}");
        assert!(!text.contains("a name with a question mark"), "said once is enough: {text}");
        says
    };
    assert!(warns(None, false), "a no");
    assert!(warns(Some("Elif Kaya"), true), "another name");
    assert!(warns(Some("Ayşe Yılmaz"), false), "still a guess");
    assert!(!warns(Some("Ayşe Yılmaz"), true));
    assert!(!read(&html(&meeting(), "")).contains("This report uses names"), "an old report does not say which names it has");
}

#[test]
fn every_text_of_the_meeting_is_escaped() {
    let evil = "<script>alert('a')</script> & \"b\" <img src=x onerror=1>";
    let mut m = meeting();
    m.title = evil.into();
    m.people[0].name = Some("</p><b>Ayşe</b>".into());
    let report = m.summary.as_mut().unwrap();
    for key in ["decisions", "keyPoints", "topics"] {
        report[key][0] = json!(evil);
    }
    report["overview"] = json!(evil);
    report["actionItems"][0] = json!(format!("You: {evil}"));
    let html = html(&m, "</li><a href=x>Cihan</a>");
    let tag = Regex::new("<[/!]?([a-z0-9]+)").unwrap();
    let tags: BTreeSet<&str> = tag.captures_iter(&html).map(|found| found.get(1).unwrap().as_str()).collect();
    let ours = ["body", "div", "doctype", "h1", "h2", "head", "html", "i", "li", "meta", "p", "span", "style", "title", "ul"];
    assert!(tags.iter().all(|tag| ours.contains(tag)), "{tags:?}");
    assert_eq!(html.matches("&lt;script&gt;alert(&#39;a&#39;)&lt;/script&gt; &amp; &quot;b&quot;").count(), 7, "{html}");
    assert!(html.contains("default-src 'none'"));
}

#[test]
fn others_read_the_name_of_the_user_and_not_you() {
    let text = read(&html(&meeting(), "Cihan Cengiz"));
    assert!(text.contains("People: Cihan Cengiz, Ayşe Yılmaz?, Speaker 2") && text.contains("Cihan Cengiz: teklifi gönder (12:30?)"), "{text}");
}

/// Two people with one name could not be told apart.
#[test]
fn the_user_is_you_when_somebody_else_in_the_meeting_has_the_name() {
    for confirmed in [false, true] {
        let mut m = meeting();
        m.people[0].confirmed = confirmed;
        m.summary.as_mut().unwrap()["actionItems"][1] = json!("Ayşe Yılmaz: salonu ayırtır");
        m.summary.as_mut().unwrap()["owners"][1] = json!("Ayşe Yılmaz");
        let text = in_language("tr", || read(&html(&m, "ayşe yılmaz")));
        let people = if confirmed { "Kişiler: Siz, Ayşe Yılmaz, Konuşmacı 2\n" } else { "Kişiler: Siz, Ayşe Yılmaz?, Konuşmacı 2\n" };
        assert!(text.contains(people) && text.contains("\nSiz: teklifi gönder (") && text.contains("\nAyşe Yılmaz: salonu ayırtır ("), "{text}");
        assert!(!text.contains("ayşe yılmaz"), "{text}");
        // Neither could a first name and the whole one of somebody else.
        assert_eq!(in_language("tr", || read(&html(&m, "Ayşe"))), text);
    }
}

#[test]
fn people_without_a_name_are_no_list() {
    let mut m = meeting();
    m.people[0].name = None;
    assert!(!read(&html(&m, "")).contains("People"), "only numbers");
    m.people.truncate(1);
    assert!(read(&html(&m, "Cihan")).contains("People: Cihan\n"), "\"Them\" alone is nobody");
    m.people.clear();
    assert!(!read(&html(&m, "")).contains("People"));
}

#[test]
fn a_place_without_a_sound_has_the_time_of_day() {
    let mut m = meeting();
    let evidence = |place: Value| json!({ "places": [place], "unsure": true });
    m.summary.as_mut().unwrap()["evidence"]["decisions"] = json!([evidence(place(None, 1)), evidence(json!({ "n": 0, "seg": null, "from": null, "you": false }))]);
    let text = read(&html(&m, ""));
    let minute = chrono::DateTime::from_timestamp_millis(START as i64 + 120_000).unwrap().with_timezone(&chrono::Local).format("%H:%M");
    assert!(text.contains(&format!("Bütçe onaylandı ({minute}?)\nOfis taşınacak (?)")), "{text}");
}

#[test]
fn its_name_is_that_of_the_text_file() {
    let name = file_name(&meeting());
    assert!(name.starts_with("2026-12-29 ") && name.ends_with(" Bütçe görüşmesi.pdf"), "{name}");
    assert!(file_name(&Meeting { title: "a/b: \"c\"".into(), ..meeting() }).ends_with(" a b c.pdf"));
}

/// The user has said "Replace", but a full disk gives them nothing for it.
#[test]
fn the_file_from_before_comes_back_when_writing_breaks_off() {
    let dir = crate::test_dir::test_dir("pdf-broken");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("a.pdf");
    let breaks_off = |out: &mut File| out.write_all(b"%PDF half").and(Err(std::io::Error::from(ErrorKind::StorageFull)));
    assert_eq!(replace(&file, breaks_off).unwrap_err().kind(), ErrorKind::StorageFull);
    assert!(!file.exists(), "half a file is none");
    std::fs::write(&file, "the old one, which is longer").unwrap();
    assert!(replace(&file, breaks_off).is_err());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "the old one, which is longer");
}

#[test]
fn a_file_that_cannot_be_opened_stays_as_it_is() {
    let dir = crate::test_dir::test_dir("pdf-closed");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("a.pdf");
    store(&file, b"%PDF one").unwrap();
    store(&file, b"%PDF").unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), b"%PDF");
    assert!(store(&dir.join("gone").join("a.pdf"), b"%PDF").is_err());
    #[cfg(unix)]
    {
        std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o400)).unwrap();
        assert!(store(&file, b"%PDF two").is_err());
        assert_eq!(std::fs::read(&file).unwrap(), b"%PDF");
    }
}
