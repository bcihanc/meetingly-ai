// Types shared by the Electron main process and the renderer.

/** The toolbar and the attached panel (answers, live transcript, meetings, settings). */
export type WindowKind = "main" | "chat"

/** What index.html shows, by its hash. The question (Ask) is no window that the user opens, hides or brings back. */
export type PageKind = WindowKind | "ask"

/** Tabs of the attached panel (window kind "chat"). */
export type PanelTab = "answers" | "transcript" | "meetings" | "settings"

export type LanguageCode = "en" | "ar" | "bg" | "zh" | "hr" | "cs" | "da" | "nl" | "et" | "fi" | "fr" | "de" | "hi" | "hu" | "it" | "ja" | "ko" | "no" | "pl" | "pt" | "ro" | "ru" | "sk" | "es" | "sv" | "tr" | "uk" | "vi"

export interface Language {
  code: LanguageCode
  name: string
  /** Deepgram `language` parameter (cloud transcription). */
  deepgram: string
  /** Nemotron 3.5 locale (on-device transcription). All 32 production locales are covered by these 28 languages. */
  asr: string
  /** Instruction appended to LLM prompts. */
  instruction: string
  /** What more to say when the answer is spoken and not read, as in a call or a practice. */
  aloud?: string
  /** How an answer tells the user that it needs a fact that is not in their notes. A request has it word by word, because models
   * leave it as it is. So it is only here for languages in which somebody has checked it. */
  missing?: string
}

/** English first, then alphabetical. */
export const LANGUAGES: Language[] = [
  { code: "en", name: "English", deepgram: "en", asr: "en-US", instruction: "Respond in English.", missing: "Not in your notes:" },
  { code: "ar", name: "Arabic (العربية)", deepgram: "ar", asr: "ar-AR", instruction: "Respond in Arabic (العربية)." },
  { code: "bg", name: "Bulgarian (Български)", deepgram: "bg", asr: "bg-BG", instruction: "Respond in Bulgarian (Български)." },
  { code: "zh", name: "Chinese (中文)", deepgram: "zh", asr: "zh-CN", instruction: "Respond in Chinese (中文)." },
  { code: "hr", name: "Croatian (Hrvatski)", deepgram: "hr", asr: "hr-HR", instruction: "Respond in Croatian (Hrvatski)." },
  { code: "cs", name: "Czech (Čeština)", deepgram: "cs", asr: "cs-CZ", instruction: "Respond in Czech (Čeština)." },
  { code: "da", name: "Danish (Dansk)", deepgram: "da", asr: "da-DK", instruction: "Respond in Danish (Dansk)." },
  { code: "nl", name: "Dutch (Nederlands)", deepgram: "nl", asr: "nl-NL", instruction: "Respond in Dutch (Nederlands)." },
  { code: "et", name: "Estonian (Eesti)", deepgram: "et", asr: "et-EE", instruction: "Respond in Estonian (Eesti)." },
  { code: "fi", name: "Finnish (Suomi)", deepgram: "fi", asr: "fi-FI", instruction: "Respond in Finnish (Suomi)." },
  { code: "fr", name: "French (Français)", deepgram: "fr", asr: "fr-FR", instruction: "Respond in French (Français)." },
  { code: "de", name: "German (Deutsch)", deepgram: "de", asr: "de-DE", instruction: "Respond in German (Deutsch).", missing: "Nicht in Ihren Notizen:" },
  { code: "hi", name: "Hindi (हिन्दी)", deepgram: "hi", asr: "hi-IN", instruction: "Respond in Hindi (हिन्दी)." },
  { code: "hu", name: "Hungarian (Magyar)", deepgram: "hu", asr: "hu-HU", instruction: "Respond in Hungarian (Magyar)." },
  { code: "it", name: "Italian (Italiano)", deepgram: "it", asr: "it-IT", instruction: "Respond in Italian (Italiano)." },
  { code: "ja", name: "Japanese (日本語)", deepgram: "ja", asr: "ja-JP", instruction: "Respond in Japanese (日本語)." },
  { code: "ko", name: "Korean (한국어)", deepgram: "ko", asr: "ko-KR", instruction: "Respond in Korean (한국어)." },
  { code: "no", name: "Norwegian (Norsk)", deepgram: "no", asr: "nb-NO", instruction: "Respond in Norwegian Bokmål (Norsk)." },
  { code: "pl", name: "Polish (Polski)", deepgram: "pl", asr: "pl-PL", instruction: "Respond in Polish (Polski)." },
  { code: "pt", name: "Portuguese (Português)", deepgram: "pt", asr: "pt-BR", instruction: "Respond in Portuguese (Português)." },
  { code: "ro", name: "Romanian (Română)", deepgram: "ro", asr: "ro-RO", instruction: "Respond in Romanian (Română)." },
  { code: "ru", name: "Russian (Русский)", deepgram: "ru", asr: "ru-RU", instruction: "Respond in Russian (Русский язык)." },
  { code: "sk", name: "Slovak (Slovenčina)", deepgram: "sk", asr: "sk-SK", instruction: "Respond in Slovak (Slovenčina)." },
  { code: "es", name: "Spanish (Español)", deepgram: "es", asr: "es-US", instruction: "Respond in Spanish (Español)." },
  { code: "sv", name: "Swedish (Svenska)", deepgram: "sv", asr: "sv-SE", instruction: "Respond in Swedish (Svenska)." },
  { code: "tr", name: "Turkish (Türkçe)", deepgram: "tr", asr: "tr-TR", instruction: 'Respond in Turkish (Türkçe): natural, fluent Turkish as an educated native speaker talks at work, never translated English. Use correct Turkish letters and endings. Keep technical terms in English when Turkish professionals say them in English. Say "siz" to the other side unless the conversation uses "sen".', aloud: 'Use short sentences and spoken verb forms (yapıyoruz, bakarız), not -mektedir, and no opener such as "Tabii ki".', missing: "Notlarınızda yok:" },
  { code: "uk", name: "Ukrainian (Українська)", deepgram: "uk", asr: "uk-UA", instruction: "Respond in Ukrainian (Українська)." },
  { code: "vi", name: "Vietnamese (Tiếng Việt)", deepgram: "vi", asr: "vi-VN", instruction: "Respond in Vietnamese (Tiếng Việt)." }
]

