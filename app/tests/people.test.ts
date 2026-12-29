import { afterEach, beforeEach, describe, expect, it } from "vitest"
import { setLocale } from "../shared/i18n"
import type { MeetingLine, MeetingPerson } from "../shared/types"
import { becomesOneWith, canBeGiven, cleanName, isNamed, isSameName, nameOffers, personLabel, withName, whereIs } from "../src/lib/people"

/** Somebody on the other side. "Ayşe?" is a guess, "Ayşe" is certain. */
const person = (speaker: number, name: string | null = null): MeetingPerson => ({
  speaker,
  name: name?.replace("?", "") ?? null,
  confirmed: name !== null && !name.endsWith("?"),
  remembered: false,
  offered: [],
  clips: []
})

describe("nameOffers", () => {
  /** What is offered for the first of these people, in short. */
  const offers = (view: { people: MeetingPerson[]; guests?: string[] }, saved: string[], earlier: string[], typed = "") =>
    nameOffers(view, saved, earlier, view.people[0].speaker, typed).map(({ group, names }) => [group, ...names])

  it("has the guests first, then the saved people, then the names of earlier meetings", () => {
    expect(offers({ people: [person(0)], guests: ["Ayşe Yılmaz"] }, ["Mehmet"], ["Elif"])).toEqual([["guests", "Ayşe Yılmaz"], ["saved", "Mehmet"], ["earlier", "Elif"]])
    expect(offers({ people: [person(0)] }, [], [])).toEqual([])
  })
  it("has each name once, in the first group that has it, whatever its capitals and marks are", () => {
    expect(offers({ people: [person(0)], guests: ["Ayşe"] }, ["AYŞE", "Işıl"], ["ayse", "Isil", "Elif", "elif"])).toEqual([["guests", "Ayşe"], ["saved", "Işıl"], ["earlier", "Elif"]])
  })
  it("says of a name that somebody in this meeting has that it is the same person, and offers it nowhere else", () => {
    // Taking it makes the two one, so it must not look like any other name.
    expect(offers({ people: [person(0), person(1, "Ayşe")], guests: ["Ayşe"] }, ["Ayşe"], ["Ayşe", "Elif"])).toEqual([["earlier", "Elif"], ["same", "Ayşe"]])
  })
  it("does not say so of a guess, which joins nobody", () => {
    expect(offers({ people: [person(0), person(1, "Ayşe?")] }, ["Ayşe"], [])).toEqual([["saved", "Ayşe"]])
  })
  it("leaves out the name that this person has already", () => {
    expect(offers({ people: [person(0, "Ayşe?"), person(1, "Elif")] }, ["Ayşe", "Mehmet"], [])).toEqual([["saved", "Mehmet"], ["same", "Elif"]])
  })
  it("has only the names in which a word begins with what is typed", () => {
    const view = { people: [person(0), person(1, "Ayşegül")] }
    expect(offers(view, ["Ayşe Yılmaz", "Mehmet", "Kayse"], ["Ali Ayşenur"], "ayse")).toEqual([["saved", "Ayşe Yılmaz"], ["earlier", "Ali Ayşenur"], ["same", "Ayşegül"]])
    expect(offers(view, ["Ayşe Yılmaz", "Mehmet"], [], "yıl")).toEqual([["saved", "Ayşe Yılmaz"]])
    expect(offers(view, ["Ayşe Yılmaz", "Ayşe Işık"], [], " AYSE  IS")).toEqual([["saved", "Ayşe Işık"]])
    expect(offers(view, ["Elif Şahin-Karaosmanoğlu"], [], "kara")).toEqual([["saved", "Elif Şahin-Karaosmanoğlu"]])
    expect(offers(view, ["Mehmet"], [], "zz")).toEqual([])
  })
  it("does not offer a name that the user has just refused, until they type it", () => {
    const groups = (typed: string) => nameOffers({ people: [person(0)] }, ["Ayşe", "Mehmet"], [], 0, typed, "Ayşe").map(({ names }) => names)
    expect(groups("")).toEqual([["Mehmet"]])
    expect(groups("ay")).toEqual([["Ayşe"]])
  })
  it("keeps a chosen name when more names arrive before it, also in the spelling that the list has by then", () => {
    const names = (saved: string[]) => nameOffers({ people: [person(0)] }, saved, ["Mehmet", "Zeynep"], 0, "").flatMap((group) => group.names)
    expect(whereIs(names([]), "Mehmet")).toBe(0)
    expect(whereIs(names(["Ayşe", "Elif", "mehmet"]), "Mehmet")).toBe(2)
    expect(whereIs(names([]), "Ayşe")).toBe(-1)
  })
  it("tells two people apart whose names differ only in a mark, so that the arrow keys get past them", () => {
    const [same] = nameOffers({ people: [person(0), person(1, "Ayşe"), person(2, "Ayse")] }, [], [], 0)
    expect(same.names.map((name) => whereIs(same.names, name))).toEqual([0, 1])
  })
  it("shows only the first saved and earlier names until something is typed, and says how many more there are", () => {
    const many = Array.from({ length: 12 }, (_, i) => `Name ${i}`)
    const [saved, earlier] = nameOffers({ people: [person(0)] }, many, ["Elif"], 0)
    expect([saved.names, saved.more, earlier.more]).toEqual([many.slice(0, 5), 7, 0])
    expect(nameOffers({ people: [person(0)] }, many, [], 0, "name")).toEqual([{ group: "saved", names: many, more: 0 }])
  })
})

