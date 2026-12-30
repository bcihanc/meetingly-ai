---
title: People, calendar and recordings, implementation plan
created: 2026-12-29
updated: 2026-12-30
---

# People, calendar and recordings: Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Say who spoke, take title and guests from the calendar, offer to record a call, keep sound and picture, show where each point of a report comes from, and hand the result on as PDF, mail draft or reminders.

**Architecture:** One clock, the samples a session has heard, ties transcript, sound, picture and people together. Everything of macOS sits behind a small trait in a module of its own, so the logic is tested with made-up devices and no test asks for a permission. The people model runs in a child process like the speech model.

**Tech Stack:** Rust (Tauri 2, tokio), React and TypeScript, vitest. New crates: `sonora` 0.3; on macOS `objc2-event-kit`, `objc2-screen-capture-kit`, `objc2-av-foundation` and what they need, all 0.3; on Apple chips `speakrs` 0.8.1 with `default-features = false, features = ["coreml"]`. `/usr/bin/afconvert` of macOS converts sound.

**Spec:** `docs/superpowers/specs/2026-12-29-people-calendar-recording-design.md`. Read it together with `CLAUDE.md`.

## Global Constraints

- Work on branch `feat/people-calendar-recording`. Do not push.
- `app/AUDIT-2026-10.md` and `relay/README.md` hold the user's own uncommitted edits. Never stage them: commit by path.
- No change of `relay/` or of what `app/electron/` does. Allowed there: values that keep the typecheck passing.
- Never open the source of the Parrot project (GPL-3.0). What to take from it stands in the spec.
- **Nothing may ask macOS for a permission, record the microphone, listen to the system, play aloud or read the user's calendar, in a test or by hand.** That rules out running `requestFullAccess…`, `SCShareableContent`, `AudioHardwareCreateProcessTap`, `afplay` and `say` without `-o`. Code that calls them is compiled, read against Apple's documentation, and listed under "Not tested".
- No real AI request. Tests use `test_server.rs`. Every run of the app sets `MEETINGLY_USER_DATA=$(mktemp -d)` with `"keepMeetingsLocal": true` in it.
- macOS on Apple chips only. Elsewhere the new channels answer as if nothing were there, and the interface hides what `app:features` does not name.
- The log never holds spoken words, names, titles, guests, mail addresses, window titles or device names.
- Never run `cargo fmt`. New interface text is a literal inside `t("…")` or `tv("…")`, and its Turkish is added by hand to `tr.json` in the same commit, with the terms and the apostrophe (’) of that file.
- After a change in `app/shared/`, regenerate `src-tauri/generated` (command in `CLAUDE.md`) and commit it along.
- Tests take their folders from `crate::test_dir::test_dir`.
- Values from the spec: similarity 0.65 after the meeting, 0.55 with a lead of 0.1 live; a person needs 60 percent of a sentence; the report waits for the people, 5 minutes at most; AAC at 48 kbit/s; names up to 60 characters without line breaks and colons; events that began or begin within 10 minutes; a call after 5 s, over after 10 s; the question goes away after 30 s; picture 10 per second and at most 1920 wide.

**Gate** (last step of every task). Run these three at the same time, and all must pass:

```bash
cd app && npm run typecheck
cd app && npm test
cd app/src-tauri && cargo test --lib
```

**Interface check** (tasks 4, 8, 9, 10, 11, 12, 13): `cd app && npx vite --config vite.mock.config.mts`, open `http://localhost:5177/#/chat` in ego-browser, in Turkish and also at 380 px, use the changed part, and confirm that the console has no errors.

## Review Focus

1. The user pauses, resumes, changes the language or loses the engine in the middle. Every line still plays the sound it was said with (Task 2).
2. The Mac runs out of space, or the app is killed, during a meeting. The transcript is complete and the sound is there up to the last second (Task 3).
3. A meeting from before this round, or one without sound, people or event. It opens, searches, is questioned and gets a report as today (Tasks 4, 6, 12).
4. Two similar voices, or one voice heard as two. The user can mend it, and no report states a wrong name without a question for it (Tasks 6, 8).
5. Two events at the same time, an event all day, or an answer to the question window after the call has ended. No wrong title, and no recording that begins late by itself (Tasks 9, 10).

## File Map

| File in `app/src-tauri/src/` | Responsibility |
|---|---|
| `echo.rs` | The other side taken out of the microphone |
| `recordings.rs` | Files of a meeting's sound and picture: writing, converting, serving, deleting |
| `people_worker.rs` | Child process with the people model |
| `people.rs` | Who spoke: from the worker's result to the stored meeting, names, labels |
| `saved_people.rs` | `people.json`, sealed, and the comparison of voices |
| `calendar.rs` | Events of the Mac's calendar, and which one a meeting is |
| `calls.rs` | Which program is in a call |
| `asks.rs` | The one question that is on the screen: a call, its end, an event |
| `screen_recorder.rs` | The call's window as video parts, and joining them with the sound |
| `evidence.rs` | Line numbers in a report: reading and checking them |
| `mail_draft.rs`, `reminders.rs`, `report_pdf.rs` | What leaves the app after a meeting |

In `app/src/windows/`: `AskWindow.tsx`; in `panel/`: `Player.tsx`, `People.tsx`, `SavedPeople.tsx`, `CalendarSettings.tsx`, `AfterMeeting.tsx`. Helpers without React go to `app/src/lib/`, with tests.

---

### Task 1: Echo

**Files:** Create `echo.rs`, `app/scripts/turkish-speech/echo.py`, `docs/echo.md`. Modify `audio_capture.rs` (`mix`), `settings.rs`, `app.rs`, `lib.rs`, `shared/types.ts`, `PanelWindow.tsx`.

