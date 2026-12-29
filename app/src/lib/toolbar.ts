import type { SessionState } from "@shared/types"

/** The question on the toolbar's X, "Discard?": when it was first asked, and the last press on it. In ms of one clock. */
export interface Asking {
  since: number
  pressed: number
}

/** The question goes away on its own after this long. */
export const ASK_MS = 4000
/** A press that comes sooner after another one, or after the buttons have moved, is a double click and not a decision. */
export const DOUBLE_CLICK_MS = 400
/** The same for "Listen", which stands where Finish was when a session has ended: an impatient click would record again. */
export const AFTER_SESSION_MS = 1000

/**
 * A press on the X. A discarded meeting is gone for good, so when something was heard, the first press only asks and a
 * second, separate one discards.
 */
export function pressDiscard(asking: Asking | null, heard: boolean, now: number): { discard: boolean; asking: Asking | null } {
  if (!heard) return { discard: true, asking: null }
  if (!asking || now - asking.since >= ASK_MS) return { discard: false, asking: { since: now, pressed: now } }
  // Counted from the last press, so that clicking on and on is no answer either.
  if (now - asking.pressed < DOUBLE_CLICK_MS) return { discard: false, asking: { ...asking, pressed: now } }
  return { discard: true, asking: null }
}

/**
 * What a press on the button for the picture of the call does, or null for the second half of a double click. `pressed`
 * is when it was pressed last.
 */
export function pressPicture(picture: SessionState["screen"], pressed: number, now: number): "screen:start" | "screen:stop" | null {
  if (now - pressed < DOUBLE_CLICK_MS) return null
  return picture === "off" ? "screen:start" : "screen:stop"
}

/**
 * Whether a press was meant for the button that stood there before the toolbar changed. `button` is the data-press of the
 * pressed one: "always" for those that must work at once, such as hiding the windows while the screen is shared.
 */
export function tooSoon(moved: number, button: string | undefined, now: number): boolean {
  return button !== "always" && now - moved < (button === "listen" ? AFTER_SESSION_MS : DOUBLE_CLICK_MS)
}
