import { describe, expect, it } from "vitest"
import { begin, clicked, goesOn, standing, type Press, type Stood } from "../src/lib/press"

/** Something that is pressed: in a box, where it has stood since the beginning, unless it is said otherwise. */
type Pressed = { on: string | null; time: number; detail?: number; inBox?: boolean; since?: number; x?: number }

const here = ({ on, time, detail = 1, inBox = true, x = 0 }: Pressed) => ({ on, inBox, detail, time, x, y: 0 })
const known = (press: Pressed) => ("since" in press ? press.since : 0)

/** Presses these one after the other, each with its click, and says which of the clicks counts. */
function presses(...all: Pressed[]): boolean[] {
  let last: Press<string> | null = null
  return all.map((press) => {
    const result = clicked(begin(last, here(press)), here({ ...press, time: press.time + 80 }), known(press))
    last = result.last
    return result.counts
  })
}

describe("a press", () => {
  it("counts on something that has stood there unchanged for a moment", () => {
    // An answer of the app can put "Remember this voice" where "Yes" was, just before the finger comes down.
    expect([1000, 1399, 1400, 5000].map((time) => presses({ on: "yes", time, since: 1000 })[0])).toEqual([false, false, true, true])
  })
  it("does not count from before the change that the app has got to only now", () => {
    expect(presses({ on: "yes", time: 950, since: 1000 })).toEqual([false])
  })
  it("does not count on something that nobody has seen yet", () => {
    expect(presses({ on: "yes", time: 9000, since: undefined })).toEqual([false])
  })
  it("counts everywhere else at once", () => {
    expect(presses({ on: "tab", time: 9000, since: undefined, inBox: false }, { on: null, time: 9000, since: undefined })).toEqual([true, true])
  })
})

describe("a double click", () => {
  const twice = (second: Partial<Pressed>, first: Partial<Pressed> = {}) =>
    presses({ on: "yes", time: 5000, ...first }, { on: "yes", time: 5200, detail: 2, ...second })

  it("counts once, whatever lies there by then", () => {
    expect(twice({})).toEqual([true, false])
    expect(twice({ on: "remember" })).toEqual([true, false])
    expect(twice({ on: "tab", inBox: false })).toEqual([true, false])
  })
  it("counts once also when it began elsewhere, as in the list of the meetings", () => {
    expect(twice({}, { on: null, inBox: false })).toEqual([true, false])
  })
  it("is the page's own matter where nobody is named", () => {
    expect(twice({ on: null, inBox: false }, { on: null, inBox: false })).toEqual([true, true])
  })
  it("goes on in every further click, so that clicking on and on is no answer", () => {
    // By the fourth click the box "Remember this voice" has stood there for long enough.
    const more = [2, 3, 4, 5].map((detail) => ({ on: "remember", time: 4800 + detail * 200, detail, since: 5050 }))
    expect(presses({ on: "yes", time: 5000 }, ...more)).toEqual([true, false, false, false, false])
  })
  it("ends with a press of its own", () => {
    expect(presses({ on: "yes", time: 5000 }, { on: "yes", time: 5200, detail: 2 }, { on: "yes", time: 5900 })).toEqual([true, false, true])
    // The hand goes from the keys to the mouse.
    expect(presses({ on: "yes", time: 5000, detail: 0 }, { on: "no", time: 5500 })).toEqual([true, true])
  })
  it("whose first half came too early, or on nothing, has done nothing yet", () => {
    // Somebody who presses the pencil too soon, and then again and again.
    const early = { on: "pencil", since: 1000 }
    expect(presses({ ...early, time: 1200 }, { ...early, time: 1380, detail: 2 }, { ...early, time: 1560, detail: 3 }, { ...early, time: 1740, detail: 4 })).toEqual([false, false, true, false])
    expect(twice({}, { on: null })).toEqual([true, true])
  })
  it("whose first half only woke the window is a press of its own", () => {
    expect(presses({ on: "yes", time: 5000, detail: 2 })).toEqual([true])
    // The last press that the page has seen was another one: at another place, or long ago.
    expect(twice({ on: "tab", inBox: false, x: 200 })).toEqual([true, true])
    expect(twice({ on: "yes", time: 6000 })).toEqual([true, true])
    // Or it was the third of a row and not the first.
    expect(twice({ detail: 3 })).toEqual([true, true])
  })
  it("has a hand that is not quite still", () => {
    expect(twice({ x: 8 })).toEqual([true, false])
  })
})