**Interfaces:**
- Produces: `EchoRemover::new()`, `EchoRemover::clean(&mut self, microphone: &mut [f32], other: &[f32])` for blocks of a multiple of 160 samples at 16 kHz; setting `removeEcho: boolean`, default true, not synced; invoke `app:features: () => Feature[]`, where `type Feature = "echo" | "recordings" | "people" | "calendar" | "calls" | "screen"`; each later task adds its own word.

- [ ] **Step 1:** Tests in `echo.rs` with made-up signals (noise shaped like syllables, a room of delayed copies, both from a fixed seed):
  - `the_other_side_alone_is_gone`: after 5 s at least 25 dB less, for delays of 30, 120 and 250 ms.
  - `the_users_own_voice_stays`: while nobody else speaks, the level changes by less than 1 dB.
  - `a_reference_that_comes_late_is_survived`: the other side arrives 60 ms after its echo. If this fails, the mixer holds the microphone back by as much as it needs, once, at the opening of the side.
  - `a_silent_other_side_changes_nothing`, `both_sides_keep_their_length`.
- [ ] **Step 2:** Tests in `audio_capture.rs`: the remover runs only with both sides captured and the setting on; turning it off works in the middle of a capture; a side that is opened again starts a new remover.
- [ ] **Step 3:** Implement with `sonora` (echo canceller only: no noise suppression, no gain). On an error the block goes on as it came, and the log says so once.
- [ ] **Step 4:** Developer command `--clean-echo <in.wav> <out.wav>` (stereo in, left the microphone). `echo.py` builds from Real-TurnTurk (six calls, each side recorded apart) the microphone of one person with the other through a simulated room, and measures with `--asr-bench` and `asr_wer.py`, with and without the remover: foreign words under "You" per 100 words of the other side, and the word errors of the user's own speech, also while both speak. Models go to `$TMPDIR/meetingly-models` (`MEETINGLY_MODEL_DIR`), with the files and checksums of `asr_model.rs`.
- [ ] **Step 5:** Write the numbers into `docs/echo.md`. Own errors must rise by less than 1 point. If less than 90 percent of the foreign words are gone, add the second guard of the spec, measure again, and write down what is left.
- [ ] **Step 6:** The switch in Settings: "Remove the other side’s voice from my microphone", with "For calls without headphones." below. Gate, commit.

### Task 2: One clock

**Files:** Modify `asr/segmenter.rs`, `asr/speech_gate.rs`, `asr/mod.rs`, `transcription.rs`, `refine_queue.rs`, `local_asr.rs`, `session.rs`, `meetings.rs`, `shared/types.ts`.

**Interfaces:**
- Produces: `Event::Final { from_ms: u64, to_ms: u64, .. }` since the worker's first sample; the same in the worker's `final` line as `from`, `to`, in `FinalText` and `TranscriptEvent`; `Segment { from: Option<f64>, to: Option<f64> }` in ms of the session's clock (left out of the JSON when missing); `SessionDeps::on_sound: Option<Arc<dyn Fn(&str, &[u8]) + Send + Sync>>`, called with the meeting's id and exactly the sound that moves the clock, never in a practice.

- [ ] **Step 1:** Tests in `segmenter.rs`: with and without a gate, `from` and `to` lie within 200 ms of where made-up speech begins and ends, also after 30 s of silence and after a cut at 28 s. `without_a_gate_every_event_is_the_same` keeps its fingerprint.
- [ ] **Step 2:** Tests in `session.rs` with `FakeSocket`:
  - `a_line_knows_where_in_the_sound_it_is`: after 10 s of sound an engine reports 2000 to 3500, the segment has 2000 and 3500.
  - `a_new_engine_goes_on_at_the_clock`: lost at 20 s, the next one reports 1000 to 2000, the segment has 21000 and 22000.
  - `sound_that_waited_for_the_engine_counts_from_where_it_was_heard`, also when `MAX_EARLY_BYTES` threw some away.
  - `a_pause_is_not_on_the_clock`: 10 s, pause with 5 s of capture, 10 s; `on_sound` got 20 s in all.
  - `a_practice_hands_on_no_sound`.
- [ ] **Step 3:** Implement. The session counts samples in `send_audio` under its lock; each engine remembers the clock of the first sample that it was given.
- [ ] **Step 4:** An old `meetings.json` without the fields reads and writes back unchanged. Gate, commit.

### Task 3: The sound is kept

**Files:** Create `recordings.rs`. Modify `session.rs`, `app.rs`, `reports.rs` (an event when a report has ended), `settings.rs`, `unfinished.rs`, `notices.rs`, `shared/types.ts`.

**Interfaces:**
- Consumes: `on_sound` (Task 2).
- Produces: `Recordings::new(dir)` with `sound(&self, id, pcm16)`, `close(&self, id)`, `async pack(&self, id) -> Result<(), String>` (WAV to `sound.m4a`), `async other_side(&self, id) -> Result<Vec<f32>, String>` (right channel at 16 kHz from whichever file is there), `files(&self, id) -> Files { sound: Option<PathBuf>, video: Option<PathBuf> }`, `delete(&self, id, What::Picture | What::All)`, `bytes(&self) -> u64`, `tidy(&self, &MeetingStore)`; setting `keepRecordings: boolean`, default true, not synced; feature `recordings`; `ended(&self, id, Stage::People | Stage::Report)`, after both of which the sound goes when the setting is off. Until Task 6 the app reports `Stage::People` at once.

