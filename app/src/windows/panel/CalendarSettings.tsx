import { useEffect, useState } from "react"
import type { CalendarAccess, CalendarState } from "@shared/types"
import { getLocale, t } from "@shared/i18n"
import { api } from "@/lib/api"
import { byAccount } from "@/lib/calendar"
import { Button } from "@/components/ui/button"
import { Toggle } from "@/components/ui/fields"
import { SettingRow } from "./SettingRow"

/** The Mac's calendar: the permission for it, which of the calendars hold meetings, and whether they are announced. */
export function CalendarSettings({ reminds, onReminds }: { reminds: boolean; onReminds: (on: boolean) => void }) {
  const [state, setState] = useState<CalendarState | null>(null)
  const [asking, setAsking] = useState(false)
  const [open, setOpen] = useState(false)
  // It stays to be read until the next press, or until the permission is another one.
  const [error, setError] = useState<{ text: string; access?: CalendarAccess } | null>(null)

  const look = () => void api.invoke("calendar:state").then(setState)
  const run = async (question: () => Promise<CalendarState>) => {
    setError(null)
    try {
      const answer = await question()
      setState(answer)
      return answer
    } catch (err) {
      setError({ text: (err as Error).message, access: state?.access })
      // A choice counts also when the disk did not take it.
      look()
      return null
    }
  }
  const again = () => {
    setState(null)
    look()
  }
  // Also when the user comes back: from System Settings, or from the Calendar app with another account.
  useEffect(() => {
    look()
    window.addEventListener("focus", look)
    return () => window.removeEventListener("focus", look)
  }, [])

  const connect = async () => {
    setAsking(true)
    const answer = await run(() => api.invoke("calendar:connect"))
    setAsking(false)
    if (answer?.access === "connected") setOpen(true)
  }

  if (state?.access === "absent") return null
  const calendars = state?.calendars ?? []
  const button = (label: string, onClick: () => void, more: { disabled?: boolean; "aria-expanded"?: boolean } = {}) => (
    <Button variant="secondary" size="sm" className="h-6 shrink-0 px-2 text-[11px]" onClick={onClick} {...more}>{label}</Button>
  )
  const connected = () => {
    if (!state?.calendars) return { detail: t("The Calendar app does not answer."), control: button(t("Try again"), again) }
    if (!calendars.length) return { detail: t("There are no calendars in the Calendar app.") }
    return {
      detail: t("{used} of {total} calendars are used", { used: calendars.filter((c) => !c.leftOut).length, total: calendars.length }),
      control: button(open ? t("Close") : t("Choose"), () => setOpen(!open), { "aria-expanded": open })
    }
  }
  const row = (): { hint?: string; detail?: string; control?: React.ReactNode } => {
    switch (state?.access) {
      case "refused":
        return {
          hint: t("Meetingly is not allowed to read your calendar. Allow full access in System Settings → Privacy & Security → Calendars, then quit Meetingly and open it again."),
          control: button(t("Open System Settings"), () => void connect())
        }
      case "restricted":
        return { hint: t("This Mac does not let Meetingly read the calendar. Only its administrator can change that.") }
      default:
        return {
          hint: state?.lost
            ? t("macOS does not let Meetingly read your calendar any more. That can happen after an update. Connect it again.")
            : t("Meetings get their title and guests from the Calendar app. Meetingly only reads it."),
          ...(!state && { detail: t("Reading the calendars…") }),
          ...(state?.access === "connected" && connected()),
          ...(state?.access === "not-asked" && { control: button(asking ? t("macOS is asking…") : t("Connect"), () => void connect(), { disabled: asking }) })
        }
    }
  }
  const { control, ...texts } = row()

  return (
    <div>
      <SettingRow label={t("Calendar")} {...texts}>{control}</SettingRow>
      {error && error.access === state?.access && <p role="alert" className="selectable break-words pb-1.5 text-[11px] text-rose-300">{error.text}</p>}
      {open && calendars.length > 0 && (
        <div className="space-y-1.5 pb-2">
          {byAccount(calendars, getLocale()).map((group) => (
            <section key={group.account}>
              <h4 className="truncate text-[10.5px] text-white/40" title={group.account}>{group.account}</h4>
              <ul>
                {group.calendars.map((c) => (
                  <li key={c.id} className="flex items-center gap-2 py-0.5">
                    <span className="h-2 w-2 shrink-0 rounded-full bg-white/40" style={{ backgroundColor: c.color ?? undefined }} />
                    <span className="min-w-0 flex-1 truncate text-[11.5px] text-white/75" title={c.title}>{c.title}</span>
                    <Toggle size="sm" checked={!c.leftOut} onChange={(used) => void run(() => api.invoke("calendar:set", c.id, used))} label={`${group.account}: ${c.title}`} />
                  </li>
                ))}
              </ul>
            </section>
          ))}
        </div>
      )}
      {state?.access === "connected" && (
        <>
          <p className="pb-1.5 text-[10.5px] leading-snug text-white/40">{t("If events of a work account such as Microsoft 365 are missing, check whether the Calendar app shows them.")}</p>
          <SettingRow label={t("Remind me of meetings")} hint={t("A minute before an event with a video link, Meetingly asks whether to join and record.")}>
            <Toggle checked={reminds} onChange={onReminds} label={t("Remind me of meetings")} />
          </SettingRow>
        </>
      )}
    </div>
  )
}
