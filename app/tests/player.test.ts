import { describe, expect, it } from "vitest"
import type { MeetingLine, MeetingView } from "../shared/types"
import { deletions } from "../src/lib/deletion"
import { clock, lineOf, playable, playedLine, recordingAddress } from "../src/lib/player"

/** Lines that begin at these places in the recording, in ms. */
const beginning = (...from: (number | null)[]): MeetingLine[] =>
  from.map((from, n) => ({ n, seg: n, lastSeg: n, label: "Them", text: `t${n}`, at: 0, from }))

describe("playedLine", () => {
  it("is the last line that has begun", () => {
    const lines = beginning(1000, 4000, 9000)
    expect([1, 3.9, 4, 8, 9, 500].map((seconds) => playedLine(lines, seconds))).toEqual([0, 0, 1, 1, 2, 2])
  })
  it("is none before the first one", () => {
    expect(playedLine(beginning(1000, 4000), 0.5)).toBeNull()
    expect(playedLine([], 5)).toBeNull()
  })
  it("leaves out lines whose place nobody knows", () => {
    expect(playedLine(beginning(1000, null, 9000), 5)).toBe(0)
    expect(playedLine(beginning(null, null), 5)).toBeNull()
  })
  it("goes by the places and not by the order: when both speak, the one who began first can be written last", () => {
    expect([1, 3, 6].map((seconds) => playedLine(beginning(2000, 500, 5000), seconds))).toEqual([1, 0, 2])
  })
  it("is the line that was jumped to, although a player lands a little before the place", () => {
    expect(playedLine(beginning(1000, 4123), 4.0929)).toBe(1)
  })
  it("is the first of two lines that begin together, because its words come first", () => {
    expect(playedLine(beginning(1000, 1000, 5000), 2)).toBe(0)
  })
})

describe("lineOf", () => {
  it("finds the line that a segment is in, whatever the lines are put together from", () => {
    const lines = [
      { ...beginning(0)[0], seg: 0, lastSeg: 2 },
      { ...beginning(0)[0], n: 1, seg: 3, lastSeg: 3 },
      // A long segment is in two lines, and begins in the first.
      { ...beginning(0)[0], n: 2, seg: 3, lastSeg: 5 }
    ]
    expect([0, 1, 2, 3, 4, 5, 6].map((seg) => lineOf(lines, seg))).toEqual([0, 0, 0, 1, 2, 2, null])
    expect(lineOf([{ ...lines[0], seg: null, lastSeg: null }], 0)).toBeNull()
  })
})

describe("playable", () => {
  it("is a line with a place that the sound still has", () => {
    const [early, late, old] = beginning(1000, 60_000, null)
    expect([early, late, old].map((line) => playable(line, 30))).toEqual([true, false, false])
    // Nobody knows yet how long the sound is.
    expect([early, late, old].map((line) => playable(line, null))).toEqual([true, true, false])
  })
})

describe("recordingAddress", () => {
  it("says how large the recording is, so that a packed sound is not played with the places of the old one", () => {
    expect(recordingAddress("meeting_1_a", "sound", 5000)).toBe("recording://localhost/meeting_1_a/sound?bytes=5000")
  })
})

describe("clock", () => {
  it("always has minutes, and hours only when there are any", () => {
    expect([0, 5.9, 65, 600, 3725].map(clock)).toEqual(["0:00", "0:05", "1:05", "10:00", "1:02:05"])
  })
})

const meeting = (more: Partial<MeetingView> = {}): MeetingView => ({
  id: "m", title: "Weekly", startTime: 0, duration: 0, status: "completed", hasReport: false, localOnly: false, kind: null,
  summary: null, feedback: null, reportError: null, unfinished: false, recording: null, textFile: "goes", lines: [], ...more
})
const both = { sound: true, video: true, bytes: 1_200_000_000 }
const choices = (more: Partial<MeetingView>, answers = false) => deletions(meeting(more), answers).map(({ what, label }) => [what, label])
const question = (what: string, more: Partial<MeetingView>, answers = false) => deletions(meeting(more), answers).find((d) => d.what === what)!.question

describe("deletions", () => {
  it("offers only what is there", () => {
    expect(choices({ recording: both })).toEqual([["picture", "Picture only"], ["all", "Sound and picture"], ["meeting", "Whole meeting"]])
    expect(choices({ recording: { ...both, video: false } })).toEqual([["all", "Sound only"], ["meeting", "Whole meeting"]])
    expect(choices({ recording: { ...both, sound: false } })).toEqual([["picture", "Picture only"], ["meeting", "Whole meeting"]])
    expect(choices({})).toEqual([["meeting", "Whole meeting"]])
  })
  it("names everything that goes, and what stays", () => {
    expect(question("picture", { recording: both })).toBe("The picture of this meeting will be deleted. Everything else stays. This cannot be undone.")
    expect(question("all", { recording: both })).toBe("The sound and the picture of this meeting will be deleted (1.2 GB). Everything else stays. This cannot be undone.")
    expect(question("all", { recording: { ...both, video: false, bytes: 21_600_000 } })).toContain("The sound of this meeting will be deleted (21.6 MB).")
    const whole = question("meeting", { recording: both, hasReport: true })
    expect(whole).toBe("This meeting will be deleted, with its transcript and its report. Its recording goes too (1.2 GB). So does its text file, unless you have changed it. This cannot be undone.")
  })
  it("promises nothing about a text file that the app does not know, and does not name what is not there", () => {
    expect(question("meeting", { textFile: "stays" })).toBe("This meeting will be deleted, with its transcript. If it has a text file in Documents/Meetingly, that stays: Meetingly does not know which one it is. This cannot be undone.")
    const practice = (hasReport: boolean) => question("meeting", { kind: "practice", textFile: null, hasReport })
    expect(practice(true)).toBe("This practice will be deleted, with its transcript and its feedback. This cannot be undone.")
    expect(practice(false)).toBe("This practice will be deleted, with its transcript. This cannot be undone.")
  })
  it("says that a conversation about the meetings goes too", () => {
    expect(question("meeting", {}, true)).toContain("The earlier answers will be deleted.")
    expect(question("all", { recording: both }, true)).not.toContain("answers")
  })
})
