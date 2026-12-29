---
title: The other side in the user's microphone, measured
created: 2026-12-29
updated: 2026-12-29
---

# The other side in the user's microphone, measured

Without headphones the microphone hears the loudspeaker too, so the other side's words were written a second time, under "You". `app/src-tauri/src/echo.rs` takes them out before the engine hears the microphone. It uses the echo canceller of WebRTC (`sonora` 0.3, BSD-3-Clause) and nothing else of it: no noise suppression and no gain.

**It runs on a Mac with an Apple chip only**, while the microphone and system audio are both captured. On Windows, Linux and Macs with an Intel chip nothing is taken out, and Settings do not show the switch.

Measured on 2026-12-29 on a MacBook with an M4 Pro, with Turkish video calls and made-up rooms. **Nothing here was measured with a real loudspeaker and a real microphone.**

## Result

Words under "You" per 100 words of the other side, while only the other side speaks. 60 clips, 1500 words, with the 95% interval:

| Echo | Without | With the remover |
|---|---|---|
| As loud as the user | 91.8 (88.9 to 94.4) | **0.2** (0.0 to 0.4) |
| 12 dB softer | 90.6 (87.6 to 93.3) | **0.3** (0.1 to 0.6) |
| Hard: 10 dB louder, large bare room, overdriven loudspeaker | 70.3 (60.8 to 79.5) | **2.1** (1.3 to 3.1) |

Share of the user's own words that are wrong, in percent:

| | Clips, words | No echo, no remover | Headphones, remover on | Loud echo, no remover | Loud echo, remover on |
|---|---|---|---|---|---|
| The user alone | 80, 2155 | 17.3 | 17.6 | | 18.0 |
| Both speak | 180, 3118 | 21.5 | 22.5 | | |
| Both speak, the first 60 of them | 60, 1053 | 19.9 | 21.6 | 84.8 | 30.6 |
| The same, hard echo | 60, 1053 | | | 66.9 | 41.7 |

What the remover changes, clip by clip in points:

| | Change |
|---|---|
| The user alone, headphones | +0.3 (-0.8 to +1.5) |
| The user alone, loud echo | +0.7 (-0.6 to +2.1) |
| Both speak, headphones | +1.0 (+0.0 to +1.9), without rounding 0.96 |
| Both speak, loud echo | **-54.2** (-71.5 to -40.1) |

## Decision

**On from the start, without a second guard.**

- 97 of 100 foreign words are gone in the hard room, and more than 99 in the others. The limit for a second guard, which would leave out a "You" sentence that repeats the other side, was 90.
- The limit for the user's own errors was a rise of less than 1 point. The averages keep it, and "both speak, headphones" just so. The intervals reach up to 2 points, so a rise of more than 1 is not ruled out.
- The case "both speak, headphones" gave +1.6 (+0.0 to +3.4) on its first 60 clips. 120 more were added because of that, and they alone gave +0.6 (-0.5 to +1.9).
- A switch in Settings turns it off, also in the middle of a meeting.

## What remains

- **While both speak**, the user's words suffer: 31 in 100 are wrong with a loud echo, 20 without any echo. Without the remover it is 85.
- **Short inventions.** Of the other side only sounds are left, and Whisper likes to write "Evet." or "Teşekkürler." over them: in 3 of 60 clips with a loud echo, in 4 with a soft one, in 24 with the hard one.
- **The first seconds.** The remover has to learn the room. In half of the 12 microphones the echo was at least 4 dB softer in the first second of speech, 28 dB in the second and 36 dB in the fourth. In the slowest one it took five seconds until 20 dB were gone. That happens again after Resume and after a change of the device.
- **A late echo.** The canceller finds an echo up to 500 ms behind its sound and nothing at 520 ms. In the app 100 to 200 ms of that are used by the microphone's place behind the other side (next section), so an echo may be about 300 ms late. Sound of the microphone that comes late itself takes some more: 230 ms in all when it is up to 200 ms late. Loudspeakers over AirPlay or Bluetooth can be later than that.
- **Several rooms.** An echo that is 10 dB louder than the user in a room with long reverberation is reduced by 10 to 21 dB only.

## How both sides stay in step

An echo is found only behind its sound, and not too far behind it. When the microphone runs 60 ms ahead of the other side, next to nothing is taken out (0 to 2 dB after the first seconds). A side that opens later than the other, or loses sound on the way, comes too early from then on.

