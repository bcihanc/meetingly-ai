import type { MeetingLine, MeetingView } from "@shared/types"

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

/** The line (its `n`) in which a segment of the stored transcript begins. */
export function lineOf(lines: MeetingLine[], seg: number): number | null {
  return lines.find((line) => line.seg !== null && line.lastSeg !== null && line.seg <= seg && seg <= line.lastSeg)?.n ?? null
}

/** Whether a line has its place in a sound of this length. A full disk can have ended the sound before the meeting. */
export function playable({ from }: MeetingLine, length: number | null): boolean {
  return from !== null && (length === null || from / 1000 < length)
}

/** 0:05, 12:30, 1:02:03 */
export function clock(seconds: number): string {
  const total = Math.floor(seconds)
  const two = (n: number) => String(n).padStart(2, "0")
  const [h, m, s] = [Math.floor(total / 3600), Math.floor((total % 3600) / 60), total % 60]
  return h ? `${h}:${two(m)}:${two(s)}` : `${m}:${two(s)}`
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