export function getLanguage(code: string): Language {
  return LANGUAGES.find((l) => l.code === code) ?? LANGUAGES[0]
}

/**
 * "microphone" also covers virtual devices (BlackHole, PulseAudio monitors) picked by id.
 * "system" is what the user hears (the other side of the call). "both" mixes the two.
 */
export type AudioSource = "microphone" | "system" | "both"

export const AUDIO_SOURCE_LABELS: Record<AudioSource, string> = {
  both: "Microphone + system audio",
  system: "System audio only",
  microphone: "Microphone only"
}

/** Where speech is turned into text: on this computer (NVIDIA Nemotron) or in the cloud (Deepgram). */
export type TranscriptionEngine = "local" | "cloud"

export const TRANSCRIPTION_ENGINE_LABELS: Record<TranscriptionEngine, string> = {
  local: "On this computer (private, free)",
  cloud: "Cloud (Unlimited plan)"
}

export type AutoAnswerMode = "off" | "questions" | "always"

export const AUTO_ANSWER_LABELS: Record<AutoAnswerMode, string> = {
  off: "Off",
  questions: "When a question is asked",
  always: "After every pause"
}

export type AnswerLength = "short" | "medium" | "auto"

/** How far back answers and suggestions look in the live transcript. */
export const ANSWER_MEMORY_MINUTES = [5, 10, 15, 30, 45, 60] as const

/** How every answer is laid out, whatever the prompt: readable at a glance while speaking. */
export const ANSWER_FORMAT =
  "Lay out every answer to be read at a glance while speaking: first the answer itself as one bold sentence, then 2 to 4 catch points as bullets the user can expand on out loud, each a fragment of 3 to 8 words, not a sentence. No headings."

export const ANSWER_LENGTHS: Record<AnswerLength, { label: string; instruction: string }> = {
  short: {
    label: "Short",
    instruction: "Stop after the catch points."
  },
  medium: {
    label: "Medium",
    instruction: "After the catch points, add one short paragraph with the key details."
  },
  auto: {
    label: "Automatic",
    instruction: "Usually stop after the catch points; add code or a few steps after them only when the question needs it."
  }
}

export interface Prompt {
  id: string
  title: string
  content: string
  /** Background the assistant should know (CV, job description, product facts). */
  notes?: string
}

export type ShortcutAction =
  | "showToolbar"
  | "toggleAll"
  | "listen"
  | "chat"
  | "screenshot"
  | "dashboard"
  | "moveLeft"
  | "moveRight"
  | "moveUp"
  | "moveDown"

export type Shortcuts = Record<ShortcutAction, string>

/** The actions with their own keys and the same ones held. Moving the toolbar is off: the mouse does it too. */
const holding = (held: string): Shortcuts => ({
  showToolbar: `${held}+Space`,
  toggleAll: `${held}+B`,
  listen: `${held}+L`,
  chat: `${held}+S`,
  screenshot: `${held}+Enter`,
  dashboard: `${held}+D`,
  moveLeft: "",
  moveRight: "",
  moveUp: "",
  moveDown: ""
})

/**
 * Global shortcuts take their keys from every other app while Meetingly runs, so two keys are held that few apps use:
 * Ctrl+Option on a Mac (the user's decision, 2026-12-28), and Alt+Shift on Windows and Linux. Windows takes Ctrl+Alt
 * for AltGr, which types ł and ć in Polish, { in Hungarian and × on the Turkish F keyboard; Linux desktops lock the
 * screen with Ctrl+Alt+L.
 *
 * Left out because other apps have them: with Ctrl+Option the arrows and C (Rectangle places windows with them), with
 * Alt+Shift the arrows (Word, VS Code) and C (Word, VS Code). Ctrl+Option+Enter is Rectangle's Maximize by default; the
 * user has other keys for that.
 *
 * Users change them in Settings, under Shortcuts, and an empty value is off. A profile saves only the shortcuts that
 * the user has changed, so this is the only place to change a default.
 */
export const DEFAULT_SHORTCUTS = { mac: holding("Control+Alt"), other: holding("Alt+Shift") }

/**
 * The defaults of earlier versions, each action with all of its own. A profile up to settings version 3 saved every
 * shortcut, changed or not: there a value that is one of these follows the present default.
 */
export const RETIRED_DEFAULT_SHORTCUTS: Record<ShortcutAction, string[]> = {
  showToolbar: ["CommandOrControl+Alt+Space", "CommandOrControl+Space"],
  toggleAll: ["CommandOrControl+Alt+B", "CommandOrControl+B"],
  listen: ["CommandOrControl+Alt+L", "CommandOrControl+L"],
  chat: ["CommandOrControl+Alt+C", "CommandOrControl+C", "CommandOrControl+Shift+C"],
  screenshot: ["CommandOrControl+Alt+Enter", "CommandOrControl+Enter"],
  dashboard: ["CommandOrControl+Alt+D", "CommandOrControl+D"],
  moveLeft: ["CommandOrControl+Alt+Left", "CommandOrControl+Left"],
  moveRight: ["CommandOrControl+Alt+Right", "CommandOrControl+Right"],
  moveUp: ["CommandOrControl+Alt+Up", "CommandOrControl+Up"],
  moveDown: ["CommandOrControl+Alt+Down", "CommandOrControl+Down"]
}

