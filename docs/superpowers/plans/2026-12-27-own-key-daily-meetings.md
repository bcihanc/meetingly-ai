---
title: Own-key Meetingly for daily meetings, implementation plan
created: 2026-12-27
updated: 2026-12-28
---

# Own-key Meetingly for daily meetings: Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make Meetingly fully usable with an own API key, and add adjustable conversation memory, a Meetings tab, private reports, questions across meetings, documents and spoken practice.

**Architecture:** New behaviour lives in small Rust modules under `app/src-tauri/src/`, wired in `app.rs` and reached through `shared/ipc.ts` channels. Pure logic (search, line numbering, text splitting) has no dependencies, so it is tested alone. The private model is its own pinned client, so private text cannot take the main key's route.

**Tech Stack:** Rust (Tauri 2, tokio, reqwest), React and TypeScript, vitest. New crates: `pdf-extract` 0.12, `zip` 9, `quick-xml` 0.43.

**Spec:** `docs/superpowers/specs/2026-12-27-own-key-daily-meetings-design.md`. Read it together with `CLAUDE.md`.

## Global Constraints

- Work on branch `feat/own-key-daily-meetings`, created from `docs/claude-md`. Do not push.
- `app/AUDIT-2026-10.md` and `relay/README.md` hold the user's own uncommitted edits. Never stage them: commit by path.
- Do not change `relay/` or the behaviour of `app/electron/`. Allowed there: the one line that keeps the typecheck passing (Task 10).
- No real AI request, real microphone recording or publish script without the user's go-ahead. Tests use `test_server.rs`.
- Every app run sets `MEETINGLY_USER_DATA=$(mktemp -d)`.
- Never run `cargo fmt`. New interface text is a string literal inside `t("…")` or `tv("…")`.
- After any change in `app/shared/`, regenerate (command in `CLAUDE.md`, "Generated files") and commit `src-tauri/generated` in the same commit.
- A new channel needs its `InvokeMap` or `EventMap` entry, its `*_CHANNELS` entry and, for invokes, a `match` arm in `App::invoke`.
- Values from the spec: memory 5, 10, 15, 30, 45, 60 minutes, default 15; floors 4000 and 3000 characters; private context default 4096 tokens with 1500 kept free; 3 characters per token, 1 for Chinese, Japanese and Korean; reports up to 10 minutes; 12,000 characters of passages; 12,000 characters of documents; files up to 10 MB; practice with 3, 5 or 8 questions.

**Gate** (last step of every task). Run these three at the same time, and all must pass:

```bash
cd app && npm run typecheck
cd app && npm test
cd app/src-tauri && cargo test --lib
```

**Interface check** (tasks 3, 6, 7, 9, 10, 11, 13, 15, 18): `cd app && npx vite --config vite.mock.config.mts`, open `http://localhost:5177/#/chat` in ego-browser, use the changed part, and confirm that the console has no errors.

## Review Focus

1. One person talks for the whole hour, so the transcript is a single huge line. The report still splits and finishes (Task 11).
2. Old or imported meetings have no segments, speaker or `kind`. They open, search and list normally (Task 8).
3. "Keep meetings on this computer" is turned on midway. The .txt already in Documents moves out of it (Task 5).
4. Next is pressed twice quickly, or with nothing said. Practice moves one question, and the empty answer stays empty (Task 17).
5. A document is locked, empty or not what its name says. The import fails with a clear message and the app keeps running (Task 14).

## File Map

| File in `app/src-tauri/src/` | Responsibility |
|---|---|
| `test_server.rs` (tests only) | Local AI endpoint that records what it receives |
| `search.rs` | Word matching and ranking, no app types |
| `archive.rs` | List item, view, numbered lines and search over stored meetings |
| `fit.rs` | Token estimate, splitting and shortening text |
| `private_model.rs` | Private model setting, check, and the pinned client |
| `meeting_questions.rs` | Questions across meetings with citations |
| `documents.rs` | Text extraction and `documents.json` |
| `speech_out.rs` | System voice |
| `practice.rs` | Practice conversation and its feedback |
| `privacy_tests.rs` (tests only) | Where private text goes, end to end |

`PanelWindow.tsx` is 900 lines, so new interface goes to `app/src/windows/panel/`: `EndpointForm`, `KeyBar`, `MeetingsTab`, `MeetingView`, `AskMeetings`, `AboutMe`, `Practice` (`.tsx`). Pure helpers go to `app/src/lib/meetings.ts`. In the tasks, `panel/`, `lib/`, `components/`, `shared/`, `scripts/` and `tests/` are short for their paths under `app/`, and bare `.rs` names are in `app/src-tauri/src/`.

---

### Task 1: Baseline and interface preview

**Files:** Create `app/vite.mock.config.mts`, `scripts/mock-api.js`. Modify this plan ("Baseline" at the end).

**Interfaces:** Produces `window.mock = { calls: [channel, ...args][], emit(channel, payload), set(channel, valueOrFunction) }` in the preview page.

- [ ] Create the branch. In `app/` run `npm install`, `npx install-electron --no`, `npm run fetch:asr`, `npx vite build --config vite.tauri.config.mts`.
- [ ] Run the gate and `cd relay && npm ci && npm test` before any change. Write pass and fail counts under "Baseline". A test that already fails is listed there and not fixed here.
- [ ] Write `vite.mock.config.mts`: the Tauri config with port 5177 and a `transformIndexHtml` plugin that puts `scripts/mock-api.js` before the app script. The mock answers every channel the panel and toolbar call at load. Its settings are `DEFAULT_SETTINGS` plus `ownKey: { baseUrl: "http://localhost:11434/v1", model: "demo", hasKey: false }`.
- [ ] Open `/#/chat` and `/#/main` in ego-browser. Expected: both render without console errors.
- [ ] Commit: `test: interface preview with a mock app API`

### Task 2: Own endpoint only, app side

**Files:** Create `test_server.rs`. Modify `llm.rs`, `app.rs`, `plan.rs`, `updater.rs`, `asr_model.rs`, `suggestions.rs`, `reports.rs`, `lib.rs`.

**Interfaces:** Produces
- `llm::hosted_enabled() -> bool`: `IGPT_RELAY_URL` is set and not empty.
- `llm::ai_ready(settings: &Settings) -> bool`: an own endpoint is saved, or hosted is enabled.
- `updater::feed_url(env: Option<String>) -> Option<String>`.
- `test_server::{Reply, TestServer}`: `enum Reply { Text(&'static str), Status(u16), Redirect(String) }`, `TestServer::start(Vec<Reply>) -> TestServer`, field `url: String` ending in `/v1`, `requests(&self) -> Vec<String>` with request bodies. Each request takes the next reply and the last one repeats. It answers as SSE when the body has `"stream":true`. Use `std::net::TcpListener` in a thread.

- [ ] Write failing tests:

