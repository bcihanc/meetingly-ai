import { describe, expect, it } from "vitest"
import { setLocale } from "../shared/i18n"
import type { ChatMessage, MeetingItem, MeetingLine, MeetingSummary, MeetingView, PracticeFeedback, PracticeState, TranscriptPlace } from "../shared/types"
import {
  deafMicrophone, fileRefusal, groupByDay, meetingStatus, practiceArrival, practiceControls, practiceModel, reportAgain, reportSections, reportText,
  startsNewSession, transcriptText
} from "../src/lib/meetings"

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
  ...item("Weekly sync", new Date(2026, 0, 1)), summary: null, feedback: null, reportError: null, unfinished: false, recording: null, people: [], findingPeople: false, openNames: [], reportOutdated: false, reminded: [], event: null, guests: [], canChooseEvent: false, lines: [], ...more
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

const at: TranscriptPlace = { n: 3, seg: 3, from: 12_000, you: false }
const sourced: MeetingSummary = {
  ...report,
  keyPoints: ["Rain", "Snow"],
  actionItems: ["You: call Ann", "Speaker 2: write", "Ayşe: read", "Look"],
  owners: ["You", "Speaker 2", "Ayşe Yılmaz", null],
  evidence: {
    keyPoints: [{ places: [at], unsure: false }, null],
    decisions: [{ places: [at, { ...at, n: 9 }], unsure: true }],
    actionItems: [{ places: [at], unsure: false }, null, null, null],
    nextSteps: [null],
    followUpQuestions: [],
    topics: [null]
  }
}

const line = (n: number, label: string, isName = false): MeetingLine => ({ n, seg: n, lastSeg: n, label, isName, speaker: null, text: `t${n}`, at: 0, from: null, parts: [] })

/** A meeting in which the second and the twelfth voice of the other side have no name, and the third has one. */
const spoken = {
  people: [{ speaker: 1, name: null, confirmed: false, remembered: false, offered: [], clips: [] }, { speaker: 2, name: "Ayşe", confirmed: true, remembered: false, offered: [], clips: [] }],
  lines: [line(0, "You"), line(1, "Speaker 12"), line(2, "Speaker 7", true)]
}

describe("reportSections", () => {
  const points = (summary: MeetingSummary) => Object.fromEntries(reportSections(summary, spoken).map(({ title, list }) => [title, list]))
  it("has with each point where it was said, and says of a promise when nothing stands behind it", () => {
    const { Decisions, "Action items": tasks, "Next steps": steps, "Key points": key, Topics } = points(sourced)
    expect(Decisions).toEqual([{ text: "Ship Friday", places: [at, { ...at, n: 9 }], unsure: true, unsourced: false }])
    expect(tasks!.map((task) => task.unsourced)).toEqual([false, true, true, true])
    expect(steps).toEqual([{ text: "Call Ann", places: [], unsure: false, unsourced: true }])
    expect([...key!, ...Topics!].map((point) => [point.places.length, point.unsourced])).toEqual([[1, false], [0, false], [0, false]])
  })
  it("says nothing about the sources of a report from before them", () => {
    for (const evidence of [undefined, null]) {
      const all = reportSections({ ...sourced, evidence }, spoken).flatMap(({ list }) => list ?? [])
      expect(all.some((point) => point.places.length || point.unsure || point.unsourced)).toBe(false)
    }
  })
  it("names the user and a voice in the language of the interface, and leaves names and old reports alone", () => {
    setLocale("tr")
    const tasks = (summary: MeetingSummary) => reportSections(summary, spoken).find(({ list }) => list?.some((point) => point.text === "Look"))!.list!.map((task) => task.text)
    expect(tasks(sourced)).toEqual(["Siz: call Ann", "Konuşmacı 2: write", "Ayşe: read", "Look"])
    expect(tasks({ ...sourced, owners: null })).toEqual(["You: call Ann", "Konuşmacı 2: write", "Ayşe: read", "Look"])
    // Every one of several people, and nothing after the colon.
    const shared = {
      "You ve Ayşe: You: ara": ["You, Ayşe Yılmaz", "Siz ve Ayşe: You: ara"],
      "Ayşe/You: ara": ["Ayşe Yılmaz, You", "Ayşe/Siz: ara"],
      "Speaker 3 ve Mehmet: ara": ["Speaker 3, Mehmet", "Konuşmacı 3 ve Mehmet: ara"],
      "Speaker 1, Speaker 12 ve Them: ara": ["Speaker 1, Speaker 12, Them", "Konuşmacı 1, Konuşmacı 12 ve Karşı taraf: ara"],
      "You (Cihan): ara": ["You", "Siz (Cihan): ara"],
      "Zeynep (You): ara": ["Zeynep", "Zeynep (Siz): ara"],
      "You Jin: ara": ["You Jin", "You Jin: ara"]
    }
    const owners = [...Object.values(shared).map(([owner]) => owner), null]
    expect(tasks({ ...sourced, actionItems: [...Object.keys(shared), "Look"], owners })).toEqual([...Object.values(shared).map(([, read]) => read), "Look"])
    setLocale("en")
  })
  it("names a voice in the language of the interface wherever a report has it", () => {
    setLocale("tr")
    const told = { ...sourced, overview: "Speaker 2 anlattı.", nextSteps: ["Speaker 12ye sorulacak", "Speaker 3’e sorulacak"], actionItems: ["You: Speaker 2’ye yaz"], owners: ["You"] }
    const read = (summary: MeetingSummary) => reportSections(summary, spoken).flatMap(({ text, list }) => text ?? list!.map((point) => point.text))
    expect(read(told)).toEqual(expect.arrayContaining(["Konuşmacı 2 anlattı.", "Konuşmacı 12ye sorulacak", "Konuşmacı 3’e sorulacak", "Siz: Konuşmacı 2’ye yaz"]))
    // Something else with that name, and somebody who is called so.
    const others = ["JBL Speaker 1 alınacak", "Speaker 2.0 çıkacak", "Speaker 7 aradı"]
    expect(read({ ...told, nextSteps: others })).toEqual(expect.arrayContaining(others))
    setLocale("en")
  })
  it("leaves times and marks out of a copied report", () => {
    expect(reportText(view({ summary: sourced }))).toContain("Decisions\n- Ship Friday\n\nAction items\n- You: call Ann\n- Speaker 2: write\n- Ayşe: read\n- Look\n\nNext steps")
  })
})

