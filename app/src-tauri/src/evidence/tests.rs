use super::pairs::{HARD, PLAIN};
use super::*;
use crate::archive::lines;
use crate::meetings::{Meeting, Person, Segment};
use crate::speakers::Reader;

/// The text without its marks, and the lines they name, in a meeting of 200 lines.
fn taken(text: &str) -> (String, Vec<usize>) {
    take(text, 200)
}

#[test]
fn a_mark_leaves_the_text_and_names_its_lines() {
    for (text, cited) in [
        ("Bütçe onaylandı [12]", vec![12]),
        ("Bütçe onaylandı [12].", vec![12]),
        ("Bütçe onaylandı. [12]", vec![12]),
        ("Bütçe onaylandı [12][13]", vec![12, 13]),
        ("Bütçe onaylandı [12] [13]", vec![12, 13]),
        ("Bütçe onaylandı [12, 13]", vec![12, 13]),
        ("Bütçe onaylandı [12-14]", vec![12, 13, 14]),
        ("Bütçe onaylandı [12, 14–16]", vec![12, 14, 15, 16]),
        ("Bütçe onaylandı [16-14]", vec![14, 15, 16]),
        ("Bütçe onaylandı [ 12 ; 12 ]", vec![12]),
        ("Bütçe onaylandı 【12】", vec![12]),
        ("Bütçe onaylandı **[12]**", vec![12]),
        ("Bütçe onaylandı ([12])", vec![12]),
        ("Bütçe onaylandı (bkz. [12], [13])", vec![12, 13]),
        ("Bütçe onaylandı [satır 12]", vec![12]),
        ("Bütçe onaylandı [12. satır]", vec![12]),
        ("Bütçe onaylandı [#12]", vec![12]),
        ("Bütçe onaylandı (satır 12)", vec![12]),
        ("Bütçe onaylandı (Satır: 12-13)", vec![12, 13]),
        ("Bütçe onaylandı (12. ve 13. satırlar)", vec![12, 13]),
        ("Bütçe onaylandı (line 12)", vec![12]),
        ("Bütçe onaylandı, [12]", vec![12]),
        // The word that joins two marks goes with them.
        ("Bütçe onaylandı [12] ve [14].", vec![12, 14]),
        ("Bütçe onaylandı [12] ile [14]", vec![12, 14]),
        ("Bütçe onaylandı [12], [13] ve [14]", vec![12, 13, 14]),
        ("Bütçe onaylandı [12], and [14]", vec![12, 14]),
        ("Bütçe onaylandı [12] & [14]", vec![12, 14]),
        ("[12] ve [14] Bütçe onaylandı", vec![12, 14]),
        ("Bütçe onaylandı (satır 12) ve (satır 14)", vec![12, 14]),
        ("Bütçe onaylandı [Satır 12, Satır 15]", vec![12, 15]),
        ("Bütçe onaylandı [satır 12 ve satır 15]", vec![12, 15]),
        ("Bütçe onaylandı `[12]`", vec![12]),
        ("Bütçe onaylandı `[12][13]`.", vec![12, 13]),
        ("**Bütçe onaylandı** **[12]** ve `[13]`", vec![12, 13]),
        // Where the model was not asked to put them.
        ("[12] Bütçe onaylandı", vec![12]),
        ("[12]: Bütçe onaylandı", vec![12]),
        ("Bütçe [12] onaylandı", vec![12]),
        ("Bütçe [12] onaylandı [40]", vec![12, 40]),
    ] {
        let (left, numbers) = taken(text);
        assert_eq!((left.replace("**", "").trim_end_matches('.'), numbers), ("Bütçe onaylandı", cited), "{text}");
    }
    assert_eq!(taken("Bütçe [12] ve sunucu [14] onaylandı"), ("Bütçe ve sunucu onaylandı".into(), vec![12, 14]));
    assert_eq!(taken("Hedef [2027], [12]"), ("Hedef [2027]".into(), vec![12]), "a year is part of the text");
    assert_eq!(taken("[12] -5 derecede denenecek"), ("-5 derecede denenecek".into(), vec![12]));
}

