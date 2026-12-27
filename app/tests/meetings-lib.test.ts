import { describe, expect, it } from "vitest"
import type { ChatMessage } from "../shared/types"
import { startsNewSession } from "../src/lib/meetings"

const inSessions = (sessions: (number | undefined)[]): ChatMessage[] =>
  sessions.map((session, i) => ({ id: String(i), role: "user", kind: "text", text: "", timestamp: 0, session }))

const dividers = (sessions: (number | undefined)[]) => {
  const history = inSessions(sessions)
  return history.map((_, i) => i).filter((i) => startsNewSession(history, i))
}

describe("startsNewSession", () => {
  it("marks the first message of a later session once, also when a late reply of the earlier one follows", () => {
    expect(dividers([1, 1, 2, 1, 2])).toEqual([2])
  })
  it("never marks the first message on screen", () => {
    expect(dividers([3, 3, 4, 6])).toEqual([2, 3])
  })
  it("reads a message without a number as the first session", () => {
    expect(dividers([undefined, undefined, 1])).toEqual([2])
  })
})
