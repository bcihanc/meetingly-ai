import type { CalendarItem, LanguageCode } from "@shared/types"

/** The calendars of each account, both by name: the Calendar app hands them out in no order. */
export function byAccount(calendars: CalendarItem[], locale: LanguageCode): { account: string; calendars: CalendarItem[] }[] {
  const sorted = [...calendars].sort((a, b) => a.account.localeCompare(b.account, locale) || a.title.localeCompare(b.title, locale))
  const groups: { account: string; calendars: CalendarItem[] }[] = []
  for (const calendar of sorted) {
    const last = groups.at(-1)
    if (last?.account === calendar.account) last.calendars.push(calendar)
    else groups.push({ account: calendar.account, calendars: [calendar] })
  }
  return groups
}
