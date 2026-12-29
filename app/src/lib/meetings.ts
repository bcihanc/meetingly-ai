import { getLocale, t } from "@shared/i18n"
import type { ChatMessage, MeetingItem, MeetingLine, MeetingSummary, MeetingView, PracticeFeedback, PracticeState, ReportList, SettingsView, TranscriptPlace } from "@shared/types"
import { formatDuration } from "./format"

/** Whether a divider goes above this message: it is the first on screen of a later recording session. */
export function startsNewSession(history: ChatMessage[], index: number): boolean {
  const session = history[index].session ?? 0
  return index > 0 && history.slice(0, index).every((m) => (m.session ?? 0) < session)
}

/** Speaker labels stay English as data (the model and saved meetings read them); translate them on screen. */
export function speakerText(label: string): string {
  const numbered = label.match(/^Speaker (\d+)$/)
  if (numbered) return t("Speaker {n}", { n: numbered[1] })
  if (label === "Unknown") return t("Unknown")
  return label && t(label)
}

/** Whether the user says a line. */
export function isYou({ label, isName }: Pick<MeetingLine, "label" | "isName">): boolean {
  return label === "You" && !isName
}

/** Who says a line of a stored meeting, as it is shown. */
export function lineSpeaker({ label, isName }: Pick<MeetingLine, "label" | "isName">): string {
  return isName ? label : speakerText(label)
}

/** "Today", "Yesterday", then "Fri, Dec 25", with the year when it is not this one. */
function dayLabel(timestamp: number, now: number): string {
  const day = new Date(timestamp)
  const today = new Date(now)
  if (day.toDateString() === today.toDateString()) return t("Today")
  // By the calendar, so a day with a clock change still counts as one.
  if (day.toDateString() === new Date(today.getFullYear(), today.getMonth(), today.getDate() - 1).toDateString()) return t("Yesterday")
  const year = day.getFullYear() === today.getFullYear() ? undefined : "numeric"
  return day.toLocaleDateString(getLocale(), { weekday: "short", month: "short", day: "numeric", year })
}

/** The list's day headings; the items arrive newest first. */
export function groupByDay(items: MeetingItem[], now: number): { label: string; items: MeetingItem[] }[] {
  const groups: { label: string; items: MeetingItem[] }[] = []
  for (const item of items) {
    const label = dayLabel(item.startTime, now)
    const last = groups[groups.length - 1]
    if (last?.label === label) last.items.push(item)
    else groups.push({ label, items: [item] })
  }
  return groups
}

/** "42 min"; seconds for a meeting under a minute. */
export function meetingDuration(ms: number): string {
  return ms < 60_000 ? formatDuration(ms) : t("{minutes} min", { minutes: Math.round(ms / 60_000) })
}

/** What the list says about a meeting's report. */
export function meetingStatus(item: MeetingItem): string {
  if (item.kind === "practice") return item.status === "failed" && !item.hasReport ? t("Practice, no feedback yet") : t("Practice")
  if (item.hasReport) return t("report ready")
  if (item.status === "processing") return t("making the report…")
  if (item.status === "failed") return t("report failed")
  return item.localOnly ? t("private") : ""
}

/** A point of a report as it is shown. */
export interface ReportPoint {
  text: string
  /** Where it was said, three places at most. */
  places: TranscriptPlace[]
  /** None of its words were found there. */
  unsure: boolean
  /** A decision, a task or a next step that nothing in the transcript stands behind. */
  unsourced: boolean
}

/** What the texts of a report are shown with: the meeting, for the numbers of its voices. */
type Spoken = Pick<MeetingView, "lines" | "people">

/**
 * A text of a report with the voices of its meeting in the language of the interface, wherever they stand. "JBL Speaker 2" stays
 * where nobody is Speaker 2. The search does the same (with_voices in owners.rs).
 */
function withVoices(text: string, { lines, people }: Spoken): string {
  const voices = new Set([...people.map(({ speaker }) => `Speaker ${speaker + 1}`), ...lines.filter(({ isName }) => !isName).map(({ label }) => label)])
  return text.replace(/\bSpeaker \d+(\.\d)?/g, (label) => (voices.has(label) ? speakerText(label) : label))
}

