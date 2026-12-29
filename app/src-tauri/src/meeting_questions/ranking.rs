//! Which lines the answer to a question may stand in, best first. What was said is ranked by itself (search.rs), with or
//! without names. A question that names somebody who spoke has rules of its own: words like "what" and "said" do not count,
//! and their lines, and those in which the name is said, count a little more. Lines of theirs without a word of the question
//! come after all that have one, from everywhere in the meeting.
//!
//! The name is never taken for a word of all their lines. It would lose its weight where somebody says it, and "Evet." would
//! come first.

use crate::archive::{speaks_turkish, Line};
use crate::meetings::Meeting;
use crate::search::{ranked, roles, Ranked, Role, Text};
use crate::speakers::{label, Reader, Who};
use std::collections::{BTreeMap, HashSet};

/// What a line counts more when its speaker is named in the question, or when it has the name in it. That is more than the
/// length of a line makes out for a word that a tenth of the lines have, and less than one more rare word. Both get the
/// same, so a name that is a word too (Çağrı, Deniz) is found where it was said as well as if nobody had it.
const NAMED: f32 = 3.0;

/// In place of the number of a line that has its turn behind it.
const TAKEN: usize = usize::MAX;

/// The lines of some meetings, by their number among all of them.
#[derive(Default)]
pub(super) struct Ranking {
    /// Those with a word of the question, and their scores, best first.
    said: Vec<(usize, f32)>,
    /// What people whom the question names have said besides, by meeting and speaker, each with its length.
    own: BTreeMap<(usize, i64), Vec<(usize, usize)>>,
    /// Those that share only words like "what" and "said" with a question that names somebody.
    rest: Vec<usize>,
    /// For such a question, what its words are there for.
    roles: Option<Vec<Role>>,
}

impl Ranking {
    /// `places` has the meeting and the line for every number.
    pub(super) fn new(query: &str, meetings: &[&Meeting], lines: &[Vec<Line>], places: &[(usize, usize)]) -> Ranking {
        let line = |i: usize| &lines[places[i].0][places[i].1];
        let texts: Vec<Text> = places.iter().map(|&(m, line)| (lines[m][line].text.as_str(), speaks_turkish(meetings[m]))).collect();
        let found = ranked(query, &texts);

        let people = meetings.iter().enumerate().flat_map(|(m, meeting)| meeting.people.iter().map(move |p| (m, p.speaker, label(meeting, Who::Named(p.speaker), Reader::Model))));
        let people: Vec<_> = people.filter(|(.., label)| label.is_name).collect();
        let (is_named, roles) = roles(query, &people.iter().map(|(.., label)| label.text.as_str()).collect::<Vec<_>>());
        let named: HashSet<(usize, i64)> = people.iter().zip(is_named).filter(|(_, is_named)| *is_named).map(|((m, speaker, _), _)| (*m, *speaker)).collect();
        if named.is_empty() {
            return Ranking { said: found.into_iter().map(|found| (found.text, found.score)).collect(), ..Default::default() };
        }

        let speaker = |i: usize| line(i).speaker.map(|speaker| (places[i].0, speaker)).filter(|speaker| named.contains(speaker));
        let mut out = Ranking { roles: Some(roles), ..Default::default() };
        let mut is_said = vec![false; places.len()];
        for found in found {
            let is_own = speaker(found.text).is_some();
            let score = out.score(&found);
            if score > 0.0 {
                let says_name = out.roles.iter().flatten().zip(&found.by_word).any(|(role, score)| *role == Role::Name && *score > 0.0);
                out.said.push((found.text, score + if is_own || says_name { NAMED } else { 0.0 }));
                is_said[found.text] = true;
            } else if !is_own {
                out.rest.push(found.text);
            }
        }
        out.said.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        for i in (0..places.len()).filter(|i| !is_said[*i]) {
            if let Some(speaker) = speaker(i) {
                out.own.entry(speaker).or_default().push((i, line(i).text.chars().count()));
            }
        }
        out
    }