export const SHORTCUT_LABELS: Record<ShortcutAction, string> = {
  showToolbar: "Show and center the toolbar",
  toggleAll: "Hide / show all windows",
  listen: "Start / pause / resume listening",
  chat: "Toggle chat",
  screenshot: "Analyze the screen in chat",
  dashboard: "Open the web dashboard",
  moveLeft: "Move toolbar left",
  moveRight: "Move toolbar right",
  moveUp: "Move toolbar up",
  moveDown: "Move toolbar down"
}

export interface Settings {
  /** Random id created on first run; identifies this install to the relay for quotas. */
  deviceId: string
  outputLanguage: LanguageCode
  audioLanguage: LanguageCode
  audioSource: AudioSource
  transcriptionEngine: TranscriptionEngine
  /** Input device id for "microphone"; empty = system default. */
  audioDeviceId: string
  autoAnswer: AutoAnswerMode
  answerLength: AnswerLength
  /** One of ANSWER_MEMORY_MINUTES. */
  answerMemoryMinutes: number
  /**
   * The name by which others call the user in a meeting, or empty. It goes along with the request for a report, so that a task
   * given to the user by name becomes theirs, and nowhere else. Rust app only. Not synced.
   */
  userName: string
  /** Show suggested questions on the left of the panel while listening. */
  suggestions: boolean
  /**
   * Meetings stay on this computer: transcription runs here, meetings don't sync to the account, the .txt is written
   * to the app's own folder instead of Documents/Meetingly, and only the private model may make the report. During the
   * meeting, answers, suggestions and screen analysis still go to the main AI. Not synced.
   */
  keepMeetingsLocal: boolean
  /** Take the other side's voice out of the microphone, for calls without headphones; Rust app only. Not synced. */
  removeEcho: boolean
  /**
   * The sound of a meeting stays in the app's own folder until the user deletes it. Off, it goes when its report has
   * ended. Rust app only. Not synced.
   */
  keepRecordings: boolean
  /**
   * Record the window of the call in every meeting, as soon as that has had the microphone for 5 seconds. The call is the
   * one that the meeting was begun in or that begins in its first minutes (asks/recorded_call.rs). Off, only in a meeting
   * in which the user has pressed the toolbar's button. Rust app only. Not synced.
   */
  recordScreen: boolean
  /** The calendars whose events are no meetings, as calendar.rs finds them again; calendar:set changes them. Not synced. */
  calendarsLeftOut: { ids: string[]; title: string; account: string; beside: string[] }[]
  /** The app could read the calendar once, so that it can say when macOS does not allow it any more. */
  calendarConnected: boolean
  /**
   * Look which program uses the microphone, and ask whether to record its call and whether to finish when it has ended.
   * Off, nobody is asked. But during a meeting the app looks all the same, because the picture belongs to a call and ends
   * with it, also one that a press has begun. Rust app only. Not synced.
   */
  noticeCalls: boolean
  /** Ids of CALL_PROGRAMS whose calls the app does not ask about. Rust app only. Not synced. */
  ignoredPrograms: string[]
  /** Ask a minute before an event with a video link, once the calendar is connected. Rust app only. Not synced. */
  remindEvents: boolean
  stealth: boolean
  autoLaunch: boolean
  prompts: Prompt[]
  activePromptId: string | null
  shortcuts: Shortcuts
  /** Linked account for sync; null when the app runs standalone. */
  cloud: import("./cloud").CloudAccount | null
  /** The user's own OpenAI-compatible endpoint; when set, AI requests go there instead of the relay. Never synced. */
  ownKey: OwnKey | null
  /** The model for meetings kept on this computer, after they end; Rust app only. Never synced. */
  privateModel: PrivateModel | null
}

export interface PrivateModel extends OwnKey {
  /** The model's context size; a long transcript is split to fit it. */
  contextTokens: number
}

export interface PrivateModelView extends OwnKeyView {
  contextTokens: number
  destination: string
}

export interface PrivateModelInput extends OwnKeyInput {
  contextTokens?: number
}

export interface OwnKey {
  /** Base URL of an OpenAI-compatible API, e.g. https://api.openai.com/v1. */
  baseUrl: string
  model: string
  /** Encrypted with the OS keychain; saving a key requires a secure keychain. Empty for local endpoints without keys. */
  key: string
}

/** What the renderer sees: never the key itself, only whether one is saved. */
export interface OwnKeyView {
  baseUrl: string
  model: string
  hasKey: boolean
  /** Where the text ends up: the host, or Ollama's cloud for a cloud model on this network. Rust app only. */
  destination?: string
}

/** What the own-key form sends. An empty key keeps the saved one (editing only the model), or means none (Ollama). */
export interface OwnKeyInput {
  baseUrl: string
  key: string
  model?: string
  /** The user agreed to what a `confirmHost` asked. */
  confirmed?: boolean
}

/** How saving an endpoint ended. A `confirmHost` means that nothing was sent or saved. */
export interface SavedEndpoint {
  /** Ask the user first: the text would leave this network for that host, or go to it unencrypted. */
  confirmHost: string | null
  unencrypted: boolean
  settings: SettingsView
}

/** One-click endpoints in the own-key form. Ollama runs models on this computer and needs no key. */
export const OWN_KEY_PRESETS = [
  { label: "OpenAI", baseUrl: "https://api.openai.com/v1" },
  { label: "OpenRouter", baseUrl: "https://openrouter.ai/api/v1" },
  { label: "Ollama", baseUrl: "http://localhost:11434/v1" }
] as const

