import { describe, expect, it } from "vitest"
import type { MeetingLine, MeetingView, TextFate, TranscriptPlace } from "../shared/types"
import { deletions } from "../src/lib/deletion"
import { clock, lineOf, placeKey, placeTime, playable, playedLine, playedOf, recordingAddress } from "../src/lib/player"

/** Lines that begin at these places in the recording, in ms. */
const beginning = (...from: (number | null)[]): MeetingLine[] =>
  from.map((from, n) => ({ n, seg: n, lastSeg: n, label: "Them", isName: false, speaker: null, text: `t${n}`, at: 0, from, parts: [{ seg: n, from, to: from === null ? null : from + 900 }] }))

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
  type Part = MeetingLine["parts"][number]
  const part = (seg: number, from: number | null, to: number | null = from === null ? null : from + 900): Part => ({ seg, from, to })
  /** The lines of a transcript, each with its speaker and its parts. */
  const transcript = (...lines: [string, ...Part[]][]): MeetingLine[] =>
    lines.map(([label, ...parts], n) => ({ ...beginning(null)[0], n, label, seg: parts[0]?.seg ?? null, lastSeg: parts.at(-1)?.seg ?? null, from: parts[0]?.from ?? null, parts }))
  const place = (n: number, seg: number | null, from: number | null, you = false): TranscriptPlace => ({ n, seg, from, you })

  // "Them: [0] [1]", "You: [2]", "Them: [3]", as it was when the answer came.
  const before = transcript(["Them", part(0, 0), part(1, 1000)], ["You", part(2, 2000)], ["Them", part(3, 3000)])
  const places = [place(0, 0, 0), place(0, 1, 1000), place(1, 2, 2000, true), place(2, 3, 3000)]
  const found = (lines: MeetingLine[]) => places.map((place) => lineOf(lines, place))

  it("finds the line as long as nothing has changed", () => {
    expect(found(before)).toEqual([0, 0, 1, 2])
  })
  it("finds the same sentences after people were found, and after two of them became one", () => {
    expect(found(transcript(["Speaker 1", part(0, 0)], ["Speaker 2", part(1, 1000)], ["You", part(2, 2000)], ["Speaker 1", part(3, 3000)]))).toEqual([0, 1, 2, 3])
    expect(found(before.map((line) => (line.label === "Them" ? { ...line, label: "Ayşe", isName: true } : line)))).toEqual([0, 0, 1, 2])
  })
  it("finds them by the sound when a sentence was cut, which gives all later ones another number", () => {
    const cut = transcript(["Speaker 1", part(0, 0, 400)], ["Speaker 2", part(1, 400, 900), part(2, 1000)], ["You", part(3, 2000)], ["Speaker 1", part(4, 3000)])
    expect(found(cut)).toEqual([0, 1, 2, 3])
    // A place in the middle of the sentence, as the second line of a long one has it.
    expect(lineOf(cut, place(1, 0, 600))).toBe(1)
  })
  it("knows the sides apart when both speak, and takes the sentence that began last when those of one side overlap", () => {
    const both = transcript(["Speaker 1", part(0, 0, 5000)], ["You", part(1, 1000, 2000)], ["Speaker 2", part(2, 4900, 6000)])
    expect([place(0, 0, 0), place(0, 1, 1000, true), place(0, 0, 1000), place(0, 2, 4900)].map((place) => lineOf(both, place))).toEqual([0, 1, 0, 2])
    // Somebody whom the user calls like that is not the user.
    expect(lineOf([{ ...both[0], label: "You", isName: true }], place(0, 0, 0))).toBe(0)
  })
  it("goes by the segment in a meeting without places in the sound, and by the line in one without segments", () => {
    const old = transcript(["Them", part(0, null), part(1, null)], ["You", part(2, null)])
    expect([place(9, 0, null), place(9, 1, null), place(9, 2, null, true)].map((place) => lineOf(old, place))).toEqual([0, 0, 1])
    expect(lineOf(transcript(["Them"], ["You"]), place(1, null, null, true))).toBe(1)
  })
  it("is none when the sentence is gone", () => {
    const gone = transcript(["Them", part(0, 0)], ["Them", part(1, 3000)])
    expect(found(gone)).toEqual([0, null, null, 1])
    expect(lineOf(transcript(["Them", part(0, null)]), place(3, 3, null))).toBeNull()
    expect(lineOf(gone, place(0, null, null))).toBeNull()
    expect(lineOf([], places[0])).toBeNull()
  })
})

describe("placeKey", () => {
  const place: TranscriptPlace = { n: 4, seg: 6, from: 12_340.5, you: false }
  it("is the same for one moment, although people were found and the lines have other numbers", () => {
    expect(placeKey({ ...place, n: 2, seg: 3 })).toBe(placeKey(place))
  })
  it("is another one for another moment and for the other side", () => {
    expect(new Set([place, { ...place, from: 12_341 }, { ...place, you: true }].map(placeKey)).size).toBe(3)
  })
  it("goes by the sentence and then by the line where no moment is known", () => {
    const old = { ...place, from: null }
    expect(new Set([old, { ...old, seg: 7 }, { ...old, seg: null }, { ...old, seg: null, n: 6 }, { ...place, from: 6 }].map(placeKey)).size).toBe(5)
    expect(placeKey({ ...old, n: 9 })).toBe(placeKey(old))
  })
})

