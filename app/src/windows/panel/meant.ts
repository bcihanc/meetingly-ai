import { isMeant, standing, type Stood } from "@/lib/press"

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

/** What the last press began on, and when. Null when it has clicked. */
let began: { on: HTMLElement | null; time: number } | null = null
/** The same of the first click of a double click, or of a key that is held down. When that was in a box, the rest does nothing anywhere. */
let first: { on: HTMLElement | null; inBox: boolean } = { on: null, inBox: false }

const swallow = (e: Event) => {
  e.preventDefault()
  e.stopPropagation()
}
const mouse = (e: MouseEvent) => {
  const [on, box] = [controlOf(e.target), boxOf(e.target)]
  began = { on, time: e.timeStamp }
  if (e.detail < 2) first = { on, inBox: Boolean(box) }
  // A press that does nothing takes the focus nowhere either. Twice on the same field or text chooses a word.
  const strayed = e.detail > 1 && first.inBox && first.on !== on
  const isNew = box && on && !isField(on) && !isMeant(e, boxes.get(box)!.get(on)?.since, e.timeStamp)
  if (strayed || isNew) e.preventDefault()
}
const key = (e: KeyboardEvent) => {
  const [on, box] = [controlOf(e.target), boxOf(e.target)]
  if (!e.repeat) {
    first = { on, inBox: Boolean(box) }
    // Only these click, and in a field they do not.
    if ((e.key === "Enter" || e.key === " ") && !isField(on)) began = { on, time: e.timeStamp }
  }
  // How long something has stood is asked at the click that the key makes. In a field nobody has to wait with Enter.
  if ((e.key === "Enter" || e.key === "Escape") && (box || first.inBox) && !isMeant(e, -Infinity, e.timeStamp)) swallow(e)
}
const click = (e: MouseEvent) => {
  const [on, box] = [controlOf(e.target), boxOf(e.target)]
  // Without a press before it: from an assistive program, or from the text of a check box.
  const press = began ?? { on, time: e.timeStamp }
  began = null
  const counts = box ? !on || (press.on === on && isMeant(e, boxes.get(box)!.get(on)?.since, press.time)) : e.detail < 2 || !first.inBox
  if (!counts) swallow(e)
}

/**
 * From here on a press in this box does something only when the user has meant it (`isMeant`), because what stands there can
 * change between looking and pressing. Gives what ends it.
 */
export function guard(box: HTMLElement): () => void {
  // For all boxes: the same listener is there only once. They stay, because a box can go between the two halves of a double click.
  window.addEventListener("mousedown", mouse, true)
  window.addEventListener("keydown", key, true)
  window.addEventListener("click", click, true)
  const again = () => look(box)
  const changes = new MutationObserver(again)
  changes.observe(box, { subtree: true, childList: true, characterData: true, attributes: true })
  // Something above it can come, go or grow.
  if (box.parentElement) changes.observe(box.parentElement, { childList: true })
  const sizes = new ResizeObserver(again)
  sizes.observe(box.closest(".scroll") ?? box)
  again()
  return () => {
    changes.disconnect()
    sizes.disconnect()
    boxes.delete(box)
  }
}

/** For the page, when it has scrolled something in the box by itself: everything stands somewhere else now. */
export function hasScrolled(box: HTMLElement): void {
  boxes.delete(box)
  look(box)
}
