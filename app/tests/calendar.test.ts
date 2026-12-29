import { describe, expect, it } from "vitest"
import type { CalendarItem, NearbyEvent } from "../shared/types"
import { byAccount, eventTime, eventsToChoose, guestLabel } from "../src/lib/calendar"

const calendar = (account: string, title: string): CalendarItem => ({ id: `${account}/${title}`, title, account, color: null, leftOut: false })
const names = (calendars: CalendarItem[], locale: "tr" | "en") => byAccount(calendars, locale).map((group) => [group.account, ...group.calendars.map((c) => c.title)])

describe("byAccount", () => {
  it("puts the calendars of an account together, whatever order they come in", () => {
    const calendars = [calendar("iCloud", "Work"), calendar("Google", "Team"), calendar("iCloud", "Home")]
    expect(names(calendars, "en")).toEqual([["Google", "Team"], ["iCloud", "Home", "Work"]])
    expect(names([...calendars].reverse(), "en")).toEqual(names(calendars, "en"))
  })
  it("sorts as the language of the interface does", () => {
    expect(names([calendar("iCloud", "Tatil"), calendar("iCloud", "Şirket"), calendar("iCloud", "Spor")], "tr")).toEqual([["iCloud", "Spor", "Şirket", "Tatil"]])
  })
  it("has no groups without calendars", () => {
    expect(byAccount([], "tr")).toEqual([])
  })
})

describe("the events that a meeting can have been for", () => {
  const near = (id: string): NearbyEvent => ({ id, title: id, start: 0, end: 0, guests: 0 })

  it("leaves out the one that the user has just said no to", () => {
    expect(eventsToChoose([near("a"), near("b")], "a")?.map((e) => e.id)).toEqual(["b"])
    expect(eventsToChoose([near("a"), near("b")], null)?.map((e) => e.id)).toEqual(["a", "b"])
  })
  it("knows no answer from no events", () => {
    expect(eventsToChoose(null, null)).toBeNull()
    expect(eventsToChoose([near("a")], "a")).toEqual([])
  })
})

describe("eventTime", () => {
  const at = (day: number, hour: number, minute = 0) => new Date(2026, 11, day, hour, minute).getTime()
  const time = (from: number, to: number) => eventTime({ start: from, end: to }, at(29, 14, 5), "tr")

  it("is the time alone on the day of the meeting", () => {
    expect(time(at(29, 14), at(29, 15, 30))).toBe("14:00–15:30")
  })
  it("names the day of an event that did not begin on that day", () => {
    expect(time(at(28, 23, 30), at(29, 0, 30))).toBe("Pzt 23:30–00:30")
  })
})

describe("guestLabel", () => {
  it("never makes an address look like a name", () => {
    expect(guestLabel({ name: "Ayşe Yılmaz", mail: "ayse@example.com" })).toEqual({ text: "Ayşe Yılmaz", isAddress: false })
    expect(guestLabel({ name: "", mail: "can@example.com" })).toEqual({ text: "can@example.com", isAddress: true })
  })
  it("says it when nothing is known of a guest", () => {
    expect(guestLabel({ name: "" })).toEqual({ text: "Unknown guest", isAddress: true })
  })
})
