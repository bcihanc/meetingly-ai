import { describe, expect, it } from "vitest"
import type { MailDraft, MeetingPerson, MeetingSummary } from "../shared/types"
import { answerDraft, arrived, asked, failed, isTyped, NO_MAIL, restOfMail, tasksOf, typed, unconfirmed, type Mail } from "../src/lib/after-meeting"

const draft = (body: string, more: Partial<MailDraft> = {}): MailDraft => ({ subject: "The offer", body, to: [], names: [], ...more })

describe("the mail in the box", () => {
  const first = arrived(asked(NO_MAIL), draft("Hello, one."))

  it("shows a draft as it comes, and a newer one in its place", () => {
    expect(asked(NO_MAIL)).toMatchObject({ writing: true, error: null })
    expect(first).toMatchObject({ subject: "The offer", body: "Hello, one.", writing: false, waiting: null })
    expect(arrived(asked(first), draft("Hello, two."))).toMatchObject({ body: "Hello, two.", waiting: null })
  })

  it("keeps what the user has typed when a request fails", () => {
    const mine = typed(first, { body: "Hello, mine." })
    const after = failed(asked(mine), "It is not answering.")
    expect(after).toMatchObject({ subject: "The offer", body: "Hello, mine.", writing: false, error: "It is not answering." })
    expect(asked(after).error).toBeNull()
    expect(failed(asked(NO_MAIL), "It is not answering.")).toMatchObject({ draft: null, body: "", error: "It is not answering." })
  })

  it("asks before a new draft takes the place of typed text, also of text that was typed while it was written", () => {
    const running = asked(first)
    for (const mine of [asked(typed(first, { subject: "Mine" })), typed(running, { subject: "Mine" })]) {
      const both = arrived(mine, draft("Hello, two."))
      expect(both).toMatchObject({ subject: "Mine", body: "Hello, one.", writing: false })
      expect(both.waiting?.body).toBe("Hello, two.")
      expect(answerDraft(both, true)).toMatchObject({ subject: "The offer", body: "Hello, two.", waiting: null })
      const kept = answerDraft(both, false)
      expect(kept).toMatchObject({ subject: "Mine", body: "Hello, one.", waiting: null })
      expect(isTyped(kept)).toBe(true)
    }
  })

  it("does not ask when the text is the draft again", () => {
    const back = typed(typed(first, { body: "Mine" }), { body: "Hello, one." })
    expect(isTyped(back)).toBe(false)
    expect(arrived(asked(back), draft("Hello, two.")).body).toBe("Hello, two.")
  })

  it("asks nothing when the new draft is what the box has", () => {
    const mine = typed(first, { body: "Hello, two." })
    expect(arrived(asked(mine), draft("Hello, two."))).toMatchObject({ body: "Hello, two.", waiting: null })
  })
})

describe("names that nobody has confirmed", () => {
  const person = (name: string | null, confirmed: boolean): MeetingPerson => ({ speaker: 0, name, confirmed, remembered: false, offered: [], clips: [] })
  const mail: Mail = arrived(NO_MAIL, draft("Ayşe sends it.", { names: ["Ayşe", "Mehmet"] }))

  it("stand above the draft until the user confirms them", () => {
    expect(unconfirmed(mail, [person("Ayşe", false), person("Mehmet", false)])).toEqual(["Ayşe", "Mehmet"])
    expect(unconfirmed(mail, [person("Ayşe", true), person("Mehmet", false)])).toEqual(["Mehmet"])
  })
  it("stay there when the user has said that a name is wrong: the draft still has it", () => {
    expect(unconfirmed(mail, [person(null, false), person("Mehmet", true)])).toEqual(["Ayşe"])
    expect(unconfirmed(NO_MAIL, [])).toEqual([])
  })
  it("stay there when the user has given another name, and not when it only has other capital letters", () => {
    expect(unconfirmed(mail, [person("Elif", true), person("Mehmet", true)])).toEqual(["Ayşe"])
    const isik: Mail = arrived(NO_MAIL, draft("", { names: ["ışık"] }))
    expect(unconfirmed(isik, [person("Işık", true)])).toEqual([])
  })
})

describe("what the user has to do in the mail program", () => {
  const handed = (whole: boolean, copied: boolean, withoutGuests = false) => restOfMail({ whole, mayBeCut: whole && copied, copied, withoutGuests })
  it("is nothing when all has gone along", () => {
    expect(handed(true, false)).toBeNull()
  })
  it("is to paste a text that did not go along, and one that was cut off", () => {
    expect(handed(false, true)).toMatch(/too long to go along/)
    expect(handed(true, true)).toMatch(/has cut it off, paste it/)
  })
  it("is to look at the mail when a long one could not be copied", () => {
    expect(restOfMail({ whole: true, mayBeCut: true, copied: false, withoutGuests: false })).toMatch(/could not be copied.*is complete/)
  })
  it("is to add the guests when they were too many", () => {
    expect(handed(true, false, true)).toMatch(/^The guests are too many/)
    expect(handed(false, true, true)).toMatch(/paste it into the mail\. The guests are too many/)
  })
})

describe("the tasks for the reminders", () => {
  const summary: MeetingSummary = {
    title: "", overview: "", keyPoints: [], decisions: [], nextSteps: [], followUpQuestions: [], topics: [], generatedAt: 0, language: "en",
    actionItems: ["You: write the offer", "Ann: call them", "You and Ann: book a room", "look for a date", "You Jin: send it"],
    owners: ["You", "Ann", "You, Ann", null, "You Jin"]
  }
  const ticked = (summary: MeetingSummary, reminded: number[] = []) => tasksOf({ summary, reminded }).map((task) => task.ticked)

  it("are ticked at first when they are the user's own or nobody's", () => {
    expect(ticked(summary)).toEqual([true, false, true, true, false])
  })
  it("are not ticked once they are added", () => {
    const tasks = tasksOf({ summary, reminded: [0, 1] })
    expect(tasks.map((task) => task.added)).toEqual([true, true, false, false, false])
    expect(tasks.map((task) => task.ticked)).toEqual([false, false, true, true, false])
  })
  it("are not ticked in a report from before it knew who does them", () => {
    for (const owners of [undefined, null]) expect(ticked({ ...summary, owners })).toEqual([false, false, false, false, false])
  })
  it("say when they have no source", () => {
    const list = { keyPoints: [], decisions: [], nextSteps: [], followUpQuestions: [], topics: [] }
    const evidence = { ...list, actionItems: [null, { places: [], unsure: true }, null, null, null] }
    expect(tasksOf({ summary: { ...summary, evidence }, reminded: [] }).map((task) => task.unsourced)).toEqual([true, false, true, true, true])
    expect(tasksOf({ summary: null, reminded: [] })).toEqual([])
  })
})