    /// What a text counts for this question, without `NAMED`.
    pub(super) fn score(&self, found: &Ranked) -> f32 {
        match &self.roles {
            None => found.score,
            Some(roles) => roles.iter().zip(&found.by_word).filter(|(role, _)| **role != Role::Filler).map(|(_, score)| score).sum(),
        }
    }

    /// The best score of a line in each of so many meetings. It is enough that somebody whom the question names has spoken.
    pub(super) fn scores(&self, count: usize, places: &[(usize, usize)]) -> Vec<f32> {
        let mut scores = vec![0.0f32; count];
        let own = self.own.keys().map(|(m, _)| (*m, NAMED));
        for (m, score) in self.said.iter().map(|(i, score)| (places[*i].0, *score)).chain(own) {
            scores[m] = scores[m].max(score);
        }
        scores
    }

    /// All lines of the meetings that `is_chosen` lets through, best first. Those of the people who are named go in turn, so
    /// that each of them, in each meeting, comes early.
    pub(super) fn lines(&self, is_chosen: impl Fn(usize) -> bool) -> Vec<usize> {
        let in_order = |own: &Vec<(usize, usize)>| spread(&own.iter().map(|(_, length)| *length).collect::<Vec<_>>()).into_iter().map(|i| own[i].0).collect::<Vec<_>>();
        let own: Vec<Vec<usize>> = self.own.values().filter(|own| is_chosen(own[0].0)).map(in_order).collect();
        let longest = own.iter().map(Vec::len).max().unwrap_or(0);
        let in_turn = (0..longest).flat_map(|i| own.iter().filter_map(move |own| own.get(i).copied()));
        self.said.iter().map(|(i, _)| *i).chain(in_turn).chain(self.rest.iter().copied()).filter(|i| is_chosen(*i)).collect()
    }
}