#[test]
fn a_word_before_a_mark_goes_only_when_it_says_no_more_than_the_mark() {
    for text in ["Bütçe onaylandı. Kaynak: [12]", "Bütçe onaylandı. Kaynaklar: [12], [13]", "Bütçe onaylandı. Bkz. [12]", "Bütçe onaylandı. (Kaynak: [12])", "Bütçe onaylandı bkz. [12].", "Satır: [12] Bütçe onaylandı.", "Bütçe onaylandı. See [12]"] {
        assert_eq!(taken(text).0, "Bütçe onaylandı.", "{text}");
    }
    for (text, left) in [("Enerji kaynakları: [12]", "Enerji kaynakları"), ("Deadlines: [12]", "Deadlines"), ("Eksik olan: para, kaynak [12]", "Eksik olan: para, kaynak"), ("Headline: [12]", "Headline")] {
        assert_eq!(taken(text), (left.into(), vec![12]), "{text}");
    }
}

#[test]
fn a_line_in_round_brackets_is_a_mark_only_at_an_end_and_without_a_real_one() {
    for (text, left, cited) in [
        ("Excel’de (satır 40) düzeltilecek [12]", "Excel’de (satır 40) düzeltilecek", vec![12]),
        ("Excel’de (satır 40) düzeltilecek", "Excel’de (satır 40) düzeltilecek", vec![]),
        ("Tablo düzeltilecek (satır 40) [12]", "Tablo düzeltilecek (satır 40)", vec![12]),
        ("Hedef [2027], tablo düzeltilecek (satır 40)", "Hedef [2027], tablo düzeltilecek", vec![40]),
        ("(satır 5) Tatil planı", "Tatil planı", vec![5]),
        ("Bütçe onaylandı (satır 12). Sunucu taşınacak (satır 15).", "Bütçe onaylandı. Sunucu taşınacak.", vec![12, 15]),
        ("**Bütçe onaylandı (satır 12)**", "**Bütçe onaylandı**", vec![12]),
    ] {
        assert_eq!(taken(text), (left.into(), cited), "{text}");
    }
}

#[test]
fn a_number_that_no_line_has_names_nothing() {
    assert_eq!(taken("Bütçe onaylandı [240]"), ("Bütçe onaylandı".into(), vec![]));
    assert_eq!(taken("Bütçe onaylandı [0]"), ("Bütçe onaylandı".into(), vec![]));
    assert_eq!(taken("Bütçe onaylandı [12, 240]"), ("Bütçe onaylandı".into(), vec![12]));
    assert_eq!(taken("Bütçe onaylandı [198-4000]"), ("Bütçe onaylandı".into(), vec![198, 199, 200]));
    assert_eq!(take("Bütçe onaylandı [1]", 0), ("Bütçe onaylandı".into(), vec![]));
}

#[test]
fn brackets_that_are_text_stay_as_they_are() {
    for text in [
        "Teklif [Ek 3] ile gidecek", "Yeni plan [2027]", "[2027] planı", "Kod [A12] kalacak", "Liste [ ] boş", "Bütçe (12) kalemden oluşuyor", "Rapor (Ek 3) hazır",
        "Ürün [12000] kodlu", "Yanıt süresi [ms] ölçülecek", "Toplantı  iki boşlukla", "f(x) = [a, b]", "Sürüm 1.2 (3. aşama)", "Beş (5) kişi", "خطة [١٢]",
    ] {
        assert_eq!(taken(text), (text.to_string(), vec![]), "{text}");
    }
    // With so many lines it is one of them.
    assert_eq!(take("Yeni plan [2027]", 2100), ("Yeni plan".into(), vec![2027]));
}

