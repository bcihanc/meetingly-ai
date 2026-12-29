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
cargo run -- --audio-spike 5 system             # the app's own capture for 5 s (microphone, system or both): peaks and notices. Records. macOS asks for the permission in the name of the terminal, and never for its own Terminal.app, which then hears only silence on the system side
MEETINGLY_MODEL_DIR=<dir> cargo run --release -- --people-bench call.wav   # who speaks when in 16 kHz mono recordings, sentence by sentence; downloads the model (152 MB) into the folder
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
- `ok: true` in `SMOKE_REPORT` only means both windows showed and the chat holds a message, even an error. Transcription runs only with `IGPT_SMOKE_WAV=<16 kHz mono 16-bit wav>`; read `utterances`, `listenError` and `chat.kind`. The run discards the meeting.
- `IGPT_SMOKE_FINISH=1` with a WAV finishes the session at the file's last sample instead and reports the stored `meeting` and how long Finish took (`finishMs`), with its report when the profile has a model for it and that answers within 30 seconds. Use a profile with `"keepMeetingsLocal": true`, or the .txt goes to the real `Documents/Meetingly`.
- `IGPT_SMOKE_REMEMBER=<name>` with `IGPT_SMOKE_FINISH=1` then gives the first person on the other side that name and saves the voice in the profile, so that a second run with the same profile can recognise it (`named` in the report). With `IGPT_SMOKE` the voices are sealed with a fixed key instead of the keychain's, so never use a real profile for it.
- No smoke run reads the user's calendar. `IGPT_SMOKE_EVENT='{"title":"…","guests":[{"name":"…","mail":"…"}]}'` gives it a calendar with that one event, which goes on right now, so that title, text file and guess can be seen in the real app.
- `IGPT_SMOKE_LEAVE=menu`, `system` or `wait` with a WAV leaves the app in the middle of the meeting (macOS): through the menu's Quit, as a log out does, or not at all, for a `kill` from outside. The profile then shows what was saved, and after a `kill` what the next start brings back.
- `IGPT_SMOKE=pdf` saves the report of each stored meeting of the profile as a PDF, without a dialog, in the folder `IGPT_SMOKE_PDF`, and prints `SMOKE_PDF` lines. A change of the layout is looked at there, with a report of several pages: no test sees the printed page. `IGPT_SMOKE_PDF_KILL=<ms>` ends the web view's process so long after the printing has begun, and `IGPT_SMOKE_PDF_WAIT=<ms>` shortens the time limit: each costs PDFs and never the app, so the last line has `"ended": true`.
- `MEETINGLY_MODEL_DIR` points a throwaway profile at speech models that are already downloaded (over 1 GB). Without models the app downloads them at start (with `IGPT_SMOKE`, when it listens), from Hugging Face first and from the original project's server when that fails.
- `MEETINGLY_MICROPHONES=<file>` takes the place of the programs that use the microphone: one bundle id in each line (`us.zoom.xos`), read every 2 seconds. So the question about a call can be tried without one: it comes 5 seconds after the line, and goes 10 seconds after the line has gone.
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

## Architecture

### IPC

The interface talks to the app only through `window.api` (`invoke`, `on`, `platform`), typed in `shared/ipc.ts`. In Electron `preload.ts` provides it. In Tauri `src-tauri/src/bridge.js` does: every `invoke` goes through one command, `ipc_invoke` in `lib.rs`, to the `match` in `App::invoke` (`app.rs`), and `on` listens to Tauri events. `src/lib/audio.ts` also checks for Tauri, because Rust captures audio natively and Electron captures it in the page.

Rust does not check channels or payloads against the TypeScript contract.

The toolbar window keeps its middle when its content gets wider or narrower (`fit` in `windows.rs`), so another button can land under a resting pointer. Keep the buttons in place while something runs, also when a line appears below them, and see `src/lib/toolbar.ts` for presses that come too soon.