So the mixer (`keep_in_step` in `audio_capture.rs`) holds the microphone 100 ms behind the other side. A side that lacks sound gets silence in its place, in front of what it has just brought:

- The microphone is too early: the silence goes in front of its new sound, and the user's words come later by that much.
- The microphone is too far behind, as when system audio opens late: the silence goes in front of the other side's new sound, and the user's words do not have to wait for it.
- No sound of either side is thrown away.
- **Sound that is only late gets no silence.** A side has to lack something for a second of its sound on end, and it gets the least that it lacked in that time.
- **More than 100 ms are put in at once, 50 to 100 ms only while that side is quiet.** So the silence for two clocks that drift apart does not fall into a word. When one clock is 100 millionths slower, that is 55 ms about every nine minutes. When somebody never pauses, it is 110 ms about every 18 minutes, wherever they are.

One made-up hour, with the mixer alone. "Late" means that each piece of sound comes at random up to that much too late:

| | Chunks longer than the hour | Silences for the user, for the other side |
|---|---|---|
| Both even, or both late together | less than 0.5 s | 1, 0 |
| The microphone in pieces of 60 ms, up to 120 or 200 ms late | less than 0.5 s | 2 to 3, 0 |
| Both in pieces of 60 ms, up to 200 ms late | less than 0.5 s | 1, 0 |
| One clock 100 millionths slower or faster | less than 0.5 s | 7, 0 or 1, 6 |
| The microphone loses 0.3 s every minute | less than 0.5 s | 61, 0 |
| The microphone brings nothing for 1 s every minute, and then all of it | 33 s (21 s without the rule) | 1, 60 |
| The same with the other side | 45 s (21 s) | 61, 0 |

In the last two rows the place of the late sound was filled after 400 ms already, because the other side does not wait longer. So the chunks get longer than the time.

How much is left of an echo after 15 s, with the mixer and the remover of the app and made-up noise instead of speech, in dB:

| | Echo after 120 ms | 200 ms | 250 ms | 300 ms |
|---|---|---|---|---|
| Both sides open together | -39 | -38 | -28 | -38 |
| System audio opens 150 ms late | -31 | -31 | -38 | -31 |
| System audio opens 350 ms late | -38 | -38 | -33 | -38 |
| The same without that silence | -30 | 0 | 0 | 0 |
| System audio stalls for 1 s | -39 | -38 | -32 | -38 |
| The microphone stalls for 1 s | -46 | -46 | -33 | -46 |

**After a stall the echo is back for a while, and for longer when the sound comes unevenly.** One side loses 1 s of its sound. Seconds until the echo stays 20 dB softer, median of 8 runs (least to most), each followed for 87 s:

| | The microphone loses it, echo after 30 ms | 200 ms | System audio loses it, 30 ms | 200 ms |
|---|---|---|---|---|
| Even sound | 2 (2 to 2) | 2 (1 to 2) | 2 (1 to 2) | 2 (1 to 2) |
| Microphone in 60 ms, up to 120 ms late | 3 (1 to 6) | 3 (2 to 5) | 4 (3 to 5) | 4 (4 to 4) |
| Microphone in 60 ms, up to 200 ms late | 6.5 (4 to 52) | 4.5 (3 to 26) | 5.5 (4 to 75) | 16 (6 to 74) |
| System audio in 11 ms, up to 120 ms late | 3 (2 to 5) | 4.5 (1 to 6) | 3 (2 to 4) | 2 (1 to 12) |
| System audio in 11 ms, up to 160 ms late | **7 of 8 never** | 3 (3 to 5) | 3 (2 to 19) | 2 (1 to 19) |
| System audio in 60 ms, up to 120 ms late | **2 of 8 never** | 5 (3 to 7) | 3 (2 to 9) | 4 (2 to 9) |
| System audio in 60 ms, up to 200 ms late | **7 of 8 never** | 4 (4 to 55) | 1 of 8 never | 1 of 8 never |
| Both in 60 ms, up to 120 ms late | 16 (4 to 58) | 5.5 (4 to 84) | 6.5 (3 to 44) | 5 (3 to 44) |
| Both in 60 ms, up to 200 ms late | 29 (6 to 72) | 8 (4 to 68) | 10 (7 to 24) | 10.5 (7 to 24) |

- **A short echo can stay for the rest of the capture.** An echo of 30 ms is what built-in loudspeakers make. It takes system audio that comes about 120 ms late or more, and a microphone that loses sound. The least lack counts, and a late piece of the other side makes the microphone's lack look small. So the mixer does not notice that the microphone is too early.
- Where a side stands shows only when both have just brought something. With large pieces on both sides that is seldom, and the watch takes longer.