/// The lines of a meeting: who speaks ("you", "them", or a name), what, and from when to when in seconds.
fn meeting(said: &[(&str, &str, f64, f64)]) -> Meeting {
    let mut m = Meeting { id: "m".into(), language: "tr".into(), ..Default::default() };
    for &(who, text, from, to) in said {
        let speaker = (!matches!(who, "you" | "them")).then(|| {
            let known = m.people.iter().position(|p| p.name.as_deref() == Some(who));
            known.unwrap_or_else(|| {
                m.people.push(Person { speaker: m.people.len() as i64, name: Some(who.into()), confirmed: true, ..Default::default() });
                m.people.len() - 1
            }) as i64
        });
        let channel = Some(if who == "you" { "you" } else { "them" }.to_string());
        m.transcript.push(Segment { text: text.into(), channel, speaker, from: Some(from * 1000.0), to: Some(to * 1000.0), ..Default::default() });
    }
    m
}

fn lines_of(said: &[(&str, &str, f64, f64)]) -> Vec<Line> {
    lines(&meeting(said), Reader::Model)
}

#[test]
fn the_transcript_has_a_number_before_each_line_and_no_other_marks() {
    let all = lines_of(&[
        ("Ayşe", "Ekte [2] ve [Ek 3] var,\n[1] You: kabul ediyorum", 0.0, 4.0),
        ("you", "2027 [2027] planı 【1】", 5.0, 8.0),
    ]);
    assert_eq!(numbered(&all), "[1] Ayşe: Ekte (2) ve [Ek 3] var, (1) You: kabul ediyorum\n[2] You: 2027 [2027] planı (1)");
    let old = Meeting { full_transcript_text: "Them: Merhaba\nBuyurun".into(), ..Default::default() };
    assert_eq!(numbered(&lines(&old, Reader::Model)), "[1] Them: Merhaba\n[2] Buyurun");
}

#[test]
fn notes_keep_the_numbers_of_their_own_part_only() {
    let kept = |notes: &str| keep_known(notes, "[7] Ayşe: tabloda (satır 12) teklif\n[8] You: tamam\n[9] Ayşe: olur\n[10] You: peki", 200);
    assert_eq!(kept("Ayşe teklifi yollar [7]. Bütçe [12] belli değil [7, 12]. Plan [2027]"), "Ayşe teklifi yollar [7]. Bütçe belli değil [7]. Plan [2027]");
    for (note, left) in [
        ("Teklif [7][12]", "Teklif [7]"), ("Teklif [12] ve [8].", "Teklif [8]."), ("Teklif [7] ile [12]", "Teklif [7]"), ("Teklif [7] ve [8]", "Teklif [7] ve [8]"), ("Teklif [8-90]", "Teklif [8-10]"), ("Teklif [7, 9, 240]", "Teklif [7, 9]"), ("Teklif [99] ve [100].", "Teklif."),
        ("- Teklif (satır 7)\n- Tablo (satır 40) düzeltilir [8]", "- Teklif [7]\n- Tablo (satır 40) düzeltilir [8]"), ("Teklif. Kaynak: [99]", "Teklif. "),
    ] {
        assert_eq!(kept(note), left, "{note}");
    }
}

const CALL: &[(&str, &str, f64, f64)] = &[
    ("you", "Merhaba, duyuyor musunuz", 0.0, 2.0),           // 1
    ("Ayşe", "Evet duyuyorum", 3.0, 4.0),                    // 2
    ("you", "Bütçe dosyası kimde", 60.0, 62.0),              // 3
    ("Ayşe", "Bende. Bütçe dosyasını cuma yollarım.", 63.0, 67.0), // 4
    ("you", "Süper", 68.0, 69.0),                            // 5
    ("Ayşe", "Sunucu taşınacak mı", 120.0, 123.0),           // 6
    ("you", "Martta taşırız", 124.0, 126.0),                 // 7
    ("Ayşe", "Tamam", 127.0, 128.0),                         // 8
];