/**
 * A task begins with who does it. The user and the voices without a name are data words there, as in the transcript.
 * `owners` can be several people, with ", " between them. The search does the same (as_read in owners.rs).
 */
function taskText(task: string, owners: string | null | undefined): string {
  const colon = task.indexOf(":")
  if (!owners || colon < 0) return task
  const label = /\b(?:You|Them|Unknown|Speaker \d+)\b/g
  const names = owners.split(", ").filter((owner) => owner.replace(label, ""))
  const who = task.slice(0, colon).replace(label, (word) => (names.some((name) => name.includes(word)) ? word : speakerText(word)))
  return who + task.slice(colon)
}

const PROMISES: ReportList[] = ["decisions", "actionItems", "nextSteps"]

/** The points of one list of the report. */
export function reportPoints(summary: MeetingSummary, section: ReportList, spoken: Spoken): ReportPoint[] {
  return summary[section].map((text, i) => {
    // Undefined in a report from before there was evidence: nobody knows then whether it has a source.
    const proof = summary.evidence?.[section][i]
    return {
      text: withVoices(section === "actionItems" ? taskText(text, summary.owners?.[i]) : text, spoken),
      places: proof?.places ?? [],
      unsure: proof?.unsure ?? false,
      unsourced: PROMISES.includes(section) && proof === null
    }
  })
}

/** The report's sections that have something in them, in reading order. */
export function reportSections(summary: MeetingSummary, spoken: Spoken): { title: string; text?: string; list?: ReportPoint[] }[] {
  const points = (section: ReportList) => reportPoints(summary, section, spoken)
  return [
    { title: t("Summary"), text: withVoices(summary.overview.trim(), spoken) },
    { title: t("Decisions"), list: points("decisions") },
    { title: t("Action items"), list: points("actionItems") },
    { title: t("Next steps"), list: points("nextSteps") },
    { title: t("Key points"), list: points("keyPoints") },
    { title: t("Follow-up questions"), list: points("followUpQuestions") },
    { title: t("Topics"), list: points("topics") }
  ].filter((section) => section.text || section.list?.length)
}

/** What helps against a text that the model has not finished. */
export function againstCut(localOnly: boolean): string {
  return localOnly ? t("The model's context size is too small, or it thinks before it writes. Give it a larger context size, or turn the thinking off.") : t("Trying again can help.")
}

/**
 * What is said above a report when it can be written again, or null. `host` is where the private model is: null without one,
 * and undefined as long as nobody knows.
 */
export function reportAgain(
  { summary, status, localOnly, reportOutdated, reportError }: Pick<MeetingView, "summary" | "status" | "localOnly" | "reportOutdated" | "reportError">,
  host: string | null | undefined
): {
  /** The old one stays until the new one is there. */
  writing: boolean
  outdated: boolean
  /** That it is not whole, and what can be done. */
  cut: string | null
  error: string | null
  /** Of the button. Null as long as nobody knows it. */
  label: string | null
  /** Why the button cannot be pressed. */
  missing: string | null
} | null {
  const writing = status === "processing"
  if (!summary || !(writing || reportOutdated || reportError || summary.cut)) return null
  const known = !localOnly || host !== undefined
  const label = localOnly && host ? t("Write the report again with {host}", { host }) : t("Write the report again")
  return {
    writing,
    outdated: reportOutdated,
    cut: summary.cut && !writing ? `${t("This report is not complete: the model's answer was cut off.")} ${againstCut(localOnly)}` : null,
    error: writing ? null : reportError,
    label: known ? label : null,
    missing: localOnly && host === null ? t("Set a private model first.") : null
  }
}

/** The report, or the feedback of a practice, as plain text to paste elsewhere: without the times and the marks. */
export function reportText(view: MeetingView): string {
  const sections = view.feedback
    ? feedbackSections(view.feedback)
    : view.summary && reportSections(view.summary, view).map(({ title, text, list }) => [title, ...(list ? list.map((point) => `- ${point.text}`) : [text])].join("\n"))
  return sections ? [view.title, ...sections].join("\n\n") : ""
}