describe("a click", () => {
  const press = (on: string | null, detail = 1) => begin<string>(null, here({ on, time: 5000, detail }))
  const click = (on: string | null, detail = 1) => here({ on, time: 5300, detail })

  it("has to be on what the press began on, because a key that is held down goes with the focus", () => {
    expect(clicked(press("yes", 0), click("remember", 0), 0).counts).toBe(false)
    // Elsewhere the page may have the click of a press that has begun on one thing and ended on another.
    const outside = { inBox: false }
    expect(clicked({ ...press("yes"), ...outside }, { ...click("tab"), ...outside }, undefined).counts).toBe(true)
  })
  it("is measured by when the press began", () => {
    expect(clicked(press("yes"), { ...click("yes"), time: 9000 }, 4800).counts).toBe(false)
  })
  it("counts without a press, as assistive programs make it", () => {
    expect(clicked(null, click("yes", 0), 0).counts).toBe(true)
    expect(clicked(null, click("yes", 0), 5000).counts).toBe(false)
    // Enter has done its click already.
    const enter = clicked(press("yes", 0), click("yes", 0), 0)
    expect(clicked(enter.last, click("remember", 0), 0).counts).toBe(true)
    // The mouse was pressed on something and let go elsewhere, so that press waits for a click that never comes.
    expect(clicked(press("pencil"), click("yes", 0), 0).counts).toBe(true)
  })
  it("comes a second time for the words of a check box, and the row goes on after it", () => {
    const words = clicked(press("remember"), click("remember"), 0)
    const box = clicked(words.last, click("remember", 0), 0)
    expect([words.counts, box.counts]).toEqual([true, true])
    const again = here({ on: "remember", time: 5400, detail: 2 })
    expect(clicked(begin(box.last, again), again, 0).counts).toBe(false)
  })
})

describe("a key that is held down", () => {
  const key = (inBox: boolean) => begin<string>(null, here({ on: "yes", time: 5000, detail: 0, inBox }))

  it("does nothing more in a box, nor where the focus has gone from there", () => {
    expect([goesOn(key(true), true), goesOn(key(true), false), goesOn(key(false), true)]).toEqual([false, false, false])
  })
  it("is the page's own matter elsewhere", () => {
    expect([goesOn(key(false), false), goesOn(null, false)]).toEqual([true, true])
  })
})

describe("standing", () => {
  const at = (says: string, x: number, y: number) => ({ says, x, y })
  const since = (all: Map<string, Stood>) => Object.fromEntries([...all].map(([control, stood]) => [control, stood.since]))
  const first = standing<string>(new Map(), [["yes", at("Ayşe? Yes", 0, 0)], ["no", at("Ayşe? No", 50, 0)]], 1000)

  it("begins for everything that is new", () => {
    expect(since(first)).toEqual({ yes: 1000, no: 1000 })
  })
  it("goes on for what stays as it was, also when it is a hair away", () => {
    expect(since(standing(first, [["yes", at("Ayşe? Yes", 0.4, 1)], ["no", at("Ayşe? No", 50, 0)], ["new", at("Remember", 0, 30)]], 2000))).toEqual({ yes: 1000, no: 1000, new: 2000 })
  })
  it("begins again for what has moved or says something else", () => {
    expect(since(standing(first, [["yes", at("Ayşe? Yes", 0, 26)], ["no", at("Deniz? No", 50, 0)]], 2000))).toEqual({ yes: 2000, no: 2000 })
  })
  it("begins again for what was gone in between", () => {
    const gone = standing(first, [["yes", at("Ayşe? Yes", 0, 0)]], 2000)
    expect(since(standing(gone, [["yes", at("Ayşe? Yes", 0, 0)], ["no", at("Ayşe? No", 50, 0)]], 3000))).toEqual({ yes: 1000, no: 3000 })
  })
  it("adds up small moves, which are none one by one", () => {
    let all = first
    for (let step = 1; step <= 4; step++) all = standing(all, [["yes", at("Ayşe? Yes", 0, step)], ["no", at("Ayşe? No", 50, 0)]], 1000 + step)
    expect(since(all)).toEqual({ yes: 1003, no: 1000 })
  })
})
