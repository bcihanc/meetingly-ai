import { describe, expect, it } from "vitest"
import { pressDiscard, pressPicture, tooSoon, type Asking } from "../src/lib/toolbar"

/** Presses the X at these moments, in ms, and says at which of them the session was discarded. */
function presses(at: number[], heard = true): number[] {
  let asking: Asking | null = null
  const discarded: number[] = []
  for (const now of at) {
    const next = pressDiscard(asking, heard, now)
    asking = next.asking
    if (next.discard) discarded.push(now)
  }
  return discarded
}

describe("the X of the toolbar", () => {
  it("asks first when something was heard, because a discarded meeting is gone for good", () => {
    const first = pressDiscard(null, true, 1000)
    expect(first).toEqual({ discard: false, asking: { since: 1000, pressed: 1000 } })
    expect(presses([1000, 2000])).toEqual([2000])
    expect(pressDiscard(first.asking, true, 2000).asking).toBeNull()
  })

  it("does not take a double click, or somebody who keeps clicking, for a yes", () => {
    expect(presses([1000, 1001])).toEqual([])
    expect(presses([1000, 1399])).toEqual([])
    expect(presses([1000, 1400])).toEqual([1400])
    expect(presses([1000, 1200, 1400, 1600, 1800])).toEqual([])
    expect(presses([1000, 1200, 1700])).toEqual([1700])
  })

  it("asks again after 4 seconds", () => {
    expect(presses([1000, 4999])).toEqual([4999])
    expect(presses([1000, 5000])).toEqual([])
    expect(presses([1000, 5000, 6000])).toEqual([6000])
    // Clicking on does not keep the question open.
    expect(presses([1000, 1300, 1600, 1900, 2200, 2500, 2800, 3100, 3400, 3700, 4000, 4300, 4600, 4900, 5000])).toEqual([])
  })

  it("discards at once when nothing was heard", () => {
    expect(presses([1000], false)).toEqual([1000])
  })
})

describe("the button for the picture of the call", () => {
  it("begins with a press, and ends with the next one, also while a window is being looked for", () => {
    expect((["off", "starting", "on"] as const).map((picture) => pressPicture(picture, 0, 1000))).toEqual(["screen:start", "screen:stop", "screen:stop"])
  })

  it("does not end at once what a double click has begun", () => {
    expect([1000, 1399, 1400].map((now) => pressPicture("on", 1000, now))).toEqual([null, null, "screen:stop"])
  })
})

describe("a press right after the buttons have moved", () => {
  const at = [1000, 1200, 1399, 1400, 1999, 2000]
  const ignored = (button?: string) => at.map((now) => tooSoon(1000, button, now))

  it("was meant for the button that stood there before", () => {
    expect(ignored()).toEqual([true, true, true, false, false, false])
  })

  it("does not start a new recording for a whole second, because Listen stands where Finish was", () => {
    expect(ignored("listen")).toEqual([true, true, true, true, true, false])
  })

  it("always hides the windows and quits: somebody who shares the screen cannot wait", () => {
    expect(ignored("always")).toEqual([false, false, false, false, false, false])
  })
})
