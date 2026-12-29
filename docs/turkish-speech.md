---
title: Turkish speech recognition, measured
created: 2026-12-28
updated: 2026-12-29
---

# Turkish speech recognition, measured

Two questions, measured on 2026-12-27 and 28 on a MacBook with an M4 Pro, with the speech library of the app (transcribe.cpp 0.2.4):

1. Which model should write each finished Turkish sentence again?
2. Where does a sentence begin and end, when the live model hears nothing in much of a conversation? See [Sentences cut by sound](#sentences-cut-by-sound).

Share of words wrong in percent, on 250 read and 179 conversation clips, with the filter of the app:

| | Read, clean | Read, call | Conversation, clean | Conversation, call |
|---|---|---|---|---|
| Live text only | 11.1 | 35.5 | 67.9 | 95.9 |
| Second model, sentences cut by the live words | 4.2 | 18.2 | 31.3 | 75.5 |
| **Second model, sentences cut by sound (the app)** | **4.5** | **15.4** | **19.8** | **41.8** |
| Second model on the whole clip | 4.0 | 16.6 | 18.6 | 40.6 |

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
| Live text only | | 14.3 | 38.3 | 68.5 | 96.7 |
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

English work words in Turkish sentences, 20 sentences in a computer voice, not counted in the decision and too high for every model, because the score spells a word in capitals the Turkish way ("API" becomes "apı"): live text 69.9 clean and 95.1 call, Turbo Q5_K_M 35.0 and 62.9, Qwen3-ASR 1.7B 42.7 and 70.6. Turbo writes "release'i deploy edip feedback", "login ekranını refactor" and "kick-off" correctly, and "task'ı", "endpoint'i" without the apostrophe. It misses "pull request'i review" and "Confluence'a".

Again through the app's own choice of model and with its filter, the 60 read and 60 conversation clips: 4.4 clean and 20.8 call for read speech, 34.4 and 73.9 for conversation. That is the first round within its intervals.

## Time and memory

At the speed of speech, with the live model busy on both channels: 20 clips, 23 sentences. The user's other programs were running.

| Model | Runs on | Half of the sentences | 9 of 10 | Longest | Memory at most, second model alone | 3 s limit |
|---|---|---|---|---|---|---|
| Turbo Q5_K_M | graphics chip | 0.58 s | 0.63 s | 0.69 s | 0.86 GB | yes |
| Turbo Q8_0 | graphics chip | 0.54 s | 0.60 s | 0.65 s | 1.13 GB | yes |
| Large-v3 Q5_K_M | graphics chip | 0.87 s | 1.18 s | 1.41 s | 1.65 GB | yes |
| Qwen3-ASR 1.7B | graphics chip | 0.43 s | 0.79 s | 1.12 s | 2.57 GB | yes |
| Qwen3-ASR 1.7B | processor | 3.11 s | 5.74 s | 6.98 s | 2.77 GB | no |
| Qwen3-ASR 0.6B | processor | 1.22 s | 2.36 s | 2.83 s | 1.57 GB | yes |

- The time runs from the end of a sentence, as the segmenter reports it, to the better text. The segmenter itself waits 0.7 to 1.5 seconds before that.
- Whisper on the processor, 8 sentences without the live model: Turbo Q5_K_M 10.6 to 10.8 s, Turbo Q8_0 6.6 to 14.4 s, large-v3 12 s and more.
- Loading takes 0.2 to 0.4 s for both turbo files, 0.3 to 0.6 s for large-v3 and 0.4 to 0.8 s for Qwen3-ASR 1.7B on the graphics chip, and 0.3 to 0.4 s for Qwen3-ASR 0.6B on the processor.
- The first start of a new app version took 16 to 18 s, because macOS compiles the code for the graphics chip. It sometimes compiles again later: in 1 of 60 starts of the live model, and once for Turbo in a program that had been used for an hour.
- The app starts Turbo once in the background after its launch. When it is late all the same, the live text goes on.
- The live model runs on the processor, but the library starts the chip for it too. The app therefore hides the chip from the live worker (`GGML_METAL_DEVICES=0`, `worker_command` in `asr/mod.rs`). On 60 clips, in Turkish cut by sound and in English cut by the words, the worker wrote the same 1527 lines, byte for byte. It is ready after 0.17 instead of 0.20 s and takes 1.13 instead of 1.19 GB at most. A first start is then as fast as any other, so it needs no warm-up.

## Invented sentences

30 clips without speech (silence, room and other noise, hum, music, ringing, keyboard clicks, breath) given straight to each model:

| Model | Clips with words | What it wrote |
|---|---|---|
| Whisper, all three | 28 or 29 of 30, the rest only "..." | "Altyazı M.K.", "İzlediğiniz için teşekkür ederim.", "Evet.", "...", once "G bild Sidde" and "Sıra sonuna kadar devam ediyor." |
| Qwen3-ASR 1.7B | 10 of 30, the rest only "." | "Bir.", "Bir tane daha.", "Yapılmayacak", "Biraz daha yoğun.", "Çocuklarımın hepsi bu işi yapmayı seviyor.", "Yapay zeka ve bilgi teknolojileri ile ilgili bir araştırma yapmak istiyorum." |
| Qwen3-ASR 0.6B | 13 of 30 | "Çeşitli.", "Yok.", "Yol.", "Yolun.", "Çalıştır.", "Ses." |
| Live model | 0 of 30 | |

- The live model wrote nothing. As long as its words cut the sentences, none of these clips reached the second pass. For the way it is now see [When nobody speaks](#when-nobody-speaks).
- They do get in when somebody speaks over noise. In 6 of 786 sentences Turbo Q5_K_M wrote "Altyazı M.K." or "İzlediğiniz için teşekkür ederim." over a sentence that the live model had. All 6 were in the call condition. Large-v3 also wrote "Bu videoyu izlediğiniz için teşekkür ederim."
- Whisper's own values do not show them: "no speech" was 0 for every clip, and its certainty is as high as for real speech.
- When Whisper is unsure, the library tries again with random choices. That happened in 14 of 786 sentences and mostly gave nonsense, such as "T overtsk Repsi Osmanlı herhal Burke", different each time.
- Keeping the live text in both cases lowers the errors by 0.3 points (0.1 to 0.5).

The app does that. It also keeps the live text when the better text is in another alphabet, or repeats itself with more words than fit into the time (`keep_refined` in `local_asr.rs`). Of the 786 sentences it refuses 20:

- The 6 invented ones. The rules about the text refused nothing that was right.
- The 14 that Whisper guessed. Two or three of those were better than the live text, but a guess is different each time.

"Evet." and similar short answers cannot be told from real ones by their text. Their sound can help, see [When nobody speaks](#when-nobody-speaks).

## Sentences cut by sound

The second model only got a sentence when the live model wrote something. In conversation it often writes nothing: 22 of 179 clean clips and 91 of 179 call clips had no text at all. No choice of a model gets those back. So a detector finds the speech now, and the live text only shows what is being said (`asr/speech_gate.rs`).

- A sentence begins when 6 of 10 frames of 16 ms sound like a voice, and ends after a pause of 0.7 s. It gets 0.25 s of sound on both sides.
- After 28 s it is cut at its quietest point. The live model goes on in its text then, and the moment at which it wrote a word tells to which sentence the word belongs. When the speaker was done before the cut and only somebody softer goes on behind it, what follows is the softer one's sentence. No empty rest of the speaker is left at the cut.
- It also ends when only somebody in the background still speaks, see [Voices in the background](#voices-in-the-background). That is a sentence of its own.
- Words that only the live model hears, such as very soft speech, still make a sentence as before.
- While the second worker starts, a sentence without live words waits for it, 8 s at most. macOS needs up to 16 s for that when it compiles. A second worker that is not ready after 60 s is stopped, in every language, and the live text goes on.
- Only Turkish with Whisper is cut this way.

Before and after on the same clips, with the 95% interval, and the difference clip by clip:

| | Cut by the live words | Cut by sound | Difference | Whole clip |
|---|---|---|---|---|
| Read, clean | 4.2 (3.4 to 5.1) | 4.5 (3.7 to 5.5) | +0.3 (-0.0 to +0.7) | 4.0 (3.2 to 4.8) |
| Read, call | 18.2 (16.0 to 20.6) | 15.4 (13.6 to 17.3) | -2.8 (-4.7 to -1.1) | 16.6 (14.4 to 19.1) |
| Read, both | 11.2 (9.8 to 12.7) | 10.0 (8.8 to 11.3) | -1.2 (-2.2 to -0.4) | 10.3 (8.9 to 11.8) |
| Conversation, clean | 31.3 (27.6 to 35.1) | 19.8 (18.1 to 21.7) | -11.5 (-15.2 to -8.2) | 18.6 (16.9 to 20.6) |
| Conversation, call | 75.5 (71.3 to 79.8) | 41.8 (38.4 to 45.2) | -33.7 (-38.5 to -29.0) | 40.6 (37.3 to 44.0) |
| Conversation, both | 53.4 (50.2 to 56.9) | 30.8 (28.8 to 32.9) | -22.6 (-26.0 to -19.5) | 29.6 (27.5 to 31.8) |

- Clips without any text: 117 of 858 before, 5 now.
- On clean read speech the whole clip is a little better than its pieces, by 0.6 points (0.2 to 1.0).
- Of the 1284 sentences 426 had no live words. 224 of those were written, the others refused by the filter below.
- The 20 sentences with English words went from 35.0 to 19.6 clean and from 62.9 to 43.4 as a call.

### Which detector

A simulation of the gate with each detector, without the rule for voices in the background: 60 read and 60 conversation clips, each clean and as a call, and 185 clips without speech (35.8 minutes: 30 made-up ones and 155 recordings of keyboards, coughs, laughter, music, doors, traffic and animals):

| Detector | Read, clean | Read, call | Conversation, clean | Conversation, call | Pieces of the sounds sent to Whisper | Share of their time | Wrong texts left |
|---|---|---|---|---|---|---|---|
| **earshot 2.0** | 5.5 | 17.3 | 20.6 | 42.7 | 191 | 21% | 5 |
| Silero 6.2 | 5.4 | 17.9 | 22.0 | 43.8 | 24 | 1% | 1 |
| RNNoise (nnnoiseless 0.5) | 6.0 | 17.9 | 21.7 | 44.8 | 194 | 24% | 6 |
| Loudness over a moving noise floor | 5.2 | 17.4 | 21.1 | 42.6 | 298 | 80% | 2 |

- The word errors cannot tell the first, second and fourth apart. None of them missed a clip with speech.
- Loudness alone takes every noise for speech, so the second model would work all the time beside a fan or music.
- Silero is the best at leaving out noise, but it needs the ONNX runtime. The one Rust version of it without that runtime which we tried (silero-vad-pure 0.1.1) gives every sound 0.001, because it leaves out the 64 samples of context that the model wants.
- earshot is pure Rust without other crates (MIT or Apache 2.0, 75 kB, version 2.0 of November 2026). It needs 0.007% of one processor core per side.
- The speech library has no detector.

Other settings of earshot, difference to the chosen one in points over all these clips:

| Setting | Difference | |
|---|---|---|
| Pause of 0.5 s | +0.9 (+0.5 to +1.4) | cuts sentences in two |
| Pause of 1.0 s | -0.6 (-1.4 to +0.1), on the long set -0.3 (-0.6 to -0.1) | but every answer comes 0.3 s later |
| Begins at a score of 0.5, goes on at 0.35 | -0.1 (-0.7 to +0.5) | more noise gets through |
| Begins at 0.75, goes on at 0.6 | +0.3 (-0.3 to +0.9) | conversation gets worse, by 2.0 points |
| 0.15 s of sound around a sentence | +0.3 (-0.4 to +1.1) | |
| 0.4 s before and 0.3 s after | -0.1 (-0.7 to +0.6) | |

### When nobody speaks

With the live words gone as a witness, the filter is the only guard. For a sentence without live text it also refuses "Müzik", which Whisper writes over sirens, and a text of one or two different words unless 10 frames surely sounded like a voice (a score of 0.9).

Through the app from start to end:

| Clips without speech | Sent to Whisper | Texts that got through |
|---|---|---|
| 30 made-up ones | 15 | none |
| 155 recordings | 185 | 4: "Blablabla.", "Bravo." and "Evet." over sneezes, "Hahahaha." over laughter |

- Whisper wrote "Altyazı M.K." 127 times and "İzlediğiniz için teşekkür ederim." 17 times over these sounds. None got through.
- In the 858 clips with speech the rule refuses 41 short texts. An earlier count of 33 of them: 5 had been said, 21 had not, and 7 make no difference. 7 are new because of [the rule for soft voices](#short-texts-behind-a-speaker), and none of these had been said. It keeps about 75 short answers that the live model had not heard.
- With music, traffic, rain, a fan or a keyboard 10 dB below the voice the gate still closed when the speaker stopped, in 45 of 46 tries. One piece of music kept it open.

### How soon a sentence is finished

10 read and 20 conversation clips, with 30 s behind each in which nobody speaks and the noise goes on, as in a real room. An earlier version of this table used clips whose noise ended with the clip. In 12 of its 14 calls with a murmur of voices the sentence was finished only because the clip was over.

Seconds from the end of what was said to the finished sentence, half / 9 of 10 / longest. The better text comes about 0.6 s later.

| Behind the speaker | Cut by the live words | Cut by sound |
|---|---|---|
| Nothing | 1.6 / 2.7 / 2.8 | **0.9 / 1.1 / 1.2** |
| Pink noise, 10 dB below | 1.9 / 2.4 / 2.9 | **0.8 / 1.0 / 1.2** |
| Six voices, 10 dB below | 2.0 / 4.1 / 4.5 | **1.8 / 2.3** / 10.8 |

- The times count only clips in which a sentence with the last words came. Of 30 clips it was missing in 4 (nothing behind), 9 (pink noise) and 14 (voices) when cut by the live words, and in 2, 3 and 1 when cut by sound.
- These are times by the clock of the sound: the live words were recorded once with their moment, and the segmenter of the app ran over them. Eight of the clips with voices were also played at the speed of speech, and the times were the same within 0.1 s.
- Load: the detector needs 0.007% of a processor core per side. In two whole calls of 16 and 25 minutes both sides together had 11 to 13 sentences a minute, so the graphics chip works for 7 to 8 s of each minute. Never more than 2 sentences waited at the same time.

### Voices in the background

A conference room, a telephone, a television, an open office: other people behind the speaker are speech too, and the gate stays open for them. So a sentence also ends when for a while nothing came near its loudest moment:

| Nothing louder than | For | Or, when the live words have not changed for 1.5 s |
|---|---|---|
| 18 dB below | 1 s | 1 s |
| 12 dB below | 2 s | 1 s |
| 10 dB below | | 1 s |

It is a normal end, so auto-answer hears it. What goes on is a sentence of its own.

80 mixes of 10 s of speech with voices behind it that go on for 20 s, 8 for each cell. Seconds from the end of the speaker to the finished sentence, half of the tries (longest):

| Behind the speaker | Rule | 10 dB below | 15 dB | 20 dB |
|---|---|---|---|---|
| Six voices | 18 dB alone | 9.4 (20.8) | 1.2 (13.4) | 1.2 (1.2) |
| | all three | 2.5 (8.0) | 1.2 (5.0) | 1.2 (1.2) |
| Two voices | 18 dB alone | 4.7 (11.4) | 1.2 (9.0) | 1.2 (10.0) |
| | all three | 2.3 (11.4) | 1.2 (5.8) | 1.2 (2.0) |

The first version of the rule compared with the last 5 s only and had 18 dB alone. With six voices 10 dB below it needed 18 s in half of the tries, and 6 of 8 sentences were ended only by the limit of 28 s. Such a cut is no end for auto-answer, which then waited for a later sentence.

Other thresholds on the long set, difference to 18 dB alone in points:

| Second threshold | Sentences | Read | Conversation, clean | Conversation, call | Six voices, 30 s of tail |
|---|---|---|---|---|---|
| none | 1207 | | | | 8.3 / 19.8 / 31.4 |
| 12 dB, live words at rest only | 1235 | -0.1 (-0.3 to +0.2) | 0.0 (0.0 to 0.0) | +0.2 (-0.3 to +0.8) | 3.2 / 16.4 / 21.7 |
| 12 dB, or 2 s | 1279 | -0.2 (-0.5 to +0.1) | -0.2 (-0.6 to +0.1) | -0.1 (-1.5 to +1.1) | 1.8 / 3.0 / 10.8 |
| **12 dB, or 2 s, and 10 dB with words at rest** | 1286 | -0.2 (-0.5 to +0.1) | -0.2 (-0.5 to +0.2) | -0.0 (-1.4 to +1.2) | 1.8 / 2.3 / 10.8 |
| 10 dB, or 2 s | 1338 | -0.1 (-0.4 to +0.3) | -0.4 (-1.0 to +0.2) | +1.2 (-0.5 to +3.0) | 1.7 / 2.1 / 2.6 |
| 8 dB, or 3 s | 1324 | -0.0 (-0.3 to +0.3) | -0.2 (-0.8 to +0.3) | +0.5 (-1.7 to +2.7) | 2.3 / 3.0 / 21.8 |

Two minutes of each of two calls, both voices in one channel. Share of words wrong:

| | Cut by the live words | Cut by sound |
|---|---|---|
| rec05, as recorded | 23.5 | 17.3 |
| rec05, six voices 10 dB below | 96.2 | 53.3 |
| rec01, as recorded | 54.1 | 25.9 |
| rec01, six voices 10 dB below | 95.9 | 49.2 |

### Short texts behind a speaker

What goes on behind a finished sentence is a sentence of its own, and over the rest of a murmur Whisper likes to write "Teşekkürler.". So such a piece holds clear speech only when it comes within 12 dB of the loudest moment of the speaker before it (`SURE_NEAR` in `asr/speech_gate.rs`). When it does not, and the live model heard nothing, a text of one or two words is refused. After a pause of 0.7 s a new sentence is judged by itself.

The 858 clips and 80 made ones. In those a person speaks, a murmur goes on 15 dB below, and 2.5 s later somebody else says "Teşekkürler", "Çok teşekkür ederim", "Evet", "Tamam" or "Olur", from as loud as the speaker to 14 dB softer:

| Counts as clear | Short texts that nobody said | Short answers that were said | Made clips: thanks written, of 32 | Other answers, of 48 |
|---|---|---|---|---|
| Any voice (before) | 47 | 34 | 23 | 21 |
| Within 14 dB | 41 | 34 | 22 | 21 |
| **Within 12 dB** | 40 | 34 | 22 | 21 |
| Within 10 dB | 39 | 34 | 22 | 20 |
| Within 8 dB | 39 | 33 | 21 | 19 |
| Nothing behind a speaker | 38 | 33 | 20 | 14 |

- These are short texts without live words. "Said" means that the reference has one of the words there. Of the 40, 29 are in clean conversation, where the reference may leave out a "Hı hı".
- In calls, pieces without one right word went from 54 to 47, and a lone "Teşekkürler." or "Teşekkür ederim." that nobody said from 6 to 3. The first version of the gate had 26 and 0.
- Two of these 3 have live words, so the rule does not see them. The third is a murmur within 12 dB of the speaker.
- In the clips no lone thanks was really said, therefore the made ones. The voice is that of macOS.
- The table is from the simulation of the segmenter. The app itself wrote 21 thanks and 21 other answers in the made clips, before and now. The missing ones are mostly the soft ones.
- Three calls with both sides in one channel, one of them 12 dB softer, 114 minutes: 10 dB and 12 dB each refuse one real "Evet, evet.".
- A murmur that goes on for 20 s and more is still written: 111 of 122 such pieces, 101 of them with live words. Other people do speak there.

**What remains:**

- Voices that are at most 10 dB softer than the speaker can still delay the end by seconds. The longest delay here was 11 s. If they are louder still, only the limit of 28 s ends the sentence. What goes on behind it is their sentence, and auto-answer waits until that one has ended.
- The better text suffers, too. In rec05 with the six voices Whisper was guessing in one sentence of 20 s, so its text was refused and the poor live text stayed. A question in it was lost.
- A knock or a cough that is 12 dB louder than the voice ends the sentence 2 s later, although the speaker goes on.
- Before the second model is downloaded (620 MB, once) a meeting has the live text only, which gets 68 instead of 20 words in 100 wrong in conversation. The Transcript tab shows the progress, or why it failed. When the model arrives during a meeting, it joins at the end of a sentence. What the live model did not hear until then stays lost.

### A starting prompt with English work words

Whisper can be given words to expect. Three prompts on the 20 sentences with English words, on 30 read and 30 conversation clips (each clean and as a call), and on the sounds. Difference to no prompt in points:

| Prompt | English words, clean | English words, call | Read | Conversation |
|---|---|---|---|---|
| A sentence with 11 such words | -2.8 (-8.0 to +0.7) | -9.1 (-19.9 to -0.7) | 0.0 (-0.4 to +0.5) | +4.0 (-1.4 to +11.6) |
| A list of 23 words | -6.3 (-12.1 to -2.0) | -11.2 (-17.4 to -5.5) | +0.8 (-0.1 to +1.9) | +0.6 (-1.4 to +3.0) |
| Five words | -3.5 (-9.4 to +0.7) | -4.2 (-14.1 to +7.5) | +0.1 (-0.6 to +0.8) | +2.1 (-1.3 to +6.0) |

**The app uses none.** After a prompt Whisper sometimes leaves out the first sentence of a piece. The list takes the punctuation from 22 of 130 pieces and put "API" where nobody said it. Over sounds the five words led to "www.feyyaz.tv" and "Thank you.".

### Times for its phrases

Whisper can say when it heard each phrase. The app does not ask for it. The conversation clips through the app, without and with the times:

| | Without | With | Difference |
|---|---|---|---|
| Conversation, clean | 19.8 (18.1 to 21.7) | 19.8 (18.1 to 21.8) | +0.0 (-0.9 to +1.0) |
| Conversation, call | 41.8 (38.4 to 45.2) | 46.7 (42.2 to 51.9) | **+4.9 (+1.9 to +8.4)** |

On a bad line it then writes nonsense more often, or one phrase again and again. Read speech and clips without speech were not compared, because this was enough. The version of the app that asked for the times is not in the repository, so the column "With" cannot be repeated from it. What the times were wanted for is in [The words of a cut sentence](turkish-speakers.md#the-words-of-a-cut-sentence).

### Other computers

There the second model is Qwen3-ASR 0.6B on the processor. The same 240 clips of the first round, on the processor of the M4 Pro with 3 threads:

| | Cut by the live words | Cut by sound | Difference |
|---|---|---|---|
| Read, clean | 14.8 | 15.4 | +0.6 (-1.1 to +2.5) |
| Read, call | 36.1 | 34.6 | -1.5 (-6.1 to +3.0) |
| Conversation, clean | 45.0 | 34.7 | -10.3 (-17.7 to -4.5) |
| Conversation, call | 81.7 | 66.4 | -15.3 (-24.0 to -4.8) |
| Model time for all clips | 295 s | 360 s | +22% |

**It stays off there**, although it would help in conversation:

- Over the 155 recorded sounds 32 texts got through, with Whisper 4: "Çeşitli", "Bab.", "Yok.", "Hahaha.". The filter was made for what Whisper invents.
- One sentence took up to 3.8 s on this fast processor, 0.9 s in half of them. Slower processors were not measured.

## Method

- Tool: `--asr-bench` (`app/src-tauri/src/asr_bench.rs`), with the workers, the segmenter and the thread counts of the app. Score: `app/scripts/asr_wer.py`.
- The live model's sentences were recorded once and given to every candidate. On 12 clips the tool from start to end gave the same text.
- The long round of the models, and the comparison of the detectors, prompts and settings, called the same library from a Python script, because that also shows when Whisper was guessing. On 243 sentences the text was the same as from the tool in 237. The other 6 are ones that Whisper guessed, which come out differently each time.
- The rows "cut by sound" and "whole clip" went through the tool from start to end. For "cut by the live words" the filter was applied to the texts of the long round.
- The accuracy runs used the graphics chip. On 8 sentences the processor gave the same text in 4 to 7 of them and otherwise differed in a word or two.
- The language is forced: Whisper and Qwen take `tr`, the live model takes `tr-TR`. The task is transcription, the library's default. The documentation of 0.2.4 says that Qwen refuses a language, but its code accepts `tr`.
- Not an error: capitals, punctuation, apostrophes, circumflexes, digits or words for a number, sounds of hesitation, and a space between two or three words. That is meant for "yurt dışı" and "yurtdışı", but it also forgives "ben de" for "bende". Without this rule the order of the models stays the same.
- A word in capitals is read the Turkish way, so "FIFA" and "fifa" count as different words.
- "Call": half of the clips have pink noise, the other half the murmur of six voices from FLEURS, at 10 dB below the speaker.
- Intervals: 2000 random draws of the clips.

Limits:

- The conversation transcripts are not checked by hand, and only six people speak. Compare the models with these numbers, but do not read them as the share of wrong words in a real meeting.
- One computer. Windows, Linux and Macs without an Apple chip were not measured.
- Loud voices behind the speaker make a sentence end late, see [Voices in the background](#voices-in-the-background).
- A soft word right before or behind a sentence, which the gate misses and only the live model hears, is in the live text but not in the sound of the sentence. The better text then drops it.
- Without headphones the other side comes out of the loudspeakers and into the microphone. The gate hears softer speech than the live model: 50 dB below normal it brought 124 instead of 72 words. On a Mac with an Apple chip the app takes that sound out before the engine hears it, see [echo.md](echo.md). Elsewhere it is still written a second time as "you".

## Sources

| What | Source | Licence |
|---|---|---|
| Read speech | [FLEURS](https://huggingface.co/datasets/google/fleurs), `tr_tr` test, one recording for each of 250 sentences (seed 20261227) | CC BY 4.0 |
| Conversation | [Real-TurnTurk](https://huggingface.co/datasets/tugrulbayrak/Real-TurnTurk), video calls, one channel per speaker, up to 30 clips per person | Apache 2.0 on its page, CC BY 4.0 in TurkASR-Bench |
| English work words | 20 sentences of our own (`app/scripts/turkish-speech/english.txt`), spoken by the macOS voice Yelda | |
| Recorded sounds | [FSD50K](https://huggingface.co/datasets/Fhrozen/FSD50k), evaluation part, 155 clips without speech | CC0 and CC BY clips only, the set CC BY 4.0 |
| Noise, music, clicks | made by a script | |
| Models | [handy-computer](https://huggingface.co/handy-computer) | Whisper turbo MIT, Whisper large-v3 and Qwen3-ASR Apache 2.0 |

The times in the Real-TurnTurk transcripts are 0.3 to 1 second behind the sound. The clips were cut at pauses after correcting that.

## Measure again

`app/scripts/turkish-speech/` makes all clips again, always the same ones (its README says how). Then, in `app/src-tauri/`, after `cargo build --release`, with a list of `path<TAB>reference` lines (WAV, 16 kHz mono 16-bit):

```bash
target/release/meetingly --asr-bench list.tsv ../vendor/transcribe/mac-arm64 <live model> app tr > results.jsonl
python3 ../scripts/asr_wer.py results.jsonl list.tsv
```

`app` is the app's own second model, from the folder of the live one. To compare another one, name its file instead, with `ASR_BENCH_REFINE_BACKEND=2` for the graphics chip. `ASR_BENCH_GATE=0` cuts the sentences by the live words and `1` by their sound. Add `ASR_BENCH_REALTIME=1` to measure times. Use `-` as the live model to give whole files to the second one.