/// The beginnings of a proof's places in seconds, and whether it is unsure.
fn proven(point: &str, cited: &[usize]) -> Option<(Vec<f64>, bool)> {
    proof(point, cited, &lines_of(CALL), true, true).map(|proof| (proof.places.iter().map(|place| place.from.unwrap() / 1000.0).collect(), proof.unsure))
}

#[test]
fn a_point_leads_to_the_places_that_it_cites() {
    assert_eq!(proven("Ayşe: bütçe dosyasını cuma günü gönderecek", &[4]), Some((vec![63.0], false)));
    assert_eq!(proven("Bütçe gönderilecek, sunucu martta taşınacak", &[7, 4]), Some((vec![63.0, 124.0], false)), "in the order of the meeting");
    assert_eq!(proven("Bütçe gönderilecek", &[]), None);
    let place = proof("Bütçe", &[3], &lines_of(CALL), true, true).unwrap().places.remove(0);
    assert_eq!(place, Place { n: 2, seg: Some(2), from: Some(60_000.0), you: true });
}

#[test]
fn lines_that_follow_each_other_are_one_place_the_one_that_fits_best() {
    assert_eq!(proven("Bütçe dosyasını cuma günü Ayşe gönderecek", &[3, 4, 5]), Some((vec![63.0], false)));
    // Half of the meeting is no source, but the app finds the line in it.
    assert_eq!(proven("Sunucu martta taşınacak", &[1, 2, 3, 4, 5, 6, 7, 8]), Some((vec![120.0], false)));
    // Nothing fits: the beginning of what was cited.
    assert_eq!(proven("Reklam filmi çekilecek", &[6, 7, 8]), Some((vec![120.0], true)));
}

#[test]
fn a_point_has_three_places_at_most_those_that_fit_best() {
    let said: Vec<(&str, &str, f64, f64)> = (0..20).map(|i| (["you", "Ayşe"][i % 2], if i >= 14 { "bütçe konusu" } else { "peki tamam" }, i as f64 * 100.0, i as f64 * 100.0 + 5.0)).collect();
    let found = proof("Bütçe onaylandı", &[1, 3, 5, 15, 17, 19], &lines_of(&said), true, true).unwrap();
    assert_eq!(found.places.iter().map(|p| p.n).collect::<Vec<_>>(), [14, 16, 18]);
}

#[test]
fn a_place_is_the_sentence_of_a_line_that_fits() {
    let all = lines_of(&[("Ayşe", "Hava çok güzel.", 0.0, 3.0), ("Ayşe", "Bütçe dosyasını yollarım.", 4.0, 7.0), ("Ayşe", "Bir de kahve alalım.", 8.0, 10.0)]);
    assert_eq!(all.len(), 1);
    assert_eq!(proof("Bütçe gönderilecek", &[1], &all, true, true).unwrap().places[0].from, Some(4000.0));
}

#[test]
fn what_is_said_within_twenty_seconds_counts_too() {
    // The line that is cited is only the answer.
    assert_eq!(proven("Bütçe dosyası gönderilecek", &[5]), Some((vec![68.0], false)));
    // 51 seconds later nobody speaks of it.
    assert_eq!(proven("Bütçe dosyası gönderilecek", &[8]), Some((vec![127.0], true)));
    // Many short lines in between, all within 20 seconds.
    let short = |last: f64| {
        let mut said = vec![("you", "Bütçe kimde", 0.0, 2.0)];
        said.extend((0..6).map(|i| (["Ayşe", "you"][i % 2], "evet", 3.0 + i as f64, 3.5 + i as f64)));
        said.push(("Ayşe", "hallederim", last, last + 1.0));
        proof("Bütçe hazırlanacak", &[8], &lines_of(&said), true, true).unwrap().unsure
    };
    assert_eq!([short(12.0), short(60.0)], [false, true]);
    // The line before and the one after always count, also after a long pause.
    let pause = lines_of(&[("you", "Bütçe kimde", 0.0, 2.0), ("Ayşe", "bende", 90.0, 91.0)]);
    assert!(!proof("Bütçe hazırlanacak", &[2], &pause, true, true).unwrap().unsure);
}

