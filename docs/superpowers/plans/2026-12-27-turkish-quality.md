---
title: Turkish first, implementation plan
created: 2026-12-27
updated: 2026-12-27
---

# Turkish First: Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Give Turkish the best quality the app can reach in speech recognition, answers, search, files and voice, because the app is used mostly in Turkish.

**Architecture:** The live model stays as it is. A measured, better model writes each finished Turkish sentence again, like other languages already have it. The rest are small changes in the places where Turkish loses today: defaults, the language instruction, word matching, the voice choice and the saved text file.

**Tech Stack:** Rust (Tauri 2), transcribe.cpp 0.2.4 (vendored), Python 3 for scoring, public Turkish speech data.

**Spec:** `docs/superpowers/specs/2026-12-27-own-key-daily-meetings-design.md`, "Part 7. Turkish first".

## Global Constraints

- The constraints and the gate of `docs/superpowers/plans/2026-12-27-own-key-daily-meetings.md` apply unchanged: branch `feat/own-key-daily-meetings`, commit by path, never stage `app/AUDIT-2026-10.md` or `relay/README.md`, no push, no `cargo fmt`, no real AI request without the user.
- A choice of model rests on a measurement with real Turkish speech, not on a model card.
- Test data and models stay in `/tmp/meetingly-asr`, never in the repository. Only data with a licence that allows this use, and its source and licence are written down.
- Other languages keep their present behaviour, unless a step names them.
- No audible sound and no real microphone.

## Review Focus

1. Noise, silence, music or typing in a Turkish call: Whisper models invent sentences such as "Altyazı M.K." or "İzlediğiniz için teşekkür ederim". None may enter the transcript (Task 2).
2. English words inside Turkish speech ("sprint'i deploy ettik"): they stay readable (Task 1 measures, Task 2 keeps).
3. Finish right after the last word: the last sentence is complete and written by the better model (Task 2).
4. A slow or busy computer: the better model is late, and the live text goes on without a gap (Task 2).
5. Short words with endings: "ürün" finds "ürünleri", "kitap" finds "kitabı", "renk" finds "rengi" (Task 3).

---

### Task 1: Measure Turkish speech models

**Files:** Create `app/src-tauri/src/asr_bench.rs`, `app/scripts/asr_wer.py`, `docs/turkish-speech.md`. Modify `app/src-tauri/src/lib.rs`.

**Interfaces:** Produces the developer tool `--asr-bench <list.tsv> <libDir> <liveModel> <refineModel or -> <language>`. The list holds `path<TAB>reference`. For each file it prints one JSON line `{ file, live, refined, audioMs, refineMs }`, with the same workers, segmenter and settings as the app. `asr_wer.py <results.jsonl> <list.tsv>` prints the word error rate (WER) of `live` and `refined` with a 95% interval.

- [ ] Test the scorer first: Turkish lower case (I to ı, İ to i), punctuation and apostrophes removed, numbers written as words ("2026", "%15", "3,5"), circumflex folded. `"İSTANBUL'da 15 kişi"` against `"istanbulda on beş kişi"` gives 0 errors.
- [ ] Data: the Turkish test part of FLEURS (CC BY 4.0), a fixed random sample. Add conversational Turkish speech when a set with a fitting licence exists, and 20 sentences with English work words made with `say`. Each clip in two conditions: clean, and like a call (Opus 16 kbit/s with noise at 10 dB).
- [ ] Candidates, all through the vendored library 0.2.4: live text only (Nemotron, today), `Qwen3-ASR-0.6B` (Q5_K_M), `Qwen3-ASR-1.7B` (Q5_K_M), `whisper-large-v3-turbo` (Q5_K_M and Q8_0), `whisper-large-v3` (Q5_K_M). A model that the library cannot load is listed as such.
- [ ] Run 60 clips with every candidate, then 250 clips with the best three.
- [ ] Decision rule: the lowest WER, averaged over both conditions, among the models whose second pass takes at most 3 seconds for 9 of 10 sentences on this Mac while the live model runs. When the interval of the difference includes 0, the smaller model wins.
- [ ] Measure memory and the first load. Record what each candidate makes of 30 clips of silence, noise, music and keyboard sounds.
- [ ] Write `docs/turkish-speech.md`: method, table, decision, sources with licences. Gate. Commit: `test: measure Turkish speech recognition`