**The log shows whether real devices do any of this.** While the remover runs, `meetingly.log` gets a line every 10 seconds. This one is from made-up sound, the first 10 seconds, with system audio away for one of them:

`[audio] microphone 0 to 440 ms behind system, silence put in: microphone 100 ms, system 880 ms`

- About 100 ms and no silence is even sound. The first line can also have the 100 ms that put the microphone in its place.
- A wide range without silence is sound that comes unevenly.
- More than 400 ms, or less than -400, is a side that brought nothing for that long.
- A microphone that stays far from 100 ms while no silence is put in was not corrected.

What makes an echo hard, on 5 minutes of two calls, in dB while only the other side speaks:

| Room | rec04 | rec01 |
|---|---|---|
| The usual one | -27 | -31 |
| 10 dB louder | -23 | -24 |
| Loudspeaker heavily overdriven | -28 | -30 |
| Large bare room | -18 | -18 |
| The microphone's clock 50 millionths slower | -24 | -22 |
| All of them | -10 | -15 |

## Settings of the canceller that were tried

Six microphones, 6 minutes each, compared by the sound and not by words:

| Setting | Echo alone | The user's voice while both speak, with echo | With headphones |
|---|---|---|---|
| **WebRTC's own** | -44.7 dB | 13.0 dB above its errors | 31.6 dB |
| The other detector for headphones (HMM) | -44.7 | 13.0 | 30.6 |
| Detector for the user's voice by bands | -44.7 | 11.1 | 30.7 |
| Lets more of the user through, two steps | -37.9, -35.8 | 13.2, 13.3 | 31.7, 31.7 |
| Believes the user sooner, two steps | -43.8, -37.5 | 13.2, 13.4 | 31.7, 31.7 |

None is worth a setting of our own. The one difference to WebRTC is that its filter for low notes is off: without it the user's sound stays the same, sample by sample, while the other side is silent. It only comes 8 ms later. With the filter the loud echo was 5 and 7 dB softer in two of the 12 microphones, and the same within 3 dB in the others.

## Method

- **Calls:** [Real-TurnTurk](https://huggingface.co/datasets/tugrulbayrak/Real-TurnTurk), six calls of 16 to 25 minutes, each side recorded apart. No trace of one side was found in the other (correlation 0.02 at most). They give 12 microphones: one person, with the other one through a room.
- **Room:** a loudspeaker without low notes that distorts loud ones, the direct sound after 30, 120 or 250 ms, and 60 reflections within 200 ms. The hard one has 150 reflections within 500 ms, more distortion, and a microphone whose clock is 50 millionths slower.
- **Whole calls** go through `--clean-echo`, which is the remover of the app. Then clips are cut out and written by `--asr-bench`, with the app's own models, its gate and its filter. The score is that of `asr_wer.py`.
- **Only one side speaks:** clips in which the other one is heard less than a fifth of the time, with those few sounds taken out. **Both speak:** clips in which it is more. A clip of which something was taken out for a clip of the other side is not used.
- **Time:** 5 minutes of sound take 1.8 s, 0.6% of one processor core.

Limits:

- The transcripts of the calls are not checked by hand, so the share of wrong words is not the one of a real meeting. The differences count.
- Only six people speak.
- The room of a call never changes. Nobody moves, turns the volume or opens the lid of the computer in the middle.
- `--clean-echo` gets both sides in step and goes past the mixer. How the app holds one side back, fills gaps and changes the sample rate is covered by tests with made-up sound only, and by no count of words.
- Another program that changes the volume or the sound of the microphone during a call was not tried.

## Measure again

In `app/src-tauri/`, after `cargo build --release`:

```bash
python3 ../scripts/turkish-speech/echo.py /tmp/turkish target/release/meetingly <folder with the models>
```

That makes the tables under "Result" and the number of short inventions (the texts in `results/them-*-clean.jsonl`). It does not make the other numbers: the first seconds, the two tables in dB and the one with the settings of the canceller come from small programs of that day that are not kept. The tests in `echo.rs` and `audio_capture.rs` check the reach of 450 ms and the late openings and stalls.

One call alone: `target/release/meetingly --clean-echo <in.wav> <out.wav>`, with a stereo WAV of 16 kHz and 16 bits that has the microphone on the left and the other side on the right.
