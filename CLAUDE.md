---
title: CLAUDE.md
created: 2026-12-27
updated: 2026-12-28
---

# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

Meetingly is a desktop AI assistant for live calls: it captures microphone and call audio, transcribes it on the computer, and answers questions in an overlay window.

This fork runs on the user's own API key or a local model only. The code for the hosted account, plans and relay stays in the repo, switched off, so that upstream changes still merge: don't delete it.

## Two desktop apps, one interface

- `app/src-tauri/` (Rust, Tauri 2) is the shipped desktop app since 1.3.5 (the README still lists Linux on Electron 1.3.4). New desktop behaviour goes here.
- `app/electron/` is the previous app. Most Rust services are ports of a file in `electron/services/` and name it in their module header (`chat.rs` ← `chat.ts`).
- `app/src/` (React) is written for the Rust app. The Meetings tab, the private model, documents, practice and the shortcuts have no handlers in the Electron app. `app/shared/` holds the types, IPC contract, default prompts and settings, and translations.
- `relay/` is the Node service behind the original project's hosted plans; this fork doesn't use it. The account and sync service (`account.meetinglyai.com`) is not in this repo.

The Electron code is still a live dependency:

- `npm test` covers `electron/`, `shared/` and parts of `src/lib`, not Rust. A Rust change needs `cargo test --lib`.
- The Rust suggestions prompt is generated from `SUGGEST_PROMPT` in `electron/services/suggestions.ts`.
- Several Rust tray labels reach the translations only because `electron/tray.ts` contains the same text.

`.github/CONTRIBUTING.md` still describes the Electron app. `npm run dev` and `npm run smoke*` start Electron, not the Rust app.

## Commands

In `app/`:

```bash
npm install
npx install-electron --no                       # once, before the first npm test: parallel test files otherwise race to install Electron and fail
npm run fetch:asr                               # speech libraries into vendor/transcribe (all platforms)
npx vite build --config vite.tauri.config.mts   # interface into dist-tauri; rebuild after changing src/ or shared/
npx vite --config vite.tauri.config.mts         # hot reload: keep it running, then `cargo run --no-default-features` in src-tauri/
npx vite --config vite.mock.config.mts          # interface in a browser, without the app: http://localhost:5177/#/chat (panel), #/main (toolbar), #/ask (the question about a call)
npm run typecheck                               # both tsconfigs: src + electron/tests/scripts
npm test                                        # vitest
npx vitest run tests/chat.test.ts               # one file; add -t "<name>" for one test
```

The preview has a fake `window.api` from `scripts/mock-api.js`. Its header says how to drive it from the console (`window.mock.set`, `window.mock.emit`); a new channel needs an answer there. No test covers the React components, so check interface changes in the preview, also at 380 px width.

In `app/src-tauri/` (needs `fetch:asr` and the `dist-tauri` build first):

```bash
cargo run
cargo test --lib
cargo test --lib chat::tests                    # one module, or a full test path
IGPT_SMOKE=1 MEETINGLY_USER_DATA=<temp dir> cargo run   # end-to-end self-check, prints SMOKE_REPORT and quits
cargo run -- --extract-text cv.pdf < cv.pdf     # the document reader alone: text on stdout, or exit code 2 and the reason
cargo run -- --audio-spike 5 system             # the app's own capture for 5 s (microphone, system or both). It records, and macOS asks in the name of the terminal; under Terminal.app it never asks, and the system side is silent
cargo run --release -- --clean-echo in.wav out.wav   # the echo remover alone: a stereo file with the microphone left, the other side right
MEETINGLY_MODEL_DIR=<dir> cargo run --release -- --people-bench call.wav   # who speaks when in 16 kHz mono files; downloads the model (152 MB) into the folder. PEOPLE_BENCH_TEXT=tr also writes the sentences and cuts them (head of people_bench.rs)
```

