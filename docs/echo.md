---
title: The other side in the user's microphone, measured
created: 2026-12-29
updated: 2026-12-29
---

# The other side in the user's microphone, measured

Without headphones the microphone hears the loudspeaker too, so the other side's words were written a second time, under "You". `app/src-tauri/src/echo.rs` takes them out before the engine hears the microphone. It uses the echo canceller of WebRTC (`sonora` 0.3, BSD-3-Clause) and nothing else of it: no noise suppression and no gain.

Measured on 2026-12-29 on a MacBook with an M4 Pro, with Turkish video calls and made-up rooms. **Nothing here was measured with a real loudspeaker and a real microphone.**

## Result

Words under "You" per 100 words of the other side, while only the other side speaks. 60 clips, 1537 words, with the 95% interval:

| Echo | Without | With the remover |
|---|---|---|
| As loud as the user | 90.4 (86.5 to 94.0) | **0.2** (0.0 to 0.4) |
| 12 dB softer | 89.5 (86.0 to 92.8) | **0.3** (0.1 to 0.5) |
| Hard: 10 dB louder, large bare room, overdriven loudspeaker | 68.6 (58.3 to 78.7) | **2.0** (1.2 to 3.0) |

Share of the user's own words that are wrong, in percent:

| | Clips, words | No echo, no remover | Headphones, remover on | Loud echo, no remover | Loud echo, remover on |
|---|---|---|---|---|---|
| The user alone | 80, 2172 | 18.2 | 18.4 | | 18.6 |
| Both speak | 180, 3076 | 22.9 | 23.8 | | |
| Both speak, the first 60 of them | 60, 1017 | 21.7 | 23.3 | 96.6 | 33.0 |
| The same, hard echo | 60, 1017 | | | 76.3 | 43.1 |

What the remover changes, clip by clip in points:

| | Change |
|---|---|
| The user alone, headphones | +0.2 (-0.9 to +1.4) |
| The user alone, loud echo | +0.5 (-0.9 to +1.9) |
| Both speak, headphones | +0.9 (+0.0 to +2.0) |
| Both speak, loud echo | **-63.5** (-84.0 to -47.4) |

## Decision

**On from the start, without a second guard.**

- More than 97 of 100 foreign words are gone in every room. The limit for a second guard, which would leave out a "You" sentence that repeats the other side, was 90.
- The user's own errors rise by less than 1 point in each of the three cases. The intervals reach up to 2 points, so a rise of a little more than 1 is not ruled out.
- The case "both speak, headphones" gave +1.6 (+0.0 to +3.4) on its first 60 clips. 120 more were added because of that, and they alone gave +0.6 (-0.6 to +1.8).
- A switch in Settings turns it off, also in the middle of a meeting.

## What remains

- **While both speak**, the user's words suffer: 33 in 100 are wrong with a loud echo, 22 without any echo. Without the remover it is 97.
- **Short inventions.** Of the other side only sounds are left, and Whisper likes to write "Evet." or "Teşekkürler." over them: in 3 of 60 clips with a loud echo, in 4 with a soft one, in 23 with the hard one.
- **The first seconds.** The remover has to learn the room. In half of the 12 microphones the echo was at least 4 dB softer in the first second of speech, 28 dB in the second and 36 dB in the fourth. In the slowest one it took five seconds until 20 dB were gone. That happens again after Resume and after a change of the device.
- **More than half a second.** Up to 500 ms between the sound and its echo it works, at 520 ms it does nothing. Loudspeakers over AirPlay or Bluetooth can be later than that.
- **Several rooms.** An echo that is 10 dB louder than the user in a room with long reverberation is reduced by 10 to 21 dB only.

## How both sides stay in step

- An echo is found only behind its sound. When the microphone runs 60 ms ahead of the other side, next to nothing is taken out (0 to 2 dB after the first seconds).
- It runs ahead when it opens after the other side, or when it loses some sound. So the mixer (`hold_microphone_back` in `audio_capture.rs`) then puts silence in front of what the microphone brings: as much as is missing, and 100 ms more. The user's words come later by that much. The other side does not.
- The other side can lag by 400 ms at most, because the mixer fills up a longer gap. Together with the way through the air that stays within half a second.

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
- **Only one side speaks:** clips in which the other one is heard less than a fifth of the time, with those few sounds taken out. **Both speak:** clips in which it is more.
- **Time:** 5 minutes of sound take 1.8 s, 0.6% of one processor core.

Limits:

- The transcripts of the calls are not checked by hand, so the share of wrong words is not the one of a real meeting. The differences count.
- Only six people speak.
- Another program that changes the volume or the sound of the microphone during a call was not tried.

## Measure again

In `app/src-tauri/`, after `cargo build --release`:

```bash
python3 ../scripts/turkish-speech/echo.py /tmp/turkish target/release/meetingly <folder with the models>
```

One call alone: `target/release/meetingly --clean-echo <in.wav> <out.wav>`, with a stereo WAV of 16 kHz and 16 bits that has the microphone on the left and the other side on the right.
