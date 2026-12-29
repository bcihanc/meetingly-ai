---
title: Telling people apart in Turkish calls, measured
created: 2026-12-29
updated: 2026-12-29
---

# Telling people apart in Turkish calls, measured

Three questions, measured on 2026-12-29 on a MacBook with an M4 Pro, with the app's own worker (`people_worker.rs`) and its own way of cutting sentences:

1. Does the model find the people on the other side of a call, and who of them speaks when?
2. What becomes of it when each sentence of the transcript gets one person, and when a sentence is cut where the person changes?
3. Is one sentence enough to recognise somebody whose voice was saved?

On the other side of the call are

| | Two people | Two people, with pauses | One person | Four people in turn |
|---|---|---|---|---|
| Recordings with the right number of people | 6 of 6 | 5 of 6 | 11 of 12 | 3 of 3 |
| Time in which one person speaks, given to the right one | 95.1% | 95.2% | 95.5% | 93.3% |
| The worst recording | 92.5% | **91.3%** | **88.6%** | **91.3%** |
| The same time, when each sentence gets one person | 86.3% | 87.1% | 99.5% | 49.7% |
| **The same time, when sentences are cut (the app)** | **97.3%** | **97.3%** | 99.4% | **95.2%** |
| **Sentences with two people of at least 1 s each** | **45.8%** | **38.6%** | 0 | **62.1%** |
| Words that are wrong or under a wrong name, when each sentence gets one person | 41.6% | 42.7% | 22.3% | 72.2% |
| **The same, when sentences are cut (the app)** | **30.7%** | **33.4%** | 22.4% | **40.0%** |

