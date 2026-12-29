---
title: Turkish test clips
created: 2026-12-28
updated: 2026-12-29
---

# Turkish test clips

These scripts make the clips that `docs/turkish-speech.md` was measured with. They need Python 3 with numpy, ffmpeg, about 2 GB of disk and, for the sentences with English words, a Mac with the voice Yelda. No clip belongs into the repository.

```bash
python3 prepare.py /tmp/turkish     # 250 read, 179 conversation and 20 English-word clips, clean and like a call
python3 quiet.py /tmp/turkish       # 30 made-up and 155 recorded sounds in which nobody speaks
```

Both download their sources once (FLEURS, Real-TurnTurk, FSD50K) and always make the same clips.

| Script | Writes |
|---|---|
| `prepare.py` | `lists/fleurs60.tsv`, `fleurs250.tsv`, `dialog60.tsv`, `dialog179.tsv`, `english20.tsv` |
| `quiet.py` | `lists/noise30.tsv`, `sounds.tsv`, and the authors and licences in `clips/noise/SOURCES.tsv` |

Then, in `app/src-tauri/`, after `cargo build --release`:

```bash
LIB=../vendor/transcribe/mac-arm64
LIVE=<folder with the models>/nemotron-3.5-asr-streaming-0.6b-Q5_K_M.gguf
target/release/meetingly --asr-bench /tmp/turkish/lists/dialog179.tsv $LIB $LIVE app tr > dialog.jsonl
python3 ../scripts/asr_wer.py dialog.jsonl /tmp/turkish/lists/dialog179.tsv
```

- Each list holds the clean clips first and then the same as a call. For one of the two, keep the lines with `/clean/` or `/call/`.
- `ASR_BENCH_GATE=0` cuts the sentences by the live model's words, `ASR_BENCH_GATE=1` by their sound.
- Of a list without speech, every text in `refined` is a mistake.
- The other settings are in the head of `src/asr_bench.rs`.

## People

`speakers.py` is about who speaks: it makes and scores the calls of `docs/turkish-speakers.md`, where the commands are.

## Echo

`echo.py` measures what the app takes out of the microphone when the user wears no headphones (`docs/echo.md`). It makes its own clips from the same calls, lets the app write them and prints the result:

```bash
python3 echo.py /tmp/turkish ../../src-tauri/target/release/meetingly <folder with the models>
```

It writes 1200 clips, which took more than an hour on an M4 Pro that was busy with other work too. A second run goes on where the first one was stopped, list by list. Delete `echo/`, `lists/echo-*` and `results/` in the folder after a change of the app.