In `relay/`: `npm ci`, `npm test`, `node --test plans.test.mjs` for one file.

The app version is `version` in `app/package.json` (and `package-lock.json`); `tauri.conf.json` reads it from there. Leave `Cargo.toml` at 0.0.0.

There is no linter. The Rust code is not rustfmt-formatted, so `cargo fmt` rewrites most files; don't run it.

`src/lib/markdown.ts` holds NUL characters, so git and grep take it for a binary file: use `git diff --text` and `grep -a`.

CI runs the typecheck, vitest and relay tests on pull requests. The Rust tests run only in `rust-builds.yml`, on pushes to `main` or `tauri`, so run them locally before opening a pull request.

### Running the app safely

- Without `MEETINGLY_USER_DATA`, `cargo run` uses the installed app's real profile (settings, meetings, account link).
- Setting it does not isolate everything: transcripts still go to `Documents/Meetingly`, unless the profile has `"keepMeetingsLocal": true`, and macOS and Linux share one keychain entry for the API keys.
- Quit the installed app first. Only one instance runs, so `cargo run` may just bring the installed one forward.
- The relay, account sync and the plan are off unless `IGPT_RELAY_URL` is set; `IGPT_CLOUD_URL` then names another account service. Without it, AI requests go to the profile's `ownKey` endpoint, or are refused in the app when there is none. `IGPT_SMOKE=1` sends one such request.
- The app updates itself only from the feed in `MEETINGLY_UPDATE_URL`.
- `ok: true` in `SMOKE_REPORT` only means both windows showed and the chat holds a message, even an error. The head of `smoke.rs` has every variable of such a run. The usual ones:
  - `IGPT_SMOKE_WAV=<16 kHz 16-bit wav>` is what the session hears: in a stereo file the user on the left, in a mono file only the other side. Without it nothing is transcribed. Read `utterances`, `listenError` and `chat.kind`. The meeting is discarded, and the run takes one screenshot, for which macOS can ask.
  - `IGPT_SMOKE_FINISH=1` finishes the meeting instead and reports it as the page gets it, with `finishMs`, `peopleMs` (until its people were found) and its `sound`. Use a profile with `"keepMeetingsLocal": true`, or the .txt goes to the real `Documents/Meetingly`.
  - `IGPT_SMOKE_EVENT` is a made-up event, and `IGPT_SMOKE_REMEMBER=<name>`, only with `IGPT_SMOKE_FINISH=1`, saves the first voice for the next run. No run reads the real calendar. The voices of a run are sealed with a key that is no secret, so never use a real profile for one: the app could not open them afterwards.
  - `IGPT_SMOKE_LEAVE=menu`, `system` or `wait` leaves in the middle of the meeting: as Quit, as a log out, or for a `kill` from outside. The next start shows what was saved.
  - `IGPT_SMOKE=play` tries the recordings of the stored meetings in the page, muted, and `IGPT_SMOKE=pdf` saves their reports.
- `MEETINGLY_MODEL_DIR` points a throwaway profile at speech models that are already downloaded (over 1 GB). Without models the app downloads them at start (with `IGPT_SMOKE`, when it listens), from Hugging Face first and from the original project's server when that fails.
- `MEETINGLY_MICROPHONES=<file>` takes the place of the programs that use the microphone, one bundle id in each line (`us.zoom.xos`). So the question about a call can be tried without one: it comes 5 seconds after the line, and the one about its end 10 seconds after the line has gone.
- `app/scripts/publish-release.sh`, `app/scripts/publish-rust.sh` and `relay/deploy.sh` write to the live server over ssh.

## Generated files