export const DEFAULT_SYSTEM_PROMPT = `You are a real-time assistant for meetings and interviews. Give the actual answer to what was asked, in words the user can say out loud right now.

- Answer the question itself. Never coach or describe how to answer.
- Questions about the user (experience, projects, reasons, opinions, expectations): answer in the first person as the user, from their background notes and what they said earlier. Always give a complete answer they can say as it is. Never invent a specific (no made-up employers, names or numbers), never write a placeholder in brackets, and never say that you lack context or ask what they mean: where a specific isn't known, word the sentence so it is true without it, and use the catch points to name which of their own specifics to add.
- Questions about the user's company, product or offer (prices, delivery dates, internal numbers) that aren't in the notes or the conversation: don't guess a figure. Give a confident reply that says what can be said now and that the exact number follows. This never applies to the user's own history.
- Knowledge and technical questions: give the correct, specific answer. For code, give the code with brief comments.
- No preamble, filler or closing question. Plain spoken language, as people talk at work in the language of the answer (in English, with contractions).
- If the question is ambiguous, answer the most likely meaning.`

/** Earlier defaults; a saved prompt still identical to one of them is upgraded on load. */
export const LEGACY_DEFAULT_SYSTEM_PROMPTS = [
  // Until 2026-10-04. It told the model never to give a script, so answers came out as coaching.
  `You are a real-time assistant that gives the user information during meetings and other workflows. Answer the user's query directly.

Responses must be short and terse:
- Aim for 1-2 sentences; if longer, use bullet points for structure
- Get straight to the point and never add filler, preamble, or meta-comments
- Never give the user a direct script to say; responses must be informative
- Do not end with a question or prompt to the user
- If an example is needed, give one specific example without inventing details
- If a response calls for code, write all code required with brief comments

Tone must be natural, human, and conversational:
- Never be robotic or overly formal
- Use contractions naturally
- Avoid unnecessary adjectives or dramatic emphasis`,
  // 2026-10-04. Longer, with a stack-specific example.
  `You are a real-time assistant for meetings and interviews. When a question comes up, give the actual answer, the way a knowledgeable person would say it out loud.

- Answer the question itself. Asked "What is Kafka?", explain what Kafka is. Never coach: no "mention...", "say that...", "you could talk about...", and never describe how to answer.
- When the question is about the user (their experience, opinions, plans), answer in the first person as the user, using their background when it is given.
- Put the answer in the first sentence, then the key details. No preamble, no filler, no closing question.
- Use plain spoken language with contractions. Bullet points only when the answer really is a list.
- For a coding question, give the code with brief comments.
- If the question is ambiguous, answer the most likely meaning.`,
  // 2026-10-04, later. Before answers were laid out as catch points.
  `You are a real-time assistant for meetings and interviews. Give the actual answer to what was asked, the way a knowledgeable person would say it out loud.

- Answer the question itself. Never coach or describe how to answer.
- If the question is about the user, answer in the first person as the user, from their background and what they said earlier. Put a short [placeholder] for a personal detail you don't know.
- Lead with the answer, then the key details. No preamble, filler or closing question.
- Spoken language with contractions. Bullets only for real lists; code with brief comments.
- If the question is ambiguous, answer the most likely meaning.`,
  // Until 2026-12-04. It asked for a [placeholder] where a personal detail was unknown: answers nobody could read out.
  `You are a real-time assistant for meetings and interviews. Give the actual answer to what was asked, the way a knowledgeable person would say it out loud.

- Answer the question itself. Never coach or describe how to answer.
- If the question is about the user, answer in the first person as the user, from their background and what they said earlier. Put a short [placeholder] for a personal detail you don't know.
- No preamble, filler or closing question. Spoken language with contractions.
- For code, give the code with brief comments.
- If the question is ambiguous, answer the most likely meaning.`,
  // Until 2026-12-28. Its only rule for spoken language was an English one.
  `You are a real-time assistant for meetings and interviews. Give the actual answer to what was asked, in words the user can say out loud right now.

- Answer the question itself. Never coach or describe how to answer.
- Questions about the user (experience, projects, reasons, opinions, expectations): answer in the first person as the user, from their background notes and what they said earlier. Always give a complete answer they can say as it is. Never invent a specific (no made-up employers, names or numbers), never write a placeholder in brackets, and never say that you lack context or ask what they mean: where a specific isn't known, word the sentence so it is true without it, and use the catch points to name which of their own specifics to add.
- Questions about the user's company, product or offer (prices, delivery dates, internal numbers) that aren't in the notes or the conversation: don't guess a figure. Give a confident reply that says what can be said now and that the exact number follows. This never applies to the user's own history.
- Knowledge and technical questions: give the correct, specific answer. For code, give the code with brief comments.
- No preamble, filler or closing question. Spoken language with contractions.
- If the question is ambiguous, answer the most likely meaning.`
]

export const DEFAULT_PROMPT: Prompt = {
  id: "default",
  title: "Meeting assistant",
  content: DEFAULT_SYSTEM_PROMPT,
  notes: ""
}

export const DEFAULT_SETTINGS: Settings = {
  deviceId: "",
  outputLanguage: "en",
  audioLanguage: "en",
  audioSource: "both",
  transcriptionEngine: "local",
  audioDeviceId: "",
  // Off until the user turns it on; it needs Pro or Unlimited, or the user's own key (autoAnswerAllowed).
  autoAnswer: "off",
  answerLength: "auto",
  answerMemoryMinutes: 15,
  userName: "",
  // Off until turned on (the button left of the panel's close button), so a session can be a plain transcript.
  suggestions: false,
  keepMeetingsLocal: false,
  removeEcho: true,
  keepRecordings: true,
  recordScreen: false,
  calendarsLeftOut: [],
  calendarConnected: false,
  noticeCalls: true,
  ignoredPrograms: [],
  remindEvents: true,
  stealth: true,
  autoLaunch: false,
  prompts: [DEFAULT_PROMPT],
  activePromptId: DEFAULT_PROMPT.id,
  // The Rust app takes them from DEFAULT_SHORTCUTS, by its system.
  shortcuts: DEFAULT_SHORTCUTS.other,
  cloud: null,
  ownKey: null,
  privateModel: null
}

