---
title: Turkish speech recognition, measured
created: 2026-12-28
updated: 2026-12-28
---

# Turkish speech recognition, measured

Which model should write each finished Turkish sentence again? Measured on 2026-12-27 and 28 on a MacBook with an M4 Pro, with the speech library of the app (transcribe.cpp 0.2.4).

## Decision

**`whisper-large-v3-turbo-Q5_K_M.gguf`, run on the graphics chip (Metal).**

- It makes fewer mistakes than both Qwen models. On clean read speech it gets 4 words in 100 wrong, the live model 11.
- The 8-bit version and the twice as large `whisper-large-v3` are not measurably better, so the smallest one wins.
- On the processor alone it needs more than 10 seconds per sentence. That is over the limit of 3 seconds and over the 8 seconds after which the app gives up.
- On a processor only `Qwen3-ASR-0.6B` is fast enough. It helps in conversation and hardly changes read speech.
- So the app uses Whisper on Macs with an Apple chip, and Qwen3-ASR 0.6B on the processor everywhere else, where no graphics chip was measured (`refine_model_for` in `asr_model.rs`).

| File | Repository | Bytes | SHA-256 | Licence |
|---|---|---|---|---|
| `whisper-large-v3-turbo-Q5_K_M.gguf` | `handy-computer/whisper-large-v3-turbo-gguf` | 619628096 | `06fc9923c09fb3ae878ea12c34d1be3ed18fad039ab14b4b045c7b6c40af56b2` | MIT |

## Mistakes

Share of words wrong (word error rate, WER) in percent, lower is better. "Call" is the same clip with noise at 10 dB and Opus at 16 kbit/s. Every model got the same sentences, cut by the live model as in the app. All models loaded.

First round, 60 read and 60 conversation clips:

| Model | File size | Read, clean | Read, call | Conversation, clean | Conversation, call |
|---|---|---|---|---|---|
| Live text only (today) | | 14.3 | 38.3 | 68.5 | 96.7 |
| Qwen3-ASR 0.6B Q5_K_M | 645 MB | 14.4 | 35.8 | 45.2 | 82.2 |
| Qwen3-ASR 1.7B Q5_K_M | 1.52 GB | 11.2 | 26.9 | 37.2 | 76.6 |
| Whisper large-v3-turbo Q5_K_M | 620 MB | 4.4 | 22.0 | 34.4 | 73.8 |
| Whisper large-v3-turbo Q8_0 | 886 MB | 4.2 | 22.1 | 35.5 | 76.1 |
| Whisper large-v3 Q5_K_M | 1.16 GB | 4.1 | 21.8 | 35.0 | 74.3 |

Long round, 250 read and 179 conversation clips, with the 95% interval:

| Model | Read, clean | Read, call | Conversation, clean | Conversation, call |
|---|---|---|---|---|
| Live text only | 11.1 (9.8 to 12.5) | 35.5 (32.9 to 38.2) | 67.9 (65.2 to 70.7) | 95.9 (94.7 to 97.0) |
| **Turbo Q5_K_M** | 4.2 (3.4 to 5.1) | 19.1 (16.6 to 21.7) | 31.5 (27.7 to 35.3) | 75.6 (71.3 to 79.9) |
| Turbo Q8_0 | 4.1 (3.3 to 5.0) | 18.5 (16.0 to 21.0) | 31.8 (28.0 to 35.7) | 76.5 (72.3 to 81.0) |
| Large-v3 Q5_K_M | 4.1 (3.4 to 4.9) | 17.6 (15.1 to 20.2) | 31.3 (27.7 to 35.2) | 75.6 (71.4 to 79.8) |

Difference to Turbo Q5_K_M over both conditions, in points, compared clip by clip:

| Model | Read | Conversation | Together |
|---|---|---|---|
| Turbo Q8_0 | -0.4 (-0.9 to +0.1) | +0.7 (-0.2 to +1.9) | +0.1 (-0.4 to +0.7) |
| Large-v3 Q5_K_M | -0.8 (-1.6 to -0.0) | -0.1 (-1.1 to +0.9) | -0.5 (-1.1 to +0.1) |

