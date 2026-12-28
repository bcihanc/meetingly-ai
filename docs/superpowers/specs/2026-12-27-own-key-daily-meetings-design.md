---
title: Own-key Meetingly for daily meetings
created: 2026-12-27
updated: 2026-12-28
---

# Own-key Meetingly for daily meetings

One design for the whole round. Status: approved by the user on 2026-12-27.

## Why

The user runs this fork with their own API key and wants it to serve people who are in meetings every day. Today the app is built around a hosted account, and parts of it do not work without one.

| Found in the code | Effect with an own key and no account |
|---|---|
| A report is written for each meeting, but no screen shows it (`meetings.json` only) | The report is made and never seen |
| Instructions and background notes can only be edited on the web dashboard | No way to enter a CV or instructions |
| Release builds install newer versions from the original project (`updater.rs`) | An upstream release would replace this fork's app |
| An AI request may take 90 seconds, and one that fails to answer is sent once more (`llm.rs`) | A long report on a local model fails |
| The saved .txt goes to the Documents folder, which iCloud or OneDrive may sync (`app.rs`) | A meeting "kept on this computer" can still be uploaded |

## Goals

1. Everything works with an own key alone: no plan, no account.
2. Answers can look back 5 minutes to 1 hour.
3. Past meetings can be read, searched and questioned in the app.
4. Meetings kept on this computer can have a report too.
5. CV and other documents can be added as files.
6. A conversation can be practised out loud beforehand.

**Not in this round:** calendar sync, telling several remote speakers apart, phone app, sharing, deleting meetings in the app, changes to `relay/`, or to the Electron app beyond the shared suggestions prompt and what the shared types need.

## Private meetings

A private meeting is one recorded with "Keep meetings on this computer". The user chose this rule on 2026-12-27:

| When | Where its text may go |
|---|---|
| During the meeting: answers, auto-answer, suggestions, screen analysis | The main key, as today. The setting says so in plain words |
| After it ends: report, questions about it | The private model only |
| Sync, main-key reports, questions across meetings by default | Nowhere |

- A meeting is private if the switch was on at any moment during it. Turning the switch off midway does not undo that.
- When a private meeting ends, its transcript and chat are no longer attached to new chat requests. Follow-up questions go through the Meetings tab.
- A reply or suggestion that arrives late belongs to the session that asked for it, never to the next one.
- Each private job reads the private model's address once, at its start. If none is set, the job stops with a message.
- Private meetings from before this change are never processed on their own. Making a report or including them in a question is a button that names the model's host.
- The .txt of a private meeting is saved in the app's own data folder instead of Documents. Files already in Documents stay there.

## Part 0. Own key first

- The interface loses sign-in, plan, upgrade and dashboard buttons, and the tray loses "Open web dashboard" and "Guide".
- Without a saved endpoint, the Answers tab shows the own-key form instead of the sign-up line, and AI requests are refused inside the app. Transcription still works. An endpoint without a key, such as Ollama, counts as saved.
- Auto-answer and suggested questions depend only on a saved endpoint.
- The hosted relay is used only when `IGPT_RELAY_URL` is set, for development. Account sync and the plan service never start, and the dashboard shortcut is no longer registered.
- Speech models download from Hugging Face first. The original project's server becomes the fallback. The checksum is verified either way.
- Self-update is off unless `MEETINGLY_UPDATE_URL` is set.
- `relay/`, `cloud.rs` and the Electron app stay in the repo unused, so upstream changes still merge.
- The Finish button always shows the saved .txt until part 2 is in, then opens the meeting in the Meetings tab.

Two bugs are fixed here:

- **Answer button.** It answers the last thing the other side said. It uses the user's own words only when no other side is captured.
- **Chat between meetings.** Requests carry only messages from the current session. Older messages stay on screen above a divider.

## Part 1. Conversation memory

- Settings row "Conversation memory": 5, 10, 15, 30, 45 or 60 minutes. Default 15.
- It applies to typed questions, the Answer button, quick actions, auto-answer and suggested questions. "Recap so far" always reads 60 minutes.
- Time counts back from the last thing heard, so a pause does not empty the memory. It never holds less than today's 4000 characters (3000 for suggestions).
- An unknown saved value becomes 15.
- Hint: "Longer memory sends more text with every request. A local model also needs a larger context size."

Estimated transcript tokens. Assumed: 900 characters a minute, 4 characters per token, one automatic check every 20 seconds. The real number of checks follows how often the other side speaks.

| Memory | Per request | Per hour with auto-answer, once full |
|---|---|---|
| 5 min | 1,100 | 0.2M |
| 15 min | 3,400 | 0.6M |
| 60 min | 13,500 | 2.4M |

## Part 2. Meetings tab

A fourth tab in the panel, next to Answers, Transcript and Settings.

```
[Answers] [Transcript] [Meetings] [Settings]
 Search meetings...                [Practice]
 Today
   Weekly sync          42 min   report ready
   Acme pricing call    18 min   private
 Yesterday
   ...
```

