import { DOUBLE_CLICK_MS } from "./toolbar"

/** Something that can be pressed: what it says and where it is, and since when both have been so. In px and ms. */
export interface Stood {
  says: string
  x: number
  y: number
  since: number
}

/** Less than this is no move. In px. */
const HAIR = 3

/**
 * Whether the user has meant this press for what it hits. It has to be a press of its own, not the second half of a double
 * click and not a key that is held down, and what it hits must have stood there as it is for a moment (`since`). Else the
 * press was for what was there before. `time` is when the press began.
 */
export function isMeant({ detail, repeat = false }: { detail: number; repeat?: boolean }, since: number | undefined, time: number): boolean {
  return detail < 2 && !repeat && since !== undefined && time - since >= DOUBLE_CLICK_MS
}

/** Since when each of these has stood where it is and said what it says. `before` is the last answer. */
export function standing<Control>(before: ReadonlyMap<Control, Stood>, controls: Iterable<[Control, Omit<Stood, "since">]>, now: number): Map<Control, Stood> {
  const all = new Map<Control, Stood>()
  for (const [control, at] of controls) {
    const was = before.get(control)
    all.set(control, was && was.says === at.says && Math.hypot(was.x - at.x, was.y - at.y) < HAIR ? was : { ...at, since: now })
  }
  return all
}
