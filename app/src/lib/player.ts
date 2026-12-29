import { getLocale } from "@shared/i18n"
import type { MeetingLine, MeetingView, TranscriptPlace } from "@shared/types"
import { isYou } from "./meetings"

export const SPEEDS = [1, 1.25, 1.5, 1.75, 2]

/** A player that jumps to a line lands on the sound's next frame, which can be a little before it. In seconds. */
const EARLY = 0.05

/** The file of a recording, as the app hands it to its own pages (recording_address.rs says what `bytes` is for). */
export const recordingAddress = (id: string, part: "sound" | "video", bytes: number): string => `recording://localhost/${id}/${part}?bytes=${bytes}`

/** The line (its `n`) that is heard now: of those that have begun, the one that began last. */
export function playedLine(lines: MeetingLine[], seconds: number): number | null {
  let played: { n: number; from: number } | null = null
  for (const { n, from } of lines) {
    if (from !== null && from / 1000 <= seconds + EARLY && (!played || from > played.from)) played = { n, from }
  }
  return played && played.n
}

/**
 * The line (its `n`) that has a place now, or null when none has. What was heard at a moment stays the same when lines are
 * put together in another way and when a sentence is cut, so that decides where it is known. Sentences of one side can
 * overlap a little: then it is the one that began last.
 */
export function lineOf(lines: MeetingLine[], { n, seg, from, you }: TranscriptPlace): number | null {
  if (seg === null) return lines.find((line) => line.seg === null && line.n === n)?.n ?? null
  if (from === null) return lines.find((line) => line.parts.some((part) => part.seg === seg))?.n ?? null
  let found: { n: number; from: number } | null = null
  for (const line of lines) {
    if (isYou(line) !== you) continue
    for (const part of line.parts) {
      const has = part.from !== null && (part.from === from || (part.from < from && part.to !== null && from < part.to))
      if (has && (!found || part.from! > found.from)) found = { n: line.n, from: part.from! }
    }
  }
  return found && found.n
}

/** One text for one place, also when the lines have got other numbers since: its moment, where that is known. */
export function placeKey({ n, seg, from, you }: TranscriptPlace): string {
  if (from !== null) return `${from}${you ? "you" : "them"}`
  return seg !== null ? `sentence${seg}` : `line${n}`
}

/** Whether a line has its place in a sound of this length. A full disk can have ended the sound before the meeting. */
export function playable({ from }: Pick<MeetingLine, "from">, length: number | null): boolean {
  return from !== null && (length === null || from / 1000 < length)
}

/** 0:05, 12:30, 1:02:03 */
export function clock(seconds: number): string {
  const total = Math.floor(seconds)
  const two = (n: number) => String(n).padStart(2, "0")
  const [h, m, s] = [Math.floor(total / 3600), Math.floor((total % 3600) / 60), total % 60]
  return h ? `${h}:${two(m)}:${two(s)}` : `${m}:${two(s)}`
}

/** When a place was heard: in the recording, or by the clock on the wall in a meeting without such places. Null when nobody knows. */
export function placeTime(lines: MeetingLine[], place: TranscriptPlace): string | null {
  if (place.from !== null) return clock(place.from / 1000)
  const line = place.seg === null ? undefined : lines.find((line) => line.n === lineOf(lines, place))
  return line ? new Date(line.at).toLocaleTimeString(getLocale(), { hour: "2-digit", minute: "2-digit" }) : null
}

/**
 * What an opened meeting plays: its picture, which has the sound in it, or the sound alone. `broken` is the address of a
 * film that the page could not play. The sound beside it takes its place, and the picture is `lost`.
 */
export function playedOf({ id, recording }: MeetingView, broken: string | null = null): { src: string; picture: boolean; lost: boolean } | null {
  if (!recording) return null
  const film = recording.video ? recordingAddress(id, "video", recording.bytes) : null
  const lost = film !== null && film === broken && recording.sound
  if (film && !lost) return { src: film, picture: true, lost }
  return recording.sound ? { src: recordingAddress(id, "sound", recording.bytes), picture: false, lost } : null
}