```rust
// llm.rs: no endpoint saved
let err = llm.chat(vec![Message::new("user", "hi")], None, Task::Answer, None).await.unwrap_err();
assert_eq!(describe_relay_error(&err), "Add your API key or a local model first, at the bottom of the Answers tab.");
// llm.rs: endpoint saved without a key (Ollama)
assert!(ai_ready(&settings.get()));
assert_eq!(llm.chat(vec![Message::new("user", "hi")], None, Task::Answer, None).await.unwrap().text, "OK");
assert_eq!(server.requests().len(), 1);
// asr_model.rs
assert!(ASR_MODEL.urls()[0].starts_with("https://huggingface.co/"));
// updater.rs
assert_eq!(feed_url(None), None);
assert_eq!(feed_url(Some("https://x/latest.json".into())).as_deref(), Some("https://x/latest.json"));
// reports.rs: no endpoint saved
assert_eq!(reports.generate("m1").await.unwrap().status, "completed");
```

- [ ] Run them. Expected: they fail to compile or fail.
- [ ] In `llm.rs`, `route()` returns that error (`own_key: true`, so it is not reworded) when no endpoint is saved and hosted is off.
- [ ] Put these behind `hosted_enabled()`: `cloud.start()`, `plan.start()`, `PlanService::refresh` and `refresh_soon`, registering the `dashboard` shortcut, and the invokes `cloud:link-start`, `cloud:link-cancel`, `cloud:unlink`, `cloud:open-web`, `cloud:sync-now`, `plan:refresh`, `plan:upgrade` (off: return an error).
- [ ] `can_auto_answer` and `SuggestionService::enabled` use `ai_ready`. `ReportGenerator::generate` saves the meeting as `completed` without a report when `ai_ready` is false. `updater::start` returns when `feed_url` gives `None` for `MEETINGLY_UPDATE_URL`. The tray loses "Open web dashboard" and "Guide".
- [ ] Prove the network rule. In a temporary folder, start a small proxy that logs CONNECT hosts and closes the connection. Run the app for 30 seconds with `HTTPS_PROXY=http://127.0.0.1:8899`, once without and once with a saved endpoint, and stop it by its process id. Expected: no line with `aiprimetech.io`. Lines for `huggingface.co`, then `meetinglyai.com/download/models` as the fallback, may appear only while speech models are missing. Repeat with `MEETINGLY_MODEL_DIR` when models exist on the computer, and expect an empty log.
- [ ] Gate. Commit: `feat: run on the user's own endpoint only`

### Task 3: Own endpoint only, interface

**Files:** Create `panel/EndpointForm.tsx`, `panel/KeyBar.tsx`. Modify `PanelWindow.tsx`, `MainWindow.tsx`.

**Interfaces:** Produces `EndpointForm` with props `{ title: string; note: string; current: { baseUrl: string; model: string; hasKey: boolean } | null; onModels(input): Promise<string[]>; onSave(input): Promise<void>; onClose?(): void; children?: ReactNode }`. It is today's `OwnKeyForm` without its fixed channel names. Without `onClose` it has no Cancel button.

- [ ] Move `OwnKeyForm` into `EndpointForm`. Replace `PlanBar` with `KeyBar`: the form when no endpoint is saved or the tray asked for it, else the "Your own key: {model} at {host}" line with Change and Stop using.
- [ ] Remove every account element: the "Lite" pill, "Get Lite", sign-up lines, upgrade buttons, the toolbar's account button, "More settings on the web" and the plan texts in the suggestions rail. `aiReady = Boolean(settings?.ownKey)` replaces `autoAllowed` and `plan`.
- [ ] The shortcut conflict line becomes "Another app already uses {keys}." without a button. Finish always calls `transcripts:reveal`.
- [ ] Run `grep -rnE "cloud:|plan:|useCloudState|usePlanState|Lite|Upgrade" app/src/windows`. Expected: no output.
- [ ] Interface check with and without `ownKey` in the mock settings. Gate.
- [ ] Commit: `feat: interface without accounts and plans`

### Task 4: Answer button answers the other side

**Files:** Modify `session.rs`, `audio_capture.rs`, `app.rs`, `PanelWindow.tsx`.

**Interfaces:** Produces `RecordingSession::last_to_answer(&self) -> Option<Utterance>`, `RecordingSession::set_hears_other_side(&self, bool)`, `AudioCapture.captures_system: bool`.

- [ ] Write failing tests in `session.rs` with the existing `setup()` and `said()`:

```rust
said(&s, "What is your price?", "them", true);
said(&s, "Yes, of course", "you", true);
assert_eq!(session.last_to_answer().unwrap().text, "What is your price?");
// new session, only the user spoke
assert_eq!(session.last_to_answer(), None);
session.set_hears_other_side(false); // Linux, old macOS, microphone only
assert_eq!(session.last_to_answer().unwrap().text, "Yes, of course");
```

- [ ] Implement. An utterance without a channel counts as the other side. `start()` resets the flag to `true`. `audio:start` sets it from `captures_system`, which is false when only the microphone opened.
- [ ] `SessionView::last_utterance` and the `session:last-utterance` channel return `last_to_answer()`. The "Heard" strip reads that channel again after each `session:utterance`.
- [ ] Gate. Commit: `fix: the Answer button answers the other side, not the user's own words`

### Task 5: A private meeting stays private

**Files:** Modify `session.rs`, `transcript_files.rs`, `app.rs`, `PanelWindow.tsx`.

**Interfaces:** Produces `RecordingSession::is_private(&self) -> bool` (kept after the session ends, until the next start), `RecordingSession::sync_privacy(&self)`, `TranscriptAutosave::new(dir: PathBuf, private_dir: PathBuf)`.

- [ ] Write failing tests:

```rust
// session.rs: switch on, sync_privacy(), switch off, sync_privacy(), finish()
assert_eq!(meeting.local_only, Some(true));
// session.rs: draft() during a private session
assert_eq!(session.draft().unwrap().local_only, Some(true));
// transcript_files.rs: saved once as normal; then the draft has local_only = Some(true) and no new words
autosave.save().unwrap();
assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
assert_eq!(std::fs::read_dir(&private_dir).unwrap().count(), 1);
```

- [ ] Implement. `sync_privacy` only ever turns the flag on during a session, and the settings listener in `App::start` calls it. Do not read `State` inside `engine_choice`, because `sync_engine` calls it while holding the lock.
- [ ] `TranscriptAutosave` picks the folder from `Meeting::is_local_only()`, writes again when the folder changes even without new words, and removes its own earlier file from the other folder. `App::start` passes `user_data/transcripts` as `private_dir`.
- [ ] Setting hint: "The text file stays out of Documents, and nothing is synced. During the meeting, answers and suggested questions still go to your main AI. No report is made." Let `SettingRow` show three lines.
- [ ] Gate. Commit: `feat: a meeting that was private at any moment stays private`

### Task 6: Chat belongs to one session

