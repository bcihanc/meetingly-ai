//! Sentences of the other side in which two people speak. The engine ends a sentence after a pause of 0.7 s, and people who
//! answer each other leave shorter ones. Where the person changes such a sentence is cut, so that each part stands under
//! its own person. No files, and no model.
//!
//! The words stay as they were written in the meeting: none is lost, made up or written again. Which of them were said
//! before the change follows from how long everybody spoke. The second model can say when it heard a phrase, but asked for
//! that it makes up more on a bad line (docs/turkish-speakers.md).

use crate::meetings::{Meeting, Segment};
use crate::people_worker::Turn;
use crate::who_spoke::is_other_side;

/// There is so much speech of one person on both sides of a cut, in ms.
const LEAST: f64 = 1000.0;
/// The text is cut at most so far from the change, in ms of speech.
const CLOSE: f64 = 1000.0;

/// The moments at which a sentence is cut: where somebody else goes on, and both have spoken for LEAST. What anybody says
/// for a shorter time stays with the part before it. A cut lies in the middle of the pause between the two.
pub fn cuts(turns: &[Turn], from: f64, to: f64) -> Vec<f64> {
    /// One person goes on until somebody else says something.
    struct Run {
        voice: usize,
        from: f64,
        to: f64,
        speech: f64,
    }
    let mut runs: Vec<Run> = vec![];
    for turn in turns {
        let (from, to) = (turn.from.max(from), turn.to.min(to));
        if from >= to {
            continue;
        }
        match runs.last_mut() {
            Some(run) if run.voice == turn.voice => (run.to, run.speech) = (to, run.speech + to - from),
            _ => runs.push(Run { voice: turn.voice, from, to, speech: to - from }),
        }
    }
    let long: Vec<usize> = (0..runs.len()).filter(|i| runs[*i].speech >= LEAST).collect();
    let changes = long.windows(2).filter(|pair| runs[pair[0]].voice != runs[pair[1]].voice);
    changes.map(|pair| ((runs[pair[1] - 1].to + runs[pair[1]].from) / 2.0).round()).collect()
}

/// Cuts the sentences of a meeting in which the person changes, and puts all of them in the order in which they begin. The
/// session stores a sentence when it ends, so what is said in between came before the sentence that it interrupts.
///
/// Whatever points to a sentence without a place knows only its number. So nothing up to the last one of them changes. The
/// answer is how many sentences that are.
pub fn cut(m: &mut Meeting, turns: &[Turn]) -> usize {
    let as_they_are = m.transcript.iter().rposition(|s| s.from.is_none()).map_or(0, |last| last + 1);
    let rest = m.transcript.split_off(as_they_are);
    let mut rest: Vec<Segment> = rest.into_iter().flat_map(|s| parts(&s, turns).unwrap_or_else(|| vec![s])).collect();
    rest.sort_by(|a, b| a.from.unwrap_or(0.0).total_cmp(&b.from.unwrap_or(0.0)));
    m.transcript.append(&mut rest);
    as_they_are
}

/// A sentence of the other side in parts of one person each. None when it stays whole, because nobody changes in it or the
/// text has no place for a cut.
fn parts(s: &Segment, turns: &[Turn]) -> Option<Vec<Segment>> {
    let (from, to) = (s.from?, s.to?);
    let changes = if is_other_side(s) { cuts(turns, from, to) } else { vec![] };
    if changes.is_empty() {
        return None;
    }
    let speech_until = |end: f64| turns.iter().map(|turn| (turn.to.min(end) - turn.from.max(from)).max(0.0)).sum::<f64>();
    let words: Vec<&str> = s.text.split_whitespace().collect();
    let mut begins = vec![0];
    for change in &changes {
        begins.push(goes_on_with(&words, begins[begins.len() - 1], speech_until(*change), speech_until(to))?);
    }
    begins.push(words.len());
    let edges = [vec![from], changes, vec![to]].concat();
    Some(begins.windows(2).zip(edges.windows(2)).map(|(part, at)| Segment { text: words[part[0]..part[1]].join(" "), from: Some(at[0]), to: Some(at[1]), ..s.clone() }).collect())
}