- Opening a meeting shows its report first (summary, decisions, action items, next steps), then the transcript.
- Search looks in titles, reports and transcripts, and opens the meeting at the matching line.
- Buttons: copy report, copy transcript, and, while a meeting has no report, make it or try again. A finished report is not made again.
- Rust returns the list without transcripts, and only the matching lines for a search. The full archive never goes to the page.

## Part 3. Private model and reports

- Settings gets "Private model": address, model, optional key and context size (default 4096 tokens). It may be Ollama on this computer or the user's own server.
- It is used only for private meetings after they end, and for practice while the switch is on. If it is not set, private meetings get no report, as today.
- With it set, the report of a new private meeting is made when the meeting ends. One interrupted by a quit is not resumed on its own: the meeting shows the report button.
- The app does not guess whether an address is private. For an address outside this computer and the local network, or an Ollama model name ending in `cloud`, it says that text leaves the computer and asks the user to confirm.
- Requests to it never fall back to the main key and do not follow redirects to another host.
- A transcript that does not fit the context size is split. 1500 tokens stay free for instructions and the reply, and a token is counted as 3 characters, or 1 for Chinese, Japanese and Korean. Each part becomes notes, and the notes become one report.
- A report request, for both models, may take up to 10 minutes and is not repeated after a timeout (also not after HTTP 408, 504 or 524).
- The setting's text changes from "No meeting report" to say that the report uses the private model when one is set.

## Part 4. Questions across meetings

- A question box in the Meetings tab asks about all meetings, or only the open one.
- Local word search picks the passages. One AI request gets the titles, dates and summaries of the best matching meetings plus up to 12,000 characters of numbered passages, or fewer when the private model's context size is smaller.
- The answer cites passages as [1], [2]. A click opens the meeting at that line. Numbers that were not in the request are removed.
- Private meetings are left out before the search, titles and summaries included, and the answer says how many were left out. Asking about one open private meeting uses the private model. "Include private meetings" sends the whole question to the private model and starts a fresh thread, so earlier private answers never go to the main key. It is disabled when no private model is set.
- Word search lowercases. In Turkish texts a word also matches its other forms (Part 7). In other languages the first five letters decide, and Chinese and Japanese use letter pairs.

## Part 5. Instructions and documents

- Settings gets "About me and instructions": the active prompt's instructions and background notes, editable in the app.
- "Add file" takes PDF, DOCX, TXT and MD up to 10 MB. The extracted text is shown before saving. A scanned PDF without text gets a clear message.
- Documents have their own file, `documents.json`, not the notes field. Each has an on/off switch.
- Switched-on documents up to 12,000 characters in total go with every answer. Above that, the passages that match the question go first, found with the search from part 4, and the beginnings of the documents fill the rest.
- The answer instructions gain one rule: a claim about the user's own experience must be in the notes or documents. Otherwise the answer says so and gives the general answer.
- PDF text comes from `pdf-extract`, run apart from the app's main work so a broken file only fails that import. DOCX is read with `zip` and `quick-xml`.

## Part 6. Practice conversation

- "Practice" in the Meetings tab asks who the user is talking to and about what, how many questions (3, 5 or 8), and whether to use the documents. It fits an interview, a customer call or a review talk.
- The app reads each question aloud and shows it. Practice records the microphone only, and ignores it while the app speaks, so it does not hear itself.
- The user answers out loud and presses Next. The app never cuts in after a silence. The next question follows from the answer.
- At the end one request writes the feedback: what worked, what to improve, and a stronger version of each answer that quotes what was said.
- The practice is saved in the Meetings tab with a "Practice" label. It is left out of questions across meetings.
- With "Keep meetings on this computer" on, practice uses the private model only, and does not start without one. A practice that turns private midway goes on with the private model, and ends when there is none.
- Speech uses the system's voice: `say` on macOS, the Windows speech service, `spd-say` on Linux. Without a voice for the language, the question is only shown.
- Auto-answer and suggested questions are off during practice.

## Part 7. Turkish first

The user said on 2026-12-27 that the app will be used mostly in Turkish, so Turkish must have the best quality it can reach.

- **Speech.** Today Turkish has only the live model. A better model writes each finished Turkish sentence again, as English already has it. Which one is decided by measuring real Turkish speech. The known invented sentences are refused. A few short ones over noise still get through (4 texts in 185 clips without speech). Sentences are cut by sound, so speech that the live model does not hear is written too. Whisper and the cut by sound are for Macs with an Apple chip; other computers use Qwen3-ASR and the live words.
- **Finish.** The last sentence is completed and improved too. Finish may take up to 3 seconds for it.
- **Answers.** A new installation answers in the system language. The instruction for Turkish asks for natural spoken Turkish, not translated English.
- **Search.** Turkish endings and changing consonants match: "ürün" finds "ürünleri", "kitap" finds "kitabı".
- **Voice and files.** Practice uses the best installed Turkish voice. The saved text file names the speakers in Turkish.

## Approaches