### Task 2: A second pass for Turkish

**Files:** Modify `asr_model.rs`, `local_asr.rs`, `refine_queue.rs`, `session.rs`, `asr/engine.rs` when the model needs it.

**Interfaces:** Consumes the model chosen in Task 1. Produces `refine_model_for("tr") == Some(&<chosen model>)` and `local_asr::keep_refined(live: &str, refined: &str) -> bool`.

- [ ] Write failing tests:

```rust
assert!(refine_model_for("tr").is_some());
assert!(keep_refined("herkes egün aydın", "Herkese günaydın."));
assert!(!keep_refined("hı hı", "İzlediğiniz için teşekkür ederim."));
assert!(!keep_refined("evet", "Altyazı M.K."));
assert!(!keep_refined("teklifi cuma günü gönderiyoruz", ""));
// refined text that repeats itself ("tamam tamam tamam …" far longer than the audio allows) is refused
```

- [ ] Implement. Refused text means the live text goes on, as after a failed second pass. The rule compares letters of both texts and the length of the audio, and knows the invented sentences found in Task 1. It applies to every language that uses the new model.
- [ ] Finish: the engine gets silence, so that it closes the last sentence, and the second pass may finish what waits. Together at most 3 seconds, then the live text goes on as today. Real audio is ignored from the moment Finish is pressed. Quitting uses the same limit. Discard waits for nothing. This closes the known gap of the last 0.6 seconds for all languages.
- [ ] The page shows "Finishing…" while it waits, and a second Finish does nothing.
- [ ] Run the Task 1 measurement again through the app's own path, and `IGPT_SMOKE_FINISH=1` with Turkish speech that ends with the last word. Expected: the numbers of Task 1, and the last word present.
- [ ] Gate. Commit: `feat: a second, better pass for Turkish speech`

### Task 3: Turkish in answers, search, files and voice

**Files:** Modify `settings.rs`, `shared/types.ts`, `search.rs`, `speech_out.rs`, `transcript_files.rs`, tests, `src-tauri/generated`.

- [ ] A new profile takes the system language for the answers too, not only for the meeting. An existing profile keeps its choice. Test with locale "tr-TR": both are "tr".
- [ ] The Turkish instruction in `LANGUAGES` becomes: `Respond in Turkish (Türkçe): natural, fluent Turkish as an educated native speaker talks at work, never translated English. Use correct Turkish letters and endings. Keep technical terms in English when Turkish professionals say them in English. Say "siz" to the other side unless the conversation uses "sen".`
- [ ] Search: words match by their Turkish stem as well as by their first letters. Build a list of at least 80 pairs first (matching such as ürün/ürünleri, kitap/kitabı, renk/rengi, ağaç/ağacı, karar/kararlaştırdık; not matching such as kar/karar, para/parti, iş/işaret), measure today's rule, then the new one, and put both numbers in the test's comment. A stemmer crate with a free licence is fine (`rust-stemmers`). Speed stays under 150 ms for 200 one-hour meetings. English search gets no worse on a list of 40 pairs.
- [ ] Voice: `pick_voice` prefers a premium, then an enhanced voice of the language over the plain one, although their names have brackets. The multilingual characters such as "Eddy" stay last.
- [ ] The saved .txt writes the speakers in the interface language ("Siz", "Karşı taraf"). The stored meeting and the prompts keep the English data words.
- [ ] Look for other places where Turkish loses, in the prompts, dates, sorting, capital letters and cut texts, and fix the small ones. List the rest in the report.
- [ ] Gate. Commit: `feat: Turkish answers, search, voice and files`