/// The number of the word with which the next person begins, after `before` ms of the sentence's `speech`. The one before
/// began with the word `last`. A longer word takes longer to say. Nobody speaks evenly, so the end of a written sentence
/// close by is a better place than the middle of one. None when no word begins close by, as in a text with few spaces.
fn goes_on_with(words: &[&str], last: usize, before: f64, speech: f64) -> Option<usize> {
    let letters = |words: &[&str]| words.iter().map(|word| word.chars().count() + 1).sum::<usize>() as f64;
    let away = |word: usize| (letters(&words[..word]) / letters(words) * speech - before).abs();
    let in_the_middle = |word: usize| !ends_sentence(words[word - 1]);
    let close = (last + 1..words.len()).filter(|word| away(*word) <= CLOSE);
    close.min_by(|a, b| in_the_middle(*a).cmp(&in_the_middle(*b)).then(away(*a).total_cmp(&away(*b))))
}

fn ends_sentence(word: &str) -> bool {
    word.trim_end_matches(['"', '\'', '”', '’', '»', ')']).ends_with(['.', '?', '!', '…', '؟', '।', '。', '？', '！'])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Who speaks from when to when, in seconds.
    fn turns(turns: &[(f64, f64, usize)]) -> Vec<Turn> {
        turns.iter().map(|&(from, to, voice)| Turn { from: from * 1000.0, to: to * 1000.0, voice }).collect()
    }

    /// The cuts of a sentence from 10 s to 30 s, in seconds.
    fn moments(who: &[(f64, f64, usize)]) -> Vec<f64> {
        cuts(&turns(who), 10_000.0, 30_000.0).iter().map(|ms| ms / 1000.0).collect()
    }

    #[test]
    fn a_sentence_is_cut_in_the_pause_between_two_people() {
        assert_eq!(moments(&[(10.0, 15.0, 0), (15.5, 30.0, 1)]), [15.25]);
        assert_eq!(moments(&[(10.0, 15.0, 0), (15.0, 30.0, 1)]), [15.0], "nor is there always a pause");
        assert_eq!(moments(&[(10.0, 15.0, 0), (15.5, 20.0, 1), (20.25, 30.0, 2)]), [15.25, 20.125], "three people");
        assert_eq!(moments(&[(10.0, 15.0, 0), (15.5, 20.0, 1), (20.25, 30.0, 0)]), [15.25, 20.125], "and back again");
        assert_eq!(moments(&[(10.0, 15.0004, 0), (15.0008, 30.0, 1)]), [15.001], "in whole milliseconds, like every place");
    }

    #[test]
    fn one_person_is_never_cut() {
        assert!(moments(&[]).is_empty());
        assert!(moments(&[(10.0, 30.0, 0)]).is_empty());
        assert!(moments(&[(10.0, 14.0, 0), (14.6, 20.0, 0), (20.5, 30.0, 0)]).is_empty());
    }

    #[test]
    fn a_short_word_in_between_cuts_nothing() {
        // "Evet."
        assert!(moments(&[(10.0, 15.0, 0), (15.0, 15.9, 1), (16.0, 30.0, 0)]).is_empty());
        assert!(moments(&[(10.0, 10.9, 1), (11.0, 30.0, 0)]).is_empty(), "nor at the beginning");
        assert!(moments(&[(10.0, 29.0, 0), (29.1, 30.0, 1)]).is_empty(), "nor at the end");
        // It stays with the one before it, and the cut comes behind it.
        assert_eq!(moments(&[(10.0, 15.0, 0), (15.0, 15.5, 1), (16.0, 30.0, 2)]), [15.75]);
        assert_eq!(moments(&[(10.0, 15.0, 0), (15.0, 15.5, 1), (15.5, 16.0, 0), (16.5, 30.0, 1)]), [16.25]);
    }

    #[test]
    fn a_second_of_speech_is_enough_also_with_a_pause_in_it() {
        assert_eq!(moments(&[(10.0, 11.0, 0), (11.5, 12.5, 1)]), [11.25]);
        assert_eq!(moments(&[(10.0, 15.0, 0), (15.5, 16.0, 1), (16.4, 17.0, 1), (17.5, 30.0, 0)]), [15.25, 17.25]);
        assert!(moments(&[(10.0, 15.0, 0), (15.5, 16.0, 1), (16.4, 16.8, 1), (17.5, 30.0, 0)]).is_empty());
    }

    #[test]
    fn only_what_is_said_in_the_sentence_counts() {
        // Each of the two has spoken long enough, but one of them outside of it.
        assert!(moments(&[(2.0, 10.5, 0), (10.6, 30.0, 1)]).is_empty());
        assert!(moments(&[(10.0, 29.5, 0), (29.6, 40.0, 1)]).is_empty());
        assert!(moments(&[(1.0, 5.0, 0), (31.0, 40.0, 1)]).is_empty());
        assert_eq!(moments(&[(2.0, 12.0, 0), (12.2, 40.0, 1)]), [12.1]);
    }

    /// The model gives each moment to one voice, the one it is more sure of. Of two at once it hears now one and now the
    /// other, each for a short time.
    #[test]
    fn people_who_speak_at_once_are_not_cut() {
        let at_once: Vec<_> = (0..20).map(|i| (10.0 + i as f64, 10.9 + i as f64, i % 2)).collect();
        assert!(moments(&at_once).is_empty());
        // Two who get in each other's way for a moment, and then one goes on alone.
        assert_eq!(moments(&[(10.0, 15.0, 0), (15.0, 15.4, 1), (15.4, 15.8, 0), (15.8, 30.0, 1)]), [15.8]);
    }

    #[test]
    fn every_cut_lies_in_the_sentence_and_after_the_one_before() {
        let mut dice = 7u32;
        let mut next = |below: u32| {
            dice = dice.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            f64::from((dice >> 8) % below)
        };
        let mut found = 0;
        for _ in 0..500 {
            let (mut at, mut who) = (next(5000), vec![]);
            while at < 40_000.0 {
                let to = at + 100.0 + next(4000);
                who.push(Turn { from: at, to, voice: next(3) as usize });
                at = to + next(700);
            }
            let all = cuts(&who, 10_000.0, 30_000.0);
            found += all.len();
            let edges: Vec<f64> = [vec![10_000.0], all, vec![30_000.0]].concat();
            assert!(edges.windows(2).all(|part| part[1] - part[0] >= LEAST), "{edges:?}");
        }
        assert!(found > 500);
    }

    /// A sentence of the other side between two moments, in seconds.
    fn them(from: f64, to: f64, text: &str) -> Segment {
        Segment { text: text.into(), timestamp: 77.0, confidence: 1.0, channel: Some("them".into()), from: Some(from * 1000.0), to: Some(to * 1000.0), ..Default::default() }
    }

    fn meeting(transcript: Vec<Segment>) -> Meeting {
        Meeting { transcript, ..Default::default() }
    }

    /// The sentences after the cutting: text, beginning and end in seconds.
    fn lines(transcript: Vec<Segment>, who: &[(f64, f64, usize)]) -> Vec<(String, f64, f64)> {
        let mut m = meeting(transcript);
        cut(&mut m, &turns(who));
        m.transcript.into_iter().map(|s| (s.text, s.from.unwrap_or(-1000.0) / 1000.0, s.to.unwrap_or(-1000.0) / 1000.0)).collect()
    }

    fn line(text: &str, from: f64, to: f64) -> (String, f64, f64) {
        (text.into(), from, to)
    }

    #[test]
    fn each_part_of_a_cut_sentence_has_its_words_and_its_place() {
        let sentence = them(10.0, 18.0, "Teklif ne zaman geliyor? Cuma günü yolluyorum. Tamam, o zaman mayısta.");
        let who = [(10.0, 13.0, 0), (13.5, 16.0, 1), (16.2, 18.0, 0)];
        assert_eq!(
            lines(vec![sentence.clone()], &who),
            [line("Teklif ne zaman geliyor?", 10.0, 13.25), line("Cuma günü yolluyorum.", 13.25, 16.1), line("Tamam, o zaman mayısta.", 16.1, 18.0)]
        );
        // The rest is as it was, and who speaks is for who_spoke.rs to say.
        let mut m = meeting(vec![sentence]);
        cut(&mut m, &turns(&who));
        assert!(m.transcript.iter().all(|s| (s.timestamp, s.confidence, s.channel.as_deref(), s.speaker) == (77.0, 1.0, Some("them"), None)));
    }

    #[test]
    fn the_words_are_spread_over_the_time_in_which_somebody_speaks() {
        // Ten words of one letter in ten seconds of speech: each takes one, and the pauses take none.
        for who in [[(10.0, 14.1, 0), (14.1, 20.0, 1)], [(10.0, 14.1, 0), (22.0, 27.9, 1)], [(13.0, 17.1, 0), (17.5, 23.4, 1)]] {
            let texts: Vec<String> = lines(vec![them(10.0, 30.0, "a b c d e f g h i j")], &who).into_iter().map(|line| line.0).collect();
            assert_eq!(texts, ["a b c d", "e f g h i j"], "{who:?}");
        }
        // A longer word takes longer.
        assert_eq!(lines(vec![them(10.0, 20.0, "görüşüyoruz ama o da ne")], &[(10.0, 15.2, 0), (15.2, 20.0, 1)])[0].0, "görüşüyoruz");
    }

    /// Nobody speaks evenly, and the model is some tenths of a second off.
    #[test]
    fn a_cut_goes_behind_the_end_of_a_written_sentence_close_by() {
        let talk = |text: &str, change: f64| lines(vec![them(10.0, 20.0, text)], &[(10.0, change, 0), (change, 20.0, 1)])[0].clone();
        // The full stop comes after about 4.3 s.
        let text = "a b c d. e f g h i j";
        assert_eq!([13.4, 14.3, 15.2].map(|change| talk(text, change)), [13.4, 14.3, 15.2].map(|change| line("a b c d.", 10.0, change)));
        assert_eq!([talk(text, 13.0).0, talk(text, 15.5).0], ["a b c", "a b c d. e"], "too far away");
        for sign in ["?", "!", "…", ".\"", "?”", "؟", "।", "。", "？"] {
            assert_eq!(talk(&format!("a b c d{sign} e f g h i j"), 15.1).0, format!("a b c d{sign}"));
        }
        assert_eq!(talk("a b c d, e f g h i j", 15.1).0, "a b c d, e", "a comma ends nothing");
        // Of two close by, after about 3.2 and 4.5 s, the nearer one.
        assert_eq!([13.7, 14.0].map(|change| talk("a b c. d. e f g h i j", change).0), ["a b c.", "a b c. d."]);
    }

    /// Otherwise one person would get what another one said.
    #[test]
    fn a_sentence_with_no_place_for_the_cut_close_by_stays_whole() {
        let who = [(10.0, 15.0, 0), (15.0, 20.0, 1)];
        let texts = |text: &str| lines(vec![them(10.0, 20.0, text)], &who).into_iter().map(|line| line.0).collect::<Vec<_>>();
        for text in ["我们的部署上个星期已经完成了但是测试环境还有一些问题", "我们 Kubernetes的部署上个星期已经完成了但是测试环境还有一些问题", "明日までに終わりますか。はい、大丈夫です。 では"] {
            assert_eq!(texts(text), [text]);
        }
        assert_eq!(texts("这个功能什么时候可以上线呢 下个星期五之前一定可以完成"), ["这个功能什么时候可以上线呢", "下个星期五之前一定可以完成"]);
    }

    #[test]
    fn the_next_change_goes_on_behind_the_one_before() {
        // Both are close to the only full stop, at about 4.3 s.
        let who = [(10.0, 13.6, 0), (13.6, 15.1, 1), (15.1, 20.0, 0)];
        assert_eq!(lines(vec![them(10.0, 20.0, "a b c d. e f g h i j")], &who), [line("a b c d.", 10.0, 13.6), line("e", 13.6, 15.1), line("f g h i j", 15.1, 20.0)]);
    }

    /// The session stores a sentence when it ends, so a short answer comes before the long question in which it was given.
    #[test]
    fn what_is_said_in_between_stands_behind_what_began_before_it() {
        let you = |from: f64, to: f64, text: &str| Segment { channel: Some("you".into()), ..them(from, to, text) };
        let (answer, question) = (you(13.05, 13.7, "Yetişir."), them(10.0, 17.0, "Teklif cumaya yetişir mi? Tamam, o zaman mayısta karar veririz."));
        let texts = |transcript: Vec<Segment>, who: &[(f64, f64, usize)]| lines(transcript, who).into_iter().map(|line| line.0).collect::<Vec<_>>();
        let two = [(10.0, 13.2, 0), (13.4, 17.0, 1)];
        assert_eq!(texts(vec![answer.clone(), question.clone()], &two), ["Teklif cumaya yetişir mi?", "Yetişir.", "Tamam, o zaman mayısta karar veririz."]);
        // Also when nothing is cut, and when the model hears nobody.
        for who in [&[(10.0, 17.0, 0)][..], &[]] {
            assert_eq!(texts(vec![answer.clone(), question.clone()], who), [question.text.as_str(), "Yetişir."]);
        }
        // Two that begin at once stay as they are.
        assert_eq!(texts(vec![you(10.0, 11.0, "Alo?"), question.clone()], &[]), ["Alo?", question.text.as_str()]);
        // What has no place cannot be put anywhere, and what is before it keeps its number.
        let nowhere = Segment { text: "Bunun yeri yok.".into(), from: None, to: None, ..answer.clone() };
        let (later, long) = (you(33.0, 33.5, "Evet."), them(30.0, 37.0, "Bütçe hazır mı acaba?"));
        assert_eq!(texts(vec![answer.clone(), question.clone(), nowhere, later, long], &[]), ["Yetişir.", question.text.as_str(), "Bunun yeri yok.", "Bütçe hazır mı acaba?", "Evet."]);
    }

    #[test]
    fn a_sentence_stays_whole_when_a_part_would_have_no_words() {
        for (text, who) in [
            ("Evet.", vec![(10.0, 15.0, 0), (15.0, 20.0, 1)]),
            ("Evet. Tamam.", vec![(10.0, 13.0, 0), (13.0, 16.0, 1), (16.0, 20.0, 0)]),
            // Two changes that come to the same place in the text.
            ("Bu hafta biter. Haftaya bakarız.", vec![(10.0, 14.0, 0), (14.0, 15.1, 1), (15.1, 20.0, 0)]),
        ] {
            assert_eq!(lines(vec![them(10.0, 20.0, text)], &who), [line(text, 10.0, 20.0)]);
        }
    }

    #[test]
    fn only_a_sentence_of_the_other_side_with_a_place_is_cut() {
        let who = [(10.0, 15.0, 0), (15.0, 20.0, 1)];
        let whole = them(10.0, 20.0, "Ne zaman biter? Cuma günü biter.");
        assert_eq!(lines(vec![whole.clone()], &who).len(), 2);
        for other in [Segment { channel: Some("you".into()), ..whole.clone() }, Segment { channel: None, ..whole.clone() }, Segment { to: None, ..whole.clone() }, Segment { text: " ".into(), ..whole.clone() }] {
            let mut m = meeting(vec![other.clone()]);
            cut(&mut m, &turns(&who));
            assert_eq!(m.transcript, [other]);
        }
    }

    /// Something outside points to a sentence by its beginning in the sound, and to one without a place by its number.
    #[test]
    fn no_sentence_without_a_place_gets_another_number() {
        let who = [(10.0, 15.0, 0), (15.0, 20.0, 1), (30.0, 35.0, 0), (35.0, 40.0, 1)];
        let (first, second) = (them(10.0, 20.0, "Ne zaman biter? Cuma günü biter."), them(30.0, 40.0, "Bütçe ne kadar? Kırk bin lira."));
        let nowhere = Segment { text: "Bunun yeri yok.".into(), channel: Some("you".into()), ..Default::default() };
        assert_eq!(lines(vec![first.clone(), second.clone()], &who).len(), 4);
        let texts: Vec<String> = lines(vec![first.clone(), nowhere.clone(), second.clone()], &who).into_iter().map(|line| line.0).collect();
        assert_eq!(texts, ["Ne zaman biter? Cuma günü biter.", "Bunun yeri yok.", "Bütçe ne kadar?", "Kırk bin lira."]);
        let mut m = meeting(vec![first, second, nowhere]);
        assert_eq!((cut(&mut m, &turns(&who)), m.transcript.len()), (3, 3), "how many it leaves as they are");
    }

    #[test]
    fn whatever_is_said_no_word_is_lost_or_changes_its_place() {
        let mut dice = 11u32;
        let mut next = |below: u32| {
            dice = dice.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (dice >> 8) % below
        };
        let mut were_cut = 0;
        for _ in 0..300 {
            let (mut at, mut transcript, mut who) = (0.0, vec![], vec![]);
            for i in 0..12 {
                let from = at;
                at += 0.2 + f64::from(next(200)) / 10.0;
                let text = (0..1 + next(35)).map(|_| ["evet", "a", "görüşürüz.", "ne?", "tamam"][next(5) as usize]).collect::<Vec<_>>().join(" ");
                transcript.push(Segment { channel: Some(if i % 4 == 3 { "you" } else { "them" }.into()), ..them(from, at, &text) });
                if i % 4 == 1 {
                    // It ends first.
                    let answer = Segment { channel: Some("you".into()), ..them(from + 0.05, from + 0.15, "peki") };
                    transcript.insert(transcript.len() - 1, answer);
                }
                at += f64::from(next(30)) / 10.0;
            }
            let mut t = 0.0;
            while t < at {
                let to = t + 0.1 + f64::from(next(50)) / 10.0;
                who.push((t, to, next(3) as usize));
                t = to + f64::from(next(6)) / 10.0;
            }
            let mut m = meeting(transcript.clone());
            cut(&mut m, &turns(&who));
            were_cut += m.transcript.len() - transcript.len();
            let words = |all: &[Segment], side: &str| all.iter().filter(|s| s.channel.as_deref() == Some(side)).map(|s| s.text.as_str()).collect::<Vec<_>>().join(" ");
            for side in ["you", "them"] {
                assert_eq!(words(&m.transcript, side), words(&transcript, side));
            }
            assert!(m.transcript.windows(2).all(|pair| pair[0].from <= pair[1].from));
            for old in &transcript {
                let parts: Vec<&Segment> = m.transcript.iter().filter(|s| s.channel == old.channel && s.from >= old.from && s.to <= old.to).collect();
                assert_eq!((parts[0].from, parts.last().unwrap().to), (old.from, old.to));
                assert!(parts.windows(2).all(|pair| pair[0].to == pair[1].from) && parts.iter().all(|s| s.from < s.to && !s.text.is_empty()));
            }
        }
        assert!(were_cut > 300);
    }
}