| File | Source | Regenerate (in `app/`) |
|---|---|---|
| `src-tauri/generated/*` | `shared/{types,cloud,ipc}.ts`, `SUGGEST_PROMPT` | `npx esbuild scripts/export-shared.ts --bundle --platform=node --format=cjs --outfile=/tmp/export-shared.cjs && node /tmp/export-shared.cjs .` |
| `shared/i18n/locales/en.json` | `t("…")` / `tv("…")` calls in TS and Rust, labels in `shared/types.ts` | `node scripts/i18n.mjs extract` |
| `shared/i18n/catalogs.ts` | `locales/*.json` | `node scripts/i18n.mjs build` |
| `README.<lang>.md` | `README.md`, `docs/readme-i18n/` | `python docs/readme_i18n.py build` (repo root) |

`rust-builds.yml` fails when `src-tauri/generated` is out of date, but it does not run on pull requests or for changes only under `app/electron/`, such as `SUGGEST_PROMPT`.

Turkish (`locales/tr.json`) is translated by hand: add new strings there in the same change, with the terms and the apostrophe (’) that the file uses. For the other languages `scripts/i18n_translate.py` needs the AI gateway key, as does `readme_i18n.py translate`; until it runs, new strings show in English.

The texts with which macOS asks for a permission are in `src-tauri/Info.plist` (English) and `src-tauri/infoplist/tr.lproj/InfoPlist.strings`. `tests/usage-texts.test.ts` holds the two together.

## Architecture

### IPC

The interface talks to the app only through `window.api` (`invoke`, `on`, `platform`), typed in `shared/ipc.ts`. In Electron `preload.ts` provides it. In Tauri `src-tauri/src/bridge.js` does: every `invoke` goes through one command, `ipc_invoke` in `lib.rs`, to the `match` in `App::invoke` (`app.rs`), and `on` listens to Tauri events. `src/lib/audio.ts` also checks for Tauri, because Rust captures audio natively and Electron captures it in the page.

Rust does not check channels or payloads against the TypeScript contract.

The toolbar window keeps its middle when its content gets wider or narrower (`fit` in `windows.rs`), so another button can land under a resting pointer. Keep the buttons in place while something runs, also when a line appears below them, and see `src/lib/toolbar.ts` for presses that come too soon.

The question window (`ask`) is not in `KINDS` of `windows.rs`: hiding, showing and restoring the windows leaves it alone. What is for every window, such as the protection in stealth mode, must name it as well. A click on it must leave the program of the call active (`stay_inactive`, with a method of AppKit that is not public), so an answer opens the panel with `show_panel_quietly`. `show_panel` takes the keyboard for what the user asks for, and with `true` not for what the app shows by itself.

What works only on some computers has a word in `Feature` (`shared/types.ts`). `features()` in `app.rs` names those of this one (`app:features`), and the interface hides the controls of all others. Echo and recordings need an Apple chip, the calendar macOS 14 too, noticing calls 14.4, telling people apart 15 and its model, and the picture of a call 15.2.

Channels and events:

- A new invoke channel needs its `InvokeMap` and `INVOKE_CHANNELS` entries in `shared/ipc.ts` and a `match` arm in `app.rs`.
- A new event needs its `EventMap` and `EVENT_CHANNELS` entries and an emit, normally in `wire_events` (`app.rs`).
- Both need a regenerated `shared.json`, or CI fails.

What stands on a page can change between looking and pressing:

- A box in which something is named, merged or deleted calls `guard(box)` (`panel/meant.ts`) as soon as it is there. A press counts only when the thing under it has stood there for a moment. Nothing above such a box may animate its height.
- A box that lies over the page is a `Popover` (`panel/Popover.tsx`). `position: fixed` inside `.glass` is not relative to the window.

What needs the user's attention for a while (nothing saved, a side not heard, a model on its way) is a line in `notices.rs`, one for each `Cause`. The toolbar and the Transcript tab choose which they show (`Notices` in `shared/types.ts`).

A new setting needs:

1. the `Settings` type and `DEFAULT_SETTINGS` in `shared/types.ts`,
2. `CLOUD_SETTING_KEYS` in `shared/cloud.ts` if it syncs to the account (prompts sync separately, in `cloud.rs`),
3. `Settings`, `normalize()` and its `known` list in `settings.rs`,
4. `EDITABLE` in `app.rs`, which drops any other key the interface sends, and the boolean check below it,
5. a regenerated `shared.json`: Rust reads the defaults and the synced keys only from there. A fixed list of values such as `ANSWER_MEMORY_MINUTES` also needs its line in `scripts/export-shared.ts` and `shared.rs`.

A new profile takes the system language for the meeting and for the answers (`load()` in `settings.rs`), whatever `DEFAULT_SETTINGS` says. A saved one keeps its own.

`settings.json` holds only the shortcuts that the user has changed (`keep_chosen_shortcuts` in `settings.rs`), so `DEFAULT_SHORTCUTS` (`shared/types.ts`) is the one place to change a default. It has one set for the Mac (Ctrl+Option) and one for Windows and Linux (Alt+Shift), because Windows takes Ctrl+Alt for AltGr, which types letters. A default that is replaced goes into `RETIRED_DEFAULT_SHORTCUTS` only when a profile of settings version 3 or older can hold it. An empty value turns a shortcut off. The keys are recorded in `panel/Shortcuts.tsx`; meanwhile `shortcuts:pause` takes the global ones away.

A setting that holds a key, such as `privateModel`, stays out of `EDITABLE`: it has its own channels (`private:save`), `settings.view()` leaves the key out, and Electron's `view()` in `electron/services/settings.ts` needs a value for it or the typecheck fails.

### From audio to answer

`App::start` (`app.rs`) builds the services. They don't know about windows: most emit named JSON events (`events.rs`), and `wire_events` forwards those to the windows and to other services. Some links are elsewhere: callbacks passed in `App::start`, and `cloud.rs` subscribes to the settings and meeting stores itself.

1. `audio_capture.rs` produces 16 kHz stereo PCM: left is the microphone ("you"), right is system audio ("them"). On a Mac the other side comes from a tap of our own (`system_tap.rs`), never through cpal, which opens the microphone of an output that has one. On Linux there is no system audio: call audio comes from a "Monitor of …" device chosen as the microphone. The panel starts capture with `audio:start` as soon as the session connects; `session.rs` keeps the sound of the last minute for an engine that is not ready. One thread owns the devices and opens a side again when it is lost or another one is right. The other mixes and fills a missing side with silence, so the time line stays. `echo.rs` takes the other side out of the microphone there, before anybody else hears it (`docs/echo.md`). `CurrentCapture` ties a capture to its session, so that a late event cannot stop the next one's.
2. `session.rs` owns the one recording session and picks the engine. `local_asr.rs` is the default. `deepgram.rs` (through the relay) runs only when the user selected cloud transcription, on the Unlimited plan, without an own key, so never without `IGPT_RELAY_URL`.
   - **The clock of a meeting is the sound that it has heard**, in ms. Pauses are not in it, and it can run ahead of the time of day. `from` and `to` of a segment, the stored sound, the parts of a picture and the voices all go by it. Never place anything by the time of day.
   - The numbers of lines and segments change when a sentence is cut or gets another person. So what points to a sentence of a stored meeting, such as a source or the evidence of a report, is a `Place` (`archive.rs`, `TranscriptPlace` on the page): the segment and its `from`.
