import type { CalendarItem, LanguageCode, MeetingEvent, NearbyEvent } from "@shared/types"
import { t } from "@shared/i18n"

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

/** What the user can choose among: not the event that they have just said no to. Null when the calendar did not answer. */
export function eventsToChoose(near: NearbyEvent[] | null, without: string | null): NearbyEvent[] | null {
  return near && near.filter((event) => event.id !== without)
}

/** "14:00–15:30", or "Mon 23:30–00:30" when it did not begin on the day of the meeting. */
export function eventTime(event: Pick<NearbyEvent, "start" | "end">, meeting: number, locale: LanguageCode): string {
  const time = (at: number) => new Date(at).toLocaleTimeString(locale, { hour: "2-digit", minute: "2-digit" })
  const day = new Date(event.start).toDateString() === new Date(meeting).toDateString() ? "" : `${new Date(event.start).toLocaleDateString(locale, { weekday: "short" })} `
  return `${day}${time(event.start)}–${time(event.end)}`
}

/** How a guest is shown. Of some the calendar knows only the address, and of a few nothing. Neither is a name. */
export function guestLabel(guest: MeetingEvent["guests"][number]): { text: string; isAddress: boolean } {
  return guest.name ? { text: guest.name, isAddress: false } : { text: guest.mail ?? t("Unknown guest"), isAddress: true }
}