**Files:** Modify `chat.rs`, `chat/tests.rs`, `suggestions.rs`, `session.rs`, `app.rs`, `shared/types.ts`, `PanelWindow.tsx`. Create `lib/meetings.ts`. Test `tests/meetings-lib.test.ts`.

**Interfaces:** Produces `ChatMessage.session: u64` (serde default 0; optional in TypeScript), `ChatService::begin_session(&self)`, `ChatService::session_history(&self) -> Vec<ChatMessage>`, `app::session_changed(was: &str, now: &str, session: &RecordingSession, chat: &ChatService, suggestions: &SuggestionService)`, and `startsNewSession(history: ChatMessage[], index: number): boolean` in `lib/meetings.ts`.

- [ ] Write failing tests. Add `fn sent(&self, i: usize) -> String` to the harness `H`: all message contents of call `i`, joined.

```rust
// a_new_session_sends_none_of_the_earlier_messages (call 0 was "old question", answered "old answer")
h.chat.begin_session();
h.send("new question"); tick().await;
assert!(!h.sent(1).contains("old question") && !h.sent(1).contains("old answer"));
// a_reply_that_lands_after_the_next_session_began_stays_out_of_its_requests
h.send("old question"); tick().await;
h.chat.begin_session();
h.finish(0, "late answer"); tick().await;
h.send("new question"); tick().await;
assert!(!h.sent(1).contains("late answer"));
// session.rs: a_finished_private_meeting_is_not_attached_to_new_questions
session.finish().await;
assert_eq!(SessionView::transcript_text(&*session), "");
assert_eq!(session.last_to_answer(), None);
// session.rs: the same without the private switch
assert!(!SessionView::transcript_text(&*session).is_empty());
```

- [ ] Implement `begin_session`: next session number, `reset_heard`, and cancel an undecided check. `reply()` keeps the session number it started with. Requests use only messages of the current session. `SuggestionService::messages` reads `session_history()`.
- [ ] `session_changed` on idle to active: `chat.begin_session()`. On active to idle: `suggestions.reset()`, `chat.reset_heard()`, and `chat.begin_session()` when the session was private. Call it from the `state` listener with the previous status.
- [ ] Draw a divider "Earlier messages are not sent with new questions" where `startsNewSession` is true: the message's session is higher than every earlier one. Test it with sessions `[1, 1, 2, 1, 2]`, expecting only index 2.
- [ ] Interface check, gate. Commit: `fix: chat from one meeting no longer reaches the next`

### Task 7: Conversation memory

**Files:** Modify `shared/types.ts`, `scripts/export-shared.ts`, `shared.rs`, `settings.rs`, `app.rs`, `session.rs`, `chat.rs`, `chat/tests.rs`, `chat_sim.rs`, `suggestions.rs`, `PanelWindow.tsx`.

**Interfaces:** Produces
- TypeScript `ANSWER_MEMORY_MINUTES = [5, 10, 15, 30, 45, 60] as const`, `Settings.answerMemoryMinutes: number` (default 15), exported to `shared.json` as `answerMemoryMinutes`. Rust `Settings.answer_memory_minutes: u32`.
- `session::recent_segments(segments: &[Segment], minutes: u32, min_chars: usize) -> &[Segment]`.
- `SessionView::recent_transcript(&self, minutes: u32, min_chars: usize) -> String` replaces `transcript_text` and keeps Task 6's rule for a finished private meeting. `TranscriptSource` gains the same method and keeps `transcript_text` to measure growth.
- `ChatSettings::memory_minutes(&self) -> u32`.
- `ChatService::ask(self: Arc<Self>, text: String, prompt: Option<String>, minutes: Option<u32>)`. `send(text, prompt)` calls it with `None`.

- [ ] Write failing tests:

```rust
// session.rs: 61 segments one minute apart, 900 characters each, text "minute {i} …"
assert!(!format_transcript(recent_segments(&s, 5, 4000)).contains("minute 20 "));
assert!(format_transcript(recent_segments(&s, 60, 4000)).contains("minute 20 "));
// session.rs: ten segments of 100 characters over 50 minutes, below the floor
assert_eq!(recent_segments(&short, 5, 4000).len(), 10);
// session.rs: time counts from the last segment, so the function takes no clock
// settings.rs
assert_eq!(normalize(&json!({ "answerMemoryMinutes": 7 })).answer_memory_minutes, 15);
assert_eq!(normalize(&json!({ "answerMemoryMinutes": 60 })).answer_memory_minutes, 60);
// chat/tests.rs: FakeSession records the minutes it was asked for
// setting 30: send, answer_last and auto-answer ask for 30; ask(…, Some(60)) asks for 60
```

- [ ] Implement. Remove the 4000-character cut in `build_messages`, because the session now returns the window. The "recap" quick action calls `ask` with `Some(60)`. In `suggestions.rs`, `messages(&self, recent: &str, new_chars: usize)` marks the last `new_chars` characters as new, or the last `RECENT_CHARS` when nothing is new.
- [ ] Add the key to `known`, `EDITABLE` and the regenerated `shared.json`. Do not add it to `CLOUD_SETTING_KEYS`.
- [ ] Add the row "Conversation memory" after "Answer length", options `t("{minutes} min", { minutes })`, hint "How far back answers look. Longer memory sends more text with every request. A local model also needs a larger context size."
- [ ] Interface check, gate. Commit: `feat: adjustable conversation memory, 5 to 60 minutes`

### Task 8: Meeting archive, app side

**Files:** Create `search.rs`, `archive.rs`. Modify `meetings.rs`, `reports.rs`, `session.rs`, `app.rs`, `smoke.rs`, `lib.rs`, `shared/types.ts`, `shared/ipc.ts`.

**Interfaces:** Produces
- `search::terms(text: &str) -> Vec<String>` and `search::rank(query: &str, texts: &[&str]) -> Vec<(usize, f32)>`, best first, without zero scores (BM25).
- `archive::Line { n: usize, label: String, text: String, at: f64 }`, `archive::lines(m: &Meeting) -> Vec<Line>`, `archive::item(m) -> Value`, `archive::view(m) -> Value`, `archive::find(meetings: &[Meeting], query: &str) -> Vec<Value>`.
- `MeetingStore::read<R>(&self, f: impl FnOnce(&[Meeting]) -> R) -> R` without cloning, `Meeting.kind: Option<String>`, `Meeting::is_practice()`.
- `ReportGenerator::after_meeting(self: &Arc<Self>, id: &str)`, called by `finish()` for every meeting, and `ReportGenerator::make(self: &Arc<Self>, id: &str) -> Result<(), String>`, which starts the report and returns.
- TypeScript `MeetingItem { id, title, startTime, duration, status, hasReport, localOnly, kind }`, `MeetingView extends MeetingItem { summary: MeetingSummary | null; lines: { n, label, text, at }[] }`, `MeetingHit { id, line: number | null, snippet }`.
- Invokes `meetings:list`, `meetings:search (query)`, `meetings:get (id)`, `meetings:report (id)`, `meetings:show (id)`, `meetings:pending` (the id to open, once). Event `meetings:open` (id). `PanelTab` gains `"meetings"`.