/// The numbers of lines with these lengths in an order in which any beginning of it says something and is from everywhere in
/// the list. The longer half goes first: the longest of all, then the longest that is left in each half, in each quarter
/// and so on. Then the others in the same way.
fn spread(lengths: &[usize]) -> Vec<usize> {
    let mut sorted = lengths.to_vec();
    sorted.sort_unstable();
    let (long, short): (Vec<usize>, Vec<usize>) = (0..lengths.len()).partition(|i| lengths[*i] >= sorted[sorted.len() / 2]);
    let mut out = vec![];
    for mut left in [long, short] {
        let count = left.len();
        let mut parts = 1;
        let all = out.len() + count;
        while out.len() < all {
            for part in 0..parts {
                let longest = (part * count / parts..(part + 1) * count / parts).filter(|i| left[*i] != TAKEN).min_by_key(|i| std::cmp::Reverse(lengths[left[*i]]));
                out.extend(longest.map(|i| std::mem::replace(&mut left[i], TAKEN)));
            }
            parts = (parts * 2).min(count);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use crate::meetings::{Person, Segment};
    use chrono::TimeZone;
    use sha2::{Digest, Sha256};

    fn at(day: u32, hour: u32) -> f64 {
        chrono::Local.with_ymd_and_hms(2026, 12, day, hour, 5, 0).unwrap().timestamp_millis() as f64
    }

    /// The same numbers in every run.
    struct Dice(u64);

    impl Dice {
        fn up_to(&mut self, n: usize) -> usize {
            self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 33) as usize % n
        }
    }

    const SHORT: [&str; 8] = ["Evet.", "Doğru.", "Olur.", "Tamam, ne zaman?", "Peki, ne dedi?", "Aynen öyle.", "Bence de.", "Kim yapacak bunu?"];
    const PARTS: [&str; 12] = [
        "takvim için mayıs ayını düşünüyoruz", "müşteri tarafı hâlâ cevap vermedi", "ekipte iki kişi izinde olacak", "sunucu taşıma işi gelecek haftaya kaldı", "testler dün akşam bitti",
        "sözleşmenin son hâli hukukta bekliyor", "tasarım ekranları neredeyse hazır", "eğitim için yeni bir tarih gerekiyor", "raporu cuma günü paylaşırım", "bu konuda daha önce anlaşmıştık",
        "ne kadar süreceğini kimse bilmiyor", "bütçe kalemlerine bir daha bakalım",
    ];

    /// What is said in a line: a third are a word or two, the others up to five parts.
    fn sentence(dice: &mut Dice) -> String {
        if dice.up_to(3) == 0 {
            return SHORT[dice.up_to(SHORT.len())].into();
        }
        (0..1 + dice.up_to(5)).map(|_| PARTS[dice.up_to(PARTS.len())]).collect::<Vec<_>>().join(", ") + "."
    }

    /// The messages of requests about meetings in which nobody has a name, as one number for each.
    fn requests_without_names() -> Vec<String> {
        let mut dice = Dice(7);
        let mut meetings: Vec<Meeting> = (1..=9)
            .map(|day| {
                let channel = |i: usize| match day {
                    // One that Deepgram heard, with numbers on both sides.
                    4 => (None, Some((i % 3) as i64)),
                    _ => (Some(["them", "you"][i % 2].to_string()), None),
                };
                let segment = |i: usize| {
                    let (channel, speaker) = channel(i);
                    Segment { text: sentence(&mut dice), channel, speaker, ..Default::default() }
                };
                let transcript = (0..if day == 2 { 720 } else { 40 }).map(segment).collect();
                let summary = (day % 2 == 0).then(|| serde_json::json!({ "overview": "Takvim ve bütçe konuşuldu.", "decisions": ["Rapor cuma günü çıkar"], "actionItems": ["Ayşe: raporu yaz"], "language": "tr" }));
                Meeting { id: format!("m{day}"), title: format!("Haftalık {day}"), start_time: at(day, 14), status: "completed".into(), language: "tr".into(), transcript, summary, ..Default::default() }
            })
            .collect();
        meetings.push(Meeting { id: "old".into(), title: "Eski".into(), start_time: at(10, 9), full_transcript_text: "Them: Bütçe hazır mı?\nYou: Evet.\nSpeaker 2: Rapor cuma.".into(), ..Default::default() });
        let before = [Exchange { question: "Takvim ne oldu?".into(), answer: "Mayıs.".into() }];
        let mut out = vec![];
        for question in ["Bütçe için ne dedi?", "Ayşe ne dedi?", "Rapor ne zaman çıkacak?", "What was decided?"] {
            for meeting_id in [None, Some("m2"), Some("m4"), Some("old"), Some("m1")] {
                let ask = Ask { question: question.into(), meeting_id: meeting_id.map(String::from), include_private: false };
                let found = gather(&meetings, &ask, None).unwrap();
                for (budget, exchanges) in [(usize::MAX, &before[..0]), (3000, &before[..]), (1000, &before[..0])] {
                    let request = build(question, &found, exchanges, "Respond in Turkish.", at(27, 9), budget);
                    let text: String = request.messages.iter().map(|m| format!("{}\n{}\n", m.role, m.content)).collect();
                    out.push(format!("{:x}", Sha256::digest(text))[..8].to_string());
                }
            }
        }
        out
    }

    #[test]
    fn a_question_about_meetings_without_names_is_the_one_from_before_people_were_told_apart() {
        // As the app sent them at 05c6b48. A change here is right only when these questions are meant to change.
        const BEFORE: [&str; 4] = [
            "2c05a8c1 82b913a4 fffa73fb b9211ce2 15c9d900 4282e5d8 a269fc39 cd7ec4f8 a5eb63d0 eb0bc6ce 8ef4ba75 eb0bc6ce ce21fe98 655d64cf 62bf0550",
            "208ffcd1 25ec4ae4 dde0de7f b4168f27 cdda0f99 4439690f d77de79b 9efe0567 6be1270a 5b8263e3 bbfa73fc 5b8263e3 ad89b5b3 dcf33abe 10a354c1",
            "74916368 779d5010 ba2e5261 77e56f74 ddb71531 a0da75f4 ffba38d0 fd10482b 26a3dbd1 0565c70b c107ba9f 0565c70b eab4a93d 386576b5 12b623df",
            "78148f3e c594bc0c 78148f3e 2aaa9e5c 4248381b ce80f117 ce9b2a9f ca0bb277 7ae2b273 cd12e4e1 37626b1f cd12e4e1 3bcc616c 9bb0cc15 a1042172",
        ];
        for (now, before) in requests_without_names().chunks(15).zip(BEFORE) {
            assert_eq!(now.join(" "), before);
        }
    }

    // Who speaks in `hour`. The first is the one who is asked about.
    const THEY: usize = 0;
    const MEHMET: usize = 1;
    const NO_NAME: usize = 2;
    const YOU: usize = 3;

    /// An hour of talk, 720 sentences, of which `share` percent are of somebody with this name. Some places have sentences
    /// of their own, with who says them.
    fn hour(name: &str, share: usize, own: &[(usize, usize, String)]) -> Meeting {
        let mut dice = Dice(11);
        let mut last = YOU;
        let mut transcript = vec![];
        for i in 0..720 {
            let given = own.iter().find(|(place, ..)| *place == i);
            let who = match given {
                Some((_, who, _)) => *who,
                None if i > 0 && i * share / 100 != (i - 1) * share / 100 => THEY,
                None => (0..).map(|_| MEHMET + dice.up_to(3)).find(|who| *who != last).unwrap(),
            };
            let text = given.map_or_else(|| sentence(&mut dice), |(.., text)| text.clone());
            let is_you = who == YOU;
            transcript.push(Segment { text, channel: Some(if is_you { "you" } else { "them" }.into()), speaker: (!is_you).then_some(who as i64), ..Default::default() });
            last = who;
        }
        let people = [Some(name), Some("Mehmet"), None].into_iter().enumerate();
        let people = people.map(|(speaker, name)| Person { speaker: speaker as i64, name: name.map(String::from), ..Default::default() }).collect();
        Meeting { id: "a".into(), start_time: at(1, 14), language: "tr".into(), transcript, people, ..Default::default() }
    }

    /// What a question finds in one meeting.
    struct Asked {
        lines: Vec<Line>,
        /// By line, best first.
        hits: Vec<usize>,
        /// Of the hits, those that are in the request.
        sent: Vec<usize>,
    }

    impl Asked {
        fn about(m: &Meeting, question: &str, open: bool) -> Asked {
            let ask = Ask { question: question.into(), meeting_id: open.then(|| m.id.clone()), include_private: false };
            let mut found = gather(&[m.clone()], &ask, None).unwrap();
            let request = passages(&found, usize::MAX).0;
            let hits: Vec<usize> = found.hits.iter().map(|hit| hit.1).collect();
            let sent = hits.iter().copied().filter(|line| request.iter().any(|p| (p.from..=p.to).contains(line))).collect();
            Asked { lines: std::mem::take(&mut found.meetings[0].lines), hits, sent }
        }
        fn line(&self, text: &str) -> usize {
            self.lines.iter().position(|line| line.text.contains(text)).unwrap()
        }
        fn is_theirs(&self, line: usize) -> bool {
            self.lines[line].speaker == Some(THEY as i64)
        }
        /// The place of a line among the hits.
        fn rank(&self, text: &str) -> usize {
            let line = self.line(text);
            self.hits.iter().position(|hit| *hit == line).unwrap_or(usize::MAX)
        }
        fn is_sent(&self, text: &str) -> bool {
            self.sent.contains(&self.line(text))
        }
    }

    #[test]
    fn what_they_said_about_something_comes_first_and_then_what_others_said_about_it() {
        // They speak of it 8 times and the others 60 times, in short lines and in long ones.
        let mut own = vec![];
        let mut dice = Dice(3);
        for i in 0..68 {
            let who = if i % 8 == 3 && own.len() < 64 { THEY } else { [MEHMET, NO_NAME, YOU][i % 3] };
            let long = (0..dice.up_to(6)).map(|_| format!(", {}", PARTS[dice.up_to(PARTS.len())])).collect::<String>();
            own.push((5 + i * 10, who, format!("indirim {i}. maddede{long}")));
        }
        let m = hour("Ayşe", 30, &own);
        for question in ["Ayşe indirim için ne dedi?", "Ayşe'nin indirim için dediği neydi?", "İndirim konusunda Ayşe ne söyledi?", "ayse indirim hakkinda ne dedi", "What did Ayşe say about the indirim?"] {
            for open in [true, false] {
                let asked = Asked::about(&m, question, open);
                let theirs: Vec<usize> = (0..asked.lines.len()).filter(|line| asked.is_theirs(*line) && asked.lines[*line].text.contains("indirim")).collect();
                let mut first = asked.hits[..theirs.len()].to_vec();
                first.sort_unstable();
                assert_eq!((first, theirs.len()), (theirs.clone(), 8), "{question}");
                assert!(theirs.iter().all(|line| asked.sent.contains(line)), "{question}");
                // Then the others who spoke of it, and nobody who did not.
                assert!(asked.hits[8..68].iter().all(|line| !asked.is_theirs(*line) && asked.lines[*line].text.contains("indirim")), "{question}");
            }
        }
        let asked = Asked::about(&m, "Ayşe ile Mehmet indirim için ne dedi?", true);
        assert!(asked.sent[..8 + 20].iter().all(|line| [Some(0), Some(1)].contains(&asked.lines[*line].speaker)), "both of them");
    }

    #[test]
    fn what_others_say_about_somebody_comes_before_what_they_say_themselves() {
        let about = ["Ayşe bu işi çok iyi biliyor, ona soralım", "bence Ayşe'yi de toplantıya çağıralım"];
        for share in [10, 30, 50] {
            let m = hour("Ayşe", share, &[(200, MEHMET, about[0].into()), (500, YOU, about[1].into())]);
            for question in ["Ayşe hakkında ne konuşuldu?", "Ayşe'den bahseden oldu mu?", "Ayşe için ne dediler?"] {
                for open in [true, false] {
                    let asked = Asked::about(&m, question, open);
                    assert!(about.iter().all(|text| asked.rank(text) < 2 && asked.is_sent(text)), "{share} {question}: {:?}", about.map(|text| asked.rank(text)));
                }
            }
        }
    }

    #[test]
    fn when_nothing_else_is_asked_the_request_has_what_they_said_from_all_of_the_meeting() {
        for (name, others) in [("Ayşe", "bunu Ayşe'ye soralım"), ("Umut", "bir umut var")] {
            for share in [10, 30, 50] {
                let m = hour(name, share, &[(300, YOU, others.into())]);
                for question in [format!("{name} ne dedi?"), format!("{name} neler söyledi?"), format!("{name} toplantıda ne dedi?"), format!("What did {name} say in the meeting?")] {
                    let asked = Asked::about(&m, &question, true);
                    assert!(asked.rank(others) == 0 && asked.is_sent(others), "{question}");
                    let theirs: Vec<usize> = asked.sent[1..].iter().copied().take_while(|line| asked.is_theirs(*line)).collect();
                    let all = (0..asked.lines.len()).filter(|line| asked.is_theirs(*line)).count();
                    assert!((12..all).contains(&theirs.len()), "{share} {question}: {} of {all}", theirs.len());
                    // None of a word or two before half of them are there, and some from every eighth of the hour.
                    assert!(theirs.iter().take(all / 2).all(|line| asked.lines[*line].text.split(' ').count() > 3), "{share} {question}");
                    let of_eighths: BTreeSet<usize> = theirs.iter().map(|line| line * 8 / asked.lines.len()).collect();
                    assert_eq!(of_eighths.len(), 8, "{share} {question}: {theirs:?}");
                }
            }
        }
        // Two of them, of whom one says little.
        let few: Vec<_> = [100, 600].map(|i| (i, THEY, format!("{i}. satırda uzun uzun anlattım, takvim ve bütçe hazır"))).into();
        let m = Meeting { people: hour("Ayşe", 0, &[]).people, ..hour("Ayşe", 0, &few) };
        let asked = Asked::about(&m, "Ayşe ile Mehmet ne dedi?", true);
        assert!(asked.is_sent("100. satırda") && asked.is_sent("600. satırda") && asked.sent.len() > 10);
    }

    #[test]
    fn the_only_topic_of_a_question_is_found_however_ordinary_the_word_is() {
        // Hers, with a word that looks like one that asks for nothing ("is", "şu"), or that often does not matter.
        let said = [
            ("yeni iş için iki kişi daha lazım", 60), ("iş bu ay hepimize ağır geldi", 610), ("su sabah kesilecekmiş", 130), ("bir sonraki toplantı salı günü olsun", 220),
            ("özet iki sayfayı geçmesin", 340), ("zaman bizim aleyhimize işliyor", 450), ("IT bütün parolaları yeniledi", 520),
        ];
        for share in [10, 30, 50] {
            let mut m = hour("Ayşe", share, &said.map(|(text, place)| (place, THEY, text.into())));
            // Or many lines would speak of "iş".
            m.transcript.iter_mut().for_each(|segment| segment.text = segment.text.replace("taşıma işi", "taşıma planı"));
            for (questions, answers) in [
                (&["Ayşe iş hakkında ne dedi?", "Ayşe'nin iş için söylediği neydi?", "Ayse is icin ne dedi?"][..], &[0, 1][..]),
                (&["Ayşe su için ne dedi?", "ayse su hakkinda ne soyledi"], &[2]),
                (&["Ayşe toplantı ne zaman dedi?", "Ayşe toplantı için ne dedi?", "Ayse toplanti ne zaman dedi?"], &[3]),
                (&["Ayşe özet için ne dedi?", "ayse ozet icin ne dedi"], &[4]),
                (&["Ayşe zaman konusunda ne dedi?"], &[5]),
                (&["Ayşe IT için ne dedi?", "What did Ayşe say about IT?"], &[6]),
            ] {
                for question in questions {
                    for open in [true, false] {
                        let asked = Asked::about(&m, question, open);
                        assert!(answers.iter().all(|i| asked.is_sent(said[*i].0)), "{share} {question}: {:?}", answers.iter().map(|i| asked.rank(said[*i].0)).collect::<Vec<_>>());
                    }
                }
            }
        }
    }

    #[test]
    fn a_word_that_is_somebodys_name_too_is_found_where_it_was_said() {
        for (name, said) in [
            ("Çağrı", ["çağrı yarın sabah onda, herkes katılsın", "çağrı kayıtları üç ay saklanıyor"]),
            ("Deniz", ["deniz kenarındaki otel dolmuş", "deniz taşımacılığı daha ucuz olur"]),
            ("Can", ["can sıkıcı bir gecikme yaşadık", "can güvenliği her şeyden önce gelir"]),
            ("Umut", ["umut var ama az", "umut veren bir gelişme bu"]),
            ("Barış", ["barış görüşmesi ertelendi", "iki ekip arasında barış lazım"]),
        ] {
            for share in [10, 30, 50] {
                let m = hour(name, share, &[(150, MEHMET, said[0].into()), (550, YOU, said[1].into())]);
                let mut nobody = m.clone();
                nobody.people.iter_mut().for_each(|p| p.name = None);
                for question in ["ne olacak?", "kayıtları ne kadar saklanacak?", "için takvim ne zaman hazır olacak?", "ve bütçe için ne karar alındı?"].map(|rest| format!("{name} {rest}")) {
                    for open in [true, false] {
                        let (asked, before) = (Asked::about(&m, &question, open), Asked::about(&nobody, &question, open));
                        // How many lines without the word come before one with it.
                        let ahead = |asked: &Asked, text: &str| asked.hits[..asked.rank(text)].iter().filter(|line| !said.iter().any(|said| asked.lines[**line].text.contains(said))).count();
                        for text in said {
                            assert!(ahead(&asked, text) <= ahead(&before, text), "{share} {question}: {} after {}", ahead(&asked, text), ahead(&before, text));
                            assert!(asked.is_sent(text), "{share} {question}: {}", asked.rank(text));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_word_that_is_said_often_does_not_give_way_to_those_who_have_it_as_a_name() {
        // Others say "barış" 40 times, and somebody of that name has 60 lines about the other word of the question.
        let mut own: Vec<(usize, usize, String)> = (0..40).map(|i| (4 + i * 18, [MEHMET, YOU][i % 2], format!("barış {i}. sırada, {}", PARTS[i % PARTS.len()]))).collect();
        own.extend((0..60).map(|i| (9 + i * 11, THEY, format!("arabulucu {i}. kez aradı"))).filter(|(place, ..)| (place - 4) % 18 != 0));
        let m = hour("Barış", 30, &own);
        let mut nobody = m.clone();
        nobody.people.iter_mut().for_each(|p| p.name = None);
        let question = "Barış için arabulucu ne dedi?";
        // How many of the 40 are in the request.
        let sent = |m: &Meeting| {
            let asked = Asked::about(m, question, true);
            asked.sent.iter().filter(|line| asked.lines[**line].text.contains("barış")).count()
        };
        assert!(sent(&m) >= sent(&nobody) && sent(&nobody) > 10, "{} after {}", sent(&m), sent(&nobody));
    }

    #[test]
    fn of_all_meetings_those_count_in_which_they_spoke_or_were_spoken_of() {
        let talk = |id: &str, day, lines: &[&str]| {
            let segment = |(i, text): (usize, &&str)| Segment { text: text.to_string(), channel: Some(["them", "you"][i % 2].into()), speaker: (i % 2 == 0).then_some(0), ..Default::default() };
            Meeting { id: id.into(), start_time: at(day, 14), language: "tr".into(), transcript: lines.iter().enumerate().map(segment).collect(), ..Default::default() }
        };
        let mut all: Vec<Meeting> = (5..=20).map(|day| talk(&format!("m{day}"), day, &["Peki ne dedi?", "Bir şey demedi, ne diyecek ki"])).collect();
        for m in &mut all {
            m.summary = Some(json!({ "overview": "Müşteri için ne dediler, konuşuldu.", "language": "tr" }));
        }
        all.push(Meeting { people: vec![Person { name: Some("Ayşe".into()), ..Default::default() }], ..talk("spoke", 1, &["Yarın başlarız", "Olur"]) });
        all.push(talk("spoken of", 2, &["Bunu Ayşe bilir", "Olur"]));
        let ask = Ask { question: "Ayşe ne dedi?".into(), meeting_id: None, include_private: false };
        let found = gather(&all, &ask, None).unwrap();
        let mut best: Vec<&Picked> = found.meetings.iter().collect();
        best.sort_by_key(|m| m.place);
        assert_eq!([&*best[0].id, &*best[1].id], ["spoken of", "spoke"]);
        let hits: Vec<_> = found.hits.iter().take(2).map(|(m, line)| (&*found.meetings[*m].id, *line)).collect();
        assert_eq!(hits, [("spoken of", 0), ("spoke", 0)]);
    }

    /// cargo test --release --lib -- --ignored search_speed --nocapture
    #[test]
    #[ignore]
    fn search_speed_of_a_question() {
        let meetings: Vec<Meeting> = (0..100).map(|i| Meeting { id: format!("m{i}"), ..hour(["Ayşe", "Çağrı"][i % 2], 30, &[]) }).collect();
        for question in ["Rapor için ne karar aldık, takvim ne zaman hazır olacak?", "Ayşe takvim için ne dedi, rapor ne zaman hazır olacak?", "Ayşe ne dedi?"] {
            let ask = Ask { question: question.into(), meeting_id: None, include_private: false };
            let started = std::time::Instant::now();
            let hits = gather(&meetings, &ask, None).unwrap().hits.len();
            println!("SEARCH_SPEED {question:?} about 100 hours: {hits} lines in {:?}", started.elapsed());
        }
    }

    #[test]
    fn the_longest_lines_come_first_from_everywhere_in_the_list() {
        assert_eq!(super::spread(&[]), [0; 0]);
        assert_eq!(super::spread(&[5]), [0]);
        // The four longest: the longest of all, of each half, and what is left. Then the others.
        assert_eq!(super::spread(&[3, 9, 1, 4, 8, 2, 7, 6]), [1, 4, 6, 7, 3, 0, 5, 2]);
        let mut all = super::spread(&[1; 100]);
        all.sort_unstable();
        assert_eq!(all, (0..100).collect::<Vec<_>>());
    }
}