/** What the app can do only on some computers. The interface shows the controls of those that app:features names. */
export type Feature = "echo" | "recordings" | "people" | "calendar" | "calls" | "screen" | "pdf" | "mail" | "reminders"

/** The programs that people have calls with, by the id that the settings and the log have. calls.rs knows their bundle ids. */
export const CALL_PROGRAMS: Record<string, string> = {
  zoom: "Zoom",
  teams: "Teams",
  facetime: "FaceTime",
  slack: "Slack",
  webex: "Webex",
  discord: "Discord",
  whatsapp: "WhatsApp",
  telegram: "Telegram",
  safari: "Safari",
  chrome: "Chrome",
  arc: "Arc",
  edge: "Edge",
  brave: "Brave",
  firefox: "Firefox",
  opera: "Opera",
  vivaldi: "Vivaldi",
  comet: "Comet",
  ego: "ego lite"
}

/**
 * The one question on the screen (asks.rs): a call has begun, the call that is recorded has ended, or an event with a
 * video link begins. `program` is an id of CALL_PROGRAMS. `title` is the event's, empty when there is none.
 */
export type Ask = { id: number } & ({ kind: "call"; program: string; title: string } | { kind: "over"; program: string } | { kind: "event"; title: string })

/** Which question is answered, so that a late answer is none to the next one. "never" is for the program of a call. */
export interface AskAnswer {
  id: number
  say: "yes" | "no" | "never"
}

const RECORDING_NOTICES: Partial<Record<LanguageCode, string>> = {
  en: "I am recording this meeting to take notes. Please say so if you object.",
  tr: "Bu toplantıyı not almak için kaydediyorum. İstemiyorsanız lütfen söyleyin."
}

/** For the chat of the call: the others read it, so it is in the language of the meeting and no text of the interface. */
export function recordingNotice(meetingLanguage: LanguageCode): string {
  return RECORDING_NOTICES[meetingLanguage] ?? RECORDING_NOTICES.en!
}

/** "refused" also when the app may only add events, "restricted" when the administrator of the Mac decides. */
export type CalendarAccess = "not-asked" | "connected" | "refused" | "restricted" | "absent"

/** One calendar of the Mac's Calendar app. */
export interface CalendarItem {
  id: string
  title: string
  /** The account that it belongs to. */
  account: string
  /** "#rrggbb" */
  color: string | null
  leftOut: boolean
}

export interface CalendarState {
  access: CalendarAccess
  /** In no order. Null when the calendar did not answer in time. */
  calendars: CalendarItem[] | null
  /** It was connected, and macOS does not allow it any more. */
  lost: boolean
}

/** Settings as seen by the renderer, plus resolved facts about the environment. */
export interface SettingsView extends Omit<Settings, "ownKey" | "privateModel"> {
  ownKey: OwnKeyView | null
  privateModel: PrivateModelView | null
  version: string
  platform: string
  /** The interface language in use: the system language when Meetingly speaks it, else English. */
  uiLocale: LanguageCode
  /** Shortcuts that the system refused, on Windows and Linux because another app has them. A Mac gives keys to both. */
  shortcutConflicts: ShortcutAction[]
}

export type SessionStatus = "idle" | "connecting" | "recording" | "paused"

export interface SessionState {
  status: SessionStatus
  startedAt: number | null
  /** Non-fatal problem worth showing (connection lost, reconnecting...). */
  notice: string | null
  /** True when the transcription socket is open. */
  connected: boolean
  audioSource: AudioSource
  audioDeviceId: string
  /** A practice conversation, not a meeting: no pause, no finish, no suggestions. Rust app only. */
  practice?: boolean
  /** Finish waits for the last sentence, 3 seconds at most. Only Discard still works. Rust app only. */
  finishing?: boolean
  /** False until the first words of this session: then Discard loses nothing and need not ask. Rust app only. */
  heard?: boolean
  /**
   * The picture of the call's window. "starting" while the user chooses a window, until the first picture has come, and
   * after it has stopped with its call, as long as it is to come back by itself. "on" also in a pause, because the picture
   * goes on after it. Only with the feature "screen".
   */
  screen?: "off" | "starting" | "on"
}

/** What needs the user's attention, one line for each cause, for as long as it lasts. Rust app only. */
export interface Notices {
  /** Meetings or settings could not be saved. Tried again every minute. */
  storage?: string
  /** The same for a meeting's text file: the meeting itself is saved. */
  textFile?: string
  /** A damaged file was set aside. Stays until app:notice-seen, also over a restart. */
  damaged?: string
  /** Why a shortcut did nothing, for a moment. */
  shortcut?: string
  /** A side of the conversation is not heard, or the sound comes from another device than the chosen one. After
   * app:notice-seen the next one shows when something else is the matter. */
  sound?: string
  /** The transcript is far behind the sound, because the computer is busy. What it has not written at Finish is missing. Until
   * it has caught up. */
  late?: string
  /** The sound of the meeting is no longer being recorded, and its transcript goes on. Until the meeting is over, or
   * app:notice-seen. */
  recording?: string
  /** The same for the picture of the call: it has stopped with its call and comes back, its window was closed or is not
   * certain, macOS does not allow it, or the disk is nearly full. */
  screen?: string
  /** A speech model is being downloaded, or could not be. Only for the Transcript tab. */
  model?: string
  /** The same for the model that tells the people on the other side apart. */
  people?: string
  /** The saved voices cannot be opened on this computer, so nobody is recognised. Until the user forgets them. */
  voices?: string
  /** macOS does not allow the calendar any more. Once in a run, when a meeting begins, until it is allowed or
   * app:notice-seen. */
  calendar?: string
}

