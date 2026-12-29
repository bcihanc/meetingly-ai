// Single source of truth for IPC channel names and their signatures.
// The preload only forwards channels listed here; the renderer gets full typing.

import type { CloudState } from "./cloud"
import type {
  Ask,
  AskAnswer,
  CalendarState,
  ChatChunk,
  ChatMessage,
  DocumentInfo,
  Feature,
  MailDraft,
  MailHandover,
  Meeting,
  MeetingAnswer,
  MeetingAsk,
  MeetingHit,
  MeetingItem,
  MeetingView,
  NearbyEvent,
  Notices,
  ScreenshotResult,
  SessionState,
  OwnKeyInput,
  PrivateModelInput,
  SavedEndpoint,
  Settings,
  SettingsView,
  PlanState,
  PracticeInput,
  PracticeState,
  RecognisedLine,
  SavedPerson,
  SuggestionsState,
  TextFate,
  TranscriptEvent,
  UpdateState,
  Utterance,
  WindowKind,
  WindowsState,
  PanelTab
} from "./types"

/** Renderer -> main request/response. */
export interface InvokeMap {
  "settings:get": () => SettingsView
  "settings:update": (patch: Partial<Settings>) => SettingsView
  /** While the user records new keys, the global shortcuts must not fire; false brings them back. Rust app only. */
  "shortcuts:pause": (on: boolean) => void

  "windows:state": () => WindowsState
  "windows:show": (kind: WindowKind) => void
  "windows:hide": (kind: WindowKind) => void
  "windows:toggle": (kind: WindowKind) => boolean
  "windows:toggle-all": () => void
  /** Show the panel on a tab; toggle hides it when it is already showing that tab. */
  "panel:show": (tab: PanelTab) => void
  "panel:toggle": (tab: PanelTab) => void
  /** The user switched tabs inside the panel. */
  "panel:set-tab": (tab: PanelTab) => void
  /** Resize the calling window to fit its content. */
  "windows:fit": (size: { width: number; height: number }) => void
  /** Dragging the panel's header moves the toolbar (the panel follows): offsets from where the drag started. */
  "windows:drag": (step: { phase: "start" | "move" | "end"; dx: number; dy: number }) => void
  /** Show the last saved transcript (.txt) in the file manager, or the transcripts folder when there is none. */
  "transcripts:reveal": () => void
  "app:quit": () => void
  /** Rust app only: what it can do on this computer. */
  "app:features": () => Feature[]
  /** Rust app only: the Mac's calendar. Asks the user nothing. */
  "calendar:state": () => CalendarState
  /** Asks for the permission and returns with the answer. After a no it opens the place in System Settings instead. */
  "calendar:connect": () => CalendarState
  /** Whether the events of this calendar are meetings. */
  "calendar:set": (id: string, used: boolean) => CalendarState
  /** Rust app only: the question that is on the screen. */
  "ask:state": () => Ask | null
  /** Does nothing when that question has gone. */
  "ask:answer": (answer: AskAnswer) => void
  /** Rust app only. */
  "app:notices": () => Notices
  /** The user has closed this line. */
  "app:notice-seen": (cause: "damaged" | "sound" | "recording" | "screen" | "calendar") => void
  /** Reveal the log file in the OS file manager. */
  "app:open-logs": () => void
  /** Write a renderer diagnostic into the app log. */
  "app:log": (entry: { level: "debug" | "info" | "warn" | "error"; scope: string; message: string; data?: unknown }) => void

  "session:state": () => SessionState
  "session:start": () => SessionState
  "session:pause": () => SessionState
  "session:resume": () => SessionState
  /** Stops transcription, saves the meeting, returns it (null when nothing was said). */
  "session:finish": () => Meeting | null
  "session:cancel": () => SessionState
  /**
   * Records the window of the call, or lets the user choose one. Returns at once: session:state says how it goes, and
   * app:notices why it did not. Only with the feature "screen".
   */
  "screen:start": () => void
  "screen:stop": () => void
  "session:audio": (pcm16: ArrayBuffer) => void
  "session:transcript": () => string
  /** The most recent finished utterance, if any. */
  "session:last-utterance": () => Utterance | null

  "chat:history": () => ChatMessage[]
  /**
   * Streams the reply through chat:chunk / chat:message events. False when another answer has just begun: then the
   * question was not taken (Rust app).
   */
  "chat:send": (text: string) => boolean | void
  /** Answer the last thing heard in the meeting right now, whatever the hands-free setting. */
  "chat:answer-last": () => boolean
  "chat:clear": () => void
  "chat:screenshot": (prompt?: string) => ScreenshotResult

