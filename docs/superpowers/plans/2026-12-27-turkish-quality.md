---
title: Turkish first, implementation plan
created: 2026-12-27
updated: 2026-12-28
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
3. Finish right after the last word: the last sentence is complete and written by the better model (Task 2). Speech that the live model does not hear at all still gets into the transcript (Task 3).
4. A slow or busy computer: the better model is late, and the live text goes on without a gap (Task 2).
5. Short words with endings: "ürün" finds "ürünleri", "kitap" finds "kitabı", "renk" finds "rengi" (Task 4).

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

Result of Task 1 (`docs/turkish-speech.md`): `whisper-large-v3-turbo-Q5_K_M` on the graphics chip. Word errors fall from 11.1% to 4.2% on read speech and from 67.9% to 31.5% in conversation. On the processor it is too slow.

**Files:** Modify `asr_model.rs`, `local_asr.rs`, `refine_queue.rs`, `session.rs`, `asr/{mod,engine,ffi}.rs`, `app.rs`, `practice.rs`, the toolbar.

**Interfaces:** Produces `refine_model_for(language: &str) -> Option<Refine>` with `struct Refine { model: &'static ModelSpec, backend: i32 }`, `local_asr::keep_refined(live: &str, refined: &str, audio_ms: u32) -> bool`, and `TranscriptionSocket::finish_speech(&self, limit: Duration)` (async, default does nothing).

- [ ] Write failing tests:

```rust
let tr = refine_model_for("tr").unwrap();
// Apple Silicon: Whisper turbo on Metal; every other computer: Qwen3-ASR 0.6B on the processor (Whisper is not measured there)
assert!(keep_refined("herkes egün aydın", "Herkese günaydın.", 1500));
assert!(!keep_refined("hı hı", "İzlediğiniz için teşekkür ederim.", 900));
assert!(!keep_refined("yaptığı telefon görüşmesinden sonra", "Altyazı M.K.", 2500));
assert!(!keep_refined("teklifi cuma günü gönderiyoruz", "", 2000));
// text that repeats itself far beyond what fits into the audio is refused; "İzlediğiniz için teşekkür ederim" that the live model heard too is kept
```

- [ ] Implement the model choice, the backend per model (the live model stays on the processor), and the language "tr" for Whisper. `MEETINGLY_ASR_BACKEND` still overrides both.
- [ ] Refused text means the live text goes on, as after a failed second pass. Refuse also when Whisper tried again with random choices (`temperature_used` above 0 in `transcribe_get_whisper_chunk_trace`).
- [ ] Warm up: macOS compiles the graphics code once (16 s measured). Do it in the background after the model is ready, not in the first meeting.
- [ ] Finish: from the press on, real audio is ignored, the engine gets silence so that it closes the last sentence, and the second pass may finish what waits. Together at most 3 seconds, then the live words go on as today (`hand_on_live`). Quitting uses the same limit. Discard waits for nothing. This closes the known gap of the last 0.6 seconds for all languages.
- [ ] The toolbar shows "Finishing…" while it waits, and a second Finish does nothing (also not from two calls at the same instant).
- [ ] Measure again through the app's own path: `asr-bench` with the app's choice, and `IGPT_SMOKE_FINISH=1` with Turkish speech that ends with the last word. Expected: the numbers of Task 1 within their intervals, and the last word present.
- [ ] Gate. Commit: `feat: a second, better pass for Turkish speech`

### Task 3: Sentences cut by sound

Today the second pass sees a sentence only when the live model wrote something. In conversation it wrote nothing for 22 of 179 clean clips and 91 of 179 call clips. The same second model given the whole clip brings the word errors in conversation from 54.1% to 31.8%.

**Files:** Create `app/src-tauri/src/asr/speech_gate.rs`. Modify `asr/{mod,segmenter}.rs`, `local_asr.rs`, `asr_bench.rs`, `docs/turkish-speech.md`.

**Interfaces:** Produces `SpeechGate::push(&mut self, block: &[f32]) -> GateEvent` with `enum GateEvent { Nothing, Started, Ended { audio: Range<usize> } }`, one per channel.

- [ ] Choose the detector by measurement on the Task 1 data and its 30 clips without speech. Candidates: a detector in the vendored library 0.2.4, if it has one; a small pure Rust detector with a free licence; loudness against a moving noise floor. No ONNX runtime. Measure missed speech, false starts and the final WER.
- [ ] For languages whose second pass is strong enough (Turkish first, a flag in `Refine`), the gate decides where a sentence begins and ends: a pause of about 0.7 s, at most 28 s, cut at the quietest point. The live text stays what the user sees meanwhile. A sentence without live text is shown once the second pass has written it.
- [ ] Without live text there is nothing to compare with. Then the refined text must pass the list of invented sentences, and a lone "Evet.", "..." or similar needs clear speech from the gate.
- [ ] Try a short list of English work words as Whisper's starting prompt on the sentences with English words. Use it only when it lowers their errors and raises none elsewhere.
- [ ] Two sentences keep their order, a sentence is never written twice, and Finish and practice work as in Task 2. Other languages keep today's cutting.
- [ ] Measure the full long round again and add it to `docs/turkish-speech.md`. Expected: conversation close to the 31.8% of whole clips, read speech no worse, none of the 30 clips without speech gives a sentence except where it is named.
- [ ] Gate. Commit: `feat: Turkish sentences are cut by sound`

### Task 4: Turkish in answers, search, files and voice

**Files:** Modify `settings.rs`, `shared/types.ts`, `search.rs`, `speech_out.rs`, `transcript_files.rs`, tests, `src-tauri/generated`.

- [ ] A new profile takes the system language for the answers too, not only for the meeting. An existing profile keeps its choice. Test with locale "tr-TR": both are "tr".
- [ ] The Turkish instruction in `LANGUAGES` becomes: `Respond in Turkish (Türkçe): natural, fluent Turkish as an educated native speaker talks at work, never translated English. Use correct Turkish letters and endings. Keep technical terms in English when Turkish professionals say them in English. Say "siz" to the other side unless the conversation uses "sen".`
- [ ] Search: words match by their Turkish stem as well as by their first letters. Build a list of at least 80 pairs first (matching such as ürün/ürünleri, kitap/kitabı, renk/rengi, ağaç/ağacı, karar/kararlaştırdık; not matching such as kar/karar, para/parti, iş/işaret), measure today's rule, then the new one, and put both numbers in the test's comment. A stemmer crate with a free licence is fine (`rust-stemmers`). Speed stays under 150 ms for 200 one-hour meetings. English search gets no worse on a list of 40 pairs.
- [ ] Voice: `pick_voice` prefers a premium, then an enhanced voice of the language over the plain one, although their names have brackets. The multilingual characters such as "Eddy" stay last.
- [ ] The saved .txt writes the speakers in the interface language ("Siz", "Karşı taraf"). The stored meeting and the prompts keep the English data words.
- [ ] Language names in the lists follow the interface language ("Türkçe", "İngilizce"; `Intl.DisplayNames`). A connection that fails says so in plain words, for example "{host} is not answering. Is the server running?", without the library's English detail (that goes to the log).
- [ ] The five texts from the last review of the Turkish interface (in the ledger), and the microphone box shows the full device name in its title.
- [ ] Look for other places where Turkish loses, in the prompts, dates, sorting, capital letters and cut texts, and fix the small ones. List the rest in the report.
- [ ] Gate. Commit: `feat: Turkish answers, search, voice and files`