- [ ] Write failing tests:

```rust
assert_eq!(terms("İSTANBUL'daki fiyatları"), ["istan", "daki", "fiyat"]);
assert_eq!(terms("IŞIK ışık"), ["işik", "işik"]); // I, İ and ı all become i
assert_eq!(terms("価格交渉"), ["価格", "格交", "交渉"]);
assert_eq!(rank("fiyat teklifi", &["hava güzel", "yeni fiyatı teklif ettik"])[0].0, 1);
// archive.rs: same speaker joined up to 400 characters, a new line after that, same numbers on every call
// archive.rs: Meeting with an empty transcript and full_transcript_text "Them: hi\nYou: hello"
assert_eq!(lines(&old).len(), 2);
// find: title, report and transcript together must hold every word; the last word also matches as a prefix
assert_eq!(find(&all, "pric")[0]["line"], 3);
assert_eq!(find(&all, "   ").len(), 0);
// item() and find() output never holds the full transcript
```

- [ ] Implement. One hit per meeting, newest first, with a snippet of up to 160 characters around the first match. `line` is `null` when only the title or report matched.
- [ ] `make` refuses a meeting kept on this computer with "This meeting is kept on this computer, so no report is made." and ignores one already in progress. `after_meeting` does nothing for a meeting kept on this computer.
- [ ] `meetings:show` stores the pending id, shows the panel on `"meetings"` and sends `meetings:open`, like `open_own_key_form`. Add `"meetings"` to the tab list in `smoke.rs`.
- [ ] Gate. Commit: `feat: list, search and open past meetings (app side)`

### Task 9: Meetings tab

**Files:** Create `panel/MeetingsTab.tsx`, `panel/MeetingView.tsx`. Modify `lib/meetings.ts`, `PanelWindow.tsx`, `MainWindow.tsx`, `scripts/mock-api.js`. Test `tests/meetings-lib.test.ts`.

**Interfaces:** Produces `groupByDay(items: MeetingItem[], now: number): { label: string; items: MeetingItem[] }[]`, `reportText(view: MeetingView): string`, `transcriptText(view: MeetingView): string`, and `<MeetingView id line onBack />`, which scrolls to `line` and highlights it.

- [ ] Write failing tests: `groupByDay` gives "Today", "Yesterday", then dates, also for meetings on both sides of midnight; `reportText` leaves out empty sections.
- [ ] Build the list from the spec's sketch. Search waits 200 ms after typing. The list reloads on `meetings:changed`.
- [ ] Build the view: report (summary, decisions, action items, next steps, then the remaining sections), then the transcript. Buttons are Copy report, Copy transcript, and Make report or Try again. A meeting kept on this computer shows "Kept on this computer: no report."
- [ ] Finish calls `meetings:show` with the saved meeting's id.
- [ ] Interface check with 200 mock meetings, the panel at 380 px width and German labels: the four tabs and the close button stay visible. Gate.
- [ ] Commit: `feat: Meetings tab with reports, transcripts and search`

### Task 10: Private model setting

**Files:** Create `private_model.rs`. Modify `llm.rs`, `own_key.rs`, `settings.rs`, `app.rs`, `lib.rs`, `shared/types.ts`, `shared/ipc.ts`, `app/electron/services/settings.ts` (add `privateModel: null` to `view()`), `PanelWindow.tsx`, `scripts/mock-api.js`.

**Interfaces:** Produces
- `Settings.private_model: Option<PrivateModelSetting { base_url, model, key, context_tokens: u32 }>`. The page sees `{ baseUrl, model, hasKey, contextTokens }`.
- `llm::Policy { timeout: Duration, repeat_after_timeout: bool }`, `llm::policy(task: Task) -> Policy`.
- `private_model::leaves_this_network(base_url: &str, model: &str) -> bool`.
- `PrivateModelService::new(settings: Arc<SettingsStore>) -> Arc<Self>` with `models(input)`, `save(input) -> Result<Saved, String>`, `clear()`, `pin(&self) -> Result<Arc<PinnedModel>, String>`. `enum Saved { Done, Confirm { host: String } }`.
- `PinnedModel` implements `Chat` and has `host() -> String` and `context_tokens() -> u32`.
- Invokes `private:models`, `private:save` (returns `{ confirmHost: string | null, settings: SettingsView }`), `private:clear`.

- [ ] Write failing tests:

```rust
assert_eq!(policy(Task::Report), Policy { timeout: Duration::from_secs(600), repeat_after_timeout: false });
assert_eq!(policy(Task::Answer), Policy { timeout: Duration::from_secs(90), repeat_after_timeout: true });
// Llm against [Status(504), Text("late")]: Task::Report makes 1 request and fails, Task::Answer makes 2
for local in ["http://localhost:11434/v1", "http://127.0.0.1:8080/v1", "http://[::1]:1/v1", "http://192.168.1.20:8080/v1", "http://homeserver:8080/v1", "http://mac.local/v1"] {
    assert!(!leaves_this_network(local, "llama3.1"), "{local}");
}
assert!(leaves_this_network("https://llm.example.com/v1", "llama3.1"));
assert!(leaves_this_network("http://localhost:11434/v1", "gpt-oss:120b-cloud"));
// PinnedModel: a redirect to a second TestServer is an error, and the second server gets 0 requests
// PinnedModel: pinned first, then the setting changed; the request still goes to the first address
// settings.rs: view() never holds the private key; context_tokens 100 becomes 2048, missing becomes 4096
```

- [ ] Implement. Move request sending in `llm.rs` into functions that take the client, route and policy, and use them from `Llm` and `PinnedModel`. `PinnedModel` always uses the report policy, and its redirect policy allows the same host and port only.
- [ ] `save` returns `Confirm` before it contacts an address that leaves the network, unless the input's `confirmed` is true. Its check request allows 120 seconds, because a local model may load first. `privateModel` goes into `known`, not into `EDITABLE` or `CLOUD_SETTING_KEYS`.
- [ ] Settings row "Private model" with `EndpointForm` and a context size field. Confirmation text: "Text from private meetings will leave this computer and go to {host}. Use it anyway?" Hint for the size: "Must match the model's own context setting. Ollama often uses 4096."
- [ ] Interface check, gate. Commit: `feat: a separate private model`

### Task 11: Private reports

**Files:** Create `fit.rs`, `privacy_tests.rs`. Modify `reports.rs`, `app.rs`, `lib.rs`, `PanelWindow.tsx`, `panel/MeetingView.tsx`.

**Interfaces:**
- Consumes `PrivateModelService::pin`, `PinnedModel`, `session_changed`, `TestServer`.
- Produces `fit::RESERVED_TOKENS: usize = 1500`, `fit::estimate_tokens(&str) -> usize`, `fit::split_to_fit(text: &str, max_tokens: usize) -> Vec<String>`, `fit::shorten_to_fit(text: &str, max_tokens: usize) -> String`, `ReportGenerator::new(llm, private: Arc<PrivateModelService>, meetings, settings)`.