  "suggestions:state": () => SuggestionsState
  /** Regenerate the suggestions from the conversation now. */
  "suggestions:refresh": () => void
  /** Ask a suggestion (its id) or a quick action (QuickActionId); the answer streams into chat. */
  "suggestions:use": (id: string) => void

  "cloud:state": () => CloudState
  /** Starts device linking: returns the code and opens the browser. */
  "cloud:link-start": () => CloudState
  "cloud:link-cancel": () => CloudState
  "cloud:unlink": () => CloudState
  /** Opens the web dashboard signed in as this device. */
  "cloud:open-web": (page?: "billing" | "meetings" | "guide") => void
  "cloud:sync-now": () => CloudState

  "plan:state": () => PlanState
  "plan:refresh": () => PlanState
  /** Open the account's plan page in the browser (signed in when the account is linked). */
  "plan:upgrade": () => void

  /** The models an OpenAI-compatible endpoint offers (empty key: the saved one, or none). */
  "ownkey:models": (input: OwnKeyInput) => string[]
  /** Check the endpoint, key and model with one tiny request, then use them for every AI request. */
  "ownkey:save": (input: OwnKeyInput) => SavedEndpoint
  "ownkey:clear": () => SettingsView
  "private:models": (input: OwnKeyInput) => string[]
  "private:save": (input: PrivateModelInput) => SavedEndpoint
  "private:clear": () => SettingsView
  /** True once after the tray asked for the own-key form (the panel takes it when it loads). */
  "ownkey:pending": () => boolean

  /** Rust app only: the stored meetings, newest first, without their transcripts. */
  "meetings:list": () => MeetingItem[]
  /** Meetings whose title, report and transcript hold every word of the query, newest first. */
  "meetings:search": (query: string) => MeetingHit[]
  "meetings:get": (id: string) => MeetingView | null
  /**
   * Make the report, or the feedback of a practice, or try again. Returns once it has started; meetings:changed brings
   * the result. A report that is there is only written once more with `again`, and stays until the new one is there; when
   * that fails, `reportError` says why.
   */
  "meetings:report": (id: string, again?: boolean) => void
  /**
   * Rust app only: names somebody on the other side, by the number in `MeetingView.people`. An empty name takes the name
   * away, and a name that somebody else has already makes the two one person. meetings:changed brings the result. Like the
   * next two it is refused while `findingPeople`.
   */
  "meetings:name": (id: string, speaker: number, name: string) => void
  /** Whether a name that is a guess is right. "No" takes it away. */
  "meetings:confirm": (id: string, speaker: number, yes: boolean) => void
  /**
   * Gives the other side's lines from one segment to another, both included, to somebody else: `seg` of the first line
   * and `lastSeg` of the last one. Who has no line left is no longer among the people.
   */
  "meetings:assign": (id: string, fromSeg: number, toSeg: number, to: number | "new") => void
  /**
   * "Remember this voice", for somebody whose name is certain. It listens to the recording again, which can take a few
   * seconds, and fails with a line for the user: without a recording, with less than 10 seconds of the voice alone, when the
   * name is saved with another voice, or with 200 voices saved. The same meeting never counts twice.
   *
   * An answer with `same` means that nothing is saved yet: the voice is like that of somebody under another name. When it is
   * somebody else, this follows once more with `anyway`. When it is them, there are two ways. With people:rename they get
   * the name that was entered. With `nameTaken` that is not possible, because the name is saved for a third person: then
   * meetings:name gives this person their saved name, and this follows once more.
   *
   * "No" takes off what this meeting has given to the voice, and works always, also while "yes" is still listening: that
   * one then ends with null. When two people of the meeting have the same voice, it counts for both. meetings:changed
   * brings the result of "yes" and "no" (`remembered` in MeetingPerson).
   */
  "meetings:remember": (id: string, speaker: number, yes: boolean, anyway?: boolean) => { same: { id: string; name: string; nameTaken: boolean } } | null
  /**
   * Another name for somebody who is saved. The names in the meetings stay, but for guesses that are open. With a meeting and a person in it, whose name is
   * certain, it is them, and their voice there is remembered as well: that listens again, as meetings:remember does. It
   * fails with a line for the user when somebody else is saved under this name.
   */
  "people:rename": (id: string, name: string, meeting?: string, speaker?: number) => void
  /**
   * Rust app only: the events that this meeting can have been for, the earliest first: those that overlap it, or begin or end
   * within an hour of it. Null when the Calendar app does not answer, which can take 20 seconds.
   */
  "meetings:events-near": (id: string) => NearbyEvent[] | null
  /**
   * Says which of them it was for, or with null that it was for none that it has. Title, guests and a guessed name follow.
   * Returns when that is done.
   */
  "meetings:event": (id: string, event: string | null) => void
  /** Everybody whose voice is saved. It fails with a line for the user when they cannot be opened on this computer. */
  "people:list": () => SavedPerson[]
  /** The names that the user has confirmed in the stored meetings, each once, that of the newest meeting first. */
  "people:names": () => string[]
  /** Deletes a voice. The name stays in the meetings that have it. */
  "people:forget": (id: string) => void
  /** Works also when they cannot be opened. */
  "people:forget-all": () => void
  /**
   * Rust app only, each with the feature of its name, and for a meeting with a report. Saves the report as a PDF where the
   * user wants it. False when they have changed their mind in the dialog of the system.
   */
  "after:pdf": (id: string) => boolean
  /** Has the model that writes the reports write a mail from this one. */
  "after:mail": (id: string) => MailDraft
  /** Opens the mail program with this text and the guests as its recipients. */
  "after:open-mail": (id: string, draft: Pick<MailDraft, "subject" | "body">) => MailHandover
  /**
   * Adds these tasks to the Reminders app, as they stand in `actionItems`, and answers how many it has added. One that is
   * there already is left out. macOS asks the user the first time.
   */
  "after:reminders": (id: string, tasks: string[]) => number
  /**
   * For the question before a meeting is deleted. It looks into Documents, and macOS can ask the user whether the app may,
   * so it is not part of "meetings:get".
   */
  "meetings:text-file": (id: string) => TextFate
  /**
   * Deletes a meeting for good, with its recording and its text file. The answer is a line for the user when something
   * of it stays. It is refused while the report is being written, and without the feature "recordings", like the ones around it.
   */
  "meetings:delete": (id: string) => string | null
  /** "all" is picture and sound. The meeting stays. */
  "meetings:delete-recording": (id: string, what: "picture" | "all") => void
  /** Shows the picture of this meeting in the Finder, or its parts. */
  "recordings:reveal": (id: string) => void
  /** How many bytes all recordings take. */
  "recordings:size": () => number
  /** Every recording but that of the meeting that is going on; a line for the user when there is one. */
  "recordings:delete-all": () => string | null
  /** Show the panel on the Meetings tab with this meeting open. */
  "meetings:show": (id: string) => void
  /** The meeting meetings:show asked for, once (the panel takes it when it loads). */
  "meetings:pending": () => string | null
  /**
   * Answers from the stored meetings, with sources. Follow-up questions build on the answers before; another
   * meetingId or includePrivate starts again. A new question cancels the one that is running.
   */
  "meetings:ask": (ask: MeetingAsk) => MeetingAnswer
  /** Cancel the running question, which then fails with "Cancelled."; the questions before it stay. */
  "meetings:ask-cancel": () => void
  /** Forget the questions so far and cancel the running one, as meetings:ask-cancel does. */
  "meetings:ask-clear": () => void