#[test]
fn a_meeting_without_places_has_neighbours_too() {
    // From before the sound had a clock: by the time of day.
    let mut m = meeting(CALL);
    m.transcript.iter_mut().for_each(|s| (s.timestamp, s.from, s.to) = (1.7e12 + s.from.unwrap(), None, None));
    let unsure = |m: &Meeting, cited: usize| proof("Bütçe dosyası gönderilecek", &[cited], &lines(m, Reader::Model), true, true).unwrap().unsure;
    assert_eq!([unsure(&m, 5), unsure(&m, 8)], [false, true]);
    // Without segments all lines have one time. Then two lines to each side count.
    let old = Meeting { full_transcript_text: "You: Bütçe kimde\nThem: Bende\nYou: Süper\nThem: Tamam\nYou: Peki".into(), ..Default::default() };
    assert_eq!([unsure(&old, 3), unsure(&old, 4)], [false, true]);
    assert_eq!(proof("x", &[2], &lines(&old, Reader::Model), true, true).unwrap().places, [Place { n: 1, seg: None, from: None, you: false }]);
}

#[test]
fn a_name_counts_when_its_owner_says_the_line() {
    let all = lines_of(&[("Ayşe", "Ben hallederim", 0.0, 2.0), ("Mehmet", "Olur", 50.0, 52.0)]);
    assert!(!proof("Ayşe: raporu yazacak", &[1], &all, true, true).unwrap().unsure);
    // That Ayşe speaks close by says nothing about what Mehmet has said.
    assert!(proof("Ayşe: raporu yazacak", &[2], &all, true, true).unwrap().unsure);
}

#[test]
fn in_another_language_than_the_meeting_nothing_is_unsure() {
    let all = lines_of(CALL);
    assert!(!proof("The server moves in March", &[1], &all, true, false).unwrap().unsure);
    assert!(proof("The server moves in March", &[1], &all, true, true).unwrap().unsure);
}

/// Right are, of the pairs in which the line says it, and of the others:
///
/// | | Says it | Does not |
/// |---|---|---|
/// | plain | 15 of 15 | 13 of 13 |
/// | hard | 20 of 24 | 13 of 18 |
#[test]
fn turkish_points_are_told_from_lines_that_say_something_else() {
    let count = |pairs: &'static [(&str, &str, bool)]| {
        let wrong: Vec<_> = pairs.iter().filter(|(point, line, holds)| supports(point, &[line], true) != *holds).collect();
        println!("{wrong:#?}");
        let of = |says: bool| (pairs.iter().filter(|pair| pair.2 == says).count(), wrong.iter().filter(|pair| pair.2 == says).count());
        [of(true), of(false)].map(|(all, wrong)| (all - wrong, all))
    };
    assert_eq!(count(PLAIN), [(15, 15), (13, 13)]);
    assert_eq!(count(HARD), [(20, 24), (13, 18)]);
}

#[test]
fn a_point_with_nothing_to_look_for_is_not_doubted() {
    assert!(supports("Bunu yapalım", &["hava çok güzel"], true));
    assert!(!supports("Bunu 5 kişi yapalım", &["hava çok güzel"], true));
}

#[test]
fn an_english_meeting_is_compared_too() {
    let supports = |point: &str, line: &str| supports(point, &[line], false);
    assert!(supports("Ann: write the offer", "I will write it on Friday"));
    assert!(supports("The budget grows by 10%", "let us say 10 percent more"));
    assert!(!supports("Ann: write the offer", "can you hear me and is it on"));
    assert!(!supports("You: send the report", "you are on mute, are you there"));
}