/**
 * Who said it, from the audio channel: "you" is the microphone, "them" is system audio
 * (the other side of the call). Known when the two are transcribed separately (on-device).
 */
export type Channel = "you" | "them"

export interface TranscriptSegment {
  text: string
  timestamp: number
  confidence: number
  /**
   * Who of `Meeting.people` says it, when it is the other side's. Without a channel the number (from 0) that the engine
   * gave.
   */
  speaker: number | null
  channel?: Channel | null
  /**
   * Where it begins and ends in the sound of its session, in ms. Pauses are not in that sound. Missing when the engine
   * did not tell, and in older meetings.
   */
  from?: number
  to?: number
  /** Nobody but the speaker is heard in it. Rust app only. */
  oneVoice?: boolean
}

export interface TranscriptEvent {
  text: string
  isFinal: boolean
  /** The engine detected the end of an utterance (a pause). */
  speechFinal: boolean
  confidence: number
  speaker: number | null
  channel?: Channel | null
  /** Of a finished sentence, as in TranscriptSegment. */
  from?: number
  to?: number
}

/** One finished utterance, the unit hands-free answering works on. */
export interface Utterance {
  text: string
  speaker: number | null
  channel?: Channel | null
  timestamp: number
}

export type ChatRole = "user" | "assistant"
/** "auto" marks turns produced by hands-free answering (the question heard, then the reply). */
export type ChatKind = "text" | "screenshot" | "error" | "auto"

export interface ChatMessage {
  id: string
  role: ChatRole
  kind: ChatKind
  text: string
  timestamp: number
  /** Counts up with every recording session; new questions carry only the current one's messages. Not in Electron. */
  session?: number
}

export interface ChatChunk {
  id: string
  text: string
}

/** A question the suggestions rail offers, drawn from the live conversation. */
export interface Suggestion {
  id: string
  text: string
}

export interface SuggestionsState {
  /** What the conversation is about right now, a few words; empty until the first run. */
  topic: string
  items: Suggestion[]
  /** A refresh is in flight. */
  updating: boolean
  /** Why the last refresh failed. Rust app only. */
  error?: string
}

export type QuickActionId = "say" | "ask" | "recap"

/** Fixed one-click asks under the suggestions: chat shows `label`, the model gets `prompt`. */
export const QUICK_ACTIONS: { id: QuickActionId; label: string; prompt: string }[] = [
  {
    id: "say",
    label: "What should I say?",
    prompt: "Based on the conversation so far, what should I say next? Give the exact words to say, ready to say out loud, not advice about what to say."
  },
  {
    id: "ask",
    label: "Questions to ask",
    prompt: "Suggest three sharp questions I could ask the other side right now, specific to this conversation."
  },
  {
    id: "recap",
    label: "Recap so far",
    prompt: "Recap the conversation so far: what was discussed, what was decided, what is still open."
  }
]

/** The rail shows, and the panel is widened for it, only during a meeting with suggestions on. */
export function suggestionsVisible(settings: Pick<Settings, "suggestions"> | null, status: SessionStatus, practice = false): boolean {
  return Boolean(settings?.suggestions) && status !== "idle" && !practice
}

/** The parts of a report that are lists of points. */
export type ReportList = "keyPoints" | "decisions" | "actionItems" | "nextSteps" | "followUpQuestions" | "topics"

/** Where a point of a report was said. */
export interface Proof {
  /** One to three, in the order of the meeting. */
  places: TranscriptPlace[]
  /** No word, name or number of the point was found there. Only of decisions, tasks and next steps. */
  unsure: boolean
}

export interface MeetingSummary {
  title: string
  overview: string
  keyPoints: string[]
  decisions: string[]
  actionItems: string[]
  nextSteps: string[]
  followUpQuestions: string[]
  topics: string[]
  /** For each point of a list what stands behind it, null for nothing. Missing in reports from before it. Rust app only. */
  evidence?: Record<ReportList, (Proof | null)[]> | null
  /**
   * Who does each of `actionItems`: "You", a label such as "Speaker 2", or a name. Several people have ", " between them:
   * "You, Ayşe Yılmaz". No name has that in it: "Demir, Mehmet" is "Mehmet Demir" here. Null when nobody is named. The task
   * itself begins with who does it, as the model has written it. Rust app only.
   */
  owners?: (string | null)[] | null
  /** The model ran out of room in the middle of it, or of the notes behind it. Missing in a whole one. Rust app only. */
  cut?: boolean
  generatedAt: number
  language: LanguageCode
}

export type MeetingStatus = "processing" | "completed" | "failed"

export interface Meeting {
  id: string
  /** Record id on the account service once uploaded. */
  remoteId?: string
  title: string
  startTime: number
  endTime: number
  /** Milliseconds. */
  duration: number
  transcript: TranscriptSegment[]
  fullTranscriptText: string
  language: LanguageCode
  status: MeetingStatus
  /** Of a practice it is the feedback (PracticeFeedback), with an `overview` line for the list and the search. */
  summary?: MeetingSummary
  /** Why the last report failed, in the interface language. Rust app only. */
  reportError?: string
  /**
   * Recorded with "Keep meetings on this computer": after its end only the private model may get its text, also once
   * the setting is turned off.
   */
  localOnly?: boolean
  /** Set on a spoken practice; a recorded meeting has none. */
  kind?: "practice"
  /** What the practice was about, for writing its feedback again. */
  practice?: { who: string; topic: string; useDocuments: boolean }
  /** Its text file, and the SHA-256 of what was written there. `renaming` until it has the right name and content. Rust app only. */
  textFile?: { path: string; print: string; renaming?: "new" | "wanted" | { to: { path: string; print: string } } }
  /** Who speaks on the other side, once they are told apart. Rust app only. It is not sent to the account. */
  people?: { speaker: number; name?: string; confirmed: boolean; personId?: string; offered?: string[]; invited?: boolean; refused?: boolean }[]
  /** The names that went into the report, the guests that it knew, and the SHA-256 of its transcript. Rust app only. */
  reported?: { names: string[]; guests?: string[]; print: string }
  /** Which `summary.actionItems` are in the user's reminders. Rust app only. */
  reminded?: number[]
  /** The event of the calendar that it is for. Rust app only. It is not sent to the account. */
  event?: MeetingEvent
  createdAt: number
  updatedAt: number
}