function feedbackSections({ worked, improve, answers }: PracticeFeedback): string[] {
  const points = [
    { title: t("What worked"), list: worked },
    { title: t("What to improve"), list: improve }
  ].filter((section) => section.list.length)
  return [
    ...points.map(({ title, list }) => [title, ...list.map((line) => `- ${line}`)].join("\n")),
    ...answers.map(({ question, said, better }) =>
      [question, `${t("You said")}: ${said || t("(no answer)")}`, ...(better ? [`${t("Stronger")}: ${better}`] : [])].join("\n")
    )
  ]
}

export function transcriptText(view: MeetingView): string {
  return view.lines.map((line) => (line.label ? `${lineSpeaker(line)}: ${line.text}` : line.text)).join("\n")
}

/** The file kinds that documents are read from, as the file input takes them. */
export const DOCUMENT_ENDINGS = [".pdf", ".docx", ".txt", ".md"]

/** Why a file cannot become a document, seen before it is read; the app's own messages (documents.rs). */
export function fileRefusal(name: string, size: number): string | null {
  if (size > 10 * 1024 * 1024) return t("The file is larger than 10 MB.")
  const lower = name.toLowerCase()
  return DOCUMENT_ENDINGS.some((ending) => lower.endsWith(ending)) ? null : t("Use a PDF, DOCX, TXT or MD file.")
}

/** What a practice may use: why it cannot start, or where it goes while meetings stay on this computer. */
export function practiceModel({ keepMeetingsLocal, ownKey, privateModel }: Pick<SettingsView, "keepMeetingsLocal" | "ownKey" | "privateModel">): {
  missing: string | null
  note: string | null
} {
  if (!keepMeetingsLocal) return { missing: ownKey ? null : t("Add your API key or a local model first, at the bottom of the Answers tab."), note: null }
  if (!privateModel) return { missing: t("Set a private model in Settings first."), note: null }
  return { missing: null, note: t("This practice uses only your private model ({host}).", { host: privateModel.destination }) }
}

/** Whether the chosen input records what the computer plays instead of the user. */
export function deafMicrophone(devices: { id: string; label: string; isMonitor: boolean }[], id: string): boolean {
  const chosen = devices.find((device) => device.id === id)
  return Boolean(chosen && (chosen.isMonitor || chosen.label.includes("BlackHole")))
}

/** Where an ended practice leads: to its stored meeting, or back to the form with the reason. */
export type PracticeArrival = { open: string; notice: string | null } | { error: string }

/** `previous` is the phase before `next`, so that only the end of a running practice leads anywhere. */
export function practiceArrival(previous: PracticeState["phase"], next: PracticeState): PracticeArrival | null {
  if (previous === "idle" || next.phase !== "idle") return null
  if (next.meetingId) return { open: next.meetingId, notice: next.error }
  return next.error ? { error: next.error } : null
}

/** The buttons of a running practice. */
export function practiceControls({ phase, n, total, meetingId }: PracticeState): {
  /** Disabled, not gone, while a question is written: the other buttons must not move under the pointer. */
  main: { label: string; enabled: boolean } | null
  /** The label of the button that ends it. */
  end: string | null
  /** Whether Cancel asks first. */
  confirm: boolean
  cancel: string
} {
  const next = n === total ? t("Finish") : t("Next")
  const main = {
    idle: null,
    preparing: { label: next, enabled: false },
    speaking: { label: t("Skip reading"), enabled: true },
    answering: { label: next, enabled: true },
    feedback: null,
    error: { label: t("Try again"), enabled: true }
  }[phase]
  // From "feedback" on, also when it failed, the practice is kept whatever is pressed.
  const kept = phase === "feedback" || meetingId !== null
  const confirm = !kept && n > 1
  if (phase === "feedback") return { main, end: null, confirm, cancel: t("Stop writing") }
  if (meetingId !== null) return { main, end: t("Open the practice"), confirm, cancel: t("Close") }
  return { main, end: t("End now"), confirm, cancel: t("Cancel") }
}
