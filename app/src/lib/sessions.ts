import type { SessionState } from "@shared/types"

/**
 * What the sound is captured for now, null for nothing. The page opens the devices again whenever this changes, and
 * lets them go before. A meeting can end and the next one begin without an "idle" that the page is told of, and the app
 * has taken the sound away with the first one. So it names the meeting too.
 */
export function captureFor(session: SessionState): string | null {
  if (session.status !== "connecting" && session.status !== "recording") return null
  return JSON.stringify([session.startedAt, session.audioSource, session.audioDeviceId])
}

/**
 * Whether the live transcript on the page belongs to an earlier meeting than this state. `shown`: the startedAt of the
 * state before, null when there was no meeting or the page has just been loaded.
 */
export function startsOver(shown: number | null, session: SessionState): boolean {
  return session.status === "idle" || (shown !== null && shown !== session.startedAt)
}