Large-v3 may be a little better on read speech. In conversation it changed what was said more often, in 34 clips read by eye.

English work words in Turkish sentences, 20 sentences in a computer voice, not counted in the decision: live text 69.9 clean and 95.1 call, Turbo Q5_K_M 35.0 and 62.9, Qwen3-ASR 1.7B 42.7 and 70.6. Turbo writes "release'i deploy edip feedback", "login ekranını refactor" and "kick-off" correctly, and "task'ı", "endpoint'i" without the apostrophe. It misses "pull request'i review" and "Confluence'a".

Again through the app's own choice of model and with its filter, the 60 read and 60 conversation clips: 4.4 clean and 20.8 call for read speech, 34.4 and 73.9 for conversation. That is the first round within its intervals.

## Time and memory

At the speed of speech, with the live model busy on both channels: 20 clips, 23 sentences. The user's other programs were running.

| Model | Runs on | Half of the sentences | 9 of 10 | Longest | Memory at most | 3 s limit |
|---|---|---|---|---|---|---|
| Turbo Q5_K_M | graphics chip | 0.58 s | 0.63 s | 0.69 s | 0.86 GB | yes |
| Turbo Q8_0 | graphics chip | 0.54 s | 0.60 s | 0.65 s | 1.13 GB | yes |
| Large-v3 Q5_K_M | graphics chip | 0.87 s | 1.18 s | 1.41 s | 1.65 GB | yes |
| Qwen3-ASR 1.7B | graphics chip | 0.43 s | 0.79 s | 1.12 s | 2.57 GB | yes |
| Qwen3-ASR 1.7B | processor | 3.11 s | 5.74 s | 6.98 s | 2.77 GB | no |
| Qwen3-ASR 0.6B | processor | 1.22 s | 2.36 s | 2.83 s | 1.57 GB | yes |

- The time runs from the end of a sentence, as the segmenter reports it, to the better text. The segmenter itself waits 0.7 to 1.5 seconds before that.
- Whisper on the processor, 8 sentences without the live model: Turbo Q5_K_M 10.6 to 10.8 s, Turbo Q8_0 6.6 to 14.4 s, large-v3 12 s and more.
- Loading Turbo Q5_K_M takes 0.2 to 0.4 s. The very first start of a new app version took 16 s, because macOS compiles the code for the graphics chip once. The app shows the live text until then.

## Invented sentences

30 clips without speech (silence, room and other noise, hum, music, ringing, keyboard clicks, breath) given straight to each model:

| Model | Clips with text | What it wrote |
|---|---|---|
| Whisper, all three | 30 of 30 | "Altyazı M.K.", "İzlediğiniz için teşekkür ederim.", "Evet.", "...", once "G bild Sidde" and "Sıra sonuna kadar devam ediyor." |
| Qwen3-ASR 1.7B | 30 of 30 | ".", "Bir.", "Bir tane daha.", "Yapılmayacak", "Biraz daha yoğun.", "Çocuklarımın hepsi bu işi yapmayı seviyor.", "Yapay zeka ve bilgi teknolojileri ile ilgili bir araştırma yapmak istiyorum." |
| Qwen3-ASR 0.6B | 13 of 30 | "Çeşitli.", "Yok.", "Yol.", "Yolun.", "Çalıştır.", "Ses." |
| Live model | 0 of 30 | |

- The live model wrote nothing, so in the app none of these clips reaches the second pass.
- They do get in when somebody speaks over noise. In 6 of 786 sentences Turbo Q5_K_M wrote "Altyazı M.K." or "İzlediğiniz için teşekkür ederim." over a sentence that the live model had. All 6 were in the call condition. Large-v3 also wrote "Bu videoyu izlediğiniz için teşekkür ederim."
- Whisper's own values do not show them: "no speech" was 0 for every clip, and its certainty is as high as for real speech.
- When Whisper is unsure, the library tries again with random choices. That happened in 14 of 786 sentences and mostly gave nonsense, such as "T overtsk Repsi Osmanlı herhal Burke", different each time.
- Keeping the live text in both cases lowers the errors by 0.3 points (0.1 to 0.5).