describe("isSameName", () => {
  it("is the rule by which the app makes two people one: capital letters do not count, and marks do", () => {
    for (const [a, b] of [["Ayşe", "AYŞE"], ["İrem", "irem"], ["Işıl", "ışıl"], ["ALİ", "Ali"], ["Ayşe", "Ays\u0327e"]]) expect(isSameName(a, b), `${a} ${b}`).toBe(true)
    for (const [a, b] of [["Ayşe", "Ayse"], ["Ali", "Ali K."]]) expect(isSameName(a, b), `${a} ${b}`).toBe(false)
  })
})

describe("cleanName", () => {
  it("is what the app makes of a typed name, so that nothing else is said about it before", () => {
    expect(cleanName("  Ayşe \n Yılmaz: ")).toBe("Ayşe Yılmaz")
    expect(cleanName(" : ")).toBe("")
    expect(cleanName("a".repeat(70))).toHaveLength(60)
  })
  it("has no signs that nobody sees, so that a pasted name is known as the one it is", () => {
    // Zero width space, soft hyphen, a mark for the direction, and a control character.
    expect(cleanName("Ay\u200bşe\u00ad\u200f\u0007Yılmaz\ufeff")).toBe("Ayşe Yılmaz")
    expect(isSameName("Ay\u200bşe", "Ayşe")).toBe(true)
    // Persian needs this one inside a word. At the end it is nothing.
    expect(cleanName("علی\u200cرضا\u200c")).toBe("علی\u200cرضا")
  })
})

describe("becomesOneWith", () => {
  const people = [person(0, "Ayşe"), person(1), person(2, "Mehmet?"), person(3, "Elif")]
  const other = (speaker: number, name: string) => becomesOneWith(people, speaker, name)?.speaker

  it("is the person of this meeting who certainly has the name", () => {
    expect(other(1, "ayşe ")).toBe(0)
    expect(other(3, "AYŞE")).toBe(0)
  })
  it("is nobody for another name, a guess, the person's own name and none", () => {
    expect([other(1, "Ayse"), other(1, "Mehmet"), other(0, "Ayşe"), other(1, "")]).toEqual([undefined, undefined, undefined, undefined])
  })
})

describe("the name of a person", () => {
  beforeEach(() => setLocale("tr"))
  afterEach(() => setLocale("en"))

  it("is what the transcript has: a guess with its question mark, a number, and for one alone the other side", () => {
    const people = [person(0, "Ayşe?"), person(1, "You"), person(4)]
    expect(people.map((p) => personLabel(p, people))).toEqual(["Ayşe?", "You", "Konuşmacı 5"])
    expect(personLabel(person(0), [person(0)])).toBe("Karşı taraf")
  })
  it("is settled only when the user has said so", () => {
    expect([person(0), person(0, "Ayşe?"), person(0, "Ayşe")].map(isNamed)).toEqual([false, false, true])
  })
})

describe("canBeGiven", () => {
  const line = (label: string, more: Partial<MeetingLine> = {}): MeetingLine => ({ n: 0, seg: 3, lastSeg: 4, label, isName: false, speaker: null, text: "", at: 0, from: null, parts: [], ...more })
  const people = [person(0, "You"), person(1)]

  it("is for the lines of the other side", () => {
    expect([line("Them"), line("Speaker 2"), line("Ayşe", { isName: true }), line("You", { isName: true })].map((l) => canBeGiven(l, people))).toEqual([true, true, true, true])
    expect([line("You"), line(""), line("Unknown")].map((l) => canBeGiven(l, people))).toEqual([false, false, false])
  })
  it("is not for a meeting without segments, nor for the speakers of the cloud, whose side nobody knows", () => {
    expect(canBeGiven(line("Them", { seg: null, lastSeg: null }), [])).toBe(false)
    expect([line("Speaker 2"), line("Them")].map((l) => canBeGiven(l, []))).toEqual([false, true])
  })
})

describe("withName", () => {
  const said = (channel: "you" | "them", from: number | null): { channel: "you" | "them"; from: number | null; name: string | null } => ({ channel, from, name: null })
  const lines = [said("them", 1000), said("you", 5000), said("them", 5000), said("them", null)]
  const names = (from: number, name: string | null, of = lines) => withName(of, { seg: 0, from, name }).map((line) => line.name)

  it("puts the name at the sentence of the other side that began there", () => {
    // The user can have begun a sentence in the same moment.
    expect(names(5000, "Ayşe?")).toEqual([null, null, "Ayşe?", null])
    expect(names(7000, "Ayşe?")).toEqual([null, null, null, null])
  })
  it("takes it away again, or puts another one there", () => {
    const named = withName(lines, { seg: 0, from: 1000, name: "Ayşe?" })
    expect(names(1000, null, named)).toEqual([null, null, null, null])
    expect(names(1000, "Elif?", named)).toEqual(["Elif?", null, null, null])
  })
})