The question window (`ask`) is not in `KINDS` of `windows.rs`: hiding, showing and restoring the windows leaves it alone. It never gets the keyboard, exists only while there is a question, and is gone 30 seconds later. What is for every window, such as the protection in stealth mode or the capture of the screen, must name it as well. A click on it must leave the program of the call active: `stay_inactive` sees to that with a method of AppKit that is not public, because the style mask for it works only in a panel that is made with it, and to change the class of tao's window crashes when WebKit takes its observers away. An answer opens the panel with `show_panel_quietly`. `show_panel` takes the keyboard for what the user asks for, and not in the background (`true`), which is for what the app shows by itself, such as an automatic answer.

- A new invoke channel needs its `InvokeMap` and `INVOKE_CHANNELS` entries in `shared/ipc.ts` and a `match` arm in `app.rs`.
- A new event needs its `EventMap` and `EVENT_CHANNELS` entries and an emit, normally in `wire_events` (`app.rs`).
- Both need a regenerated `shared.json`, or CI fails.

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

1. `audio_capture.rs` produces 16 kHz stereo PCM: left is the microphone ("you"), right is system audio ("them"). On a Mac the other side comes from a tap of our own on everything the computer plays (`system_tap.rs`), never through cpal: cpal opens the microphone of an output that has one, as most headsets on a cable do. On Linux there is no system audio (cpal would open the default microphone for it): call audio comes from a "Monitor of …" device chosen as the microphone. The panel starts capture with `audio:start` as soon as the session connects; `session.rs` keeps the sound of the last minute for an engine that is not ready. One thread owns the devices, looks at the defaults every second and opens a side again when its device is lost or another one is right; the other mixes, and fills a missing side with silence, so the time line stays. `CurrentCapture` ties a capture to its session, so that a late event cannot stop the next one's.
2. `session.rs` owns the one recording session and picks the engine. `local_asr.rs` is the default. `deepgram.rs` (through the relay) runs only when the user selected cloud transcription, on the Unlimited plan, without an own key, so never without `IGPT_RELAY_URL`.
3. `local_asr.rs` runs the model in a child process, the same executable started with `--asr-worker`. For most languages (`refine_model_for` in `asr_model.rs`: the model, and the processor or the graphics chip) a second worker rewrites each finished utterance more accurately; `refine_queue.rs` keeps the order within each side and falls back to the live text. Turkish uses Whisper on Macs with an Apple chip, because it needs 10 seconds a sentence on a processor, and Qwen elsewhere. Whisper invents sentences over noise, so Turkish keeps the live text when `keep_refined` (`local_asr.rs`) finds one or when Whisper was guessing. `docs/turkish-speech.md` has the measurements; change the model only with new ones (`--asr-bench`). The live worker gets `GGML_METAL_DEVICES=0` (`worker_command` in `asr/mod.rs`): it runs on the processor, and starting the graphics chip for it can take 16 seconds on a Mac.
   - A new engine in the middle of a session (language, reconnect, Resume, a second model that has just been downloaded) goes through `open_socket`, which first lets the old one finish its sentences and takes over its last words.
   - The live model hears nothing in much of a Turkish conversation. With `Refine::by_sound` (Turkish with Whisper) `asr/speech_gate.rs` therefore decides by the sound where a sentence begins and ends, and the live text only shows what is being said. A sentence can then have no live text (`text` is empty in the worker's `final`): it appears once the second pass has written it, or not at all (`keep_unheard`). Speech that only the live model hears still ends by its words.
   - The other languages end a sentence when the live model's words stop growing (`asr/segmenter.rs`). The test `without_a_gate_every_event_is_the_same` holds the fingerprint of their events; it changes only when that is meant to change.
4. Each `utterance` event goes to `chat.rs` (auto-answer) and `suggestions.rs`. Auto-answer skips the "you" side, which exists only with on-device transcription: Deepgram gets both sides mixed into one channel. Requests carry the transcript of the last `answerMemoryMinutes`, counted back from the last thing heard, or of a longer time when that holds less than 4000 characters (3000 for suggestions; `recent_segments` in `session.rs`), and only the chat messages of the current session.
5. Finish ends the session for chat and suggestions at once and stops the recording. Then it waits, 3 seconds at most, while the engine completes the last sentence with its second pass (`finish_speech`); the state says `finishing`, and only Discard still works (the toolbar's X asks first once something was heard). What the engine has not finished by then is taken as it is. Quit does the same, and a second Finish waits for the first. Then `meetings.rs` stores the meeting, `transcript_files.rs` writes the final .txt (also saved every minute while listening), and `reports.rs` writes the summary in the background. With `IGPT_RELAY_URL` and a linked account `cloud.rs` uploads the meeting, usually first as "processing" and again with the report. A log out ends the app without `quit`: `save_at_exit` has 4 seconds for it, and nothing in there may wait for a window.

Speech events arrive on a plain thread, where `tokio::spawn` panics. Work started from an event listener uses `tauri::async_runtime::spawn`.

In the "questions" mode auto-answer lets the model decline with `[no-answer]` (`SKIP_TOKEN`), so a check stays invisible until the first words show it is an answer. In "always" mode every utterance is answered. `--chat-sim` measures this against the real model. `scripts/chat-sim-tr.json` has Turkish scenarios that say for each line whether an answer is expected, and the run names the lines that went wrong: `UPSTREAM_BASE_URL=… UPSTREAM_API_KEY=… SIM_MODEL=… cargo run -- --chat-sim ../scripts/chat-sim-tr.json`.

A prompt names the answer language with the `instruction` of `LANGUAGES` (`shared/types.ts`). For Turkish it also says how to write, behind the ": " after the name; `language_in` in `fit.rs` leaves that part out of a request to a small model. Words that somebody says aloud (answers in a call, practice) also get `aloud`, the rule for spoken language, through `said_aloud()` in `shared.rs`; reports and answers about meetings are read and do not. Headers and JSON keys that the app reads stay English, and each of these prompts says so. After a change of `DEFAULT_SYSTEM_PROMPT` the old text goes into `LEGACY_DEFAULT_SYSTEM_PROMPTS`, or saved profiles keep it.

### Stored meetings, documents and practice

The interface is in `src/windows/panel/`, its helpers without React in `src/lib/meetings.ts`.

| File in `src-tauri/src/` | For |
|---|---|
| `archive.rs`, `search.rs` | the Meetings tab: list, one meeting in numbered lines, word search. The list and the search never send a whole transcript to the interface |
| `search/endings.rs` | which words are forms of one Turkish word (kitap, kitabı). It is used for Turkish text only: a transcript has the meeting's language, a title and a report the report's, a document the answer language. Any other text matches by the first five letters. `search/word_pairs.rs` and `search/reviewed_pairs.txt` have the pairs it is measured with, and `search/tests.rs` the counts, so a change of the rule shows there. A common word that only looks like the form of a shorter one (bugün, bug) goes into `WHOLE_WORDS`. The search marks what it found, and the page only shows the marks. `cargo test --release --lib -- --ignored search_speed --nocapture` must stay under 150 ms |
| `disk.rs` | every write of a file that the user would miss: beside the old one, synced, renamed. `JsonFile` is one store's file: it knows what is not on the disk yet (tried again every minute), and sets an unreadable one aside as `<name>.damaged-<date>`. The user is told at every start until the line is closed (`damaged-seen.json`) |
| `unfinished.rs` | `unfinished-<id>.json`: the meeting or practice that is going on, written every minute, private ones too. It goes when the archive has the meeting on the disk. The next start after a crash puts it into the archive (`unfinished: true` on the meeting) |
| `private_model.rs` | the second endpoint, for meetings kept on this computer. A job takes its address and key once, with `pin()`, and never falls back to the main endpoint |
| `fit.rs` | estimates tokens, and splits or shortens text for a small context |
| `meeting_questions.rs` | questions about one or all stored meetings, answered with numbered sources |
| `evidence.rs`, `evidence/` | where the points of a report were said. The request for a report has numbered lines, the model ends each point with `[12]`, and these marks become places in the recording (`Proof`). Whether the words of a decision, a task or a next step are heard there is checked by the words alone, on this computer, and only when the report is in the meeting's language. It rather misses a wrong place than doubts a right one. `evidence/pairs.rs` has the Turkish pairs it is measured with and `evidence/tests.rs` the counts, so a change of the rule shows there |
| `owners.rs` | who does a task of a report. The task keeps its "Ayşe: ", and "You" or "Speaker 2" before it is a data word that the page and the search translate |
| `after_meeting.rs`, `desktop.rs` | what the user does with a report on a Mac with an Apple chip: a PDF, a mail draft, tasks for the Reminders app. A practice has none of it. The mail program, the clipboard and the save dialog are behind the trait `Desktop`, and the tests have a made-up one: none may open, copy or ask for real |
| `report_pdf.rs`, `report_pdf/` | the PDF: HTML of our own with every text escaped, printed by a web view that nobody sees, without scripts and without the net, in a child process (`--print-pdf`): when macOS ends the web view's own process while it is printed, WebKit crashes the process that prints, and nothing can catch that. WebKit knows neither page numbers nor `break-after: avoid`: `page_numbers.rs` writes the numbers into the finished file, and a trick in `STYLE` keeps a heading with its text. In the system's own font the letters i of a Turkish text cannot be copied out of the PDF, so it is Helvetica Neue |
| `mail_draft.rs` | the mail about a meeting. `ReportGenerator::writer` picks the model, so a private meeting gets the private one. The request has the texts of the report, without the promises that have no source, and never the transcript or an address. `recipients` is the one place that knows the guests. Outlook cuts a link off at about 2000 characters: over 1800 the text goes onto the clipboard as well, and over 8000 only there. The page holds the draft and the app stores none |
| `reminders.rs`, `reminders/` | the tasks in the list "Meetingly" of the Reminders app, through the trait `Reminders`, with a made-up one in the tests: none may use the real store. Only a press asks for the permission. macOS has the text for it in `Info.plist` and knows no entitlement for reminders |
| `documents.rs` | the text of PDF, DOCX, TXT and MD files, kept in `documents.json` as background for answers. A file is read in a child process (`--extract-text`), because a damaged PDF can overflow the stack |
| `people_worker.rs` | who speaks when on the other side, and a voice print for each voice: a child process (`--people-worker`) with the framing of `asr/mod.rs`, only on Apple chips with macOS 15. A voice print never goes into a log line or a file. A crash is an error for that one sound. The files of `PEOPLE_MODEL` (`asr_model.rs`) belong to exactly the pinned `speakrs` version, and a change of either is measured again (`docs/turkish-speakers.md`) |
| `saved_people.rs`, `people/remember.rs`, `live_names.rs` | the people whose voices the user has chosen to remember: sealed in `people.json`, never overwritten when it cannot be opened, and gone without a copy once forgotten. The print of anybody else is compared and dropped, and none may get into a file, a request or a log line (`privacy_tests.rs`). A saved person has one print for each meeting, the ten newest, with the model that made it: so no meeting counts twice, and one can be taken off again. `settle` (`people/remember.rs`) keeps voices and meetings together, for example that a print stays only while somebody in its meeting is certainly that person: whatever changes the people of a stored meeting or the saved voices ends with it. A name after a meeting is a guess, and only what the user confirms adds a print. Whether two names are one saved person is `is_same_person` (`saved_people.rs`), never `is_same_name`. During a meeting `live_names.rs` compares single sentences with a worker of its own; nothing waits for it, and its names go with the end of the session. The engine hands on the sound for it (`SocketEvent::Voice`) only when somebody is saved. Tests take `Safe::Key`, because `Safe::System` asks the keychain. The limits are measured in `docs/turkish-speakers.md` |
| `calendar.rs`, `calendar/` | the events of the Mac's Calendar app, read and never changed, on Apple chips with macOS 14. The rest of the app sees only the trait `Diary`, and the tests have a made-up one: none may read a real calendar. Only `connect` asks for the permission. EventKit throws exceptions of Objective-C, which end the whole app, so `careful` (`calendar/event_kit.rs`) stands around everything that reads. Two files must allow that: `Info.plist` has the text, and `build/entitlements.mac.plist` the entitlement, without which macOS says no and shows the user nothing |
| `which_event.rs`, `meeting_event.rs` | the event that a meeting is for. `which_event.rs` finds it beside the start of a meeting, which never waits for the calendar, asks again when that does not answer in time, and does what the user says about it on the stored one. The text file then gets the new title in its name as well, as long as it is as the app wrote it. The meeting on the disk knows both names before the file moves (`renaming` in its `textFile`), and the next start finishes what a crash or the disk has stopped. `meeting_event.rs` is what the meeting has of it, and only `put` there changes `Meeting::event`, because the title and a guessed name follow it. Whatever changes the people of a stored meeting ends with `guess`: the name of the only guest stands on somebody only while they are the only person. While the event has a title, that is the meeting's: `title_without_it` is what the report or the first words would call it, and what the account gets. An invitation says who was asked to come and not who came, so only the report's request gets the names (`for_the_report`), with a sentence that says so, and a mail address goes into no request at all, also not one inside a title (`without_addresses` in `request_text.rs`). Somebody whose name the user has refused or taken away (`refused`) gets none by themselves any more. `calendarConnected` in the settings remembers that the calendar was connected, so that a lost permission can be told from one that nobody has given |
| `calls.rs`, `calls/core_audio.rs` | which program is in a call: Core Audio's list of the programs that use the microphone, on Apple chips with macOS 14.4. It is only read, so macOS asks for no permission. A new program needs its bundle ids in `PROGRAMS` and its name in `CALL_PROGRAMS` (`shared/types.ts`), and a test holds the two together |
| `asks.rs` | the one question on the screen: a call has begun, the recorded one has ended, or an event with a link begins. It decides nothing by itself: a yes comes back as an `Order`, which `carry_out` in `app.rs` does like the toolbar's buttons. Every meeting begins in `App::listen`, also from the Listen button and the shortcut. Only the end of the call that the session records is asked about, and the rules for which one that is stand at the head of `asks/recorded_call.rs`. A call that begins during a session and is not its own waits (`waiting`) and is asked about afterwards. The picture of a meeting follows that call too (`InCall`, `Session::shown`), so during a meeting the same rules run also when `noticeCalls` is off, only without questions. A call that the session takes because nobody has answered has no picture: it can be a private one after the meeting |
| `screen_recorder.rs`, `screen_recorder/screen_capture_kit.rs` | the picture of a call: when a part of it begins and ends, and what the user is told, on Apple chips with macOS 15.2. A press wants the picture of this meeting, as the setting does of every one (`Wish`): it stops with the call of the session or with that call's window, and comes back by itself when the call goes on, but only with a certain window. It waits for that as long as the call lasts, because Zoom puts its window away while the screen is shared. The choice of macOS comes by itself once in a meeting at most. The picture is "on" only once a first one is written. When none comes, the log says what macOS has sent, as numbers and kinds. The rest of the app sees only the trait `Screen`, and the tests have a made-up one: none may list the windows, show the choice of macOS or start a stream, because macOS asks the user then |
| `screen_recorder/call_window.rs` | which window has the call. Only a certain one is recorded without asking: a title that is the call window's own (Zoom's, byte for byte, or "Meet - abc-defg-hij" in a browser), or the only large window of FaceTime, those off the screen counted. In all other programs the only window can be the one with the chats, also in Zoom ("Zoom Workplace"), and pages of Teams and Zoom have the same titles for chats and calls. A word such as "meeting" or "arama" in a title proves nothing. In every other case the user chooses. No title may come into the log |
| `film.rs`, `film/join.rs`, `recordings/pictures.rs` | the files of that picture. Each part is written with the clock of the meeting (`heard` in `session.rs`), so picture and sound need no matching afterwards, and has black where nothing was recorded. `meeting.mp4` is made of the parts and the sound without encoding again, once the people and the report no longer need the sound: only then is it clear whether the sound stays. The film gets its name in the last step, so beside `meeting.mp4` a part is only a leftover and never joined. After three failures the parts stay as they are. The user is led into these folders by "Show in Finder", so only files with the app's own names are deleted there (`is_ours` in `recordings.rs`): a new kind of file must be in that list |
| `practice.rs`, `practice_text.rs`, `speech_out.rs` | a spoken practice: the conversation, its prompts and parsing, the system's voice. It is stored as a meeting with `kind: "practice"`, which reports and questions about all meetings leave out |
| `test_server.rs`, `privacy_tests.rs` | tests only: a local AI endpoint that records every request, and the proof that text of a finished private meeting reaches the private model and nothing else |

### AI requests

`llm.rs` sends the AI requests to the user's own endpoint (`ownKey`); without one it refuses them, or uses the relay when `IGPT_RELAY_URL` is set. Two kinds go another way: the checks when an endpoint is saved, and everything about a finished private meeting or a practice with the privacy switch on, which `private_model.rs` sends with a client of its own. A request may take 90 seconds and is repeated once after a connection or server error; a report may take 10 minutes and is not repeated after a timeout (`policy`). Every request to the private model has the report's limits.

The rest of this section is about the relay. The app never picks a hosted model: it sends `X-Meetingly-Task` and the relay chooses (`relay/models.mjs`).

`relay/plans.mjs` holds the budgets and is the source for plan numbers; the table in `relay/README.md` lags behind it. Limits come back as 429 with an error `code`; sign-in and plan refusals use 401, 403 and 503. `llm.rs` words each code for the user, and `chat.rs`, `suggestions.rs` and `reports.rs` also act on some, so installed apps depend on the existing codes. `APP_TOKEN` is in both `shared/relay.ts` and `llm.rs`, and must match the relay's environment.

### Data that must stay compatible

- The Rust app reads the Electron app's profile in place (`settings.json` with `__v`, `meetings.json`, and on Windows the sealed API key). Changes to these formats must keep reading old files.
- "Keep meetings on this computer" (`keepMeetingsLocal`) means no upload and no cloud transcription. During the meeting, answers, suggestions and screen analysis still go to the main AI. After it, only the private model may get its text, for the report and for questions; without one there is no report. The .txt goes to `transcripts/` in the app's own folder instead of Documents.
- A meeting is private if the switch was on at any moment of it. It is stored with `localOnly`, and code that handles stored meetings must check that flag (`is_local_only()`).
- At start `reports.resume_unfinished` repeats the reports that a quit interrupted, but not for a private meeting or a practice: those wait for the button, because nothing of them is sent without the user.
- "You", "Them", "Speaker 2" and "Unknown" are data words in stored meetings and in prompts. They are translated only on the way out: on the page (`speakerText`) and in the .txt (`transcript_files.rs`), which the app never reads back.
- `summary.evidence` and `summary.owners` are in step with the lists of the report. Whatever changes those texts must change both or drop them. A report without them is an old one, and the page then says nothing about its sources. The account gets only the texts (`texts_only`).
- `reminded` of a meeting has the places of the tasks that are in the user's reminders. Whatever writes a report anew passes them through `follow` (`reminders.rs`), or a task can be added twice.
- What points to a sentence of a stored meeting is a `Place` (`archive.rs`), never a line or segment number alone: both change when people are found.
- The saved API keys and the account token are never sent back to the interface: it only sees `settings.view()`.
- Change meetings with `meetings.update` on the stored copy, not by saving an older snapshot, because sync and reports write at the same time. The store is locked during `update`, so its closure must not call the store. `import_meeting` in `cloud.rs` is the exception and replaces the whole record.

### The log

People paste lines of `logs/meetingly.log` into bug reports. No line may hold words of a meeting, a question, an answer, a prompt or a document, a file name made from a title, the title of a window, or the name of a sound device (it can hold a person's): log counts, folders and kinds. For an `LlmError` use `for_log()`; a server's own words are logged once, by `log_refusal` (`own_key.rs`): only from the known fields of an error, and only when they repeat nothing of the request, however it is written. An error that goes to the page is logged as its length (`log_failure` in `lib.rs`). For JSON that cannot be read log `disk::broken`, because serde's own words quote the value. The two tests `the_log_holds_no_words_of_…` in `privacy_tests.rs` look for the words of a meeting, chat, a report, a question, a document and a practice, also after a crash, in damaged files and when the disk takes nothing.

### Translations

The English text is the key: `t("Start listening")` in TypeScript, `t` / `tv` in Rust. Pass a string literal, or put the text in a `label` or `*_LABELS` entry in `shared/types.ts`; the extractor misses anything else. Prompts sent to the model are not translated.