  /**
   * Rust app only: a practice conversation. Returns when it records; practice:state brings what follows. It is
   * refused during a meeting and without a model that may be used.
   */
  "practice:start": (input: PracticeInput) => void
  /** Ends the answer, stops the voice, or repeats the request that failed; does nothing in the other phases. */
  "practice:next": () => void
  /** "End now": the feedback on the questions answered so far. */
  "practice:finish": () => void
  /** Ends the practice without saving it. Once the phase is "feedback" it is kept, and its feedback can be written later. */
  "practice:cancel": () => void
  "practice:state": () => PracticeState

  /** Rust app only: the documents used as background for answers. */
  "documents:list": () => DocumentInfo[]
  /** The text of a PDF, DOCX, TXT or MD file, given as base64. Nothing is saved yet. */
  "documents:extract": (name: string, base64: string) => { text: string }
  "documents:add": (name: string, text: string) => DocumentInfo[]
  "documents:toggle": (id: string, enabled: boolean) => DocumentInfo[]
  "documents:remove": (id: string) => DocumentInfo[]

  /**
   * Rust app only: audio is captured natively; the panel starts and stops it and gets levels (audio:levels). `number`
   * grows with every start, so that a late start or stop does nothing to a newer capture.
   */
  "audio:start": (opts: { source: string; deviceId: string; number: number }) => { warnings: string[] }
  "audio:stop": (number: number) => void
  "audio:devices": () => { id: string; label: string; isMonitor: boolean }[]

}