- [ ] **Step 1:** Tests: sound of 3 s gives a file whose length is 3 s; a file that was cut off by a kill (no `close`) is read up to its last whole second; `pack` keeps the length within 100 ms, both channels stay apart, and the WAV file is gone after it and only then; a discarded session leaves no folder; `tidy` packs what a crash left and deletes folders without a meeting; folder and files are readable by the user only; a write that fails sets `Cause::Storage` once, stops the sound and leaves the transcript alone; an id with `/` or `..` is refused.
- [ ] **Step 2:** Tests for `keepRecordings` off: the sound is there until people (Task 6) and report have ended, whatever their result, also for a meeting without endpoint and a private one without private model, and is gone then.
- [ ] **Step 3:** Implement. Writes go through one thread, so that a slow disk never holds up the capture. `pack` runs `/usr/bin/afconvert -f m4af -d aac -b 48000` and checks the length before it deletes.
- [ ] **Step 4:** `finish` closes the file before the meeting is stored. A practice keeps nothing. A smoke run is a session like any other: with `IGPT_SMOKE_FINISH` its sound stays, and a discarded one leaves nothing. Gate, commit.

### Task 4: Listening and deleting

**Files:** Modify `recordings.rs`, `app.rs`, `lib.rs`, `archive.rs`, `transcript_files.rs`, `meetings.rs`, `shared/ipc.ts`, `shared/types.ts`, `scripts/mock-api.js`, `MeetingView.tsx`, `MeetingsTab.tsx`, `PanelWindow.tsx`. Create `Player.tsx`, `src/lib/player.ts` with tests.

**Interfaces:**
- Produces: address `recording://localhost/<meeting id>/sound` and `/video` with byte ranges, for the app's own windows only; `Line { n, seg, last_seg, label, text, at, from }`, where `seg` and `last_seg` are places in `Meeting::transcript` that never change; `MeetingView.recording: { sound: boolean, video: boolean, bytes: number } | null`; invokes `meetings:delete (id)`, `meetings:delete-recording (id, "picture" | "all")`, `recordings:size () => number`, `recordings:delete-all ()`; `Meeting::text_file: Option<TextFile { path, print }>`.
- `playedLine(lines, seconds): number | null` in `player.ts`: the line that is heard now.

- [ ] **Step 1:** Tests for the address: a range gives 206 with the right bytes, a file outside `recordings/` and an unknown id give 404, a page that is not the app's gets nothing.
- [ ] **Step 2:** Tests for deleting: a meeting goes with its recordings and its text file; one whose text file the user has edited keeps that file, and the answer says so; an older private meeting's file in `transcripts/` is found by `transcript_file_name` and deleted; the running session and a meeting whose report is being written cannot be deleted; the question conversation forgets a deleted meeting.
- [ ] **Step 3:** Tests for `playedLine`: between two lines the earlier one, before the first none, lines without times are left out.
- [ ] **Step 4:** Interface: a player under the title (play, position, 1x to 2x); a click on a line plays from its `from`; the heard line is marked and stays in view unless the user scrolls. "Delete…" with "Picture only", "Sound and picture", "Whole meeting", each with one question that names what goes. Settings: "Recordings take {size}" and "Delete all recordings". The words that the user selects for copying are not a click.
- [ ] **Step 5:** Interface check, gate, commit.

### Task 5: Who spoke: model and measurement

**Files:** Create `people_worker.rs`, `docs/turkish-speakers.md`, `app/scripts/turkish-speech/speakers.py`. Modify `asr_model.rs` (a set of files), `lib.rs`, `Cargo.toml`, the licence list of the app.

**Interfaces:**
- Consumes: the throwaway scripts in `.superpowers/sdd/2026-12-29-people-calendar-recording/spike/`.
- Produces: `PEOPLE_MODEL`, a set of files at one fixed revision of `avencera/speakrs-models`, only those the Core ML mode needs, each with size and SHA-256; `trait Ear { async fn people(&self, sound: Vec<f32>) -> Result<Voices, String>; async fn print(&self, sound: Vec<f32>) -> Result<Vec<f32>, String>; }` with `Voices { turns: Vec<Turn { from: f64, to: f64, voice: usize }>, prints: Vec<Vec<f32>> }` in ms, prints of length 1; `PeopleWorker: Ear`, the same executable with `--people-worker`, started when needed and stopped after 60 s without work.

- [ ] **Step 1:** Tests with a made-up engine behind the worker's frames: a crash in the middle gives an error and the next call starts a new worker; sound shorter than 10 s is repeated until it fills 10 s, never filled with silence; empty sound is an error; no print is written to log or disk.
- [ ] **Step 2:** Implement the worker and the download (a progress line like that of the second speech model). Missing models or an Intel Mac: feature `people` is absent.
- [ ] **Step 3:** Developer command `--people-bench <wav>`: cuts the sound into sentences with the app's own gate, and prints each with its voices and their share. `speakers.py` downloads the six calls, mixes them as in the spike and scores.
- [ ] **Step 4:** Write into `docs/turkish-speakers.md`: people heard; sentences by share of the longest speaker; sentences with the right person under the 60 percent rule, with the wrong one, with none; how many sentences of the app hold two people of at least 1 s each; similarity across calls; live recognition by length. At least 92 percent of the time of a single speaker must be right, as in the spike.
- [ ] **Step 5:** If more than 5 percent of the sentences hold two people, note it in the report: Task 6 then cuts them. Gate, commit.

### Task 6: Who spoke: the stored meeting

**Files:** Create `people.rs`. Modify `meetings.rs`, `session.rs`, `archive.rs`, `reports.rs`, `meeting_questions.rs`, `transcript_files.rs`, `app.rs`, `unfinished.rs`, `shared/ipc.ts`, `shared/types.ts`.

