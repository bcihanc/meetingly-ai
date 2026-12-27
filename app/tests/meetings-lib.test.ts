import { describe, expect, it } from "vitest"
import type { ChatMessage, MeetingItem, MeetingSummary, MeetingView } from "../shared/types"
import { fileRefusal, groupByDay, markParts, meetingStatus, reportText, startsNewSession, transcriptText } from "../src/lib/meetings"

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

const item = (id: string, start: Date, more: Partial<MeetingItem> = {}): MeetingItem => ({
  id, title: id, startTime: start.getTime(), duration: 60_000, status: "completed", hasReport: false, localOnly: false, kind: null, ...more
})

describe("groupByDay", () => {
  const now = new Date(2026, 11, 27, 0, 10).getTime()
  const groups = (items: MeetingItem[]) => groupByDay(items, now).map((g) => [g.label, g.items.map((i) => i.id)])

  it("splits at midnight, not 24 hours back: Today, Yesterday, then dates", () => {
    const items = [
      item("a", new Date(2026, 11, 27, 0, 5)),
      item("b", new Date(2026, 11, 26, 23, 55)),
      item("c", new Date(2026, 11, 26, 0, 0)),
      item("d", new Date(2026, 11, 25, 23, 59)),
      item("e", new Date(2025, 11, 25, 12, 0))
    ]
    expect(groups(items)).toEqual([
      ["Today", ["a"]],
      ["Yesterday", ["b", "c"]],
      ["Fri, Dec 25", ["d"]],
      ["Thu, Dec 25, 2025", ["e"]]
    ])
  })
  it("has no groups for an empty archive", () => {
    expect(groups([])).toEqual([])
  })
})

const report: MeetingSummary = {
  title: "Weekly sync", overview: "We met.", keyPoints: [], decisions: ["Ship Friday"], actionItems: [], nextSteps: ["Call Ann"],
  followUpQuestions: [], topics: ["release"], generatedAt: 0, language: "en"
}
const view = (more: Partial<MeetingView> = {}): MeetingView => ({
  ...item("Weekly sync", new Date(2026, 0, 1)), summary: null, feedback: null, reportError: null, lines: [], ...more
})

describe("reportText", () => {
  it("leaves out empty sections and keeps the reading order", () => {
    expect(reportText(view({ summary: report }))).toBe(
      "Weekly sync\n\nSummary\nWe met.\n\nDecisions\n- Ship Friday\n\nNext steps\n- Call Ann\n\nTopics\n- release"
    )
  })
  it("is empty without a report", () => {
    expect(reportText(view())).toBe("")
  })
})

describe("transcriptText", () => {
  it("writes one plain line each, with the speaker where the meeting has one", () => {
    const lines = ["You", "Speaker 2", "Unknown", ""].map((label, n) => ({ n, label, text: `t${n}`, at: 0 }))
    expect(transcriptText(view({ lines }))).toBe("You: t0\nSpeaker 2: t1\nUnknown: t2\nt3")
  })
})

describe("meetingStatus", () => {
  const status = (more: Partial<MeetingItem>) => meetingStatus(item("a", new Date(), more))
  it("names the state of the report, also for a private meeting", () => {
    for (const localOnly of [true, false]) {
      expect(status({ localOnly, hasReport: true })).toBe("report ready")
      expect(status({ localOnly, status: "processing" })).toBe("making the report…")
      expect(status({ localOnly, status: "failed" })).toBe("report failed")
    }
  })
  it("says that a private meeting nobody asked a report for stays on this computer", () => {
    expect(status({ localOnly: true })).toBe("on this computer")
    expect(status({})).toBe("")
  })
})

describe("markParts", () => {
  const marked = (text: string, query: string) => markParts(text, query).filter((p) => p.mark).map((p) => p.text)
  it("marks the query's words where a word starts, ignoring case", () => {
    expect(marked("Pricing and repricing: the PRICE", "pric the")).toEqual(["Pric", "the", "PRIC"])
    expect(markParts("a plain line", "plain").map((p) => p.text).join("")).toBe("a plain line")
  })
  it("reads the query as text, not as a pattern", () => {
    expect(marked("what (now)?", "(now) ?")).toEqual(["now"])
    expect(marked("abc", "   ")).toEqual([])
  })
})

describe("fileRefusal", () => {
  const MB = 1024 * 1024
  it("lets the kinds the app can read through, up to 10 MB", () => {
    for (const name of ["cv.pdf", "Notes.DOCX", "a.b.txt", "readme.md"]) expect(fileRefusal(name, 10 * MB), name).toBeNull()
  })
  // A file that would only be refused after it was read and sent over must not be read at all.
  it("refuses a larger file and another kind, the size first, as the app would", () => {
    expect(fileRefusal("cv.pdf", 10 * MB + 1)).toBe("The file is larger than 10 MB.")
    expect(fileRefusal("photo.png", 11 * MB)).toBe("The file is larger than 10 MB.")
    for (const name of ["photo.png", "pdf", "cv.doc"]) expect(fileRefusal(name, 1), name).toBe("Use a PDF, DOCX, TXT or MD file.")
  })
})