describe("reportAgain", () => {
  type Told = Parameters<typeof reportAgain>[0]
  const again = (more: Partial<Told>, ...host: [string | null | undefined] | []) =>
    reportAgain({ summary: report, status: "completed", localOnly: false, reportOutdated: false, reportError: null, ...more }, host.length ? host[0] : null)

  it("has nothing to say of a report that is as the meeting is, and without one", () => {
    expect(again({})).toBeNull()
    expect(again({ summary: null, status: "failed", reportError: "why" })).toBeNull()
  })
  it("offers to write one again that is older than the names or the transcript", () => {
    expect(again({ reportOutdated: true })).toEqual({ writing: false, outdated: true, cut: null, error: null, label: "Write the report again", missing: null })
  })
  it("says of one that was cut off that it is not whole, and what can be done", () => {
    const cut = { ...report, cut: true }
    expect(again({ summary: cut })).toMatchObject({ cut: "This report is not complete: the model's answer was cut off. Trying again can help.", outdated: false, label: "Write the report again" })
    expect(again({ summary: cut, localOnly: true }, "localhost:11434")?.cut).toMatch(/cut off\. The model's context size is too small, or it thinks before it writes\./)
    expect(again({ summary: cut, status: "processing" })?.cut, "the next one is on its way").toBeNull()
  })
  it("says that it is being written, and why that has failed", () => {
    // The button stays in its place meanwhile, so that the report under it does not move.
    expect(again({ reportOutdated: true, status: "processing", reportError: "old" })).toMatchObject({ writing: true, label: "Write the report again", error: null })
    expect(again({ reportError: "no answer" })).toMatchObject({ outdated: false, error: "no answer", label: "Write the report again" })
  })
  it("says of a private meeting where its text goes, or that there is no model that may read it", () => {
    const secret = { reportOutdated: true, localOnly: true }
    expect(again(secret, "localhost:11434")).toMatchObject({ label: "Write the report again with localhost:11434", missing: null })
    expect(again(secret, null)).toMatchObject({ label: "Write the report again", missing: "Set a private model first." })
    // Nobody knows yet which of the two it is.
    expect(again(secret, undefined)).toMatchObject({ label: null, missing: null })
    expect(again({ reportOutdated: true }, undefined)).toMatchObject({ label: "Write the report again" })
  })
})

describe("transcriptText", () => {
  it("writes one plain line each, with the speaker where the meeting has one", () => {
    expect(transcriptText(view({ lines: ["You", "Speaker 2", "Unknown", ""].map((label, n) => line(n, label)) }))).toBe("You: t0\nSpeaker 2: t1\nUnknown: t2\nt3")
  })
  it("translates its own labels and never a name", () => {
    setLocale("tr")
    try {
      const lines = [line(0, "You"), line(1, "Speaker 2"), line(2, "Ayşe?", true), line(3, "You", true)]
      expect(transcriptText(view({ lines }))).toBe("Siz: t0\nKonuşmacı 2: t1\nAyşe?: t2\nYou: t3")
    } finally {
      setLocale("en")
    }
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
  it("calls a private meeting that nobody asked a report for by that name", () => {
    expect(status({ localOnly: true })).toBe("private")
    expect(status({})).toBe("")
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

describe("a practice in the list", () => {
  const status = (more: Partial<MeetingItem>) => meetingStatus(item("a", new Date(), { kind: "practice", ...more }))
  it("is named a practice where a meeting shows its report, and says when it has no feedback", () => {
    expect(status({ hasReport: true })).toBe("Practice")
    expect(status({ status: "processing" })).toBe("Practice")
    expect(status({ localOnly: true })).toBe("Practice")
    // The same state follows a failure and "Stop writing", so it names what is missing, not why.
    expect(status({ status: "failed" })).toBe("Practice, no feedback yet")
  })
})

const feedback: PracticeFeedback = {
  worked: ["Short answers"], improve: ["Give an example"], shortened: false,
  answers: [
    { question: "Why us?", said: "I like it.", better: "I want to build it." },
    { question: "And pay?", said: "", better: "" }
  ]
}

describe("reportText of a practice", () => {
  it("copies the feedback, keeps a skipped answer visible and leaves out a missing stronger one", () => {
    expect(reportText(view({ title: "Practice: an interview", kind: "practice", feedback }))).toBe(
      "Practice: an interview\n\nWhat worked\n- Short answers\n\nWhat to improve\n- Give an example\n\n" +
      "Why us?\nYou said: I like it.\nStronger: I want to build it.\n\nAnd pay?\nYou said: (no answer)"
    )
  })
})

describe("practiceModel", () => {
  const ownKey = { baseUrl: "http://localhost:1/v1", model: "m", hasKey: false }
  const privateModel = { ...ownKey, contextTokens: 4096, destination: "localhost:1" }
  it("needs the main endpoint, and only the private model while meetings stay on this computer", () => {
    expect(practiceModel({ keepMeetingsLocal: false, ownKey, privateModel: null })).toEqual({ missing: null, note: null })
    expect(practiceModel({ keepMeetingsLocal: false, ownKey: null, privateModel }).missing).toBe(
      "Add your API key or a local model first, at the bottom of the Answers tab."
    )
    // The main key is no help when the switch is on: nothing of the practice may go there.
    expect(practiceModel({ keepMeetingsLocal: true, ownKey, privateModel: null }).missing).toBe("Set a private model in Settings first.")
    expect(practiceModel({ keepMeetingsLocal: true, ownKey: null, privateModel })).toEqual({
      missing: null, note: "This practice uses only your private model (localhost:1)."
    })
  })
})

describe("deafMicrophone", () => {
  const devices = [
    { id: "a", label: "MacBook Microphone", isMonitor: false },
    { id: "b", label: "Monitor of Built-in Audio", isMonitor: true },
    { id: "c", label: "BlackHole 2ch", isMonitor: false }
  ]
  it("warns when the chosen input records the computer's sound", () => {
    expect(["a", "b", "c", "", "gone"].map((id) => deafMicrophone(devices, id))).toEqual([false, true, true, false, false])
  })
})

const practice = (more: Partial<PracticeState>): PracticeState => ({
  phase: "idle", n: 0, total: 0, question: "", voice: true, meetingId: null, error: null, ...more
})

describe("practiceArrival", () => {
  it("opens the meeting once, when a running practice ends with one", () => {
    const done = practice({ meetingId: "m1", error: "The microphone stopped." })
    expect(practiceArrival("feedback", done)).toEqual({ open: "m1", notice: "The microphone stopped." })
    expect(practiceArrival("error", done)).toEqual({ open: "m1", notice: "The microphone stopped." })
    // A repeated event, or the state read on load, must not take the user away again.
    expect(practiceArrival("idle", done)).toBeNull()
  })
  it("brings the reason to the form when nothing was stored", () => {
    expect(practiceArrival("answering", practice({ error: "Nothing was said, so nothing was saved." }))).toEqual({
      error: "Nothing was said, so nothing was saved."
    })
  })
  it("does nothing for a practice that is still running or was thrown away", () => {
    expect(practiceArrival("preparing", practice({ phase: "error", meetingId: "m1", error: "x" }))).toBeNull()
    expect(practiceArrival("answering", practice({}))).toBeNull()
  })
})

describe("practiceControls", () => {
  const controls = (more: Partial<PracticeState>) => practiceControls(practice({ n: 1, total: 3, ...more }))
  it("names the main button by the phase, and keeps its place while a question is written", () => {
    expect(controls({ phase: "speaking" }).main).toEqual({ label: "Skip reading", enabled: true })
    expect(controls({ phase: "answering" }).main).toEqual({ label: "Next", enabled: true })
    expect(controls({ phase: "answering", n: 3 }).main).toEqual({ label: "Finish", enabled: true })
    expect(controls({ phase: "error" }).main).toEqual({ label: "Try again", enabled: true })
    // Else "End now" would move under the pointer and a double click would end the practice.
    expect(controls({ phase: "preparing" }).main).toEqual({ label: "Next", enabled: false })
  })
  it("asks before answers are thrown away", () => {
    expect(controls({ phase: "answering" })).toMatchObject({ end: "End now", confirm: false, cancel: "Cancel" })
    for (const phase of ["preparing", "speaking", "answering", "error"] as const) {
      expect(controls({ phase, n: 2 }).confirm, phase).toBe(true)
    }
  })
  it("asks nothing once the practice is kept", () => {
    expect(controls({ phase: "feedback", n: 3 })).toEqual({ main: null, end: null, confirm: false, cancel: "Stop writing" })
    // The feedback failed: the practice is stored already, so there is nothing left to end or to cancel.
    expect(controls({ phase: "error", n: 3, meetingId: "m1" })).toEqual({ main: { label: "Try again", enabled: true }, end: "Open the practice", confirm: false, cancel: "Close" })
  })
})