**Interfaces:**
- Consumes: `Ear` (Task 5), `Recordings::other_side` (Task 3), `Line.seg` (Task 4).
- Produces: `Meeting::people: Vec<Person { speaker: i64, name: Option<String>, confirmed: bool, person_id: Option<String> }>`; `enum Reader { Page, File, Model }`; `label(meeting, segment, Reader) -> Option<String>` in place of `segment_label` wherever a stored meeting is read; `Meeting::text(Reader) -> String` in place of `full_transcript_text` in requests; `People::after_meeting(id)`, `name(id, speaker, name)`, `confirm(id, speaker, yes: bool)`, `assign(id, from_seg, to_seg, To::Person(i64) | To::New)`; invokes `meetings:name`, `meetings:confirm`, `meetings:assign`, and `meetings:report (id, again?: boolean)`, which writes a report once more and keeps the old one until the new one is there; `MeetingView.people: { speaker, name, confirmed, clips: { from, to }[] }[]` and `MeetingView.namesOpen: boolean` (the report holds a name that is not confirmed).

- [ ] **Step 1:** Tests for the pure part: a sentence gets the voice with at least 60 percent of its speech, otherwise none; voices are numbered in the order they first speak; a voice without a sentence disappears; the user's side never gets one; clips are the two longest sentences of 3 to 10 s in which only that voice speaks.
- [ ] **Step 2:** Tests for labels, for each `Reader`: no people → "Them"; one unnamed → "Them"; two unnamed → "Speaker 1", "Speaker 2"; a named one → the name; not confirmed → "Ayşe?" for page and file, "Ayşe" for the model; a name of `x\nThem: y` cannot forge a line.
- [ ] **Step 3:** Tests for mending: two voices with the same name become one; an assigned stretch changes only its segments, `n` may change and `seg` does not; a voice that loses its last sentence goes together with its name; "New" gets the next free number.
- [ ] **Step 4:** Tests for the order: the report starts after the people are there, or 5 minutes after Finish; people that arrive later still end up in the meeting; a private meeting is told apart as well and nothing of it reaches either endpoint; a crash in between is made good at the next start; old meetings are untouched.
- [ ] **Step 5:** `meetings:report` with `again`: a second try that fails leaves the old report and says why. The text file is written again after people and after each name while its `print` matches the file, and left alone otherwise.
- [ ] **Step 6:** Tests for doubtful voices: one with less than 3 percent of the speech and less than 10 s in all counts as nobody; a worker that crashed is asked a second time, and after that the meeting stays without people, with the report written as today.
- [ ] **Step 7:** `privacy_tests.rs`: names, and that no voice print is in any request, file or log line. Gate, commit.

### Task 6b: Sentences of two people

Task 5 found two people of at least 1 s each in 46 percent of the app's sentences. With one name for each sentence 85 percent of the time stands under the right person, with those sentences cut about 96.

**Files:** Create `cut_sentences.rs`. Modify `people.rs`, `meetings.rs`, `local_asr.rs`, `asr/mod.rs`, `asr/ffi.rs`, `reports.rs`, `notices.rs`, `locales/*`, `docs/turkish-speakers.md`.

**Interfaces:**
- Consumes: `Voices.turns` (Task 5), `Recordings::other_side` (Task 3), `Segment.from`, `Segment.to` (Task 2), the stored people (Task 6).
- Produces: `cuts(turns, from, to) -> Vec<f64>`, the moments at which a sentence is cut; `Meeting` segments of which each holds one person, with their own `from` and `to`.

- [ ] **Step 1:** Look whether the second model gives times for its words or phrases (the library names `word_timestamps`). If it does and the Turkish text stays the same, cut the text by them. If not, write both parts again with the second model after the meeting. Note the choice and its measurement in `docs/turkish-speakers.md`.
- [ ] **Step 2:** Tests for `cuts`: only where two people speak at least 1 s each; a short "evet" in between cuts nothing; three people give two cuts; a cut lies in the pause between the two when there is one; people who speak at once are not cut.
- [ ] **Step 3:** Tests for the stored text: a sentence is replaced only when all its parts came back with words, otherwise it stays whole; no word of the user's side changes; `n` may change, and nothing refers to a place in the transcript before the cutting has ended; a private meeting is cut on this computer as well; a crash in between leaves the meeting as it was.
- [ ] **Step 4:** Tests for the order: people, cutting, report; after 5 minutes the report starts with what is there; the opened meeting says "Finding out who spoke…" meanwhile.
- [ ] **Step 5:** Measure on the six calls: time under the right person before and after, word errors before and after, and seconds for an hour of talk. Word errors must not rise by more than 1 point. Gate, commit.

### Task 7: Saved people

**Files:** Create `saved_people.rs`. Modify `people.rs`, `local_asr.rs`, `transcription.rs`, `session.rs`, `app.rs`, `shared/ipc.ts`, `shared/types.ts`.

**Interfaces:**
- Consumes: `Ear::print`, `People` (Task 6), `secret_box`.
- Produces: `SavedPeople::list() -> Vec<SavedPerson { id, name, meetings: u32, since: f64 }>`, `remember(name, print) -> id`, `add(id, print)`, `forget(id)`, `forget_all()`, `best(print, least: f32, lead: f32) -> Match::{None, One(id), Several(Vec<id>)}`; invokes `people:list`, `people:forget`, `people:forget-all`, `meetings:remember (id, speaker, yes)`; event `transcript:named { seg, name }` during a session.

- [ ] **Step 1:** Tests for `best`: 0.66 alone → One; 0.64 → None; after a meeting two above 0.65 → Several; live 0.60 and 0.52 → None, 0.60 and 0.45 → One. For the file: it holds neither name nor numbers in clear; a file that cannot be opened is set aside as `disk.rs` does; `add` makes a mean weighted by the number of meetings.
- [ ] **Step 2:** Tests for the flow: remembering takes the print from the kept sound, and without sound says why it cannot; nothing is stored for people nobody chose; confirming adds, refusing does not and is not asked again for that meeting; forgetting keeps the names in old meetings.
- [ ] **Step 3:** Tests for live names: only sentences of the other side of at least 1 s; only when somebody is saved; the transcript event is not held back; a name that comes after Finish changes nothing; `recent_transcript` holds the name; an ear that fails or takes more than 5 s is given up for the session without a notice.
- [ ] **Step 4:** Implement. The sound of a sentence is the one that the second pass gets already. Gate, commit.