3. `local_asr.rs` runs the model in a child process, the same executable started with `--asr-worker`. For most languages (`refine_model_for` in `asr_model.rs`: the model, and the processor or the graphics chip) a second worker rewrites each finished utterance more accurately; `refine_queue.rs` keeps the order within each side and falls back to the live text. Turkish uses Whisper on Macs with an Apple chip, because it needs 10 seconds a sentence on a processor, and Qwen elsewhere. Whisper invents sentences over noise, so Turkish keeps the live text when `keep_refined` (`local_asr.rs`) finds one or when Whisper was guessing. `docs/turkish-speech.md` has the measurements; change the model only with new ones (`--asr-bench`). The live worker gets `GGML_METAL_DEVICES=0` (`worker_command` in `asr/mod.rs`): it runs on the processor, and starting the graphics chip for it can take 16 seconds on a Mac.
   - A new engine in the middle of a session (language, reconnect, Resume, a second model that has just been downloaded) goes through `open_socket`, which first lets the old one finish its sentences and takes over its last words.
   - The live model hears nothing in much of a Turkish conversation. With `Refine::by_sound` (Turkish with Whisper) `asr/speech_gate.rs` therefore decides by the sound where a sentence begins and ends, and the live text only shows what is being said. A sentence can then have no live text (`text` is empty in the worker's `final`): it appears once the second pass has written it, or not at all (`keep_unheard`). Speech that only the live model hears still ends by its words.
   - The other languages end a sentence when the live model's words stop growing (`asr/segmenter.rs`). The test `without_a_gate_every_event_is_the_same` holds the fingerprint of their events; it changes only when that is meant to change.
4. Each `utterance` event goes to `chat.rs` (auto-answer) and `suggestions.rs`. Auto-answer skips the "you" side, which exists only with on-device transcription: Deepgram gets both sides mixed into one channel. Requests carry the transcript of the last `answerMemoryMinutes`, counted back from the last thing heard, or of a longer time when that holds less than 4000 characters (3000 for suggestions; `recent_segments` in `session.rs`), and only the chat messages of the current session.
5. Finish ends the session for chat and suggestions at once and stops the recording. Then it waits, 3 seconds at most, while the engine completes the last sentence with its second pass (`finish_speech`); the state says `finishing`, and only Discard still works (the toolbar's X asks first once something was heard). What the engine has not finished by then is taken as it is. Quit does the same, and a second Finish waits for the first. Then `meetings.rs` stores the meeting, `transcript_files.rs` writes the final .txt on a thread of its own (also every minute while listening), and `finished.rs` begins what follows: the people, the packed sound and the summary (`reports.rs`). When the app quits, that waits for the next start. With `IGPT_RELAY_URL` and a linked account `cloud.rs` uploads the meeting, usually first as "processing" and again with the report. A log out ends the app without `quit`: `save_at_exit` has 4 seconds for it, and nothing in there may wait for a window.

Speech events arrive on a plain thread, where `tokio::spawn` panics. Work started from an event listener uses `tauri::async_runtime::spawn`.

In the "questions" mode auto-answer lets the model decline with `[no-answer]` (`SKIP_TOKEN`), so a check stays invisible until the first words show it is an answer. In "always" mode every utterance is answered. `--chat-sim` measures this against the real model, with the requests that an endpoint of the user gets. `scripts/chat-sim-tr.json` has Turkish scenarios that say for each line whether an answer is expected and, with `who`, who says it ("You", "Them (Ayşe)"). The run names the lines that went wrong: `UPSTREAM_BASE_URL=… UPSTREAM_API_KEY=… SIM_MODEL=… cargo run -- --chat-sim ../scripts/chat-sim-tr.json`.

A prompt names the answer language with the `instruction` of `LANGUAGES` (`shared/types.ts`). For Turkish it also says how to write, behind the ": " after the name; `language_in` in `fit.rs` leaves that part out of a request to a small model. Words that somebody says aloud (answers in a call, practice) also get `aloud`, the rule for spoken language, through `said_aloud()` in `shared.rs`; reports and answers about meetings are read and do not. `missing` has the words for a fact that the user's notes do not have; a prompt gets those of its own language and of no other, because a model copies what is quoted. Headers and JSON keys that the app reads stay English, and each of these prompts says so. After a change of `DEFAULT_SYSTEM_PROMPT` the old text goes into `LEGACY_DEFAULT_SYSTEM_PROMPTS`, or saved profiles keep it.

Measure a change of a prompt again with a real model: `model_tests.rs` asks for reports, mails, questions, suggestions and a practice, and `docs/turkish-model.md` has the commands and the numbers. `scripts/turkish-model/proxy.py` stands in front of the server for a smaller context or less thinking, and `score.py` there counts (`python3 test_score.py` after a change of it or of the lists). Only made-up meetings go there.

### Stored meetings, documents and practice

The interface is in `src/windows/panel/`, its helpers without React in `src/lib/meetings.ts`.

The head of each file has its rules and the reasons. Here is what it is for, and what others must keep to.

| File in `src-tauri/src/` | For |
|---|---|
| `archive.rs`, `search.rs` | the Meetings tab: list, one meeting in numbered lines, word search. The list and the search never send a whole transcript to the interface |
| `search/endings.rs` | which words are forms of one Turkish word (kitap, kitabı). Only for Turkish text; any other matches by the first five letters. `search/word_pairs.rs`, `search/reviewed_pairs.txt` and `search/tests.rs` measure it. A common word that only looks like the form of a shorter one (bugün, bug) goes into `WHOLE_WORDS`. `cargo test --release --lib -- --ignored search_speed --nocapture` must stay under 150 ms |
| `disk.rs` | every write of a file that the user would miss: beside the old one, synced, renamed. `JsonFile` sets an unreadable one aside as `<name>.damaged-<date>`, and the user is told at every start until the line is closed |
| `unfinished.rs` | `unfinished-<id>.json`: the meeting or practice that is going on, written every minute, private ones too. After a crash the next start puts it into the archive (`unfinished: true`) |
| `transcript_files.rs` | the .txt. The meeting has its path and a print of what was written (`text_file`), so a file that the user has changed is never written over, renamed or deleted. macOS holds whoever opens a file in Documents until the user has answered it, so only the thread of these files goes there, and nobody may wait for it. Before a file changes, the archive (or the copy of `unfinished.rs`) knows what comes (`renaming`), and the next start finishes that. So a change of a stored meeting that its text shows needs `text_changes` in the same `update`, and `write_again` after it |
| `private_model.rs` | the second endpoint, for meetings kept on this computer. A job takes its address and key once, with `pin()`, and never falls back to the main endpoint |
| `fit.rs` | estimates tokens, and splits or shortens text for a small context. A report needs a quarter of it for itself (`room_of_source` in `reports.rs`), and half when it is made from notes and the model may think first (`notes`) |
| `meeting_questions.rs` | questions about one or all stored meetings, answered with numbered sources |
| `documents.rs` | the text of PDF, DOCX, TXT and MD files, background for answers. Read in a child process (`--extract-text`), because a damaged PDF can overflow the stack |
| `request_text.rs` | what a request may quote. A mail address goes into no request at all, also not one inside a title or a name (`without_addresses`) |
| `recordings.rs`, `recordings/`, `recording_address.rs` | sound and picture in `recordings/<meeting id>/`, see below |
| `deletion.rs` | a meeting goes with its text file, its recordings and its copy, the record last. Whatever else keeps something of a meeting must be deleted there too |
| `people.rs`, `people_worker.rs`, `who_spoke.rs`, `cut_sentences.rs`, `speakers.rs` | after Finish: who speaks when (a child process, `--people-worker`), sentences cut where the person changes, and the labels. The report waits for it, 5 minutes at most. The files of `PEOPLE_MODEL` belong to exactly the pinned `speakrs` version; measure a change of either again (`docs/turkish-speakers.md`) |
| `saved_people.rs`, `people/remember.rs`, `live_names.rs` | voices that the user has chosen to remember (`people.json`, sealed), and their names during a meeting. A voice print is sensitive personal data: of anybody else it is never written to the disk, and never logged. Whatever changes the people of a stored meeting or the saved voices ends with `settle` (`people/remember.rs`). Whether two names are one saved person is `is_same_person`, never `is_same_name` |
| `calendar.rs`, `calendar/`, `which_event.rs`, `meeting_event.rs` | the events of the Mac's Calendar app, only read, and which one a meeting is for. Only `put` changes `Meeting::event`, because the title and the guess of a name follow it. Whatever else changes the people of a stored meeting ends with `guess` (`meeting_event.rs`). The calendar needs its text in `Info.plist` and its entitlement in `build/entitlements.mac.plist`, or macOS says no without asking. Reminders have only the text, and no entitlement |
| `calls.rs`, `asks.rs` | which program uses the microphone (reading that list needs no permission), and the one question on the screen. A yes comes back as an `Order`, which `carry_out` in `app.rs` does like the toolbar's buttons. `asks/recorded_call.rs` has the rules for which call a session records. A new program needs its bundle ids in `PROGRAMS` and its name in `CALL_PROGRAMS` (`shared/types.ts`) |
| `screen_recorder.rs`, `screen_recorder/`, `film.rs`, `film/join.rs` | the picture of the recorded call, in parts, joined with the sound after the report. Only a certain window is recorded without the choice of macOS (`call_window.rs`): a wrong guess films private chats |
| `evidence.rs`, `owners.rs` | where a point of a report was said, and who does a task. The texts of a report never hold a line number |
| `after_meeting.rs`, `report_pdf.rs`, `mail_draft.rs`, `reminders.rs`, `desktop.rs` | what the user does with a report. The PDF is printed in a child process (`--print-pdf`), because a crash of WebKit would end the app in the middle of a meeting |
| `practice.rs`, `practice_text.rs`, `speech_out.rs` | a spoken practice, stored as a meeting with `kind: "practice"`, which reports, questions about all meetings and everything above from people to reminders leave out |
| `test_server.rs`, `privacy_tests.rs` | tests only: a local AI endpoint that records every request, and the proof that text of a finished private meeting reaches the private model and nothing else |

**No test, and no run by hand without the user, may make macOS ask for a permission**, read the real calendar or reminders, touch the keychain, list windows, open a stream or a mail program, or play sound. What does so stands behind a trait (`Diary`, `Screen`, `Reminders`, `Desktop`, `Microphones`) with a made-up one in the tests. Its code can throw exceptions of Objective-C, which end the whole app, so `careful` (`objc.rs`) stands around it. For the keychain, tests take `Safe::Key`, because `Safe::System` asks it.

A test waits for the thing itself, with `until` (`session.rs`), and not for so many milliseconds: the computers of CI are slower than yours.

**A recording's folder:** `sound.wav` while the meeting goes on, `sound.m4a` afterwards, `picture-<ms>.mp4` for the parts and `meeting.mp4` for the film. Empty files are marks:

- `session.open`: the archive does not have the meeting on the disk yet. Only a folder with this mark is ever deleted without the user.
- `people.open`, `report.open`: these still need the sound. Whatever ends one of them must say `ended(id, stage)`, also when it fails, or the sound stays for ever with recordings switched off and no film is made.
- `people-later.open`: the model of the people was not there yet.

"Show in Finder" leads the user into these folders, so the app deletes only files with names of its own: a new kind of file must be in `is_ours`. The page plays them through `recording://localhost/<id>/sound` or `/video`, which answers only our own windows. The `media-src` of `index.html` allows that address.

### AI requests

`llm.rs` sends the AI requests to the user's own endpoint (`ownKey`); without one it refuses them, or uses the relay when `IGPT_RELAY_URL` is set. Two kinds go another way: the checks when an endpoint is saved, and everything about a finished private meeting or a practice with the privacy switch on, which `private_model.rs` sends with a client of its own. A request may take 90 seconds and is repeated once after a connection or server error; a report may take 10 minutes and is not repeated after a timeout (`policy`). Every request to the private model has the report's limits.

All replies are read in `chat_over` and `vision_over`. `thinking.rs` takes out what a model writes to itself first (`<think>`), also from a stream. `cut` of an `LlmResult` says that the model ran out of room. Whoever keeps such a text says so on the page: a report (`summary.cut`), a mail draft, an answer about meetings. A report that was cut off takes no whole one's place.

The rest of this section is about the relay. The app never picks a hosted model: it sends `X-Meetingly-Task` and the relay chooses (`relay/models.mjs`).

`relay/plans.mjs` holds the budgets and is the source for plan numbers; the table in `relay/README.md` lags behind it. Limits come back as 429 with an error `code`; sign-in and plan refusals use 401, 403 and 503. `llm.rs` words each code for the user, and `chat.rs`, `suggestions.rs` and `reports.rs` also act on some, so installed apps depend on the existing codes. `APP_TOKEN` is in both `shared/relay.ts` and `llm.rs`, and must match the relay's environment.

### Data that must stay compatible

- The Rust app reads the Electron app's profile in place (`settings.json` with `__v`, `meetings.json`, and on Windows the sealed API key). Changes to these formats must keep reading old files.
- "Keep meetings on this computer" (`keepMeetingsLocal`) means no upload and no cloud transcription. During the meeting, answers, suggestions and screen analysis still go to the main AI. After it, only the private model may get its text, for the report, questions and the mail draft; without one there is none of these. The .txt goes to `transcripts/` in the app's own folder instead of Documents.
- A meeting is private if the switch was on at any moment of it. It is stored with `localOnly`, and code that handles stored meetings must check that flag (`is_local_only()`).
- At start `reports.resume_unfinished` repeats the reports that a quit interrupted, but not for a private meeting or a practice: those wait for the button, because nothing of them is sent without the user.
- "You", "Them", "Speaker 2" and "Unknown" are data words in stored meetings and in prompts. They are translated only on the way out: on the page (`speakerText`) and in the .txt (`transcript_files.rs`), which the app never reads back. A model writes "Speaker 2" also in the middle of a sentence: `with_voices` (`owners.rs`) and `withVoices` (`src/lib/meetings.ts`) translate it there, but only for a voice that the meeting has, because it can also be the name of a product.
- `summary.evidence` and `summary.owners` are in step with the lists of the report. Whatever changes those texts must change both or drop them. A report without them is an old one, and the page then says nothing about its sources. The account gets only the texts (`texts_only`).
- `reminded` of a meeting has the places of the tasks that are in the user's reminders. Whatever writes a report anew passes them through `follow` (`reminders.rs`), or a task can be added twice.
- The saved API keys and the account token are never sent back to the interface: it only sees `settings.view()`.
- Change meetings with `meetings.update` on the stored copy, not by saving an older snapshot, because sync and reports write at the same time. The store is locked during `update`, so its closure must not call the store. `import_meeting` in `cloud.rs` is the exception and replaces the whole record.

### The log

People paste lines of `logs/meetingly.log` into bug reports. No line may hold words of a meeting, a question, an answer, a prompt or a document, a file name made from a title, the title of a window or an event, the name or address of a person, or the name of a sound device (it can hold a person's): log counts, folders and kinds. For an `LlmError` use `for_log()`; a server's own words are logged once, by `log_refusal` (`own_key.rs`): only from the known fields of an error, and only when they repeat nothing of the request, however it is written. An error that goes to the page is logged as its length (`log_failure` in `lib.rs`). For JSON that cannot be read log `disk::broken`, because serde's own words quote the value. The two tests `the_log_holds_no_words_of_…` in `privacy_tests.rs` look for the words of a meeting, chat, a report, a question, a document and a practice, also after a crash, in damaged files and when the disk takes nothing.

### Translations

The English text is the key: `t("Start listening")` in TypeScript, `t` / `tv` in Rust. Pass a string literal, or put the text in a `label` or `*_LABELS` entry in `shared/types.ts`; the extractor misses anything else. Prompts sent to the model are not translated.