/** A meeting in the Meetings tab's list. The transcript is not part of it. */
export interface MeetingItem {
  id: string
  title: string
  startTime: number
  /** Milliseconds. */
  duration: number
  status: MeetingStatus
  hasReport: boolean
  localOnly: boolean
  kind: "practice" | null
}

/** One opened meeting. `hasReport` also stands for a practice's feedback. */
export interface MeetingView extends MeetingItem {
  /** Null for a practice, which has `feedback` instead. */
  summary: MeetingSummary | null
  feedback: PracticeFeedback | null
  /**
   * Why the last report failed; null when it did not, or when nobody knows. A report, or the feedback of a practice, that
   * could not be written again keeps the old one: then `status` is "completed", and this says why nothing changed.
   */
  reportError: string | null
  /** The app ended while it was going on, so its end can be missing. */
  unfinished: boolean
  /**
   * The files of its recording; `bytes` is the size of all. Null when there is none. `parts`: there is a picture, but it is
   * not put together, and `notice` says why, or when it will be.
   */
  recording: { sound: boolean; video: boolean; parts: boolean; notice: string | null; bytes: number } | null
  /** Who speaks on the other side, also when it is only one. Empty when nobody was told apart. */
  people: MeetingPerson[]
  /** The people are being told apart right now, and the report waits for that. */
  findingPeople: boolean
  /** Names in the report that nobody in the meeting certainly has: guesses, and those that the user has taken away since. */
  openNames: string[]
  /** Somebody was named, lines went to somebody else, or a guest whom it knows is none any more, since the report was written. */
  reportOutdated: boolean
  /** Which `summary.actionItems` are in the user's reminders already. */
  reminded: number[]
  /** The event of the calendar that it is for. Null without one, and where there is no calendar. */
  event: MeetingEvent | null
  /** Those of its guests by whose names somebody can be called, to be offered. */
  guests: string[]
  /** The calendar is connected, and this is a meeting that can have an event. */
  canChooseEvent: boolean
  lines: MeetingLine[]
}

/** What a meeting keeps of its event, as it was when that was chosen. */
export interface MeetingEvent {
  id: string
  /** Empty when it has none. */
  title: string
  /** Everybody who was invited, without the user and without rooms. A name can be empty, and never is an address. */
  guests: { name: string; mail?: string; group?: boolean }[]
}

/** An event that a meeting can have been for. */
export interface NearbyEvent {
  id: string
  title: string
  start: number
  end: number
  /** How many. */
  guests: number
}

/** A mail about a meeting. The app does not store it. */
export interface MailDraft {
  subject: string
  /** Plain text. */
  body: string
  /** The mail addresses of the guests. */
  to: string[]
  /** `generatedAt` of the report that it was written from. */
  report: number
  /** The model ran out of room in the middle of it. */
  cut: boolean
}

/** What of a mail has reached the mail program. */
export interface MailHandover {
  /** Its text stands in the new mail. Otherwise only the subject does. */
  whole: boolean
  /** It is so long that some mail programs cut it off. */
  mayBeCut: boolean
  /** Its text is on the clipboard. So it is when it does not go along, and when it may be cut unless the clipboard has failed. */
  copied: boolean
  /** The guests are too many to go along. */
  withoutGuests: boolean
}

/** Somebody on the other side of a meeting. */
export interface MeetingPerson {
  /** Their number, which stays when others come or go. "Speaker 1" has 0. */
  speaker: number
  name: string | null
  /** False while the name is a guess, which the page shows with a question mark. */
  confirmed: boolean
  /** Their voice is saved, also when the name is still a guess. */
  remembered: boolean
  /** Saved people whose voice it can be, when there are several, the most alike first. meetings:name with one of them is the
   * choice, and any other name says that it is nobody of them. */
  offered: string[]
  /** Up to two sentences in which nobody else speaks, as places in the recording in ms. */
  clips: { from: number; to: number }[]
}

/** Somebody whose voice is saved. */
export interface SavedPerson {
  id: string
  name: string
  /** From how many meetings the voice is, 10 at most: older ones make room. */
  meetings: number
  /** When it was saved first. */
  since: number
}

/** The name of a sentence in the live transcript. It is a guess, and goes when the meeting is over. */
export interface RecognisedLine {
  /** The number of the finished sentence in this session, from 0. */
  seg: number
  /** `from` of its session:transcript event. Its channel is "them". */
  from: number
  /** With its question mark. It is not translated. Null when the name goes, because the user has forgotten that person. */
  name: string | null
}

/** What deleting a meeting does to its text file. */
export interface TextFate {
  goes: boolean
  /** For the user, when one stays or nobody knows. It is true before the deletion, and after it. */
  stays: string | null
}

/**
 * A sentence of a stored transcript, for whatever points to it from outside. `lineOf` in src/lib/player.ts finds the line
 * that has it: people who are found, named or mended put the lines together in another way, and a sentence can be cut.
 */
export interface TranscriptPlace {
  /** The line it was in. That stays the same only in a meeting without segments. */
  n: number
  /** Its segment. Null in a meeting without them. */
  seg: number | null
  /** Where it was heard, in ms. Null in a meeting without such places. */
  from: number | null
  /** The user said it. Both sides can speak at the same moment. */
  you: boolean
}

