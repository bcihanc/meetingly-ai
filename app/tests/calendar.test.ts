import { describe, expect, it } from "vitest"
import type { CalendarItem } from "../shared/types"
import { byAccount } from "../src/lib/calendar"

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