- [ ] Write failing tests in `fit.rs` and `reports.rs`:

```rust
assert_eq!(estimate_tokens("abcdef"), 2);
assert_eq!(estimate_tokens("会議"), 2);
let one_line = format!("Them: {}", "word ".repeat(11_000)); // an hour from one speaker
let parts = split_to_fit(&one_line, 2596);
assert!(parts.iter().all(|p| estimate_tokens(p) <= 2596));
assert_eq!(parts.join(" ").split_whitespace().count(), 11_001); // nothing lost, no word cut
// reports.rs: a short private transcript makes 1 request; the hour above makes one per part plus the report
// reports.rs: notes that do not shrink end as status "failed" after 4 rounds, without an endless loop
```

- [ ] Write `privacy_tests.rs` with a main and a private `TestServer`, the real settings, stores, session (with the fake socket from `session.rs`), chat and reports. After a private meeting whose text holds "SECRET-42" ends, run in order: its report; a failed report and a retry; a new `ReportGenerator` with `resume_unfinished`; a chat question; the main endpoint changed; the switch turned off and another chat question; a new session.

```rust
let before = main.requests().len();
// … the steps above …
assert!(main.requests()[before..].iter().all(|b| !b.contains("SECRET-42")));
assert!(private.requests().iter().any(|b| b.contains("SECRET-42")));
// without a private model: 0 new requests anywhere, status "completed", no summary
```

- [ ] Implement. `after_meeting` and `make` send a private meeting through `pin()`, once per job. A part becomes notes of at most 150 words that keep names, numbers, decisions and promises. Notes that still do not fit are split again, at most 4 rounds.
- [ ] `resume_unfinished` sets a private meeting still in "processing" to "failed" and sends nothing. `make` without a private model returns "Set a private model in Settings to make this report."
- [ ] View button: "Make report with {host}", or "Set up a private model", which opens Settings. The privacy hint's last sentence becomes "The report is made by your private model ({host})." when one is set.
- [ ] Interface check of both buttons, gate. Commit: `feat: reports for private meetings, made only by the private model`

### Task 12: Questions across meetings, app side

**Files:** Create `meeting_questions.rs`. Modify `app.rs`, `lib.rs`, `shared/types.ts`, `shared/ipc.ts`.

**Interfaces:**
- Consumes `search::rank`, `archive::lines`, `fit::*`, `PrivateModelService::pin`, `MeetingStore::read`.
- Produces `MeetingQuestions::new(llm: Arc<dyn Chat>, private: Arc<PrivateModelService>, meetings, settings) -> Arc<Self>`, `ask(&self, ask: Ask) -> Result<Value, String>`, `clear(&self)`, `Ask { question: String, meeting_id: Option<String>, include_private: bool }`, `clean_citations(text: &str, count: usize) -> String`.
- TypeScript `MeetingAnswer { text: string; sources: { n: number; meetingId: string; title: string; startTime: number; line: number }[]; leftOut: number }`. Invokes `meetings:ask (ask)` and `meetings:ask-clear`.

- [ ] Write failing tests:

```rust
assert_eq!(clean_citations("Price is 80 [1][9], due Friday [2, 7].", 2), "Price is 80 [1], due Friday [2].");
// one private and two normal meetings that all match, include_private false
assert_eq!(answer["leftOut"], 1);
assert!(!main.requests()[0].contains("PRIVATE-TITLE") && !main.requests()[0].contains("PRIVATE-SUMMARY"));
// include_private true: private server 1 request, main server 0
// include_private true, then false: the second request holds nothing from the first answer
// one open private meeting: private server only
// a practice is never a source, and an open practice can still be asked about
// context 4096: the whole request is at most 4096 - 1500 tokens
// clear() during a request: ask() returns an error and the thread stays empty
```

- [ ] Implement the request: today's date, up to 8 meetings with title, date, overview, decisions and action items (800 characters each), then numbered passages up to 12,000 characters. Meetings are chosen by their score, and free places go to the newest. The private budget is `context_tokens - RESERVED_TOKENS`, and at most a third of it goes to summaries.
- [ ] A passage is a matching line with one line before and after. Overlapping passages merge, and `line` is the best match in it. An open meeting that fits is sent whole.
- [ ] Instruct the model to answer in the answer language, from the given text only, to cite as `[n]`, and to say so when the text does not hold the answer.
- [ ] Follow-ups carry the last 3 exchanges. A change of meeting or of `include_private` starts a new thread. `clear` cancels the running request.
- [ ] Gate. Commit: `feat: questions across meetings with citations (app side)`

### Task 13: Questions across meetings, interface

**Files:** Create `panel/AskMeetings.tsx`. Modify `lib/markdown.ts`, `components/Markdown.tsx`, `panel/MeetingsTab.tsx`, `panel/MeetingView.tsx`, `scripts/mock-api.js`. Test `tests/renderer-lib.test.ts`.

**Interfaces:** Produces `renderMarkdown(source: string, citations?: number): string` and the `Markdown` props `citations?: number` and `onCite?: (n: number) => void`.

- [ ] Write failing tests:

```ts
expect(renderMarkdown("Due Friday [1].", 1)).toBe('<p>Due Friday <button type="button" class="cite" data-cite="1">1</button>.</p>')
expect(renderMarkdown("Due Friday [1].")).toBe("<p>Due Friday [1].</p>")
expect(renderMarkdown("[2]", 1)).toBe("<p>[2]</p>")
```

- [ ] Build the question box in the list ("Ask about your meetings") and in an open meeting ("Ask about this meeting"). The answer shows its sources below it. A click on a citation or source opens the meeting at that line, and Back returns to the answer.
- [ ] Show "{n} private meetings were left out" when `leftOut` is above 0, and the switch "Include private meetings" with the hint "The whole question then goes to {host}." It is disabled with the hint "Set a private model first." when none is saved. While waiting, show "Thinking…" and Cancel.
- [ ] Interface check, gate. Commit: `feat: ask about past meetings`

### Task 14: Documents, app side

**Files:** Create `documents.rs`, fixtures `app/src-tauri/tests/fixtures/{cv-tr.pdf,cv-tr.docx}`. Modify `Cargo.toml`, `chat.rs`, `chat/tests.rs`, `chat_sim.rs`, `app.rs`, `lib.rs`, `shared/types.ts`, `shared/ipc.ts`.