All of it is sound after Opus at 16 kbit/s, as in a call. How the recordings are made is under [Method and limits](#method-and-limits). The rows about one person for each sentence and about cutting are scored from the lines that the app's own code wrote.

## What follows

- **A quiet noise has to lie under the sound.** The other side's channel is exactly zero while nobody speaks there, and from such a sound the model hears people who do not exist. The worker adds the noise itself, see [Digital silence](#digital-silence).
- **Sentences have to be cut where the person changes.** Almost half of them hold two people of at least 1 s each. The limit in the plan was 5 percent. The app cuts them after the meeting and keeps their words as they are, see [The words of a cut sentence](#the-words-of-a-cut-sentence).
- **Three of 27 recordings are below the 92 percent that were asked for**, and a fourth one passes only with some noises, see [People and time](#people-and-time).
- **Somebody who speaks very quietly is often heard as nobody**, with or without the noise: of speech at -60 dBFS 43 percent is right, see [Somebody who speaks quietly](#somebody-who-speaks-quietly).
- The limits for saved people, 0.55 and 0.1 ahead of the next one, are right for a sentence of one person: of 287 none got a wrong name. A sentence of two can get the name of the second.
- The worker crashed once in about 550 recordings, see [Time, memory and a crash](#time-memory-and-a-crash). Whoever asks it should ask a second time.

## Digital silence

Time in which one person speaks, given to the right one, and the recordings with the right number of people:

| Noise under the sound | Two people | With pauses | One person | Four in turn |
|---|---|---|---|---|
| **None** | 94.9%, 5 of 6 | **83.4%, 0 of 6** | 93.7%, 7 of 12 | 93.4%, 3 of 3 |
| -55 dBFS, first seed | 94.9%, 5 of 6 | 95.1%, 5 of 6 | 96.1%, 11 of 12 | 93.6%, 3 of 3 |
| -55 dBFS, second seed | 95.3%, 6 of 6 | 94.9%, 5 of 6 | 95.5%, 9 of 12 | 93.6%, 3 of 3 |
| -65 dBFS, first seed | 95.1%, 6 of 6 | 95.2%, 5 of 6 | 95.6%, 11 of 12 | 93.3%, 3 of 3 |
| -65 dBFS, second seed | 95.0%, 5 of 6 | 95.2%, 5 of 6 | 95.4%, 10 of 12 | 93.4%, 3 of 3 |
| **-75 dBFS, first seed (the app)** | 95.1%, 6 of 6 | 95.2%, 5 of 6 | 95.5%, 11 of 12 | 93.3%, 3 of 3 |
| -75 dBFS, second seed | 95.0%, 5 of 6 | 95.1%, 5 of 6 | 95.5%, 11 of 12 | 93.3%, 3 of 3 |

- The noises differ by 0.7 points at most, and two seeds of one level by about as much as two levels. The app takes the quietest one, because it covers the least of a quiet voice.
- The seed is fixed, so the same sound always gets the same answer.
- The noise is only in what the model hears. The gate cuts the sentences on the sound as it is.

### Somebody who speaks quietly

The six calls with two people, and the second one turned down before Opus. As recorded, speech is at about -20 dBFS. Time in which only the quiet one speaks, given to the right one:

| The quiet one speaks at | No noise | -65 dBFS, two seeds | -75 dBFS, two seeds (the app has the first) | Single calls in the app |
|---|---|---|---|---|
| -40 dBFS | 94.3% | 94.3%, 94.3% | **94.2%**, 94.2% | 91 to 98% |
| -50 dBFS | 79.5% | 79.7%, 79.4% | **81.1%**, 81.0% | 62 to 96% |
| -60 dBFS | 45.0% | 37.4%, 37.4% | **43.2%**, 43.1% | 5 to 74% |

- What is missing goes to nobody: 17 percent at -50 dBFS and 55 at -60. At most 2 percent goes to the other one.
- The other one loses nothing by it: 95.5 to 96.4 percent right.
- So a line of somebody very quiet often has no name, but hardly ever a wrong one.

## People and time

The share is of the time in which one person speaks and the others are silent. The last two columns are the six runs with noise of the table above: they show which recordings stand on an edge.

| Recording | People | Heard | Right | Wrong | Nobody | Right without noise | Right, six runs | Right number, six runs |
|---|---|---|---|---|---|---|---|---|
| rec01 | 2 | 2 | 94.5% | 3.2% | 2.3% | 94.3% | 94.5 to 94.8% | 6 |
| rec02 | 2 | 2 | 96.5% | 2.0% | 1.4% | 96.5% | 96.5 to 96.9% | 6 |
| rec03 | 2 | 2 | 93.1% | 0.9% | 5.9% | 93.5% | 92.6 to 93.1% | 6 |
| rec04 | 2 | 2 | 96.1% | 0.8% | 3.1% | 96.2% | 96.0 to 96.4% | 6 |
| rec05 | 2 | 2 | 97.4% | 0.8% | 1.8% | 97.2% | 97.4 to 97.6% | 6 |
| rec06 | 2 | 2 | 92.5% | 2.3% | 5.1% | 91.1% | **90.6 to 93.0%** | **3** |
| rec01, pauses | 2 | 2 | 95.7% | 1.9% | 2.4% | 82.1% | 95.4 to 95.8% | 6 |
| rec02, pauses | 2 | 2 | 96.6% | 2.0% | 1.4% | 83.4% | 96.0 to 96.7% | 6 |
| rec03, pauses | 2 | 2 | 93.5% | 0.7% | 5.8% | 81.5% | 93.2 to 93.5% | 6 |
| rec04, pauses | 2 | 2 | 95.5% | 1.3% | 3.2% | 80.1% | 95.4 to 95.8% | 6 |
| rec05, pauses | 2 | 2 | 97.5% | 0.8% | 1.7% | 89.0% | 97.4 to 97.5% | 6 |
| rec06, pauses | 2 | **3** | **91.3%** | 4.1% | 4.6% | 81.3% | **90.9 to 91.9%** | **0** |
| rec01, p03 | 1 | 1 | 94.8% | 0 | 5.2% | 94.9% | 94.4 to 94.8% | 6 |
| rec01, p06 | 1 | 1 | 99.1% | 0 | 0.9% | 94.8% | 98.9 to 99.1% | 6 |
| rec02, p04 | 1 | 1 | 95.5% | 0 | 4.5% | 95.4% | 92.3 to 97.3% | 5 |
| rec02, p06 | 1 | 1 | 99.3% | 0 | 0.7% | 95.8% | 99.2 to 99.4% | 6 |
| rec03, p01 | 1 | 1 | 92.9% | 0 | 7.1% | 92.9% | 92.6 to 92.9% | 6 |
| rec03, p03 | 1 | 1 | 94.9% | 0 | 5.1% | 93.8% | 94.2 to 95.0% | 6 |
| rec04, p01 | 1 | 1 | 94.3% | 0 | 5.7% | 84.5% | 94.3 to 95.3% | 6 |
| rec04, p02 | 1 | **2** | **88.6%** | 9.7% | 1.7% | 84.7% | **88.6 to 97.8%** | **1** |
| rec05, p05 | 1 | 1 | 95.9% | 0 | 4.1% | 96.0% | 95.5 to 95.9% | 6 |
| rec05, p06 | 1 | 1 | 99.6% | 0 | 0.4% | 99.6% | 99.4 to 99.6% | 6 |
| rec06, p01 | 1 | 1 | 93.9% | 0 | 6.1% | 94.1% | 92.0 to 94.0% | 3 |
| rec06, p04 | 1 | 1 | 94.8% | 0 | 5.2% | 94.6% | 94.7 to 96.8% | 6 |
| rec01 and rec04 | 4 | 4 | 93.9% | 2.6% | 3.5% | 94.0% | 93.8 to 94.3% | 6 |
| rec02 and rec03 | 4 | 4 | **91.3%** | 4.0% | 4.7% | 91.5% | **91.2 to 91.9%** | 6 |
| rec05 and rec04 | 4 | 4 | 94.8% | 2.9% | 2.3% | 94.8% | 94.5 to 95.0% | 6 |

Below 92 percent, and why:

- **rec06 with pauses.** The model hears a third person, who has 26 s or 2.9 percent of the speech. That voice is like one of the two in another call by 0.78, so a saved person's name (from 0.65) would go to it as well. rec06 without pauses gets that third person with three of the six noises.
- **rec04, p02 alone.** The model gives 77 s or 13 percent of the speech to a second person, and most of it is p02's own: by the data set's track p02 speaks in 49 of the 77 s. That is the 9.7 percent wrong. In 23 s only the other person of the call speaks, who is not in this recording, and in 5 s nobody. The second voice is like no other by more than 0.44, so a saved name would not mend it. In the recording with both sides it does not appear.
- **rec02 and rec03 in turn.** All four people are right. The rest is short: every stretch in which the model hears nobody is under 1 s.

A voice too many can be mended by giving it the same name as the right one.

### Without the call

The same recordings before Opus, with the noise of the app: two people 95.3% (5 of 6 with the right number, and **91.9%** in rec06, where the model hears four), four people 93.5% (3 of 3, 92.2% at least).

## Sentences of the app

The gate that cuts Turkish sentences by their sound (`asr/speech_gate.rs`) ends one after a pause of 0.7 s, or after 28 s. People who answer each other leave shorter pauses, so an answer often stands in the sentence of the question.

How much of the speech in a sentence the longest speaker has:

| | Sentences | All of it | 90 to 100% | 75 to 90% | 60 to 75% | Less |
|---|---|---|---|---|---|---|
| Two people | 572 | 35.7% | 15.6% | 24.3% | 15.6% | 8.9% |
| Two people, with pauses | 708 | 42.8% | 14.0% | 20.5% | 13.1% | 9.6% |
| Four people in turn | 219 | 24.2% | 6.4% | 13.2% | 18.7% | 37.4% |
| Two people, without the call | 580 | 36.0% | 16.4% | 22.9% | 15.5% | 9.1% |

Two people of at least 1 s each:

| | By the data set | By the model | Both say so |
|---|---|---|---|
| Two people | 262 = 45.8% | 215 = 37.6% | 200 |
| Two people, with pauses | 273 = 38.6% | 201 = 28.4% | 191 |
| Four people in turn | 136 = 62.1% | 118 = 53.9% | 115 |
| Two people, without the call | 260 = 44.8% | 209 = 36.0% | 198 |

The pieces of the four people follow each other with a pause of about 0.25 s, shorter than between real people who take turns. So there are probably more such sentences than in a real call of four.

### One person for each sentence

The rule: the voice that speaks longest gets the sentence when it has at least 60 percent of the speech that the model hears in it. "Right" is the person who speaks longest by the data set.

| Sentences in which | | Right | Wrong | None |
|---|---|---|---|---|
| one person has 60% | two people (521) | 503 = 96.5% | 0 | 18 = 3.5% |
| | two people, with pauses (640) | 618 = 96.6% | 3 = 0.5% | 19 = 3.0% |
| | one person (1378) | 1293 = 93.8% | 52 = 3.8% | 33 = 2.4% |
| | four people in turn (137) | 128 = 93.4% | 4 = 2.9% | 5 = 3.6% |
| | two people, without the call (527) | 511 = 97.0% | 0 | 16 = 3.0% |
| nobody has 60% | two people (51) | 14 | 5 | 32 |
| | two people, with pauses (68) | 26 | 6 | 36 |
| | four people in turn (82) | 22 | 2 | 58 |
| | two people, without the call (53) | 19 | 5 | 29 |

So the name on a line is almost never wrong for most of the line. But the line also holds what others said, and that then stands under the wrong name. The 52 wrong ones of one person are all in rec04, p02.

### When sentences are cut

The rule: a sentence is cut where the person changes, when the stretch before and the one after both have at least 1 s of speech. A shorter one stays with the piece before it. Each piece then gets its person by the 60 percent. The accuracy and the pieces are of this same rule. This table is made without any text: the script has a copy of the rule and takes what the model heard.

| | One person for each sentence: right | wrong | none | Cut: right | wrong | none | Cut sentences | Pieces |
|---|---|---|---|---|---|---|---|---|
| Two people | 86.2% | 7.6% | 6.2% | 97.2% | 2.5% | 0.3% | 192 = 33.6% | 475, or 245 in an hour |
| Two people, with pauses | 87.1% | 6.1% | 6.8% | 97.3% | 2.5% | 0.1% | 175 = 24.7% | 412, or 146 in an hour |
| One person | 99.0% | 0.7% | 0.3% | 99.0% | 0.7% | 0.3% | 1 = 0.1% | 2 |
| Four people in turn | 50.5% | 11.6% | 37.9% | 94.9% | 4.9% | 0.3% | 117 = 53.4% | 301, or 419 in an hour |
| Two people, without the call | 86.1% | 7.4% | 6.5% | 97.0% | 2.6% | 0.3% | 188 = 32.4% | 467, or 241 in an hour |

- A cut at every change, in the sentences where both have 1 s altogether, gives 97.8 percent right and 2.1 wrong for two people. But it makes 555 pieces an hour, and 410 of the 1077 are shorter than 1 s.
- The model never hears two people at once, but they do speak at once. In 40 of the 475 pieces of two people (8 percent) both speak for more than half of the time.
- The app gives the model the recording as it is, or the packed one (AAC, 48 kbit/s) when packing came first. With the six calls packed like that it is the same: 95.1 percent of the time is right, and 97.1 when sentences are cut. But a single short answer can be cut from the one and not from the other.

### The words of a cut sentence

Which words belong to which piece? Five ways, on the same sentences. A word under a wrong name counts twice, as missing for the one who said it and as too much for the other. "Two people, noisy" are the same six calls with a hiss or a murmur 10 dB under the voices. In brackets is the 95% interval.

| | Two people: words wrong or under a wrong name | Words wrong | Two people, noisy | Four people in turn | The second model works after the meeting |
|---|---|---|---|---|---|
| One person for each sentence | 41.4% (38.9 to 44.0) | 25.8% | 56.0% | 72.0% | no |
| Each piece is written again by the second model | 29.6% (27.9 to 31.3) | 26.4% | | | 245 times for an hour |
| The second model gives the times of its phrases in the meeting | 29.2% (27.7 to 30.8) | 25.4% | | | no |
| It is asked for the times after the meeting, and the text stays | 29.6% (28.0 to 31.2) | 25.8% | 49.4% | 38.3% | 99 times for an hour |
| **By how long each one speaks (the app)** | **30.2% (28.6 to 31.8)** | **25.8%** | **50.9%** | **39.1%** | **no** |

The app takes the last way (`cut_sentences.rs`). The text is spread over the time in which the model hears somebody, a longer word takes longer, and it is cut where the time of the first person ends. When a written sentence ends within 1 s of that place, it is cut there, else between the nearest two words within 1 s.

- It wins 11 of the 12 points that any way wins, and no word changes. So the words wrong are the same before and after, and nothing can be made up.
- **Written again, 25 of the 192 cut sentences would have to stay whole**, because a piece came back without words or was refused as invented ("İzlediğiniz için teşekkür ederim").
- **Asked for times in the meeting, the second model writes worse text on a bad line**: 4.9 points more words wrong on the conversation clips as a call, see [Times for its phrases](turkish-speech.md#times-for-its-phrases). In these six calls it did not.
- Asked for them after the meeting it is a little better than the app's way: by 0.6 points for two people (0.1 to 1.0), 1.5 when it is noisy (0.8 to 2.2) and 0.9 for four (-0.6 to +2.2). For that the graphics chip works about 2 minutes for an hour of talk (1.2 s for a sentence, with two such runs at the same time), maybe while the next meeting is already on.
- With the limit of 1 s, 92 of the 283 cuts go through the middle of a written sentence. Always at the nearest word it is 206. Then 30.7 percent are wrong, and 41.0 instead of 39.1 for four people. A limit of 1.5 or 2.5 s for the end of a sentence changes this by less than 0.2 points. The limit was chosen on these same recordings.
- A sentence stays whole when its text has no place within 1 s of the change. That happened to 4 of the 204 sentences to cut in the noisy calls, and to none of the other two kinds. A Chinese or Japanese text has few spaces or none, so it mostly stays whole.
- The cutting itself needs no model. The people of an hour take about 20 s, see [Time, memory and a crash](#time-memory-and-a-crash).
- After the cutting the sentences stand in the order in which they begin. The app stores a sentence when it ends, so a short answer of the user inside a long question would stand before the question. No recording here has a user who answers in between, so that is only tested, not measured.

The table comes from a trial outside of the app, with the app's filter for invented text and with 0.25 s more at both ends of a sentence. The app's own lines give nearly the same: from 41.6 to 30.7 percent for two people, -10.9 points (-12.9 to -8.9), -9.3 (-11.2 to -7.5) with pauses, and -32.2 for four people (-36.3 to -27.8). The noisy calls go from 56.3 to 50.8 percent, -5.5 (-7.1 to -3.9). The time under the right person goes from 81.2 to 94.7 percent there.

**The three ways that the app does not take have no code in the repository.** Their rows, and the comparison of the limits, cannot be repeated from it. The app's own lines can, see [Measure again](#measure-again).

## The same voice in another call

| | Pairs | Similarity, call | Similarity, without the call |
|---|---|---|---|
| The same person | 8 | at least 0.89, median 0.91 | at least 0.87, median 0.91 |
| Two people | 52 | at most 0.50, median 0.24 | at most 0.49, median 0.18 |

The limit of 0.65 for a saved person after the meeting lies in the gap.

### The voice that is saved

"Remember this voice" makes the voice from the sentences of the meeting in which only this person speaks, the longest first. How much of it is enough? The voices of the six calls with two people, made like that, against those of the other calls:

| Up to about | Taken | The same person | Two people | Time, half of them |
|---|---|---|---|---|
| 10 s | 11 to 28 s | at least 0.76, median 0.82 | at most 0.51 | 0.08 s |
| 30 s | 16 to 54 s | at least 0.79, median 0.88 | at most 0.52 | 0.16 s |
| 60 s | 16 to 80 s | at least 0.79, median 0.89 | at most 0.52 | 0.25 s |
| **120 s (the app)** | 16 to 127 s | at least 0.79, median 0.90 | at most 0.53 | 0.54 s |
| 300 s | 16 to 312 s | at least 0.79, median 0.90 | at most 0.52 | 0.60 s |
| all | 16 to 370 s | at least 0.79, median 0.91 | at most 0.52 | 0.59 s |

- A whole sentence is taken, so a little more than the limit comes together.
- With less than 10 s the app refuses. Voices near that limit still reach the 0.65, but only just: 28 of 10 to 14 s, made only of sentences of up to 5 s or of the shortest ones, are like the same person by at least 0.68, median 0.79 (36 pairs), and like somebody else by at most 0.47, median 0.15 (244 pairs).
- The same name with a voice that is less than 0.55 alike counts as another person. Two people never came above 0.53 here, and one person never below 0.68.

## One sentence against saved people

Each sentence of at least 1 s of the six calls with two people, by itself, against one voice of everybody from another call. The name is taken from a similarity of 0.55 when the next person is at least 0.1 behind. Only people who also speak in another call can be named right.

| Length of the sentence | One person has 90% of it: named right | All sentences: named right | All: name of the other one in it |
|---|---|---|---|
| 1 to 2 s | 39.1% of 23 | 35.7% of 28 | 0 of 31 |
| 2 to 4 s | 93.8% of 32 | 82.1% of 56 | 0 of 65 |
| 4 to 8 s | 96.0% of 50 | 82.8% of 99 | 4 of 128 |
| 8 s and more | 100% of 130 | 94.3% of 300 | 11 of 342 |

- Nobody was ever named who does not speak in the sentence. All 15 wrong names are of the second person in it.
- The first column was 34.8, 87.5, 94.0 and 100 percent without the noise, and 47.8, 90.6, 96.0 and 100 with one of -65 dBFS. In the first row that is 8, 9 and 11 of 23 sentences.
- With the mean of a person's voices from all other calls, which are two at most here, the table stays the same or gets a little better: 85.7 percent of the sentences of 2 to 4 s and 84.8 of those of 4 to 8 s are named right, with one more name of the other one in it. A mean of up to ten, as the app makes it, needs more calls of one person than these.
- With a limit of 0.5 more short sentences are named (56.5 and 96.9 percent in the first two rows), and three times in 287 sentences of one person somebody wrong.
- A sentence of the app has 0.25 s of sound before and after the speech, so one of 1 to 2 s holds 0.5 to 1.5 s of speech. The first trial cut pieces of pure speech and named 66 percent of those.
- In 4 of 572 sentences the model heard nobody.
- Half of the sentences took less than 0.06 s, 9 of 10 less than 0.09 s.

The same 566 sentences by how many people speak in them for at least 1 s. "Missing" has no name although whoever speaks longest is saved:

| | The one who speaks longest | The other one in it | Somebody who is not in it | Missing | Nobody to name, and no name |
|---|---|---|---|---|---|
| One person (304) | 222 | 0 | 0 | 26 | 56 |
| Two people (262) | 199 | 15 | 0 | 21 | 27 |

### In a meeting that goes on

The app itself, twice with a saved person and twice without: 90 s of a call with two people on the other side, one of them saved from 90 s of another call, and somebody else as the user. Both speech models run at the same time.

- The live words came at the same moment: 61 of 61 texts, half of the differences within 4 ms. Two equal runs differ by as much.
- The finished sentences came 24 and 47 ms later in the middle, probably because the voice is heard just before the second model writes. Two equal runs differ by 0 and 8 ms.
- A name was there before the text of its sentence. The saved person got it in 3 sentences, and the other one in none. After the meeting the saved person was named for the whole call, and the other one was not.

## Time, memory and a crash

With the user's other programs and a second measurement running, so an idle computer is faster:

| Sound | Time | Memory at most |
|---|---|---|
| One sentence of 3 s | 0.1 to 0.2 s | 0.5 GB |
| One sentence of 28 s | 0.2 to 0.3 s | 0.6 GB |
| 16 minutes | 4 to 5 s | 1.5 GB |
| 1 hour | 20 s | 1.9 GB |
| 1 hour 56 minutes, all six calls in one | 41 s, 6 of 6 people | 2.4 GB |

- This table is from before the noise.
- The memory is what macOS counts for the process, with its buffers on the chips. The resident size shows only a third of it.
- One window at a time (`CoreMlSegmentationBatch::Single`) instead of 64, the default of speakrs: 1.6 instead of 4.6 GB on 25 minutes, 1.7 times the time, and the same turns.
- The worker is ready after 0.1 s. The very first time on this Mac it took 34 s, because macOS prepares the models for its chip. It keeps the result for one build of macOS, so it should do that again after an update. The app lets the worker listen to silence once after its start, so that no meeting waits for it: five sounds, because the model has a bundle of its own for each length up to 2 minutes. How long all five take on a Mac that has never seen the model was not measured.
- **The worker crashed once in the first 170 recordings, and never in more than 370 after them.** Core ML threw an exception while it looked for speech (`predictionFromFeatures`, on a thread of speakrs, where nobody can catch it). The computer was busy and short of memory. The same recording went through 45 more times in one process and 10 times in three side by side, so the reason is not known. The app gets an error then, and the next sound gets a new worker.

## Model

The segmentation and the voice prints of [pyannote community-1](https://huggingface.co/pyannote/speaker-diarization-community-1), run by [speakrs](https://github.com/avencera/speakrs) 0.8.1 on Core ML. It needs an Apple chip and **macOS 15**: 14 of the 15 bundles are compiled for the operations of iOS 18.

The files come from [avencera/speakrs-models](https://huggingface.co/avencera/speakrs-models), revision `67f963b6a1d94fcd4678948237b3cc8bd69bf1d8`, which speakrs 0.8.1 names itself. Each one is pinned with its size and SHA-256 (`PEOPLE_MODEL` in `asr_model.rs`). Which of the 67 files are needed was tried out, by taking away one after the other and asking for sounds of 3 to 200 s:

| Files | Megabytes | |
|---|---|---|
| `segmentation-3.0`, `wespeaker-fbank`, `wespeaker-fbank-30s`, `wespeaker-chunk-emb-p1s-w21`, `-w36`, `-w51`, `-w81`, `-w111`, seven small files | 152 | needed. Which `chunk-emb` depends on the length of the sound: up to 30, 45, 60 and 90 s, and longer |
| `wespeaker-fbank-b32`, `wespeaker-multimask-tail-b32`, `wespeaker-voxceleb-resnet34-tail`, `-tail-b3` | 82 | never read, but their folders must exist. The app makes them empty |
| `segmentation-3.0-b32`, `-b64`, `wespeaker-voxceleb-resnet34-tail-b32` | 39 | not looked for |

A sound shorter than 10 s is repeated until it fills 10 s. Filled up with silence, no voice was recognised at all (first trial).

### Licences

| What | By | Licence |
|---|---|---|
| Models | [pyannote](https://huggingface.co/pyannote/speaker-diarization-community-1): segmentation, and voice prints from WeSpeaker. Converted to Core ML by the speakrs project | CC BY 4.0 |
| speakrs | [Praveen Perera](https://github.com/avencera/speakrs) | Apache 2.0 |
| The calls | [Real-TurnTurk](https://huggingface.co/datasets/tugrulbayrak/Real-TurnTurk) | Apache 2.0 on its page |

## Method and limits

The recordings come from six video calls with two people each:

| | Made of |
|---|---|
| Two people | both sides mixed into one, as if both were on the other side |
| Two people, with pauses | the same, with 3 to 12 s of exact zero put in where nobody speaks, as if the user spoke. The pieces in between are 1 to 55 s long, half of them under 17 s |
| One person | one side alone, as the data set has it |
| One of two is quiet | both sides mixed into one, the second one turned down until its speech is at -40, -50 or -60 dBFS |
| Two people, noisy | both sides mixed into one, with noise 10 dB below the voices before Opus: a hiss in rec01, rec03 and rec05, and a murmur of six readers of FLEURS in rec02, rec04 and rec06 |
| Four people in turn | pieces of two calls in turn, 4 to 47 s long, half of them under 11 s, from the first 8 minutes of each |

- **All of them come from the same six calls with six people.** The sentences of all kinds are largely the same speech, so they do not confirm each other as new recordings would.
- Who really speaks comes from the data set's own track, one value in 62.5 ms for each side, made from two separate microphones.
- Each voice of the model stands for the person with whom most of the time is right. A voice too many counts as wrong.
- The gate cut the sentences without the live words. In a meeting, words that rest for a second can end a sentence a little sooner when somebody murmurs in the background.
- The pauses are made by hand. Whether a real meeting app sends exact zeros in them, or a noise of its own, was not looked at. With the noise both should come out alike.
- None of the recordings came out of a real meeting app, and no two of the voices are very much alike.
- Several people in one room behind one microphone were not measured.

## Measure again

`app/scripts/turkish-speech/speakers.py` makes the recordings and scores them. In `app/src-tauri/`, after `cargo build --release`:

```bash
uv run --with numpy python ../scripts/turkish-speech/speakers.py /tmp/turkish
export MEETINGLY_MODEL_DIR=/tmp/turkish/models        # the models are downloaded into it, 152 MB
target/release/meetingly --people-bench /tmp/turkish/people/call/rec0?.wav > two.jsonl
uv run --with numpy python ../scripts/turkish-speech/speakers.py /tmp/turkish two.jsonl
```

The other kinds are `*-pauses.wav`, `*-p0?.wav`, `*-quiet*.wav`, `*+*.wav` and `*-noisy.wav`. The noisy ones are only made when `prepare.py` has made its clips in the same folder before. With `PEOPLE_BENCH_TEXT=tr` in front of the third command the app's second model (620 MB, it has to be in the same folder) also writes the sentences, and the words are scored whole and cut. With `PEOPLE_BENCH_ALONE=1` each sentence is also compared by itself with the voices of the other recordings, and with `PEOPLE_BENCH_REMEMBER=1` so is the voice that the app would save of each person. No voice print is written, only how alike two of them are.