/** Main -> renderer push events. */
export interface EventMap {
  "session:state": SessionState
  "session:transcript": TranscriptEvent
  "session:utterance": Utterance
  /**
   * Rust app only: a saved person was recognised in a finished sentence. It comes after the sentence, or never. It comes once
   * more when that person gets another name or is forgotten.
   */
  "transcript:named": RecognisedLine
  "windows:state": WindowsState
  "panel:tab": PanelTab
  "settings:changed": SettingsView
  "chat:message": ChatMessage
  "chat:chunk": ChatChunk
  "chat:busy": boolean
  "chat:cleared": undefined
  "suggestions:state": SuggestionsState
  "meetings:changed": undefined
  /** Rust app only: open this meeting on the Meetings tab. */
  "meetings:open": string
  /** Rust app only. */
  "practice:state": PracticeState
  "cloud:state": CloudState
  "plan:state": PlanState
  "update:state": UpdateState
  /** Rust app only. */
  "app:notices": Notices
  /** Rust app only: a model has been downloaded, so there is more that it can do now. */
  "app:features": Feature[]
  /** Rust app only: another question, or none any more. Only for its own window. */
  "ask:changed": Ask | null
  /** The tray asked for the own-key form. */
  "ownkey:open": undefined
  /** Rust app only: input levels while capturing, 0..1, null for a side not captured. */
  "audio:levels": { microphone: number | null; system: number | null }
}

export type InvokeChannel = keyof InvokeMap
export type EventChannel = keyof EventMap

export const INVOKE_CHANNELS: InvokeChannel[] = [
  "settings:get",
  "settings:update",
  "shortcuts:pause",
  "windows:state",
  "windows:show",
  "windows:hide",
  "windows:toggle",
  "windows:toggle-all",
  "panel:show",
  "panel:toggle",
  "panel:set-tab",
  "windows:fit",
  "windows:drag",
  "transcripts:reveal",
  "app:quit",
  "app:features",
  "calendar:state",
  "calendar:connect",
  "calendar:set",
  "ask:state",
  "ask:answer",
  "app:notices",
  "app:notice-seen",
  "app:open-logs",
  "app:log",
  "session:state",
  "session:start",
  "session:pause",
  "session:resume",
  "session:finish",
  "session:cancel",
  "screen:start",
  "screen:stop",
  "session:audio",
  "session:transcript",
  "session:last-utterance",
  "chat:history",
  "chat:send",
  "chat:answer-last",
  "chat:clear",
  "chat:screenshot",
  "suggestions:state",
  "suggestions:refresh",
  "suggestions:use",
  "cloud:state",
  "cloud:link-start",
  "cloud:link-cancel",
  "cloud:unlink",
  "cloud:open-web",
  "cloud:sync-now",
  "plan:state",
  "plan:refresh",
  "plan:upgrade",
  "ownkey:models",
  "ownkey:save",
  "ownkey:clear",
  "private:models",
  "private:save",
  "private:clear",
  "ownkey:pending",
  "meetings:list",
  "meetings:search",
  "meetings:get",
  "meetings:report",
  "meetings:name",
  "meetings:confirm",
  "meetings:assign",
  "meetings:remember",
  "meetings:events-near",
  "meetings:event",
  "people:rename",
  "people:list",
  "people:names",
  "people:forget",
  "people:forget-all",
  "after:pdf",
  "after:mail",
  "after:open-mail",
  "after:reminders",
  "meetings:text-file",
  "meetings:delete",
  "meetings:delete-recording",
  "recordings:reveal",
  "recordings:size",
  "recordings:delete-all",
  "meetings:show",
  "meetings:pending",
  "meetings:ask",
  "meetings:ask-cancel",
  "meetings:ask-clear",
  "practice:start",
  "practice:next",
  "practice:finish",
  "practice:cancel",
  "practice:state",
  "documents:list",
  "documents:extract",
  "documents:add",
  "documents:toggle",
  "documents:remove",
  "audio:start",
  "audio:stop",
  "audio:devices"
]

export const EVENT_CHANNELS: EventChannel[] = [
  "session:state",
  "session:transcript",
  "session:utterance",
  "transcript:named",
  "windows:state",
  "panel:tab",
  "settings:changed",
  "chat:message",
  "chat:chunk",
  "chat:busy",
  "chat:cleared",
  "suggestions:state",
  "meetings:changed",
  "meetings:open",
  "practice:state",
  "audio:levels",
  "cloud:state",
  "plan:state",
  "update:state",
  "app:notices",
  "app:features",
  "ask:changed",
  "ownkey:open"
]

/** Shape exposed on `window.api` by the preload script. */
export interface RendererApi {
  invoke<K extends InvokeChannel>(
    channel: K,
    ...args: Parameters<InvokeMap[K]>
  ): Promise<Awaited<ReturnType<InvokeMap[K]>>>
  on<K extends EventChannel>(channel: K, listener: (payload: EventMap[K]) => void): () => void
  platform: string
}