The app does that. It also keeps the live text when the better text is in another alphabet, or repeats itself with more words than fit into the time (`keep_refined` in `local_asr.rs`). Of the 786 sentences it refuses 20:

- The 6 invented ones. The rules about the text refused nothing that was right.
- The 14 that Whisper guessed. Two or three of those were better than the live text, but a guess is different each time.

"Evet." and similar short answers cannot be told from real ones.

## The larger loss: speech that the live model does not hear

The second pass only gets a sentence when the live model wrote something. In conversation it often writes nothing: 22 of 179 clean clips and 91 of 179 call clips had no text at all. The same 120 clips in two ways, Turbo Q5_K_M, WER over both conditions:

| | Read | Conversation |
|---|---|---|
| Sentences found by the live model, as in the app | 13.2 | 54.1 |
| The whole clip | 10.7 | 31.8 |

This costs more than the choice between the Whisper models. Finding sentences by sound instead of by the live words would help more than a larger model, but then the invented sentences above need a real filter.

## Method

- Tool: `--asr-bench` (`app/src-tauri/src/asr_bench.rs`), with the workers, the segmenter and the thread counts of the app. Score: `app/scripts/asr_wer.py`.
- The live model's sentences were recorded once and given to every candidate. On 12 clips the tool from start to end gave the same text.
- The accuracy runs used the graphics chip. On 8 sentences the processor gave the same text in 4 to 7 of them and otherwise differed in a word or two.
- The language is forced: Whisper and Qwen take `tr`, the live model takes `tr-TR`. The task is transcription, the library's default. The documentation of 0.2.4 says that Qwen refuses a language, but its code accepts `tr`.
- Not an error: capitals, punctuation, apostrophes, circumflexes, digits or words for a number, spaces inside a compound word, sounds of hesitation.
- Intervals: 2000 random draws of the clips.

Limits:

- The conversation transcripts are not checked by hand, and only six people speak. Compare the models with these numbers, but do not read them as the share of wrong words in a real meeting.
- One computer. Windows, Linux and Macs without an Apple chip were not measured.

## Sources

| What | Source | Licence |
|---|---|---|
| Read speech | [FLEURS](https://huggingface.co/datasets/google/fleurs), `tr_tr` test, one recording for each of 250 sentences (seed 20261227) | CC BY 4.0 |
| Conversation | [Real-TurnTurk](https://huggingface.co/datasets/tugrulbayrak/Real-TurnTurk), video calls, one channel per speaker, up to 30 clips per person | Apache 2.0 on its page, CC BY 4.0 in TurkASR-Bench |
| Noise, music, clicks | made by a script | |
| Models | [handy-computer](https://huggingface.co/handy-computer) | Whisper turbo MIT, Whisper large-v3 and Qwen3-ASR Apache 2.0 |

The times in the Real-TurnTurk transcripts are 0.3 to 1 second behind the sound. The clips were cut at pauses after correcting that.

## Measure again

In `app/src-tauri/`, after `cargo build --release`, with a list of `path<TAB>reference` lines (WAV, 16 kHz mono 16-bit):

```bash
target/release/meetingly --asr-bench list.tsv ../vendor/transcribe/mac-arm64 <live model> app tr > results.jsonl
python3 ../scripts/asr_wer.py results.jsonl list.tsv
```

`app` is the app's own second model, from the folder of the live one. To compare another one, name its file instead, with `ASR_BENCH_REFINE_BACKEND=2` for the graphics chip. Add `ASR_BENCH_REALTIME=1` to measure times. Use `-` as the live model to give whole files to the second one.
