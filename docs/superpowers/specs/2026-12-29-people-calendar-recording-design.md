---
title: People, calendar and recordings
created: 2026-12-29
updated: 2026-12-29
---

# People, calendar and recordings

One design for the whole round. Status: the user asked on 2026-12-29 to plan and build it without waiting for an approval. Open questions were decided while writing and stand under "Decided while writing".

## Why

The user is in meetings every day, mostly in Turkish. Today everybody on the other side is "Them", a meeting has no name until its report is written, nothing can be heard again, and a forgotten Listen loses the meeting. The user asked for four features and picked three more after a look at [Parrot](https://github.com/turantekin/Parrot), a Mac recorder they like.

Parrot is under GPL-3.0 and this project under Apache-2.0. Its ideas are used here. Its code is not, and an implementer does not open its source files.

## Decided by the user (2026-12-29)

| Question | Answer |
|---|---|
| Features of their own | Calendar, telling speakers apart, remembering speakers, screen recording |
| From Parrot | Noticing a call, a report with evidence, work after the meeting (PDF, follow-up mail, Reminders) |
| Where the calendar is | In the Calendar app of the Mac |
| When names show | Saved people during the meeting, everybody else after it |
| How long recordings stay | Until the user deletes them |

Still valid from before: own key only, Turkish quality is the measure, and the rules for private meetings.

## Goals

1. After a meeting the transcript says who spoke, by name once a voice has a name.
2. A person whose voice was saved is named in later meetings, also while they speak.
3. A meeting has its calendar title and guest list from the start.
4. Sound and, when wanted, the picture of a call can be played again from any line.
5. The app notices a call and offers to record it.
6. Every point of a report shows where it comes from, and a promise without a source is marked.
7. The result leaves the app as a PDF, a mail draft or reminders.

**Not in this round:** starting a recording without a question, marking moments, reports by type of meeting, opening sound files, other calendars than the Mac's, several people at the user's own microphone, sending mail, changes to `relay/` or to the Electron app beyond what shared types need.

**Failure even if it works:** a wrong name shown as certain, a voice print or a recording that leaves the Mac, a recording nobody was asked about.

## Where it runs

macOS on Apple chips. macOS 15 for screen recording and for telling people apart (its model files need it), 14.6 for the rest, as system audio needs it already. Everywhere else the new controls are hidden and the app behaves as today. My call: this fork runs on the user's Mac, and nothing here was ever run on another system.

## Measured before this design

On six Turkish video calls of 16 to 25 minutes with six people (Real-TurnTurk), both sides mixed into one and sent through Opus at 16 kbit/s, with speakrs 0.8.1 on the user's M4 Pro. The scripts are in `.superpowers/sdd/2026-12-29-people-calendar-recording/spike/`.

| Question | Result |
|---|---|
| Is the number of people right? | In 9 of 9 calls with call quality (6 with two people, 3 joined to four), and in 8 of 9 clean ones; the last heard 4 for 2, two of them with 1 and 2 percent of the time |
| How much of the time, with one person speaking, has the right person? | 92 to 98 percent. The rest is about half wrong and half nobody |
| How long does it take? | 3 to 7 seconds for 16 to 25 minutes |
| Is a person alike in two calls? | Similarity of at least 0.79 (median 0.87) for the same person, at most 0.49 (median 0.16) for two people |
| Is one sentence enough for a saved person? | At 0.55: named in 66 percent of sentences of 1 to 2 s, 90 percent of 2 to 4 s, 97 percent of longer ones. Never named as somebody else in 324 sentences. 0.1 s each |

The data set's own text file puts 66 to 84 percent of its lines on the same person as this method. That is no error rate: the text file agrees with the data set's own track of who speaks in only 66 to 87 percent. The app's own sentences are measured in the first task about people.

Echo, on two of the calls with a simulated room (delay 30 to 250 ms, echo from 20 dB below the played sound up to its full level): while only the other side speaks, 32 to 56 dB less of it is left. The user's own voice changes by 0.2 dB, and by 1.4 to 2.5 dB while both speak. 270 times faster than the sound.

Two limits. Short words said while somebody else speaks ("evet", "hı hı") often go to the other person. And the voices came from separate microphones, never from a real meeting app; Parrot's notes tell of two similar Turkish voices that a pipeline of the same family merged. So the measurement is repeated with the user's own calls, and correcting by hand is part of the feature.

A sentence shorter than 10 s must be repeated until it fills 10 s. Filled up with silence, no voice was recognised at all.

## Part 0. Echo

Without headphones the microphone hears the other side, and their words are written under "You" too. Nothing removes that today. It would also spoil everything below.

- `sonora` 0.3 (BSD-3-Clause, the echo canceller of WebRTC in Rust) works on the microphone side, with the system side as its reference. It sits where both sides are mixed (`audio_capture.rs`), before the engine, the level display and the stored sound.
- It runs only while both sides are captured. If it fails on a block, the microphone's own sound goes on: a lost sentence is worse than an echo.
- Both sides must stay in step within its reach. The time line that fills a missing side with silence stays.
- Measured in Turkish with simulated rooms: how many words of the other side land under "You", with and without it, and what it costs the user's own words, also when both speak. It is on from the start if the user's own word errors rise by less than 1 point. If less than 90 percent of the foreign words go away, a second guard is added: a "You" sentence that repeats what "Them" said just before, and whose loudness follows theirs, is left out. What is missed after both is written down as a gap.
- A switch in Settings turns it off.

## Part 1. Sound that stays

- **One clock.** The time of a session is the number of samples it has heard. Pauses are not in it. Every transcript segment gets `from` and `to` in milliseconds of that clock, next to the `timestamp` it has. The worker reports where a sentence began and ended; a new engine in the same session starts at the clock's present time.
- **During the meeting** the sound goes into `recordings/<meeting id>/sound.pcm` (16 kHz, left the user, right the other side), so a crash loses at most the last second. After Finish it becomes `sound.m4a` (AAC, 48 kbit/s, about 22 MB an hour), is checked for its length, and the PCM file goes away.
- **Setting "Keep recordings of meetings"**, on. Off means: the sound is deleted once people are told apart and the report has ended in any way, also when there is none. Then there are no clips to hear, voices cannot be remembered, and a screen recording has no sound.
- **What is never kept:** a practice, and a discarded session.
- A full disk stops the recording of sound with a notice. The transcript goes on.
- A meeting that was interrupted keeps its sound, and its people are told apart at the next start.
- **Listening.** An opened meeting has a small player. A click on a line plays from there, and the line that is heard is marked. The page gets the files through an address of the app's own that serves only files of `recordings/`, only to its own windows, with byte ranges.
- **Deleting.** "Delete recording" removes the picture alone, or picture and sound. "Delete meeting" removes the meeting, its recordings and its text file. Both ask once and say what goes. Settings shows the space that recordings take and has "Delete all recordings". Until now meetings could not be deleted in the app; keeping voices without that would be wrong.
- The path of the text file is stored with the meeting from now on, with a fingerprint of what was written. The text file of an older meeting, private or not, is looked for in Documents/Meetingly and in the app's own folder: until 2026-12-27, so in 1.3.5 too, that of a private meeting went to Documents as well. It goes along only when its name and its whole text are what the app would have written for this meeting, and no other meeting could own it. Otherwise the question and the answer name the file that stays, or say that one may still be in Documents/Meetingly. The app looks into Documents only when the user chooses to delete the whole meeting, because macOS can ask for that folder.

## Part 2. People

### After the meeting

- The pipeline of pyannote community-1 through `speakrs` 0.8.1 with Core ML (code Apache-2.0, models CC-BY-4.0, named in the licences of the app). It reads the right channel only, in a process of its own (`--people-worker`), because a native crash must not take the app along, as with the speech worker.
- The models (under 300 MB) are downloaded with the app's own downloader, from a fixed revision with checksums. Without them, or when the worker fails, everybody stays "Them".
- It runs after Finish and before the report, which waits 5 minutes at most. A page that is opened meanwhile says so.
- Each sentence of the other side gets the person who speaks longest between its `from` and `to`, if that is at least 60 percent of the speech in it. Otherwise it stays without a person. 46 percent of the app's own sentences hold two people, so such a sentence is cut where the person changes. Its words are divided by how long each one speaks, without running a model again (`docs/turkish-speakers.md`). Behind the last sentence without a place the sentences are then ordered by their beginning.
- If the pass takes longer than the report waits, it still ends, and the page offers to write the report again.
- **Data.** `speaker` of a segment, which exists and is empty today, holds the number. New on a meeting: `people: [{ speaker, name, confirmed, personId? }]`, with one entry for each person, also for a single one.
- **Label of a line.** The name, if the person has one. Without a name "Speaker 1", "Speaker 2" as data words, and "Them" when there is only one person or none is known.
- Names are put in when a text is made for the page, the text file, a request to a model or the search. A name is at most 60 characters without line breaks and colons.
- **A name that is not confirmed** has a question mark on the page, in the text file and in the PDF. Requests get it without one. Above a report that was written with such names the page says so and asks for them there.
- The text file is written again when people or names change, but only while it is as the app wrote it. A file that the user has edited stays.

### Naming

- A meeting shows a strip: "3 people on the other side", also for one, each with two short clips to hear, and a field for the name. It offers the guests of the calendar event, saved people and names of earlier meetings. With one person and exactly one guest, that name is filled in, not confirmed.
- The same name for two voices makes them one person. A single line can be given to another or a new person.
- After a change the page offers "Write the report again with names". It does not do that by itself, because it costs a request.

### Saved people

- "Remember this voice" next to a name, off each time. Under it stands: a voice print is sensitive personal data, tell the person and get their consent.
- Saved are the name and, for each of the last ten meetings, one voice print of 256 numbers with the meeting's id and the model that made it, in `people.json`, encrypted like the API keys. A voice is compared with the mean of the prints. The meetings are kept apart so that none counts twice, and so that the voice of somebody who was confirmed by mistake can be taken out again. The sound is not part of it. A voice print of anybody else is never written to the disk: it is worked out again from the kept sound when the user asks to remember a voice.
- In a later meeting a voice that is at least 0.65 alike gets the name with a question mark until the user confirms or refuses it with one click. A confirmed one adds the print of that meeting. If two saved people reach 0.65, none is taken and both are offered.
- "No" takes off the print of this meeting, and with the last one the person goes. Clearing the name does the same. Another name takes the person along when the voice is from this meeting alone, otherwise the print of this meeting goes. When two people of a meeting have the same saved voice, each of these counts for both.
- The print of a meeting stays only while somebody in that meeting is certainly the saved person. Whatever takes the last one away takes the print away too, at the latest at the next start or when the voices can be opened again. The print of a deleted meeting stays.
- Guesses that are still open follow a new name of the saved person.
- A saved name with a voice that is less than 0.55 alike is another person: the user is asked for a fuller name. A voice that is at least 0.65 alike to somebody under another name, and more than to the one with the entered name, is saved only after the question whether it is them.
- Settings lists the saved people, with "Forget" for each and for all. Forgetting removes the voice print; names in old meetings stay.

### During the meeting

- Only when somebody is saved and the meeting is recorded with both sides. Each finished sentence of the other side of at least 1 s is compared with the saved people. At 0.55 or more, and at least 0.1 ahead of the next saved person, it gets the name with a question mark, otherwise it is "Them".
- The sentence is shown at once, and its name follows. Auto-answer does not wait for it.
- Answers and suggestions then know who said what. After Finish the pass over the whole meeting has the last word.

## Part 3. Calendar

- EventKit, read only, after "Connect the calendar" in Settings. macOS asks for the permission then and not before. The user can leave out single calendars.
- **Which event.** When Listen starts, among the events that run now or begin within 10 minutes: not all-day, not cancelled, not declined. One with other people or a video link goes before one without, then the nearest beginning. No event, no title: nothing is guessed later.
- **What it gives:** the title, which the report's title then does not replace, and the guests' names. Rooms and the user are left out.
- "Not this meeting" on the meeting's page removes both, and offers the other events of that hour.
- Names and title go along with the request for the report, so that they are spelled right. Mail addresses never go to a model; they are only used for the draft in Part 7. For a private meeting only the private model gets them.
- **Reminder.** One minute before an event with a video link: "Weekly meeting begins. Join and record / Not now". Join opens the link and starts Listen.
- Microsoft turns off the way in which the Calendar app reads Microsoft 365 (announced end: April 2027), and Apple is moving to the new one. The app asks the Calendar app only, so nothing changes here, but an account that stops there stops here as well. The settings text says where to look.

## Part 4. Noticing a call

- Every 2 s the app asks Core Audio which programs use the microphone. That needs no permission and gives no sound. A known one (Zoom, Teams, FaceTime, Slack, Webex, Discord, WhatsApp, Telegram and the browsers, with their helper processes) that has it for 5 s is a call. Others, such as dictation, are not.
- A small window asks: "Zoom call. Record / Not now / Never for Zoom", with the calendar's title when there is one. It takes no keyboard focus, goes away after 30 s, and is hidden from screen sharing in stealth mode like the other windows. That is no promise: newer versions of macOS can show them all the same, and nobody has tried it yet.
- After 10 s without the microphone, while the app listens: "The call has ended. Finish and save / Go on". It never finishes by itself.
- On from the start, with a switch and the list of ignored programs in Settings.
- It never records without a press. Recording people without their consent can be a crime in Turkey.
- The question window and the live transcript have "Copy a notice": a sentence for the chat of the call that says that it is recorded for notes. It is not legal advice.

## Part 5. Screen recording

- A button on the toolbar while listening, and the setting "Record the call's window in every meeting", off.
- **What is recorded:** the window of the call, but only when it is certain which one that is. Otherwise the choice of windows that macOS itself has. Never the whole screen, unless it is chosen there. Certain is
  - a title that is the call window's own: the one that Zoom gives a meeting or a webinar in each of its languages, or in a browser the page of a running meeting of Google Meet, "Meet - abc-defg-hij",
  - or the only large window of FaceTime, which has no chats. Windows in full screen on another space and minimized ones count too.

  Zoom without such a title leads to the choice: "Zoom Workplace" alone is where its chats are. Webex, Teams, Slack, Discord, WhatsApp and Telegram always do, and so does every other page in a browser: those of Teams, Zoom and Webex end in the same words for a chat, a list and a call, and a meeting of Meet with the name of its event looks like any page about meeting somebody. A word such as "meeting", "call", "toplantı" or "arama" in a title proves nothing.
- **Which call:** only the one that the session records, by the same rules as for the question about its end (within the first 5 minutes, handed on by the page of a link, without the ignored programs), also when the questions are switched off. When nobody answers that question, the session takes the next call to ask about its end too, but that one has no picture: long after the meeting it can be private. A press on the button means the call that the user is in at that moment, at once and whatever the rules say.
- ScreenCaptureKit gives the pictures, 10 a second and at most 1920 pixels on the long side, and `AVAssetWriter` writes them as HEVC without sound into parts. `SCRecordingOutput` is not used: a kill would leave a file that nothing can read. The writer puts a piece on the disk every 2 seconds, and a kill loses no more than that.
- Every picture is placed where the clock of the meeting is when it comes. The clock counts the sound that was heard, so nothing has to be stretched afterwards. A part begins where the one before has ended and is black until its first picture, so the film has no gaps. All parts of a meeting have the size of the first one.
- An hour takes up to about 700 MB (1.5 Mbit/s, at 1920x1200 with a slide and four moving faces; more shows no better letters).
- A pause ends a part.
- **How long:** a press on the button wants the picture of this meeting, as the setting wants that of every one. It counts until the user presses again or the meeting is over.
  - The picture stops with its call, at the moment when the app asks whether to finish, and when the call's window closes. A muted program can let go of the microphone too, so nobody knows whether the call has ended. The notice says that the picture has stopped and goes on when the call and its window are back.
  - It comes back by itself when the call goes on: after a mute, in the program to which the page of a link hands it on, or in a window that was opened anew (breakout rooms, sharing). Only a certain window is taken then, and the choice of macOS does not come again by itself. For that window the picture waits as long as the call goes on, because Zoom puts it away while the user shares the screen. A press on the button ends the waiting.
  - When the call goes on in a program that never had a certain window, a notice says so after 20 seconds, and the button chooses. The wish of a press ends with that notice. With the setting a certain window is still taken.
  - Whoever ends the picture in macOS has ended it for this meeting.
  - A window that the user has chosen belongs to no call and stays until Finish. When it closes, nothing takes its place: the notice says that the button chooses again. So it is with FaceTime, whose window is known only as the last one.
- The picture ends when less than 1 GB is free on the disk. The sound goes on until 200 MB.
- In every meeting: the app looks for the window as soon as the call of the meeting has the microphone, and shows the choice of macOS when the window is still not certain after 10 seconds. That happens once in a meeting. Whoever leaves the choice wants no picture of this meeting.
- After Finish, when the people and the report no longer need the sound, the parts and the sound become one `meeting.mp4` in the background, without encoding the picture again. When recordings are not kept, the picture stays without the sound. `sound.m4a` stays beside it, so that the large picture can be deleted alone. It plays in the opened meeting in place of the sound, and "Show in Finder" gives a file that plays anywhere. A film that the page cannot play gives way to the sound, at the same place. If joining fails, the parts stay and the next start tries again, three times in all. Joining needs room for the film twice and leaves 1 GB free, so it never ends the sound of another meeting. In these folders the app deletes only what it has made.
- A red mark on the toolbar while the picture is recorded, from the first picture on. When none has come after 10 seconds, it ends with a notice.
- The picture never goes to a model. The screen analysis stays what it is.
- macOS asks for the permission for screen recording, and again every month.
- From macOS 15.2. Older ones do not say which window or screen the user has chosen.

## Part 6. A report with evidence

- The request for a report has numbered lines, as the questions about meetings already do. Every point must end with the number of its line.
- The app checks each number. A number that no line has is thrown away.
- Each point shows its time. A click opens the line and plays it when there is sound.
- A decision, a task or a next step has one of three states. **Sourced:** it has a line. **Unsure:** it has one, but neither that line nor a neighbour shares a word stem, a name or a number with it (`search/endings.rs` for Turkish); its time gets a question mark. This is only asked when report and meeting have the same language, because the words cannot match otherwise. **No source:** marked "No source found in the transcript", and left out of the mail draft. Other points without a source just have no time.
- **Data.** The texts of `summary` stay as they are. New: `summary.evidence`. It points to places in the recording (the segment, its beginning and whether the user spoke), not to lines: lines change when a sentence goes to somebody else, and segments change when people that come late cut a sentence.
- **Tasks** begin with who does them: "You", a name, or nobody. That is kept as `summary.owners`. "About me" gets a field "Your name", empty, which goes along with the request, so that a task given to the user by name becomes theirs.
- A long private meeting is written from notes. The notes keep the line numbers, and the same check applies.

## Part 7. After the meeting

- **PDF.** Title, date, length, people, the report with its times. No transcript. The user picks the place.
- **Mail draft.** The model that writes the report writes a mail from it, in the answer language, with only the promises that have a source. The text can be changed, copied, or opened in the mail program with the guests as recipients. Too long for that way, it is put on the clipboard and the mail opens with subject and recipients. The app sends nothing.
- **Reminders.** The tasks with a box each; the user's own and those without a person are ticked. They go into a list "Meetingly" of the Reminders app. No date is guessed. A task is added once.

## Private meetings

| What | Where it may go |
|---|---|
| Sound, picture, voice prints | Nowhere, for any meeting |
| Names, calendar title, guests | With the transcript: the main model during the meeting, the private model after it |
| Mail draft | The private model writes it. Opening it in the mail program is the user's own step |
| PDF, Reminders | Made on the Mac. Reminders may sync through iCloud; the button says so for a private meeting |

The log has no names, titles, mail addresses or window titles. `privacy_tests.rs` covers names, voice prints and recordings.

## Approaches

| Question | Taken | Left |
|---|---|---|
| When people are told apart | After the meeting, saved people live. Chosen by the user | Everybody live: most wrong names. All after: answers never know who asked |
| With what | speakrs: measured on Turkish, any number of people, gives voice prints | Sortformer in our speech library: 4 people at most, no voice prints. sherpa-onnx: another native library for the same models |
| Echo | A canceller of our own on the sound we already have | Apple's voice processing: another project measured 0 dB, because it only knows the sound of its own app |
| Picture | Picture alone, joined with our sound at the end | Picture with sound from macOS: the echo is in it, and the sound is stored twice |
| Calendar | EventKit | A published Outlook link has no guests; Microsoft's own interface needs the company's approval |
| Starting | Always with a question | Recording by itself: people would be recorded without anybody having decided it |

## Data that must stay compatible

All new fields are optional, so a file of today can be read. The way back is not promised: a version from before this round drops the times of the sentences at its first save, because `Segment` keeps no unknown fields. `Speaker n` stays a data word. The sync code in `cloud.rs` stays off and is not given names, evidence or recordings.

## Order

1. Echo. It decides how good everything after it is.
2. The clock, the stored sound, playing and deleting.
3. People after the meeting, naming, saved people, names during the meeting.
4. Calendar, then noticing a call.
5. Screen recording.
6. The report with evidence, then PDF, mail and Reminders.
7. Turkish texts by hand, documentation, full check.

The user postponed the first trial of the present app and wants the building to go on. So steps 1 to 5 stand on system audio that has not delivered real sound yet. If the trial finds a fault there, it is mended in `system_tap.rs`, behind the same interface.

## Decided while writing

| Question | Decision | If it is wrong |
|---|---|---|
| May a name that was only recognised stand in the report? | Yes, and the page asks for it above the report | A report has to be written again |
| What does evidence point to? | Segments | - |
| Voice prints of people nobody chose to remember | Never stored | Remembering needs the kept sound |
| Recordings switched off, screen recording on | A picture without sound | One switch more |
| Does the report know the user's name? | Only when they enter it | Tasks given by name arrive unticked |
| Text file after naming | Written again unless edited | An edited file keeps "Them" |
| Does the building wait for the trial? | No, as the user asked | Part of steps 1 to 5 is changed later |

## What only the user can test

A real call without headphones, two and more colleagues on the other side, a saved person in a second call, the four new permissions (calendar, reminders, screen recording, the first system audio), Teams and Zoom being noticed, and a mail draft in their mail program.

## Left to the builder

Names of files, windows and IPC channels, the look of the player and the strip of people within the present style, the form of the question window, how the PDF is printed, and the exact Turkish texts within the rules of `tr.json`.