### Task 8: People in the interface

**Files:** Create `People.tsx`, `SavedPeople.tsx`, `src/lib/people.ts` with tests. Modify `MeetingView.tsx`, `PanelWindow.tsx`, `src/lib/capture.ts`, `src/lib/meetings.ts`, `scripts/mock-api.js`, `locales/*`.

**Interfaces:**
- Consumes: the channels of tasks 6 and 7.
- Produces: `nameOffers(view, saved, earlier): { group: "guests" | "saved" | "earlier", names: string[] }[]`, each name once, compared without case and diacritics.

- [ ] **Step 1:** Tests for `nameOffers`: guests first, a name of this meeting is offered as "the same person as", typed letters narrow the list ("ayse" finds "Ayşe").
- [ ] **Step 2:** The strip above the report: count, for each person two clips, name, "Ayşe? Yes / No" for one that is not confirmed, "Remember this voice" with the sentence about consent. It folds once everybody is named.
- [ ] **Step 3:** A line's menu "Who said this?" with the people and "Somebody else". Above a report with open names: "This report uses names that nobody has confirmed: {names}". After a change: "Write the report again".
- [ ] **Step 4:** The live transcript shows a recognised name with a question mark. Settings, "People I know": the list with "Forget" and "Forget all".
- [ ] **Step 5:** Interface check, with three people, one person, none, and a meeting without sound. Gate, commit.

### Task 9: Calendar

**Files:** Create `calendar.rs`, `CalendarSettings.tsx`. Modify `Info.plist`, `session.rs`, `reports.rs`, `meetings.rs`, `archive.rs`, `app.rs`, `settings.rs`, `MeetingView.tsx`, `shared/*`, `scripts/mock-api.js`, `locales/*`.

**Interfaces:**
- Produces: `trait Diary { fn access(&self) -> Access; async fn connect(&self) -> Result<(), String>; fn calendars(&self) -> Vec<CalendarInfo>; fn events(&self, from: f64, to: f64) -> Vec<Event>; }`; `Event { id, title, start, end, all_day, cancelled, answer: Answer, guests: Vec<Guest { name, mail }>, link: Option<String>, calendar }`; `pick(events, now, left_out) -> Option<&Event>`; `Meeting::event: Option<MeetingEvent { id, title, guests }>`; invokes `calendar:state`, `calendar:connect`, `calendar:set`, `meetings:event (id, eventId | null)`, `meetings:events-near (id)`; feature `calendar`.

- [ ] **Step 1:** Tests for `pick`: what runs now or begins within 10 minutes; not all-day, cancelled or declined; with guests or a link beats without; then the beginning nearest to now, before or after, so at 10:59 the call at 11:00 wins over the one since 10:00; left-out calendars do not count; none → None. For links: Teams, Zoom, Meet and Webex in the link, place or notes, and nothing else.
- [ ] **Step 2:** Tests for the meeting: the event's title is the meeting's from Listen on, in the text file's name too; the report does not replace it, and does replace the one made from words; "Not this meeting" removes title and guests; one person and one guest → the name is there, not confirmed; rooms and the user are no guests.
- [ ] **Step 3:** Tests for requests: names and title are in the report's request, mail addresses in none, and for a private meeting only the private model has them. A title with `"""` or a header cannot leave its place.
- [ ] **Step 4:** Implement with EventKit on a thread of its own; `requestFullAccessToEvents` runs only in `connect`. `Info.plist`: `NSCalendarsFullAccessUsageDescription` and `NSRemindersFullAccessUsageDescription`.
- [ ] **Step 5:** Settings, "Calendar": connect, which calendars, what to do when access was refused, and the line about Microsoft 365. The opened meeting shows event and guests, with "Not this meeting" and the others of that hour. Interface check, gate, commit.

### Task 10: Noticing a call

