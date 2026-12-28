---
title: Telling people apart in Turkish calls, measured
created: 2026-12-29
updated: 2026-12-29
---

# Telling people apart in Turkish calls, measured

Three questions, measured on 2026-12-29 on a MacBook with an M4 Pro, with the app's own worker (`people_worker.rs`) and its own way of cutting sentences:

1. Does the model find the people on the other side of a call, and who of them speaks when?
2. What becomes of it when each sentence of the transcript gets one person?
3. Is one sentence enough to recognise somebody whose voice was saved?

| | Clean | Call |
|---|---|---|
| Recordings with the right number of people | 8 of 9 | 8 of 9 |
| Time in which one person speaks, given to the right one | 95.7% | 95.3% |
| The worst recording | 92.3% | **91.1%** |
| The same time, when each sentence gets one person | 85.5% | 85.3% |
| The same time, when sentences with two voices are cut | 96.7% | 96.5% |
| **Sentences with two people of at least 1 s each** | **44.9%** | **46.1%** |

"Call" is the same sound through Opus at 16 kbit/s.

## What follows

- **Sentences have to be cut where the person changes.** Almost half of them hold two people of at least 1 s each. The limit in the plan was 5 percent.
- One recording is below the 92 percent that were asked for, see [People and time](#people-and-time).
- The limits for saved people, 0.55 and 0.1 ahead of the next one, are right for a sentence of one person: of 287 none got a wrong name. A sentence of two can get the name of the second.
- The worker crashed once in about 170 recordings, see [Time, memory and a crash](#time-memory-and-a-crash). Whoever asks it should ask a second time.

## People and time

Six video calls with two people each, both sides mixed into one, and three pairs of them joined to calls of four people. The share is of the time in which one person speaks and the other is silent.

| Recording | People | Heard, clean | Right, clean | Heard, call | Right, call | Wrong, call | Nobody, call |
|---|---|---|---|---|---|---|---|
| rec01 | 2 | 2 | 95.3% | 2 | 94.3% | 3.5% | 2.2% |
| rec02 | 2 | 2 | 97.2% | 2 | 96.5% | 2.0% | 1.4% |
| rec03 | 2 | 2 | 94.0% | 2 | 93.5% | 0.7% | 5.8% |
| rec04 | 2 | 2 | 95.5% | 2 | 96.2% | 0.8% | 3.1% |
| rec05 | 2 | 2 | 97.6% | 2 | 97.2% | 1.1% | 1.7% |
| rec06 | 2 | **4** | 92.3% | **3** | **91.1%** | 3.9% | 5.1% |
| rec01 and rec04 | 4 | 4 | 95.7% | 4 | 96.1% | 1.1% | 2.8% |
| rec02 and rec03 | 4 | 4 | 95.9% | 4 | 94.8% | 1.3% | 3.8% |
| rec05 and rec04 | 4 | 4 | 96.8% | 4 | 97.4% | 0.8% | 1.8% |
| Together | | | 95.7% | | 95.3% | 1.6% | 3.1% |

- In rec06 the model hears people who are not there. They have 2 and 1 percent of the speech in the clean recording, and 3 percent in the call.
- That recording stands on an edge. The first trial encoded the same call a second time, and from that file the model heard two people and got 92.7 percent right. So small a difference in the sound decides whether there is a person too many.
- The number of windows that the model takes at once has no part in it: 1, 32 and 64 gave the same shares for both files.
- A voice too many is mended by giving it the same name as the right one.

## Sentences of the app

The gate that cuts Turkish sentences by their sound (`asr/speech_gate.rs`) ends one after a pause of 0.7 s, or after 28 s. People who answer each other leave shorter pauses, so an answer often stands in the sentence of the question.

How much of the speech in a sentence the longest speaker has:

| | Sentences | All of it | 90 to 100% | 75 to 90% | 60 to 75% | Less |
|---|---|---|---|---|---|---|
| Two people, call | 572 | 35.7% | 15.6% | 24.3% | 15.6% | 8.9% |
| Four people, call | 246 | 36.2% | 14.6% | 22.0% | 15.9% | 11.4% |
| Two people, clean | 580 | 36.0% | 16.4% | 22.9% | 15.5% | 9.1% |
| Four people, clean | 247 | 35.2% | 15.4% | 21.5% | 15.8% | 12.1% |

Two people of at least 1 s each:

| | By the data set | By the model | Both say so |
|---|---|---|---|
| Two people, call | 262 = 45.8% | 218 = 38.1% | 204 |
| Four people, call | 115 = 46.7% | 89 = 36.2% | 83 |
| Two people, clean | 260 = 44.8% | 211 = 36.4% | 200 |
| Four people, clean | 111 = 44.9% | 90 = 36.4% | 84 |

### One person for each sentence

The rule: the voice that speaks longest gets the sentence when it has at least 60 percent of the speech that the model hears in it. "Right" is the person who speaks longest by the data set.

| Sentences in which | | Right | Wrong | None |
|---|---|---|---|---|
| one person has 60% | two people, call (521) | 500 = 96.0% | 1 = 0.2% | 20 = 3.8% |
| | four people, call (218) | 213 = 97.7% | 0 | 5 = 2.3% |
| | two people, clean (527) | 512 = 97.2% | 1 = 0.2% | 14 = 2.7% |
| | four people, clean (217) | 213 = 98.2% | 0 | 4 = 1.8% |
| nobody has 60% | two people, call (51) | 15 | 5 | 31 |
| | four people, call (28) | 10 | 0 | 18 |
| | two people, clean (53) | 18 | 5 | 30 |
| | four people, clean (30) | 13 | 0 | 17 |

So the name on a line is almost never wrong for most of the line. But the line also holds what others said, and that then stands under the wrong name.

### When sentences are cut

The time in which one person speaks, by the person on its line. Cut are the sentences in which the model hears two voices of at least 1 s each:

| | One person for each sentence: right | wrong | none | Cut: right | wrong | none | Pieces to write again |
|---|---|---|---|---|---|---|---|
| Two people, call | 85.8% | 7.4% | 6.8% | 96.2% | 2.0% | 1.8% | 497, or 256 in an hour |
| Four people, call | 84.1% | 7.4% | 8.4% | 97.1% | 1.4% | 1.4% | 225, or 281 in an hour |
| Two people, clean | 86.2% | 7.4% | 6.4% | 96.5% | 1.9% | 1.6% | 483, or 249 in an hour |
| Four people, clean | 83.7% | 7.7% | 8.6% | 97.0% | 1.5% | 1.5% | 223, or 279 in an hour |

- A voice with less than 1 s in between makes no piece of its own here.
- Whisper needs 0.6 s for a sentence ([Time and memory](turkish-speech.md#time-and-memory)). By that the pieces of an hour take about 2.5 minutes, more than the 60 s that a report waits. That is a calculation, it was not run.
- In these calls everybody on the other side talks to each other all the time. When the user is one of two who talk, there is less to cut.

## The same voice in another call

| | Pairs | Similarity, call | Similarity, clean |
|---|---|---|---|
| The same person | 8 | at least 0.87, median 0.91 | at least 0.81, median 0.89 |
| Two people | 52 | at most 0.51, median 0.17 | at most 0.49, median 0.17 |

The limit of 0.65 for a saved person after the meeting lies in the gap.

## One sentence against saved people

Each sentence of at least 1 s of the six calls, by itself, against one voice of everybody from another call. The name is taken from a similarity of 0.55 when the next person is at least 0.1 behind. Only people who also speak in another call can be named right.

| Length of the sentence | One person has 90% of it: named right | All sentences: named right | All: name of the other one in it |
|---|---|---|---|
| 1 to 2 s | 34.8% of 23 | 32.1% of 28 | 0 of 31 |
| 2 to 4 s | 87.5% of 32 | 78.6% of 56 | 0 of 65 |
| 4 to 8 s | 94.0% of 50 | 77.8% of 99 | 4 of 128 |
| 8 s and more | 100% of 130 | 94.7% of 300 | 10 of 342 |

- Nobody was ever named who does not speak in the sentence. All 14 wrong names are of the second person in it.
- With a limit of 0.5 more short sentences are named (47.8 and 100 percent in the first two rows), and once in 287 sentences of one person somebody wrong.
- A sentence of the app has 0.25 s of sound before and after the speech, so one of 1 to 2 s holds 0.5 to 1.5 s of speech. The first trial cut pieces of pure speech and named 66 percent of those.
- In 4 of 572 sentences the model heard nobody.
- Half of the sentences took less than 0.14 s, 9 of 10 less than 0.32 s.

## Time, memory and a crash

With the user's other programs and a second measurement running, so an idle computer is faster:

| Sound | Time | Memory at most |
|---|---|---|
| One sentence of 3 s | 0.1 to 0.2 s | 0.5 GB |
| One sentence of 28 s | 0.2 to 0.3 s | 0.6 GB |
| 16 minutes | 4 to 5 s | 1.5 GB |
| 1 hour | 20 s | 1.9 GB |
| 1 hour 56 minutes, all six calls in one | 41 s, 6 of 6 people | 2.4 GB |

- The memory is what macOS counts for the process, with its buffers on the chips. The resident size shows only a third of it.
- One window at a time (`CoreMlSegmentationBatch::Single`) instead of 64, the default of speakrs: 1.6 instead of 4.6 GB on 25 minutes, 1.7 times the time, and the same turns.
- The worker is ready after 0.1 s. The very first time on this Mac it took 34 s, because macOS prepares the models for its chip. It keeps the result for one build of macOS, so it should do that again after an update. The app lets the worker listen to silence once after its start, so that no meeting waits for it.
- **The worker crashed once in about 170 recordings.** Core ML threw an exception while it looked for speech (`predictionFromFeatures`, on a thread of speakrs, where nobody can catch it). The computer was busy and short of memory. The same recording went through 45 more times in one process and 10 times in three side by side, so the reason is not known. The app gets an error then, and the next sound gets a new worker.

## Model

The segmentation and the voice prints of [pyannote community-1](https://huggingface.co/pyannote/speaker-diarization-community-1), run by [speakrs](https://github.com/avencera/speakrs) 0.8.1 on Core ML. It needs an Apple chip and **macOS 15**: 14 of the 15 bundles are compiled for the operations of iOS 18.

The files come from [avencera/speakrs-models](https://huggingface.co/avencera/speakrs-models), revision `67f963b6a1d94fcd4678948237b3cc8bd69bf1d8`, which speakrs 0.8.1 names itself. Each one is pinned with its size and SHA-256 (`PEOPLE_MODEL` in `asr_model.rs`). Which of the 67 files are needed was tried out, by taking away one after the other and asking for sounds of 3 to 200 s:

| Files | Megabytes | |
|---|---|---|
| `segmentation-3.0`, `wespeaker-fbank`, `wespeaker-fbank-30s`, `wespeaker-chunk-emb-p1s-w21`, `-w36`, `-w51`, `-w81`, `-w111`, seven small files | 152 | needed. Which `chunk-emb` depends on the length of the sound |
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

- Who really speaks comes from the data set's own track, one value in 62.5 ms for each side, made from two separate microphones.
- Each voice of the model stands for the person with whom most of the time is right. A voice too many counts as wrong.
- The gate cut the sentences without the live words. In a meeting, words that rest for a second can end a sentence a little sooner when somebody murmurs in the background.
- Six people, in calls between two. None of the recordings came out of a real meeting app, and no two of the voices are very much alike.
- Several people in one room behind one microphone were not measured.

## Measure again

`app/scripts/turkish-speech/speakers.py` makes the recordings and scores them. In `app/src-tauri/`, after `cargo build --release`:

```bash
uv run --with numpy python ../scripts/turkish-speech/speakers.py /tmp/turkish
export MEETINGLY_MODEL_DIR=/tmp/turkish/models        # the models are downloaded into it, 152 MB
target/release/meetingly --people-bench /tmp/turkish/people/call/*.wav > call.jsonl
uv run --with numpy python ../scripts/turkish-speech/speakers.py /tmp/turkish call.jsonl
```

With `PEOPLE_BENCH_ALONE=1` in front of the second command each sentence is also compared by itself with the voices of the other recordings. No voice print is written, only how alike two of them are.