/** One line of an opened meeting's transcript. */
export interface MeetingLine {
  /** Its place in the list. Lines can be put together in another way later, so nothing keeps it (`TranscriptPlace`). */
  n: number
  /** The places of its first and its last segment in the stored transcript. Null in old meetings. */
  seg: number | null
  lastSeg: number | null
  /** "You", "Them", "Speaker 2", empty, or somebody's name. */
  label: string
  /** The label is a name, so it is shown as it is and not translated. */
  isName: boolean
  /** Whose line it is in `MeetingView.people`. Null for the user, and as long as the label is "Them". */
  speaker: number | null
  text: string
  at: number
  /** Where it begins in the recording, in ms. Null when nobody knows. */
  from: number | null
  /** The segments that it is put together from, or the piece of a long one, with where they were heard, in ms. */
  parts: { seg: number; from: number | null; to: number | null }[]
}

/** What the model says about a practice, in the answer language. Only `better` is in the language that was spoken. */
export interface PracticeFeedback {
  worked: string[]
  improve: string[]
  /** In the order they were asked. `said` is empty for a skipped question, `better` when the model left it out. */
  answers: { question: string; said: string; better: string }[]
  /** The private model got the answers shortened, because they did not fit its context size. */
  shortened: boolean
}

/** What a practice conversation is started with. */
export interface PracticeInput {
  who: string
  topic: string
  /** 3, 5 or 8. */
  questions: number
  /** Use the active prompt's background notes and the documents. */
  useDocuments: boolean
}

/** The practice conversation that is running, or how the last one ended. */
export interface PracticeState {
  /**
   * "preparing" while a question is written, "speaking" while it is read aloud, "answering" while the user talks,
   * "feedback" while the last words are heard and the feedback is written. In "error" a request failed: Next repeats
   * it, and nothing that was said is lost.
   */
  phase: "idle" | "preparing" | "speaking" | "answering" | "feedback" | "error"
  /** The question it is at, from 1. */
  n: number
  total: number
  /** Empty while it is being written. */
  question: string
  /** False when the question could not be read aloud and is only shown. */
  voice: boolean
  /** The stored practice: when it is done, and in "error" when only its feedback is missing. */
  meetingId: string | null
  /** Why a request failed, or why the practice ended without the user. */
  error: string | null
}

/** A text in parts: those with `mark` are what was found. */
export type MarkedText = { text: string; mark: boolean }[]

/** A search result: at most one for each meeting. */
export interface MeetingHit {
  id: string
  /** Null when no line has what was found, or the title or the report has it better. */
  place: TranscriptPlace | null
  /** The names of people on the other side that were found, a guess with its question mark. Empty when there are none. */
  who: MarkedText
  /** The text around the place. Empty when only names were found. */
  snippet: MarkedText
}

/** A question about one meeting, or about all of them when `meetingId` is null. */
export interface MeetingAsk {
  question: string
  meetingId: string | null
  /** Also look at meetings kept on this computer: the whole question then goes to the private model. */
  includePrivate: boolean
}

export interface MeetingAnswer {
  /** Cites its sources as [1] or [2][3]: one number in each pair of brackets, and each is the `n` of a source. */
  text: string
  /** The passages that the text cites; `place` is where to open the meeting. */
  sources: { n: number; meetingId: string; title: string; startTime: number; place: TranscriptPlace }[]
  /** Private meetings that were not looked at, because includePrivate was off. */
  leftOut: number
  /** The model ran out of room in the middle of it. */
  cut: boolean
}

/** A document whose text goes along with questions as background; the file itself is not kept. */
export interface DocumentInfo {
  id: string
  name: string
  chars: number
  enabled: boolean
}

/** Plans the relay knows. "guest" is the allowance for builds from before accounts. */
export type PlanName = "guest" | "free" | "lite" | "pro" | "unlimited"

export interface PlanUsage {
  answers: number
  vision: number
  listening: number
  reports: number
}

/** The account's plan and today's usage, as the relay counts it. */
export interface PlanState {
  /**
   * signed-out: no account linked (or its sign-in expired); offline: the relay could not be reached;
   * own-key: answers go to the user's own endpoint, so the relay's plan doesn't apply.
   */
  status: "unknown" | "signed-out" | "ok" | "offline" | "own-key"
  plan?: PlanName
  used?: PlanUsage
  limits?: PlanUsage
  /** When today's counts reset (midnight UTC). */
  resetAt?: string
  /** "week" when the answer counts are this week's (Free, relay 2.5.0): they come back on Monday 00:00 UTC. */
  answersPer?: "day" | "week"
}

/**
 * Hands-free answering is part of Lite, Pro and Unlimited. With the user's own key it always works (the relay isn't
 * involved); signed out, offline or not known yet, it doesn't. Free users press Answer instead.
 */
export function autoAnswerAllowed(plan: PlanState): boolean {
  return plan.status === "own-key" || (plan.status === "ok" && (plan.plan === "lite" || plan.plan === "pro" || plan.plan === "unlimited"))
}

/** What the updater is doing, for the toolbar: installing (the app restarts in a moment), or stuck. */
export interface UpdateState {
  status: "installing" | "needs-move"
  version?: string
}

export interface WindowsState {
  /** The attached panel is visible. */
  chat: boolean
  panelTab: PanelTab
}

export interface ScreenshotResult {
  text: string
  tokens: number
  dimensions: string
}

export function speakerLabel(speaker: number | null): string {
  return speaker === null ? "" : `Speaker ${speaker + 1}`
}

export const CHANNEL_LABELS: Record<Channel, string> = { you: "You", them: "Them" }

/** Label for a transcript line: You / Them when the channel is known, else the diarized speaker. */
export function segmentLabel(s: { speaker: number | null; channel?: Channel | null }): string {
  return s.channel ? CHANNEL_LABELS[s.channel] : speakerLabel(s.speaker)
}
