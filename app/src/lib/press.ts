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

/** A press or its click, as the page hears of it. */
export interface Pressing<Control> {
  /** Null for something that is no control. */
  on: Control | null
  /** Whether it is in a box in which every press has to be meant. */
  inBox: boolean
  /** Which one it is in a row of quick clicks at one place, as the system counts them. 0 is a key. */
  detail: number
  time: number
  x: number
  y: number
}

/** The last press that the page has seen. */
export interface Press<Control> extends Pressing<Control> {
  /** What this row of quick clicks has done something to, as far as the page knows. */
  did: Pick<Pressing<Control>, "on" | "inBox"> | null
  /** Its click is still to come. */
  waits: boolean
}

/** Clicks belong together only within this time and distance, whatever the system says: it also counts one that has only woken the window. */
const QUICK_MS = 1000
const NEAR = 20

/** A press begins. `last` is the one before it. */
export function begin<Control>(last: Press<Control> | null, now: Pressing<Control>): Press<Control> {
  const isNext = last !== null && now.detail > 1 && now.detail === last.detail + 1 && now.time - last.time < QUICK_MS && Math.hypot(now.x - last.x, now.y - last.y) < NEAR
  return { ...now, did: isNext ? last.did : null, waits: true }
}

/**
 * Whether the user has meant this press for what it hits. In a box that must have stood there as it is for a moment when the
 * press began (`since`), else the press was for what was there before. And of a row of quick clicks only one does something:
 * the rest would hit what that one has put there.
 */
export function counts<Control>({ inBox, on, time, did }: Press<Control>, since: number | undefined): boolean {
  if (did) return !did.inBox && !inBox
  return !inBox || on === null || (since !== undefined && time - since >= DOUBLE_CLICK_MS)
}

/** The click of the last press, or one that comes alone: from an assistive program, or for the box that the pressed words belong to. */
export function clicked<Control>(last: Press<Control> | null, click: Pressing<Control>, since: number | undefined): { counts: boolean; last: Press<Control> | null } {
  if (!last?.waits || last.detail > 0 !== click.detail > 0) return { counts: counts(begin(null, click), since), last }
  // A key that is held down goes with the focus, and lets go of something else.
  const meant = counts(last, since) && (last.on === click.on || !click.inBox)
  const { on, inBox } = last
  return { counts: meant, last: { ...last, waits: false, did: last.did ?? (meant && (on !== null || !inBox) ? { on, inBox } : null) } }
}

/** Whether a key that is held down goes on doing something. `inBox`: where the focus is by now. */
export function goesOn(last: Press<unknown> | null, inBox: boolean): boolean {
  return !inBox && !last?.inBox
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
