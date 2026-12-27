import { getLocale, t } from "@shared/i18n"
import type { ChatMessage, MeetingItem, MeetingSummary, MeetingView } from "@shared/types"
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
  if (item.hasReport) return t("report ready")
  if (item.status === "processing") return t("making the report…")
  if (item.status === "failed") return t("report failed")
  return item.localOnly ? t("on this computer") : ""
}

/** The report's sections that have something in them, in reading order. */
export function reportSections(summary: MeetingSummary): { title: string; text?: string; list?: string[] }[] {
  return [
    { title: t("Summary"), text: summary.overview.trim() },
    { title: t("Decisions"), list: summary.decisions },
    { title: t("Action items"), list: summary.actionItems },
    { title: t("Next steps"), list: summary.nextSteps },
    { title: t("Key points"), list: summary.keyPoints },
    { title: t("Follow-up questions"), list: summary.followUpQuestions },
    { title: t("Topics"), list: summary.topics }
  ].filter((section) => section.text || section.list?.length)
}

/** The report as plain text to paste elsewhere. */
export function reportText(view: MeetingView): string {
  if (!view.summary) return ""
  const sections = reportSections(view.summary).map(({ title, text, list }) => [title, ...(list ? list.map((line) => `- ${line}`) : [text])].join("\n"))
  return [view.title, ...sections].join("\n\n")
}

export function transcriptText(view: MeetingView): string {
  return view.lines.map((line) => (line.label ? `${speakerText(line.label)}: ${line.text}` : line.text)).join("\n")
}

/** A search snippet cut up so the query's words can be marked where a word starts with one. */
export function markParts(text: string, query: string): { text: string; mark: boolean }[] {
  const words = query.match(/[\p{L}\p{N}]+/gu)
  if (!words) return [{ text, mark: false }]
  // Splitting on a capture group puts the matches at the odd places.
  return text
    .split(new RegExp(`(?<![\\p{L}\\p{N}])(${words.join("|")})`, "giu"))
    .map((part, i) => ({ text: part, mark: i % 2 === 1 }))
    .filter((part) => part.text)
}

/** The file kinds that documents are read from, as the file input takes them. */
export const DOCUMENT_ENDINGS = [".pdf", ".docx", ".txt", ".md"]

/** Why a file cannot become a document, seen before it is read; the app's own messages (documents.rs). */
export function fileRefusal(name: string, size: number): string | null {
  if (size > 10 * 1024 * 1024) return t("The file is larger than 10 MB.")
  const lower = name.toLowerCase()
  return DOCUMENT_ENDINGS.some((ending) => lower.endsWith(ending)) ? null : t("Use a PDF, DOCX, TXT or MD file.")
}