| Choice | Picked | Others, and why not |
|---|---|---|
| Where memory applies | Everywhere, picked by the user on 2026-12-27 | Only typed questions: auto-answer forgets the start. Summarising older talk: can drop a number or date |
| Plan and account | Hidden from the interface, code kept | Deleting it: every upstream merge conflicts. Only skipping it when a key is saved: sign-up lines still show before that |
| Past meetings | Tab in the panel | Separate window: a new window kind on three systems, with its own screen-share protection |
| Live answers in private meetings | Main key, picked by the user on 2026-12-27 | Private model only: nothing reaches the main provider, but answers depend on a slower model |
| Private report | Separate model slot | Reusing the main key: a remote provider would get the whole transcript. Only allowing this computer's address: shuts out the user's own server |
| Finding passages | Word search in the app | Embeddings: another model to download and an index to keep. Can be added behind the same search |
| Spoken questions | System voice from Rust | Web view speech: missing on most Linux builds. Cloud voices: another provider and cost |

## Decided while building

- **Where text ends up.** The private model and the main model are named by where their text goes, so an Ollama cloud model on this computer reads "Ollama's cloud". An `http://` address outside this network is confirmed first.
- **Typed keys.** A key goes only to the address it was typed for. A changed address clears it.
- **Redirects.** The main endpoint follows them on its own server only, like the private model.
- **The log.** It holds no words of meetings, questions or documents. A failed report keeps its reason on the meeting, without the server's own words.
- **Report on a small model.** Notes on a part are at most 150 words. When notes stop getting shorter, the report fails with a message instead of asking on.
- **Questions about one long meeting.** Its start and end fill the room that matching lines leave, because "What was decided?" may share no word with it.
- **Reading a file.** It happens in a process of its own, because a damaged PDF can end the whole program. A document has at most 1,000,000 characters.
- **Practice and chat.** During and after a practice nothing of it goes along with chat or suggestions, also when it is not private.
- **Practice and its model.** A private practice keeps the model it began with. It is stored before the feedback is asked for, so an error loses nothing.
- **Language of the feedback.** The stronger answers are in the language of the practice, because they are to be said. The rest is in the answer language.
- **Finish and the X.** Finish keeps words that only the live model has written. The X asks once more when something was heard. Quit in a practice keeps the answers so far, without feedback.
- **Crash, full disk, damaged file.** What is going on is copied to the disk every minute, and the next start puts it into the Meetings tab. What the disk does not take stays in memory and is tried again every minute. A file that cannot be read is renamed and kept. The app says so in each case.
- **The other side on a Mac.** The app makes its own tap on everything the computer plays. The sound library would record the microphone of a headset instead.
- **Shortcuts.** They can be changed in the settings, because this fork has no web dashboard for it. The defaults are Ctrl+Option with a letter on a Mac (the user's decision on 2026-12-28), so that other apps keep their ⌘ keys. Windows and Linux get Alt+Shift, because Ctrl+Alt types letters on many Windows keyboards. Moving the toolbar has no keys at first, because window managers and editors use the arrows.

## Data

- `meetings.json` keeps its format. New optional fields: `kind` ("practice"), `practice` (who, topic, documents), `reportError` and `unfinished` (the app ended in the middle of it). A practice keeps its feedback in `summary`.
- Regenerate `src-tauri/generated` in every step that changes `app/shared`.
- `settings.json` gains `answerMemoryMinutes` and `privateModel`. Its key is sealed like the own key, and the page only learns whether one is saved. Neither syncs. Of the shortcuts only the changed ones are saved.
- `unfinished-<id>.json` holds the meeting or practice that is going on, until the archive has it.
- Old files load unchanged.

## Build order

| Step | Content | Proof |
|---|---|---|
| 0 | Install dependencies, run all tests before any change | Baseline results written down |
| 1 | Part 0 and the two bug fixes | Rust tests; no request to `meetinglyai.com` or `aiprimetech.io` in a run with speech models present, with and without an endpoint |
| 2 | Part 1 | In a transcript well over 4000 characters, a line from 40 minutes ago reaches the request at 60 and not at 5 |
| 3 | Part 2 | Finish opens the meeting, and a report made with an own key is readable in the app |
| 4 | Part 3 | Two test servers: after a private meeting ends, only the private one is called, through finish, retry, restart, chat and a changed setting |
| 5 | Part 4 | Citations open the right line; private meetings stay out by default |
| 6 | Part 5 | A Turkish PDF and DOCX keep ç, ğ, ı, ö, ş, ü |
| 7 | Part 6 | A full practice on macOS; the spoken question never appears as the user's answer |
| 8 | README, translations file, full test run, run on a throwaway profile | All suites pass; what was not tested on Windows and Linux is listed |

Step 1 ends the attachment of a finished private meeting to chat, so no step leaves that gap open. Step 4 needs the Meetings tab to show the report. Step 5 needs the private model for private meetings. Step 7 needs documents, the private model and the Meetings tab.

Each step is its own commit and leaves a working app.

## Left to the builder

- Module names, wording of labels, exact layout within the existing panel style.
- New strings are translated into Turkish by hand (the user's decision). In the other languages they show in English until the translation script runs, because it needs a gateway key.
- Checks with real AI requests or a real microphone need the user's go-ahead first.