**Interfaces:** Produces
- `documents::extract(name: &str, bytes: Vec<u8>) -> Result<String, String>` and `async extract_apart(name: String, bytes: Vec<u8>) -> Result<String, String>` (`spawn_blocking`, 30-second limit; a panic becomes an error).
- `DocumentStore::new(file: PathBuf)` with `list()`, `add(name, text)`, `set_enabled(id, bool)`, `remove(id)`, `for_question(&self, question: &str, max_chars: usize) -> String`.
- `ChatDeps.documents: Option<Arc<dyn Fn(&str) -> String + Send + Sync>>`, and `compose_system_prompt(prompt, answer_length, language_instruction, documents: &str)`.
- TypeScript `DocumentInfo { id, name, chars, enabled }`. Invokes `documents:list`, `documents:extract (name, base64) -> { text }`, `documents:add (name, text)`, `documents:toggle (id, enabled)`, `documents:remove (id)`. The last three return the list.

- [ ] Make the fixtures from a made-up Turkish CV with the words "Çağrı Işık", "müşteri", "ölçeklenebilir", "ofisi": the DOCX with `textutil -convert docx`, the PDF with Chrome's headless `--print-to-pdf`.
- [ ] Write failing tests:

```rust
for f in ["cv-tr.pdf", "cv-tr.docx"] {
    let text = extract(f, std::fs::read(fixture(f)).unwrap()).unwrap();
    for w in ["Çağrı Işık", "müşteri", "ölçeklenebilir", "ofisi"] { assert!(text.contains(w), "{f}: {w}"); }
}
assert!(extract("a.pdf", b"not a pdf".to_vec()).is_err());
assert!(extract("a.docx", vec![]).is_err());
assert!(extract("a.exe", b"MZ".to_vec()).is_err());
assert!(extract("big.txt", vec![b'a'; 10 * 1024 * 1024 + 1]).is_err());
// for_question: 5,000 characters in total come back whole; 30,000 come back as matching passages, at most 12,000
// for_question: a switched-off document never appears
// chat/tests.rs: the document text is in the system message, and so is the "Not in your notes:" rule
```