describe("placeTime", () => {
  const lines = beginning(0, 65_000).map((line) => ({ ...line, at: new Date(2026, 11, 7, 14, 5).getTime() }))
  const place = (more: Partial<TranscriptPlace>): TranscriptPlace => ({ n: 1, seg: 1, from: null, you: false, ...more })
  it("is the time in the recording, also of a sentence in the middle of a line", () => {
    expect(placeTime(lines, place({ from: 65_000 }))).toBe("1:05")
    expect(placeTime(lines, place({ from: 67_900 }))).toBe("1:07")
  })
  it("is the time of day in a meeting without places in the sound, and nothing when nobody knows it", () => {
    expect(placeTime(lines, place({}))).toMatch(/0?2:05/)
    expect(placeTime(lines, place({ seg: 7 }))).toBeNull()
    expect(placeTime(lines, place({ seg: null }))).toBeNull()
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
  summary: null, feedback: null, reportError: null, unfinished: false, recording: null, people: [], findingPeople: false, openNames: [], reportOutdated: false, reminded: [], event: null, guests: [], canChooseEvent: false, lines: [], ...more
})
const both = { sound: true, video: true, parts: false, notice: null, bytes: 1_200_000_000 }

describe("playedOf", () => {
  const played = (more: object) => playedOf(meeting({ id: "m", recording: { ...both, ...more } }))
  it("is the picture when there is one, because the sound is in it", () => {
    expect(played({})).toEqual({ src: "recording://localhost/m/video?bytes=1200000000", picture: true, lost: false })
    // Recordings are not kept, and the picture was asked for.
    expect(played({ sound: false })?.picture).toBe(true)
  })
  it("is the sound as long as the picture is not put together", () => {
    expect(played({ video: false, parts: true })).toEqual({ src: "recording://localhost/m/sound?bytes=1200000000", picture: false, lost: false })
  })
  it("is the sound when the page could not play the film, and says that the picture is missing", () => {
    const film = "recording://localhost/m/video?bytes=1200000000"
    const sound = "recording://localhost/m/sound?bytes=1200000000"
    expect(playedOf(meeting({ recording: both }), film)).toEqual({ src: sound, picture: false, lost: true })
    // Recordings are not kept, so there is only the film. Its own error is told then.
    expect(playedOf(meeting({ recording: { ...both, sound: false } }), film)).toEqual({ src: film, picture: true, lost: false })
    // That was another film, or it has been deleted since.
    expect(playedOf(meeting({ recording: both }), film.replace("/m/", "/other/"))?.src).toBe(film)
    expect(playedOf(meeting({ recording: { ...both, video: false } }), film)).toEqual({ src: sound, picture: false, lost: false })
  })
  it("is nothing when nothing can be played", () => {
    expect(played({ video: false, sound: false, parts: true })).toBeNull()
    expect(playedOf(meeting())).toBeNull()
  })
})

const choices = (more: Partial<MeetingView>, answers = false) => deletions(meeting(more), answers, null).map(({ what, label }) => [what, label])
const goes: TextFate = { goes: true, stays: null }
const question = (what: string, more: Partial<MeetingView>, textFile: TextFate | null = goes, answers = false) =>
  deletions(meeting(more), answers, textFile).find((d) => d.what === what)!.question

describe("deletions", () => {
  it("offers only what is there", () => {
    expect(choices({ recording: both })).toEqual([["picture", "Picture only"], ["all", "Sound and picture"], ["meeting", "Whole meeting"]])
    expect(choices({ recording: { ...both, video: false } })).toEqual([["all", "Sound only"], ["meeting", "Whole meeting"]])
    expect(choices({ recording: { ...both, sound: false } })).toEqual([["picture", "Picture only"], ["meeting", "Whole meeting"]])
    expect(choices({})).toEqual([["meeting", "Whole meeting"]])
  })
  it("offers a picture that is not put together like any other", () => {
    const parts = { ...both, video: false, parts: true }
    expect(choices({ recording: parts })).toEqual([["picture", "Picture only"], ["all", "Sound and picture"], ["meeting", "Whole meeting"]])
    expect(question("all", { recording: parts })).toContain("The sound and the picture of this meeting will be deleted")
  })
  it("names everything that goes, and what stays", () => {
    expect(question("picture", { recording: both })).toBe("The picture of this meeting will be deleted. Everything else stays. This cannot be undone.")
    expect(question("all", { recording: both })).toBe("The sound and the picture of this meeting will be deleted (1.2 GB). Everything else stays. This cannot be undone.")
    expect(question("all", { recording: { ...both, video: false, bytes: 21_600_000 } })).toContain("The sound of this meeting will be deleted (21.6 MB).")
    const whole = question("meeting", { recording: both, hasReport: true })
    expect(whole).toBe("This meeting will be deleted, with its transcript and its report. Its recording goes too (1.2 GB). So does its text file. This cannot be undone.")
  })
  it("says of the text file what the app has found out, and nothing when there is none", () => {
    expect(question("meeting", {})).toBe("This meeting will be deleted, with its transcript. Its text file goes too. This cannot be undone.")
    const stays = "Its text file stays: Weekly.txt"
    expect(question("meeting", {}, { goes: false, stays })).toBe(`This meeting will be deleted, with its transcript.\n${stays}\nThis cannot be undone.`)
    // Its own goes, and there is another one of which nobody can tell.
    expect(question("meeting", {}, { goes: true, stays })).toBe(`This meeting will be deleted, with its transcript. Its text file goes too.\n${stays}\nThis cannot be undone.`)
    const practice = (hasReport: boolean) => question("meeting", { kind: "practice", hasReport }, { goes: false, stays: null })
    expect(practice(true)).toBe("This practice will be deleted, with its transcript and its feedback. This cannot be undone.")
    expect(practice(false)).toBe("This practice will be deleted, with its transcript. This cannot be undone.")
  })
  it("says that a conversation about the meetings goes too", () => {
    expect(question("meeting", {}, goes, true)).toContain("The earlier answers will be deleted.")
    expect(question("all", { recording: both }, goes, true)).not.toContain("answers")
  })
})
