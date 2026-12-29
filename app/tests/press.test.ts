import { describe, expect, it } from "vitest"
import { isMeant, standing, type Stood } from "../src/lib/press"

describe("isMeant", () => {
  const click = { detail: 1 }

  it("is a press on something that has stood there unchanged for a moment", () => {
    // An answer of the app can put "Remember this voice" where "Yes" was, just before the finger comes down.
    expect([1000, 1399, 1400, 5000].map((now) => isMeant(click, 1000, now))).toEqual([false, false, true, true])
  })
  it("is not a press from before the change that the app has got to only now", () => {
    expect(isMeant(click, 1000, 950)).toBe(false)
  })
  it("is not the second half of a double click, however slow it was", () => {
    expect([2, 3].map((detail) => isMeant({ detail }, 0, 9000))).toEqual([false, false])
  })
  it("is a key that was pressed, and not one that is held down", () => {
    // A click by a key has no count.
    expect(isMeant({ detail: 0 }, 0, 9000)).toBe(true)
    expect(isMeant({ detail: 0, repeat: true }, 0, 9000)).toBe(false)
  })
  it("is not on something that nobody has seen yet", () => {
    expect(isMeant(click, undefined, 9000)).toBe(false)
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
