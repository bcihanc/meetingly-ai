---
title: CLAUDE.md
created: 2026-12-27
updated: 2026-12-27
---

# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

Meetingly is a desktop AI assistant for live calls: it captures microphone and call audio, transcribes it on the computer, and answers questions in an overlay window.

## Two desktop apps, one interface

- `app/src-tauri/` (Rust, Tauri 2) is the shipped desktop app since 1.3.5 (the README still lists Linux on Electron 1.3.4). New desktop behaviour goes here.
- `app/electron/` is the previous app. Most Rust services are ports of a file in `electron/services/` and name it in their module header (`chat.rs` ← `chat.ts`).
- `app/src/` (React) is the interface of both. `app/shared/` holds the types, IPC contract, default prompts and settings, and translations.
- `relay/` is the Node service behind the hosted plans. The account and sync service (`account.meetinglyai.com`) is not in this repo.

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
npm run typecheck                               # both tsconfigs: src + electron/tests/scripts
npm test                                        # vitest
npx vitest run tests/chat.test.ts               # one file; add -t "<name>" for one test
```

In `app/src-tauri/` (needs `fetch:asr` and the `dist-tauri` build first):

```bash
cargo run
cargo test --lib
cargo test --lib chat::tests                    # one module, or a full test path
IGPT_SMOKE=1 MEETINGLY_USER_DATA=<temp dir> cargo run   # end-to-end self-check, prints SMOKE_REPORT and quits
```

In `relay/`: `npm ci`, `npm test`, `node --test plans.test.mjs` for one file.

The app version is `version` in `app/package.json` (and `package-lock.json`); `tauri.conf.json` reads it from there. Leave `Cargo.toml` at 0.0.0.

There is no linter. The Rust code is not rustfmt-formatted, so `cargo fmt` rewrites most files; don't run it.

CI runs the typecheck, vitest and relay tests on pull requests. The Rust tests run only in `rust-builds.yml`, on pushes to `main` or `tauri`, so run them locally before opening a pull request.

### Running the app safely

- Without `MEETINGLY_USER_DATA`, `cargo run` uses the installed app's real profile (settings, meetings, account link).
- Setting it does not isolate everything: transcripts still go to `Documents/Meetingly`, and macOS and Linux share one keychain entry for the API key.
- Quit the installed app first. Only one instance runs, so `cargo run` may just bring the installed one forward.
- The defaults are the production relay and account service. Override them with `IGPT_RELAY_URL` and `IGPT_CLOUD_URL`. `IGPT_SMOKE=1` also sends one AI request, to the relay or to the profile's own endpoint.
- `ok: true` in `SMOKE_REPORT` only means both windows showed and the chat holds a message, even an error. Transcription runs only with `IGPT_SMOKE_WAV=<16 kHz mono 16-bit wav>`; read `utterances`, `listenError` and `chat.kind`.
- `MEETINGLY_MODEL_DIR` points a throwaway profile at speech models that are already downloaded (over 1 GB).
- `app/scripts/publish-release.sh`, `app/scripts/publish-rust.sh` and `relay/deploy.sh` write to the live server over ssh.

## Generated files

| File | Source | Regenerate (in `app/`) |
|---|---|---|
| `src-tauri/generated/*` | `shared/{types,cloud,ipc}.ts`, `SUGGEST_PROMPT` | `npx esbuild scripts/export-shared.ts --bundle --platform=node --format=cjs --outfile=/tmp/export-shared.cjs && node /tmp/export-shared.cjs .` |
| `shared/i18n/locales/en.json` | `t("…")` / `tv("…")` calls in TS and Rust, labels in `shared/types.ts` | `node scripts/i18n.mjs extract` |
| `shared/i18n/catalogs.ts` | `locales/*.json` | `node scripts/i18n.mjs build` |
| `README.<lang>.md` | `README.md`, `docs/readme-i18n/` | `python docs/readme_i18n.py build` (repo root) |

`rust-builds.yml` fails when `src-tauri/generated` is out of date, but it does not run on pull requests or for changes only under `app/electron/`, such as `SUGGEST_PROMPT`.

Translating new strings (`scripts/i18n_translate.py`, `readme_i18n.py translate`) needs the AI gateway key; until then they show in English.

## Architecture

### IPC

The interface talks to the app only through `window.api` (`invoke`, `on`, `platform`), typed in `shared/ipc.ts`. In Electron `preload.ts` provides it. In Tauri `src-tauri/src/bridge.js` does: every `invoke` goes through one command, `ipc_invoke` in `lib.rs`, to the `match` in `App::invoke` (`app.rs`), and `on` listens to Tauri events. `src/lib/audio.ts` also checks for Tauri, because Rust captures audio natively and Electron captures it in the page.

Rust does not check channels or payloads against the TypeScript contract.

- A new invoke channel needs its `InvokeMap` and `INVOKE_CHANNELS` entries in `shared/ipc.ts` and a `match` arm in `app.rs`.
- A new event needs its `EventMap` and `EVENT_CHANNELS` entries and an emit, normally in `wire_events` (`app.rs`).
- Both need a regenerated `shared.json`, or CI fails.

A new setting needs:

1. the `Settings` type and `DEFAULT_SETTINGS` in `shared/types.ts`,
2. `CLOUD_SETTING_KEYS` in `shared/cloud.ts` if it syncs to the account (prompts sync separately, in `cloud.rs`),
3. `Settings`, `normalize()` and its `known` list in `settings.rs`,
4. `EDITABLE` in `app.rs`, which drops any other key the interface sends, and the boolean check below it,
5. a regenerated `shared.json`: Rust reads the defaults and the synced keys only from there.

### From audio to answer

`App::start` (`app.rs`) builds the services. They don't know about windows: most emit named JSON events (`events.rs`), and `wire_events` forwards those to the windows and to other services. Some links are elsewhere: callbacks passed in `App::start`, and `cloud.rs` subscribes to the settings and meeting stores itself.

1. `audio_capture.rs` produces 16 kHz stereo PCM: left is the microphone ("you"), right is system audio ("them"). On Linux, call audio comes from a "Monitor of …" device chosen as the microphone. The panel starts capture with `audio:start` when the session records.
2. `session.rs` owns the one recording session and picks the engine. `local_asr.rs` is the default. `deepgram.rs` (through the relay) runs only when the user selected cloud transcription, on the Unlimited plan, without an own key.
3. `local_asr.rs` runs the model in a child process, the same executable started with `--asr-worker`. For most languages (`refine_model_for` in `asr_model.rs`) a second worker rewrites each finished utterance more accurately; `refine_queue.rs` keeps the order within each side and falls back to the live text.
4. Each `utterance` event goes to `chat.rs` (auto-answer) and `suggestions.rs`. Auto-answer skips the "you" side, which exists only with on-device transcription: Deepgram gets both sides mixed into one channel.
5. When a session finishes, `meetings.rs` stores the meeting, `transcript_files.rs` writes the final .txt (also saved every minute while listening), and `reports.rs` writes the summary in the background. With a linked account `cloud.rs` uploads the meeting, usually first as "processing" and again with the report.

In the "questions" mode auto-answer lets the model decline with `[no-answer]` (`SKIP_TOKEN`), so a check stays invisible until the first words show it is an answer. In "always" mode every utterance is answered. `--chat-sim` measures this against the real model.

### AI requests

`llm.rs` sends every AI request (except the check in `own_key.rs` when a key is saved) either to the relay or, when the user saved their own key, straight to their endpoint. The app never picks a hosted model: it sends `X-Meetingly-Task` and the relay chooses (`relay/models.mjs`).

`relay/plans.mjs` holds the budgets and is the source for plan numbers; the table in `relay/README.md` lags behind it. Limits come back as 429 with an error `code`; sign-in and plan refusals use 401, 403 and 503. `llm.rs` words each code for the user, and `chat.rs`, `suggestions.rs` and `reports.rs` also act on some, so installed apps depend on the existing codes. `APP_TOKEN` is in both `shared/relay.ts` and `llm.rs`, and must match the relay's environment.

### Data that must stay compatible

- The Rust app reads the Electron app's profile in place (`settings.json` with `__v`, `meetings.json`, and on Windows the sealed API key). Changes to these formats must keep reading old files.
- "Keep meetings on this computer" (`keepMeetingsLocal`) means no report, no upload and no cloud transcription; only live answers, suggestions and screen analysis still go to the AI. When the session finishes it is stored on the meeting as `localOnly`, and code that handles stored meetings must check that flag.
- The saved API key and the account token are never sent back to the interface: it only sees `settings.view()`.
- Change meetings with `meetings.update` on the stored copy, not by saving an older snapshot, because sync and reports write at the same time. `update` is a read then a write, not atomic. `import_meeting` in `cloud.rs` is the exception and replaces the whole record.

### Translations

The English text is the key: `t("Start listening")` in TypeScript, `t` / `tv` in Rust. Pass a string literal, or put the text in a `label` or `*_LABELS` entry in `shared/types.ts`; the extractor misses anything else. Prompts sent to the model are not translated.