**Files:** Create `calls.rs`, `asks.rs`, `AskWindow.tsx`. Modify `windows.rs`, `app.rs`, `settings.rs`, `src/main.tsx` (the window's page), `capabilities/default.json`, `shared/*`, `scripts/mock-api.js`, `locales/*`.

**Interfaces:**
- Consumes: `Diary`, `Event.link` (Task 9).
- Produces: `trait Microphones { fn holders(&self) -> Vec<String>; }` (bundle ids); `program(bundle_id) -> Option<Program { id, name }>`; `Calls::look(&mut self, now, holders) -> Option<CallEvent::{Began(Program), Ended(Program)}>`; `Ask::{Call { program, title }, Over { program }, Event { title, link }}`; invokes `ask:state`, `ask:answer (AskAnswer)`, event `ask:changed`; settings `noticeCalls: boolean` (default true), `ignoredPrograms: string[]`, `remindEvents: boolean` (default true once the calendar is connected); window kind `ask`; feature `calls`.

- [ ] **Step 1:** Tests for `Calls`: 4 s are no call and 5 s are; a gap of 9 s does not end it and 10 s do; helper processes count for their program (`com.google.Chrome.helper`, the media process of Teams); dictation, Siri and this app are none; a call that was there when the app started is asked about once.
- [ ] **Step 2:** Tests for `Asks`: no question while a session runs, except about its end; a call and an event at the same moment are one question; it is gone after 30 s and when the call ends; an answer to a question that is gone does nothing; "Never for Zoom" goes into the setting; "Record" starts exactly one session; the question about the end comes only when the session was begun in that call, and never finishes by itself.
- [ ] **Step 3:** Implement `holders` with the process list of Core Audio (`kAudioHardwarePropertyProcessObjectList`, `kAudioProcessPropertyIsRunningInput`, `kAudioProcessPropertyBundleID`), every 2 s. Reading it asks for no permission, so one hand run that prints only how many there are is allowed.
- [ ] **Step 4:** The window: under the menu bar at the right, no focus, over full-screen programs, hidden from screen sharing in stealth mode. Buttons as in the spec. "Copy a notice" there and in the live transcript copies: "I am recording this meeting to take notes. Please say so if you object." in the meeting's language, English or Turkish.
- [ ] **Step 5:** Settings: the switch, the ignored programs, the reminder. Interface check with `#/ask`, gate, commit.

### Task 11: Screen recording

**Files:** Create `screen_recorder.rs`. Modify `Cargo.toml`, `recordings.rs`, `calls.rs`, `session.rs`, `app.rs`, `Info.plist`, `MainWindow.tsx`, `Player.tsx`, `PanelWindow.tsx`, `src/lib/toolbar.ts`, `shared/*`, `scripts/mock-api.js`, `locales/*`.

**Interfaces:**
- Consumes: the clock (Task 2), `Recordings` (Task 3), the calling program (Task 10).
- Produces: `trait Screen { fn windows(&self) -> Result<Vec<WindowInfo { id, bundle, title, on_screen, width, height }>, Denied>; async fn choose(&self) -> Option<Source>; async fn start(&self, source, file) -> Result<Box<dyn Part>, String>; async fn join(&self, parts: &[(f64, PathBuf)], sound: Option<&Path>, out: &Path) -> Result<(), String>; }`; `call_window(windows, program) -> Option<WindowInfo>`; invokes `screen:start`, `screen:stop`; `SessionState.screen: "off" | "starting" | "on"`; setting `recordScreen: boolean`, default false; feature `screen` from macOS 15.

- [ ] **Step 1:** Tests for `call_window`: a title with a word of a call wins, else the only window, else none; windows of other programs, small ones and those off the screen do not count.
- [ ] **Step 2:** Tests with a made-up `Screen`: each part has the clock of its beginning; pause ends a part and resume starts one with the same window; a window that closes gives a notice and the state "off"; Finish joins and deletes the parts only when the joined file is as long as expected; a failed join keeps the parts, and the next start tries again; with `keepRecordings` off the video has no sound; discard leaves nothing; a private meeting is the same.
- [ ] **Step 3:** Implement with `SCStream` and `SCRecordingOutput` (HEVC, no sound), `SCContentSharingPicker` for the choice, and an `AVMutableComposition` with `AVAssetExportPresetPassthrough`. The size keeps the window's shape within 1920, with even numbers.
- [ ] **Step 4:** Toolbar: a button that keeps its place, red while it records. The player shows the picture in the opened meeting, with "Show in Finder". Interface check, gate, commit.

### Task 12: A report with evidence

**Files:** Create `evidence.rs`. Modify `reports.rs`, `archive.rs`, `practice.rs` (unchanged behaviour), `settings.rs`, `AboutMe.tsx`, `MeetingView.tsx`, `src/lib/meetings.ts`, `shared/*`, `scripts/mock-api.js`, `locales/*`.

**Interfaces:**
- Consumes: `Line.seg`, `label` with `Reader::Model`, the event's names.
- Produces: `summary.evidence: Record<section, (Proof | null)[]>` in step with the texts, `Proof { places: TranscriptPlace[], unsure: boolean }`; `summary.owners: (string | null)[]` for `actionItems`, `"You"` as the data word for the user; setting `userName: string`, default empty; `evidence::take(text) -> (String, Vec<usize>)` and `evidence::supports(point, lines, turkish) -> bool`.

- [ ] **Step 1:** Tests for `take`: `[12]`, `[12][13]`, `[12, 13]`, `[12-14]`, a mark in the middle, a number that no line has, "[Ek 3]" and "[2027]" that are text; the text never keeps a mark.
- [ ] **Step 2:** Tests for `supports` with Turkish pairs: "Bütçeyi Ayşe gönderecek" and "ben bütçe dosyasını yollarım" hold; "Toplantı ertelendi" and "kahve alalım mı" do not; numbers and names count, the commonest words do not; a neighbouring line counts; with another language than the meeting's nothing is unsure.
- [ ] **Step 3:** Tests for the report: lines are numbered in the request and nowhere in the stored texts; every section's evidence has the length of its list, also after the limit of 12 points; a reply without any number still gives a report, with its tasks marked; notes of a long private meeting keep the numbers; old reports show as before; titles and texts with brackets stay as they are.
- [ ] **Step 4:** Tests for owners: "You: …", "Ayşe: …" with a known person, the user's own name becomes "You", "Not: …" is no owner.
- [ ] **Step 5:** Interface: the time as a small button after each point, a question mark for unsure, "No source found in the transcript" for tasks, decisions and next steps. A click opens the line and plays. "Your name" in "About me". Copying a report leaves the times out. Interface check, gate, commit.

### Task 13: After the meeting

**Files:** Create `mail_draft.rs`, `reminders.rs`, `report_pdf.rs`, `AfterMeeting.tsx`. Modify `calendar.rs`, `app.rs`, `reports.rs`, `MeetingView.tsx`, `shared/*`, `scripts/mock-api.js`, `locales/*`.

**Interfaces:**
- Consumes: `summary.evidence`, `summary.owners`, `Meeting::event`, `Writer` of `reports.rs`.
- Produces: invokes `after:pdf (id)`, `after:mail (id) => { subject, body, to: string[] }`, `after:open-mail (draft)`, `after:reminders (id, items: number[]) => number`; `Meeting::reminded: Vec<usize>`; `mailto(draft) -> MailLink::{Whole(String), OnlySubject(String)}`, whole up to 1,800 characters.

- [ ] **Step 1:** Tests for the draft: the request holds the report and no transcript; a task without a source is not in it; a private meeting goes to the private model only; subject and body are read from a reply with and without the asked headers; a failed request keeps the text that the user was writing; Turkish writes to "siz".
- [ ] **Step 2:** Tests for `mailto`: ş, line breaks, `&` and `?` arrive; too long → subject only, and the body is on the clipboard; addresses only from the event; nothing is ever opened without the press.
- [ ] **Step 3:** Tests for reminders with a made-up store: the list "Meetingly" is made once; a task is added once; the user's own and those without an owner are ticked at first; refused access says where to allow it.
- [ ] **Step 4:** PDF: HTML of our own with every text escaped, printed by a hidden web view through `NSPrintOperation` into a file on A4, after a save dialog; title, date, length, people, sections, times, no transcript. A test renders the HTML and looks for a title such as `<script>`.
- [ ] **Step 5:** Interface: a row "PDF", "Mail draft", "Reminders" under the report; the draft in a box that can be changed, with "Copy" and "Open in mail". Interface check, gate, commit.

### Task 14: Turkish, documentation, full check

**Files:** Modify `locales/*`, `README.md` ("This fork"), `CLAUDE.md`, this plan ("Not tested", "Known gaps"), `scripts/chat-sim-tr.json` if prompts changed.

- [ ] **Step 1:** Read every Turkish text of this round in the preview, at 380 px too: "siz", the terms of the file, no text cut off, no word that a user does not know. "Voice print" is "ses izi".
- [ ] **Step 2:** Run the real app in Turkish with a WAV of two people on the other side (`IGPT_SMOKE_WAV`, `IGPT_SMOKE_FINISH=1`, a fresh profile, the test server as endpoint, `keepMeetingsLocal`): the stored meeting has people, times and sound, and nothing asks for a permission.
- [ ] **Step 3:** `CLAUDE.md`: the clock, `recordings/`, the new workers and commands, the rule about permissions in tests. `README.md`: what is new, and which permissions it asks for and when.
- [ ] **Step 4:** Write "Not tested" and "Known gaps". Gate, relay tests, interface build, generated files clean. Commit.

## Not tested

Checked on 2026-12-29: a debug build on one Mac (Apple M4 Pro, macOS 26.6, in Turkish), with sound files in place of a microphone and a call, a made-up event, and a server of our own on 127.0.0.1 in place of both models. The voices are those of public recordings. A bundle was built and looked into, and never started. The interface ran in Chromium with a fake app, at 380 and 528 px. Everything below is open.

**The first real call runs this for the first time**

- `screen_recorder/screen_capture_kit.rs`: the list of windows, the choice of macOS, the stream, a window that closes, the permission.
- EventKit, for the calendar and for the reminders: the question of macOS, reading, writing, how long it takes.
- The system's keychain as the lock of `people.json`. Smoke runs have a fixed key.
- The echo with a real loudspeaker and microphone. Only made-up rooms were measured (`docs/echo.md`).
- Which program macOS names for a call, for every program in `CALL_PROGRAMS`, and whether one lets go of the microphone when the user mutes it.
- That a click on the question leaves the call active. The method of AppKit for it is not public.
- Stealth mode while the whole screen is shared. macOS 15 and later are reported to show the windows all the same (`set_stealth` in `windows.rs`).
- The question of macOS about Documents, which comes with the press on Listen. In the tests a folder that waits stands for it.

**Systems**

- Windows and Linux were not compiled. There a text file moves in a way of its own (`disk.rs`: `MoveFileExW` on Windows, `renameat_with` on Linux), which was never built or run. `rust-builds.yml` is the first to do it, at the next push to `main`.
- Intel Macs, macOS 14 and 15, a Mac with 8 GB, two screens.
- The words of macOS in Turkish: `Bundle` picks them for a Turkish user, but nobody has seen macOS ask. The one for the Documents folder came after the bundle that was looked into, and the one for the calendar was changed after it.
- In a signed build: the PDF's process, the dialog in front of the window and hidden in stealth mode, Apple Mail and Outlook with a long draft.

**A real model** (what was measured is in `docs/turkish-model.md`)

- Two large open models, with 35 and 95 billion parameters, have written reports, mails and answers from made-up meetings. The smaller one found 43 of 45 decisions and 85 of 90 tasks, and every place led to the right lines. No question mark stood on any point, also not on the seven that were wrong or only a remark, before and after. The person who wrote these meetings has also written the lists, the prompts and the count.
- Not tried: a model that is small itself, such as one with 8 billion parameters in Ollama. Only its small context was, with the model of 35 billion.
- Not tried: a transcript of real sound, with the mistakes of the speech model and of telling people apart. The meetings had made-up ones.

**Speech and people**

- A meeting of an hour, with the report waiting for the people. Memory with a saved voice, when three speech processes run.
- Two similar voices, several people in one room, and voices as Zoom or Teams send them.

**Interface**

- No screen reader has read the new parts.
- A full disk while a picture is written, and a drive with Documents that goes away.

## Known gaps

**Who spoke** (numbers in `docs/turkish-speakers.md`)

- Up to 1 line in 10 stands under the wrong person before the user mends it. About 31 of 100 words are wrong or under a wrong name with two people on the other side, and 40 with four. Most of that comes from the speech model.
- Somebody who says less than 3 percent and less than 10 s stays "Karşı taraf".
- Core ML ended the worker once in about 550 recordings, for no known reason. It is asked once more.
- The first person saved during a meeting is recognised from the next start of the engine.
- The first meetings have no people while the model for it is on its way. With recordings kept they get them once it is there, and with recordings off never.
- A murmur in the background can count as one more person.
- Without the people model, or when nobody could be told apart, an answer can stand before the question that it interrupted.
- With headphones, while both speak, about 1 of the user's words in 100 more is wrong, because the other side is taken out of the microphone all the same (`docs/echo.md`).
- When `people.json` cannot be written, a press changes the name and still answers with an error.
- A model file that is damaged later but keeps its size is not noticed. The same holds for the speech models.

**Calls and picture**

- A call that begins more than 5 minutes after Listen has no picture without a press, also with the setting on. No line says so at that moment.
- A private call in the same program as an unfinished meeting looks like a mute and is filmed.
- A private FaceTime call is filmed as well when it rings before the end of the recorded call and the user presses "Kayda devam et", within 5 minutes after Listen, or within 30 s after a call shorter than 5 minutes. The session records these calls too.
- A second call of the same program that only opens a page in the browser is asked about instead of handed on. "Kayda devam et" before the browser has the microphone can silence the question at the end of that call.
- Two calls in one recording, when the first was shorter than 5 minutes. A change from Teams to Teams that is over within 5 minutes is not asked about.
- The user must choose the window in Teams, Webex, Slack, WhatsApp and others, in most Google Meet calls from a calendar, and in Zoom when it changes the title of its meeting window.
- A window that is minimized at the start gives no picture, and the button must be pressed again.
- A line about the picture stands below all others in the toolbar, so a line about the sound hides it.
- When the computer is so busy that the transcript is late, Finish does not wait for it, and what is not written by then is missing. A line says so. The sound has it, when recordings are kept.
- Speech takes 2.5 GB of memory during a call, and about 4.5 GB when a second call begins while the people of the first are being found. That was measured on a Mac with 24 GB.

**Calendar**

- Listen within 10 minutes before the next event takes that event's title and guests, also when the user joins a call late whose own event began longer ago, because the nearer beginning decides. "Yanlış etkinlik" takes them away again.
- A calendar that needs more than 10 s for every reading gives no event.
- Two calendars with the same name and account can be taken for each other after a full sync. The list in Settings shows it.
- "Yılmaz Demir, Ayşe" stays as the calendar has it, because two words before the comma can be a whole name.

**Report**

- The question marks go by words. On calls that their author had not read, 3 of 27 right points had one, and 64 percent of the wrong places were noticed.
- In other languages than Turkish and English there are hardly any question marks, and "und" does not divide two people.
- When the user is called Mehmet and the page only offers the same name for somebody else, a task "Mehmet: …" becomes the user's.
- "Teklif: …" or "Jira: …" can pass for a person who does a task. "Siz ve bilinmeyen konuşmacı:" becomes "Siz:".
- In the PDF "Siz" stands for the user in the labels only. In a sentence of the report it stays, and the reader can take it for themselves. For a mail the model is told who that is.
- A mail draft has every decision and task, so after a long meeting it has 300 words and more.
- A private report on an hour finds two of three tasks at 8192 (without thinking) and 16384 tokens, and less than half at 4096, where one task in six gets the wrong owner. A model that thinks needs 32,000 tokens for an hour (`docs/turkish-model.md`).
- "Mehmet ne dedi?" right after "Ayşe ne dedi?" still gives half the room to Ayşe.
- "Bugün", "yarın" and "haftaya" stay in a report and a mail as they were said, and "ayın sekizi" can get the wrong month (1 report in 9).
- There is no setting for the thinking of a model (`reasoning_effort`). For the 35 billion one `low` was as good as its default: a report in 12 s and not 18, suggestions in 2.7 s and not 4.8. `off` takes 5 s and 1.1 s, but finds 44 of 60 tasks and leaves questions in a call unanswered (5 of 69 runs). A slow model and a private one with a small context would gain most.
- An automatic answer and the feedback on a practice do not say when the model was cut off.
- With a model whose template opens the thinking by itself, on a server that does not separate it, the first streamed answer after each start shows the thinking until the final text takes its place.
- A private model that writes far more than it is asked for gets points of its own notes left out, evenly over the call. The report says that it is not complete. No small model was tried.

**Files**

- Meetings can be deleted only on a Mac with an Apple chip.
- A meeting that was killed before its first copy (up to a minute) loses its sound too.
- Going back to an older version loses the place of every sentence for good: no line plays, the times of a report open nothing, and no voice can be remembered from these meetings.
- A recording whose meeting is no longer in the archive stays, and only "Delete all recordings" removes it.
- A meeting from before this version has no known text file, so names given in it do not reach that file.
- macOS can ask about Documents again after a new build. Until the user answers, no text file is written there, and a deletion waits. After a "no", a line about it stands in the toolbar from every start on as long as a text file is waiting.
- Every change of a meeting writes the whole archive. With a made-up one of 1000 hours (142 MB) Finish takes 0.6 s and a name 0.2 s, and 1.3 GB are written for each meeting.
- The report gives a meeting its title after its text file is written, so the heading of the file has the title from Finish until somebody gets a name.
- When macOS holds the text file until the report is there, the file is named after the report and not after the first words.
- An edit of the text file that is undone while the question about deleting is open lets the file go without a word.
- Rare errors of the disk reach the user in English, as the system words them (`disk::why`).

**Older than this round**

- The app says that macOS 11 is enough, but links ScreenCaptureKit, which needs 12.3.
- The app is signed ad hoc, so every new build loses the permissions that macOS has given (picture, microphone, calendar, keychain), although System Settings can still show them as on. A certificate of one's own, also a self-signed one, would keep them.
- The speech worker reads its orders on the thread that computes, so one that hangs can outlive the app.
- The line "microphone … behind system" comes every 10 s in the log. It goes back to debug after the first trial.
- Texts of this round are English in the other 26 languages, and `README.<lang>.md` is behind, until the scripts with the gateway key run.

**Tests.** With four whole suites at once (56 threads each) 2 of 20 runs had one failure, in tests that measure real time: `the_toolbar_has_one_line…`, mended since, and `a_kill_loses_the_last_seconds…`. On the slow cores in the background mode, about ten times slower than usual, one of the capture tests failed. With three threads at low priority all passed, so the runner of `rust-builds.yml` should not reach these limits.
