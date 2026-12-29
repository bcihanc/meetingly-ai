import { begin, clicked, counts, goesOn, standing, type Press, type Pressing, type Stood } from "@/lib/press"

const CONTROLS = "button, input, [role=option]"

/** The boxes in which every press has to be meant, and what stands in them. */
const boxes = new Map<HTMLElement, ReadonlyMap<HTMLElement, Stood>>()

const boxOf = (at: EventTarget | null) => [...boxes.keys()].find((box) => box.contains(at as Node))
/** The text of a check box belongs to it. */
const controlOf = (at: EventTarget | null) => {
  const el = at instanceof Element ? at : null
  return el?.closest("label")?.control ?? el?.closest<HTMLElement>(CONTROLS) ?? null
}
const isField = (el: HTMLElement | null) => el instanceof HTMLInputElement && el.type === "text"

function look(box: HTMLElement) {
  const controls = [...box.querySelectorAll<HTMLElement>(CONTROLS)].map((el): [HTMLElement, Omit<Stood, "since">] => {
    const { left, top } = el.getBoundingClientRect()
    let y = top
    // What the user scrolls has not moved.
    for (let around = el.parentElement; around; around = around.parentElement) y += around.scrollTop
    const says = [el.getAttribute("aria-label"), el.title, (el.closest("label") ?? el).textContent, (el as HTMLInputElement).checked]
    return [el, { says: says.join("\n"), x: left, y }]
  })
  boxes.set(box, standing(boxes.get(box) ?? new Map(), controls, performance.now()))
}

let last: Press<HTMLElement> | null = null

const pressing = (e: MouseEvent | KeyboardEvent): Pressing<HTMLElement> => {
  // On the screen, where the system counts the clicks.
  const [x, y] = e instanceof MouseEvent ? [e.screenX, e.screenY] : [0, 0]
  return { on: controlOf(e.target), inBox: boxOf(e.target) !== undefined, detail: e.detail, time: e.timeStamp, x, y }
}
/** Since when the control that this has hit has stood there. */
const since = (e: Event) => {
  const [on, box] = [controlOf(e.target), boxOf(e.target)]
  return on && box ? boxes.get(box)?.get(on)?.since : undefined
}
const swallow = (e: Event) => {
  e.preventDefault()
  e.stopPropagation()
}

const mouse = (e: MouseEvent) => {
  // The right button makes no click, and neither does this one with Ctrl on a Mac.
  if (e.button !== 0 || e.ctrlKey) return
  last = begin(last, pressing(e))
  const { on, inBox, did } = last
  // A press that does nothing takes the focus nowhere either. Twice on the same field or text chooses a word.
  const strays = did && did.on !== on && (did.inBox || inBox)
  if (strays || (on && !isField(on) && !counts(last, since(e)))) e.preventDefault()
}
const key = (e: KeyboardEvent) => {
  if (e.repeat) {
    // How long something has stood is asked at the click that Enter makes. In a field nobody has to wait with it.
    if ((e.key === "Enter" || e.key === "Escape") && !goesOn(last, boxOf(e.target) !== undefined)) swallow(e)
    return
  }
  const now = pressing(e)
  const clicks = now.on instanceof HTMLButtonElement ? ["Enter", " "] : now.on instanceof HTMLInputElement && !isField(now.on) ? [" "] : []
  last = { ...begin(last, now), waits: clicks.includes(e.key) }
}
const click = (e: MouseEvent) => {
  const result = clicked(last, pressing(e), since(e))
  last = result.last
  if (!result.counts) swallow(e)
}

/**
 * From here on a press in this box does something only when the user has meant it (`counts`), because what stands there can
 * change between looking and pressing. Gives what ends it. Nothing above such a box may animate its height: as long as
 * something there grows, no press in the box counts.
 */
export function guard(box: HTMLElement): () => void {
  // For all boxes: the same listener is there only once. They stay, because a box can go between the two halves of a double click.
  window.addEventListener("mousedown", mouse, true)
  window.addEventListener("keydown", key, true)
  window.addEventListener("click", click, true)
  const again = () => look(box)
  const changes = new MutationObserver(again)
  changes.observe(box, { subtree: true, childList: true, characterData: true, attributes: true })
  // What stands above it moves it, and so does the head of the page, which makes the part that scrolls smaller.
  const sizes = new ResizeObserver(again)
  const watchAbove = () => {
    sizes.disconnect()
    sizes.observe(box.closest(".scroll") ?? box)
    for (let above = box.previousElementSibling; above; above = above.previousElementSibling) sizes.observe(above)
  }
  const siblings = new MutationObserver(() => {
    look(box)
    watchAbove()
  })
  if (box.parentElement) siblings.observe(box.parentElement, { childList: true })
  again()
  watchAbove()
  return () => {
    changes.disconnect()
    siblings.disconnect()
    sizes.disconnect()
    boxes.delete(box)
  }
}

/** For the page, when it has scrolled something in the box by itself: everything stands somewhere else now. */
export function hasScrolled(box: HTMLElement): void {
  boxes.delete(box)
  look(box)
}