- [ ] Implement `extract`. Clean the text: split the joined letters ﬀ ﬁ ﬂ ﬃ ﬄ, trim line ends, and keep at most one blank line in a row. (A trial with Chrome's PDF gave "oﬁsi", which search would miss.) Read `word/document.xml` up to 20 MB: `w:t` text, a new line for `w:p` and `w:br`, a tab for `w:tab`.
- [ ] Messages: no text in a PDF, "This PDF has no text in it. It is probably a scan."; locked or broken, "This file could not be read."; wrong type, "Use a PDF, DOCX, TXT or MD file."; too large, "The file is larger than 10 MB."
- [ ] Chat asks for documents with the question plus the last thing heard. Screen analysis passes an empty question, so it gets documents only when they fit whole.
- [ ] Add this rule to `compose_system_prompt` for every prompt, after the background and documents: `Facts about the user (experience, employers, projects, numbers) may come only from the background, the documents or what the user said here. If the answer needs one that is missing, give the general answer without claiming it, and add one last catch point that starts with "Not in your notes:" and names it. That catch point is the only place to mention missing information.` This keeps the bold sentence sayable, which the default prompt requires.
- [ ] Gate. Commit: `feat: documents as background for answers (app side)`

### Task 15: About me and instructions

**Files:** Create `panel/AboutMe.tsx`. Modify `PanelWindow.tsx`, `scripts/mock-api.js`.

**Interfaces:** Consumes the `documents:*` invokes of Task 14 and `settings:update`.

- [ ] Settings row "About me and instructions" opens a page with two text fields for the active prompt, Instructions and Background notes, saved together through `settings:update { prompts }`. Other prompts stay unchanged. "Reset instructions" puts the default text back in the field.
- [ ] Documents list with a switch and a remove button per file. "Add file" opens a file input (`.pdf,.docx,.txt,.md`), sends base64, and shows the extracted text in an editable field with Save and Cancel. Nothing is stored before Save.
- [ ] Leaving the page with unsaved text asks "Discard your changes?".
- [ ] Interface check: add, edit, switch off, remove, and a failing file. Gate.
- [ ] Commit: `feat: edit instructions and add documents in the app`

### Task 16: Voice and practice recording

**Files:** Create `speech_out.rs`. Modify `session.rs`, `app.rs`, `lib.rs`, `shared/types.ts`, `MainWindow.tsx`.

**Interfaces:** Produces
- `speech_out::Voice` (async trait): `speak(&self, text: &str, language: &str, cancel: CancellationToken) -> bool`, false when there is no voice. `SystemVoice` implements it. `pick_voice(listing: &str, language: &str) -> Option<String>`.
- `RecordingSession::{start_practice() -> Result<(), String>, is_practice() -> bool, set_muted(bool), settle(quiet: Duration, max: Duration), segment_count() -> usize, segments_from(usize) -> Vec<Segment>, end_practice()}`; `start_practice` and `settle` are async. `SessionState.practice?: boolean`.

- [ ] Write failing tests:

```rust
let listing = "Samantha            en_US    # Hello\nYelda               tr_TR    # Merhaba, benim adım Yelda.\n";
assert_eq!(pick_voice(listing, "tr").as_deref(), Some("Yelda"));
assert_eq!(pick_voice(listing, "ja"), None);
// session.rs, practice: state()["audioSource"] is "microphone" whatever the setting is
// session.rs, muted: send_audio(&[1; 8]) reaches the engine as eight zero bytes
// session.rs, practice: draft() is None, finish() returns None, and the store stays empty
// session.rs: start_practice() during a meeting returns "Finish the current meeting first."
```

- [ ] Implement. Muted audio becomes silence instead of stopping, so the speech engine closes the last sentence by itself. `settle` returns when no interim text is open and `quiet` has passed, or at `max`, and then calls `flush()`.
- [ ] `SystemVoice` passes text through stdin to `say -v <voice> -f -` and to PowerShell `System.Speech` (UTF-8, no window), and as the argument after `--` to `spd-say -w -l <lang>`. Kill the process when cancelled.
- [ ] During practice: no auto-answer, no suggestions or rail, no autosave. The toolbar hides Pause and Finish and shows "Practice".
- [ ] Play one Turkish and one English sentence through a test marked `#[ignore]`. Report Windows and Linux as not tested.
- [ ] Gate. Commit: `feat: system voice and a practice recording mode`

### Task 17: Practice conversation, app side

**Files:** Create `practice.rs`. Modify `reports.rs`, `app.rs`, `archive.rs`, `lib.rs`, `shared/types.ts`, `shared/ipc.ts`.

**Interfaces:**
- Consumes Task 16's session methods and `Voice`, `PrivateModelService::pin`, `DocumentStore::for_question`, `fit::*`.
- Produces `PracticeService::new(PracticeDeps { session, llm, private, meetings, settings, documents, voice }) -> Arc<Self>` with `start(PracticeInput { who, topic, questions: u8, use_documents }) -> Result<(), String>`, `next()`, `finish()`, `cancel()`, `state() -> Value`, `write_feedback(&self, meeting_id: &str) -> Result<(), String>`, and `parse_feedback(text: &str, turns: &[(String, String)]) -> Value`.
- TypeScript `PracticeState { phase: "idle" | "preparing" | "speaking" | "answering" | "feedback" | "error"; n: number; total: number; question: string; voice: boolean; meetingId: string | null; error: string | null }`, `PracticeFeedback { worked: string[]; improve: string[]; answers: { question: string; said: string; better: string }[]; shortened: boolean }`, `MeetingView.feedback: PracticeFeedback | null`. Invokes `practice:start`, `practice:next`, `practice:finish`, `practice:cancel`, `practice:state`. Event `practice:state`.

- [ ] Write failing tests with a fake voice, the fake socket and a `TestServer`:

```rust
// 3 questions, 3 answers: 3 question requests and 1 feedback request; request 2 holds the first answer
assert_eq!(meeting.kind.as_deref(), Some("practice"));
assert_eq!(meeting.transcript[0].channel.as_deref(), Some("them")); // the question
// words heard while the voice speaks are in no answer
// next() twice at once: n goes from 1 to 2, not 3
// next() without speech: the answer is "" and the practice goes on
// nothing said at all: no meeting is saved, phase "idle"
// kept on this computer, no private model: start() is an error, 0 requests on both servers
// kept on this computer, with one: main server 0 requests, meeting.local_only == Some(true)
// parse_feedback: "said" is the transcript's text, never the model's; a missing part gives an empty "better"
// feedback request fails: the practice is saved with status "failed", and write_feedback fills it later
```

- [ ] Implement. Questions and voice use the meeting language, feedback the answer language. Ask for one question of at most 40 words at a time. Mute from before the voice starts until 400 ms after it ends. `next` mutes and calls `settle(600 ms, 4 s)`.
- [ ] Choose the model before each request: `pin()` when `session.is_private()`, else the main one.
- [ ] Feedback comes back under the headers `WORKED`, `IMPROVE` and `ANSWER 1` to `ANSWER n`. When the answers do not fit a private model, each is shortened to an equal share and `shortened` is true.
- [ ] `meetings:report` sends a practice to `write_feedback`. `resume_unfinished` skips practices and marks unfinished ones "failed". A session ended from outside cancels the practice.
- [ ] Gate. Commit: `feat: practice conversation with spoken questions (app side)`

### Task 18: Practice, interface

**Files:** Create `panel/Practice.tsx`. Modify `panel/MeetingsTab.tsx`, `panel/MeetingView.tsx`, `scripts/mock-api.js`.

**Interfaces:** Consumes the `practice:*` channels, `PracticeState` and `PracticeFeedback` of Task 17.

- [ ] "Practice" in the Meetings tab opens a form: "Who are you talking to?", "What is it about?", number of questions (3, 5, 8; default 5), "Use my documents". Start needs both texts and a usable model: the main endpoint, or the private model when the privacy switch is on. Otherwise the form says what is missing.
- [ ] Running view: "Question 2 of 5", the question, "Speaking…" or "Your turn", the live words, and Next, End now and Cancel. Without a voice it says "No voice for this language: read the question."
- [ ] Feedback view: what worked, what to improve, then per question what was said and the stronger version. Show "Long answers were shortened to fit the model." when `shortened` is true. The list shows "Practice".
- [ ] Interface check of every phase through `window.mock.emit("practice:state", …)`, gate. Commit: `feat: practice in the Meetings tab`

### Task 19: Documentation and full check

**Files:** Modify `README.md`, `CLAUDE.md`, `shared/i18n/locales/en.json`, `shared/i18n/locales/tr.json`, `shared/i18n/catalogs.ts`, this plan.

- [ ] Run `node scripts/i18n.mjs extract`. Translate every text that is in `shared/i18n/locales/en.json` and missing in `tr.json` into Turkish by hand, without the translation script (the user's decision). Follow the wording that `tr.json` already uses, and keep placeholders such as `{host}` and `{n}` as they are. Then run `node scripts/i18n.mjs build`.
- [ ] Check that no key of `en.json` is missing in `tr.json`, that the placeholders match, and look at every new screen in Turkish at 528 px and 380 px width. In all languages other than Turkish, new text shows in English until the user runs the translation script.
- [ ] Add a short "This fork" section at the top of `README.md`. Leave the translated READMEs alone. Update the statements in `CLAUDE.md` that are no longer true: `keepMeetingsLocal`, the relay as the default, setting steps, new modules, and the preview command.
- [ ] Run at the same time: the gate, the relay tests, and `npx vite build --config vite.tauri.config.mts`. Then regenerate `src-tauri/generated` and run `git diff --exit-code -- src-tauri/generated`.
- [ ] Run the app on a throwaway profile whose endpoint is a small local server in a temporary folder that answers "OK": `IGPT_SMOKE=1`, plus `IGPT_SMOKE_WAV` with a file made by `say`. Expected: `utterances` is not empty and `chat.kind` is `text`.
- [ ] Ask the user before three real checks: one meeting with their own endpoint, the time to the first word at 5 and at 60 minutes of memory, and one spoken practice.
- [ ] Write what was not tested (Windows and Linux at least) under "Not tested". Commit: `docs: own-key fork, new features and checks`

---

## Baseline

Measured on 2026-12-27 on macOS arm64 (Node 24.22.2, cargo 1.97.0), before any change. Nothing failed.

| Command | Pass | Fail | Skipped | Time |
|---|---|---|---|---|
| `npm run typecheck` | clean | 0 | - | 5 s |
| `npm test` | 151 tests in 17 files | 0 | 0 | 3 s |
| `cargo test --lib`, first build | 76 | 0 | 0 ignored | 92 s |
| `cargo test --lib`, warm | 76 | 0 | 0 ignored | 2 s |
| `cd relay && npm test` | 46 | 0 | 0 | 2 s |

`npm install`, `npm ci` and the builds left the lock files unchanged.

## Not tested

What was checked, on 2026-12-27 and 2026-12-28: a debug build on one Mac (Apple M4 Pro, macOS 26.6.2, in Turkish). The model was a local test server with fixed answers, and the interface ran in Chromium with a fake app (`vite.mock.config.mts`). The speech came from files: sentences made with `say`, and for Turkish also 429 clips of public recordings and a call of two minutes (`docs/turkish-speech.md`). In the real app these were run: short meetings in Turkish and English and that call, finished with the last sample. Their stored lines were read, and in Turkish also the text file and the message of an endpoint that does not answer. Everything below is open.

**Left for the user**

1. One meeting in Turkish with the user's own endpoint and microphone.
2. The Turkish questions of `app/scripts/chat-sim-tr.json` against that endpoint (command in `CLAUDE.md`). It counts what auto-answer misses and what it answers for no reason.
3. The time to the first word with 5 and with 60 minutes of memory.
4. One spoken practice.

**Systems**

- Windows and Linux: nothing was run or compiled there. New and untried on them: the system voices (System.Speech, `spd-say`), the choice of a "Natural" voice on Windows, the process that reads a document, windows and tray. On Windows also key storage, whose code in `secret_box.rs` changed. On Linux also the Answer button without system audio.
- Linux: the list that `spd-say -L` prints was read in unit tests only, never from a real speech-dispatcher. That it reads a question from its input was read in the source of versions 0.9.1 to 0.12.1.
- Turkish on Windows, Linux and Intel Macs: the second pass is Qwen there and sentences are not cut by sound. It was measured on the processor of the M4 only, where conversation stays far behind the Mac's result (`docs/turkish-speech.md`, "Other computers").
- Intel Macs and older macOS versions.
- A real profile of the original app, with its settings, meetings and key. Old files are read in unit tests only.
- The workflows in `.github/`, because nothing was pushed.
- The second server for the speech models. The download used Hugging Face only.
- Release builds were made on 2026-12-28 and never started. Only the document reader and the two speech workers of one were run, from inside the bundle. The installer, starting with the system and an update from a feed were not tried. Only the rule "no feed, no update" has a test. The speed of the search was measured with a release build of the tests.

**AI**

- No real provider or model was asked. How good answers, reports, citations, practice questions and feedback are, and whether small models keep to the format, is not known.
- So nobody has seen what the Turkish instruction and the reworded prompts change, in Turkish or in English. The prompts say that headers and JSON keys stay English; a model that translates them anyway gives no report or no suggestions.
- Auto-answer, suggested questions and screen analysis in the real app. They send text of a running meeting to the main endpoint, so no run has shown that way.
- Turkish sentences are now finished earlier and more of them are heard. In the "always" mode auto-answer therefore sends more requests, and a question with a pause of more than 0.7 seconds in it counts as two.
- Real speed: long reports on a slow model, the 10-minute limit, and a transcript that is split for a real context size.
- A saved key: the test endpoints had none, so the Mac's keychain was not used in the running app, for the main key or for the private model.
- A private model on another computer: the question before saving was seen in the preview only.
- Text stayed off the main endpoint after a private meeting in every run and in `privacy_tests.rs`. Follow-up questions about a private meeting were not asked in the real app.

**Sound**

- The real microphone, real call audio and the permission questions of macOS. In the app the files played the other side only; both sides at once went through the speech worker, not through the app.
- A sound device that changes or disappears during a meeting, a headset that opens its own microphone, and system audio without the permission. The code that decides is tested with made-up devices; no stream was opened on a real one. The tap for the other side was made on this Mac and taken back, but nothing listened to it, because macOS would have asked for the permission.
- Nothing was played aloud: the voice in a practice, stopping it, and whether the microphone hears it.
- A downloaded voice. None is installed here, so the names "(Geliştirilmiş)" and "(Yüksek Kaliteli)" come from macOS's own table and not from a real `say -v ?`.
- Pausing, resuming and changing the meeting language while the real engine listens. A second model that arrived during a meeting was tried in the real app: it joined after the first words.
- Meetings of real length. The longest one in the app was two minutes. A second pass that falls behind, a lost engine and an hour of transcript were seen in unit tests only.

**Interface in the real app**

- The Meetings tab with search, an opened meeting, questions, documents, "About me" and practice were used in the preview only, not in the system's web view. The same goes for the language names, which need `Intl.DisplayNames` there.
- The toolbar when it grows at the edge of the screen. The screen was locked when that was tried.
- ⌘Q and a log out by hand in the middle of a meeting. A test run sent the app what they send, and a `kill` too, and the meeting was in the archive afterwards. A full disk was tried in a unit test on a small disk image, and its line on the toolbar in the preview only.
- The native file picker: whether it opens above the panel, and whether it shows in a screen share while stealth mode is on.
- Stealth mode in a real screen share, and the global shortcuts (the test profiles had none). Recording new keys was tried in the preview only: whether the system's web view gets ⌘Q, ⌘W or ⌘H before the menu does is not known. macOS gives the same keys to two apps without an error, so on a Mac the app cannot say that another one uses them. Which of the two then acts was not tried. VoiceOver uses Ctrl+Option too, and macOS can switch the keyboard with Ctrl+Option+Space. Nobody has tried who gets the keys then. The defaults leave out Rectangle's keys for halves and the centre. Ctrl+Option+Enter is its default for Maximize; on this Mac that has other keys. Alt+Shift was not tried on Windows or Linux, where it can also switch the keyboard language.
- New texts in the other languages are English until the translation script runs, so their width was not looked at.

**Known gaps, not fixed**

- On Linux there is no system audio: the sound library knows one default device for both directions, and it hands out the microphone. The other side is heard only through a "Monitor of …" device chosen as the microphone, and the app says so. Whether the sound library lists such a device was not tried.
- On Windows system audio is the sound of the default output. A call that plays on another device is not heard; after 30 seconds without any sound the app says what to look at. A Mac hears every output.
- A crash loses what was said since the last minute, and a sentence that was not finished then.
- Quit and a log out do not ask about unsaved text in "About me and instructions". It is lost.
- When the permission for system audio is missing, the app says so only after 30 seconds of silence. The check that would know it at once can bring up the question itself, and then no program on the Mac has any sound until it is answered.
- A side whose device is lost every third second is opened again each time without a notice. About a fifth of its sound can be missing. The log has every loss.
- The tap hands its sound on under a lock and allocates while it does. One project reports that macOS replaces the sound with silence for good after many late callbacks. No line would come then, because something was heard before.
- A private model at a home address such as `192.168.1.20` is trusted in every network. On a laptop in another network a report could go to whatever answers at that address.
- On Linux the picture of a screen analysis can show the app's own panel, also with a private meeting in it, and goes to the main model.
- On Windows a voice named "Natural" is preferred, also when it is one that speaks over the internet. The question of a private practice would then leave the computer.
- With `IGPT_RELAY_URL` set, the account sync uploads practices like meetings.
- An old profile keeps its account token in `settings.json`. It is never sent, and the app has no way to remove it.
- The log leaves out a server's words when they repeat the request. A few rare spellings still pass: octal codes, or a number before each word.
- Other voices behind the speaker, less than 18 dB below, make a Turkish sentence end late, by up to 28 seconds. Its text is complete, but an automatic answer to it is late too.
- macOS sometimes compiles the graphics library again, which takes 16 seconds. Until the second pass is ready, sentences stay as the live model wrote them, and in Turkish those that the live model did not hear are lost. The app warms the pass up at start, which covers a new copy of the app but not every later time.
- "Evet" and "Hıhı" that one person says while another speaks are lost when both are in the same channel.
- The Turkish search knows the endings by rule and by short lists of words. Of the reviewer's 1,376 pairs 44 are still wrong, most of them arguable or different only in a mark (dış, diş). For the first 1,132 the lists were made with the pairs at hand. The other 244 came later from other topics, and 6 of them were wrong before anybody had looked at them. Some verb forms are not found from another one (olması, olmaz).
