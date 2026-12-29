import { describe, expect, it } from "vitest"
import { CALL_PROGRAMS, LANGUAGES, recordingNotice } from "../shared/types"
import { programName } from "../src/lib/calls"

describe("the notice for the chat of a call", () => {
  it("is in the language of the meeting, because the others read it", () => {
    expect(recordingNotice("tr")).toBe("Bu toplantıyı not almak için kaydediyorum. İstemiyorsanız lütfen söyleyin.")
    expect(recordingNotice("en")).toBe("I am recording this meeting to take notes. Please say so if you object.")
  })
  it("is English where it has not been translated, and never empty", () => {
    const others = LANGUAGES.filter(({ code }) => code !== "tr").map(({ code }) => recordingNotice(code))
    expect(new Set(others)).toEqual(new Set([recordingNotice("en")]))
  })
})

describe("programName", () => {
  it("names a program, and leaves an id of a newer version as it is", () => {
    expect([programName("zoom"), programName("facetime"), programName("newer")]).toEqual(["Zoom", "FaceTime", "newer"])
    expect(Object.values(CALL_PROGRAMS).every(Boolean)).toBe(true)
  })
})
