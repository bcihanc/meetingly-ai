import { useEffect, useLayoutEffect, useRef, useState } from "react"
import { CalendarClock, ChevronDown, ChevronRight, X } from "lucide-react"
import type { MeetingEvent, MeetingView, NearbyEvent } from "@shared/types"
import { getLocale, t } from "@shared/i18n"
import { api } from "@/lib/api"
import { eventsToChoose, eventTime, guestLabel } from "@/lib/calendar"
import { tooSoon } from "@/lib/toolbar"
import { cn } from "@/lib/utils"
import { Button } from "@/components/ui/button"

/** The user is choosing: `without` is the event that they have just said no to. `near` is undefined while the app looks. */
interface Choosing {
  without: string | null
  near?: NearbyEvent[] | null
}

const SMALL = "h-6 shrink-0 px-2 text-[11px]"
const ROW = "flex w-full items-center gap-1 rounded-md text-left text-[11.5px] focus:outline-none focus-visible:ring-1 focus-visible:ring-white/50"

/**
 * The event of the calendar that a meeting is for: who was invited, and "Not this meeting", after which the other events
 * around that time are there to choose from. Without an event only a small button, and nothing where there is no calendar.
 */
export function EventOfMeeting({ meeting }: { meeting: MeetingView }) {
  const { id, event, canChooseEvent } = meeting
  const [open, setOpen] = useState(false)
  const [choosing, setChoosing] = useState<Choosing | null>(null)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const box = useRef<HTMLElement>(null)
  const onlyMeant = useOnlyMeant(box)

  // Only the last look counts, and none that was closed meanwhile.
  const looks = useRef(0)
  const look = async (without: string | null) => {
    const turn = ++looks.current
    setError(null)
    setChoosing({ without })
    try {
      const near = await api.invoke("meetings:events-near", id)
      if (looks.current === turn) setChoosing({ without, near: eventsToChoose(near, without) })
    } catch (err) {
      if (looks.current !== turn) return
      setChoosing(null)
      setError((err as Error).message)
    }
  }
  const close = () => {
    looks.current++
    setChoosing(null)
  }
  /** False when it did not work, and then the page says why. */
  const say = async (chosen: string | null) => {
    if (busy) return false
    setBusy(true)
    setError(null)
    try {
      await api.invoke("meetings:event", id, chosen)
      return true
    } catch (err) {
      setError((err as Error).message)
      return false
    } finally {
      setBusy(false)
    }
  }
  const notThis = async (event: MeetingEvent) => {
    if ((await say(null)) && canChooseEvent) void look(event.id)
  }
  // The list stays until the meeting has the event, so that nothing jumps in between.
  useEffect(() => {
    if (event && event.id !== choosing?.without) close()
  }, [event?.id])

  // What was pressed goes with the change, and the user goes on here.
  const hadFocus = useRef(false)
  useLayoutEffect(() => {
    if (hadFocus.current && document.activeElement === document.body) box.current?.focus({ preventScroll: true })
  })

  if (!event && !canChooseEvent && !choosing && !error) return null
  return (
    <section
      ref={box}
      tabIndex={-1}
      aria-label={t("Event in the calendar")}
      onFocus={() => (hadFocus.current = true)}
      onBlur={(e) => {
        // To somewhere else on the page. When it goes with a button that is gone, nothing has got it.
        if (e.relatedTarget && !e.currentTarget.contains(e.relatedTarget)) hadFocus.current = false
      }}
      {...onlyMeant}
      className={cn("select-none focus:outline-none", (event || choosing) && "rounded-md border border-white/10 bg-white/[0.03] px-1.5 py-1")}
    >
      {choosing ? (
        <Choices choosing={choosing} meeting={meeting} busy={busy} onChoose={(chosen) => void say(chosen)} onAgain={() => void look(choosing.without)} onClose={close} />
      ) : event ? (
        <>
          <div className="flex items-center gap-1">
            <button type="button" aria-expanded={open} onClick={() => setOpen(!open)} className={cn(ROW, "min-w-0 flex-1 text-white/60 hover:text-white")}>
              {open ? <ChevronDown className="h-3 w-3 shrink-0" /> : <ChevronRight className="h-3 w-3 shrink-0" />}
              <span className="truncate">{fromCalendar(event.guests.length)}</span>
            </button>
            <Button variant="secondary" size="sm" className={cn(SMALL, busy && "opacity-40")} aria-disabled={busy} onClick={() => void notThis(event)}>{t("Not this meeting")}</Button>
          </div>
          {open && <Invited event={event} />}
        </>
      ) : (
        canChooseEvent && (
          <Button variant="outline" size="sm" className={SMALL} onClick={() => void look(null)}>
            <CalendarClock className="h-3 w-3" />
            {t("Choose from the calendar")}
          </Button>
        )
      )}
      {error && <p role="alert" className="break-words pt-1 text-[11px] leading-snug text-rose-300">{error}</p>}
    </section>
  )
}

const fromCalendar = (guests: number) =>
  guests === 0 ? t("From the calendar, without guests") : guests === 1 ? t("From the calendar, 1 guest") : t("From the calendar, {n} guests", { n: guests })

/** The whole title, which the head of the page can cut off, and everybody who was invited. */
function Invited({ event }: { event: MeetingEvent }) {
  return (
    <div className="scroll selectable max-h-[max(96px,28vh)] px-1 pb-0.5 pt-1 text-[11.5px] leading-snug">
      {event.title && <p className="break-words pb-1 font-semibold text-white">{event.title}</p>}
      <ul aria-label={t("Invited to this meeting")}>
        {event.guests.map((guest, i) => {
          const { text, isAddress } = guestLabel(guest)
          return (
            <li key={i} className="flex items-baseline gap-2 py-0.5">
              <span className={cn("min-w-0 truncate", isAddress ? "text-white/45" : "text-white/75")} title={guest.mail ?? text}>{text}</span>
              {guest.group && <span className="shrink-0 text-[10.5px] text-white/40">{t("Group")}</span>}
            </li>
          )
        })}
      </ul>
    </div>
  )
}

function Choices({ choosing: { without, near }, meeting, busy, onChoose, onAgain, onClose }: {
  choosing: Choosing
  meeting: MeetingView
  busy: boolean
  onChoose: (event: string) => void
  onAgain: () => void
  onClose: () => void
}) {
  return (
    <>
      <div className="flex items-center gap-1">
        <h3 className="min-w-0 flex-1 break-words px-1 text-[11.5px] leading-snug text-white/60">{t("Which event was this meeting for?")}</h3>
        <Button variant="ghost" size="icon-sm" className="h-6 w-6 shrink-0" onClick={onClose} title={t("Close")} aria-label={t("Close")}>
          <X className="h-3 w-3" />
        </Button>
      </div>
      {near === undefined && <p role="status" className="animate-pulse px-1 py-0.5 text-[11.5px] text-white/45">{t("Looking at the calendar…")}</p>}
      {near === null && (
        <div className="flex items-center gap-2 px-1 py-0.5">
          <p role="status" className="min-w-0 break-words text-[11.5px] leading-snug text-white/60">{t("The Calendar app does not answer.")}</p>
          <Button variant="secondary" size="sm" className={SMALL} onClick={onAgain}>{t("Try again")}</Button>
        </div>
      )}
      {near?.length === 0 && (
        <p role="status" className="break-words px-1 py-0.5 text-[11.5px] leading-snug text-white/45">
          {without === null ? t("There is no event around that time.") : t("There is no other event around that time.")}
        </p>
      )}
      {near && near.length > 0 && (
        <ul className={cn("scroll max-h-[max(96px,28vh)]", busy && "opacity-40")}>
          {near.map((event) => (
            <li key={event.id}>
              <button type="button" aria-disabled={busy} onClick={() => onChoose(event.id)} title={event.title} className={cn(ROW, "min-h-6 gap-2 px-1 py-1 text-white/85 hover:bg-white/10 hover:text-white")}>
                <span className="shrink-0 tabular-nums text-white/45">{eventTime(event, meeting.startTime, getLocale())}</span>
                <span className="min-w-0 flex-1 truncate">{event.title || t("Untitled event")}</span>
                {event.guests > 0 && <span className="shrink-0 text-[10.5px] text-white/40">{event.guests === 1 ? t("1 guest") : t("{n} guests", { n: event.guests })}</span>}
              </button>
            </li>
          ))}
        </ul>
      )}
    </>
  )
}

/**
 * For a box in which something else can stand where the user was about to press. A press counts only when it is one of its
 * own, not the second half of a double click and not a held key, and when the box has stood there as it is for a moment.
 */
function useOnlyMeant(box: React.RefObject<HTMLElement | null>) {
  const stood = useRef({ as: "", since: 0 })
  useLayoutEffect(() => {
    const el = box.current
    if (!el) return
    // What the user scrolls has not moved.
    const as = `${Math.round(el.getBoundingClientRect().top + (el.parentElement?.scrollTop ?? 0))} ${el.textContent}`
    if (as !== stood.current.as) stood.current = { as, since: performance.now() }
  })
  return {
    onClickCapture: (e: React.MouseEvent) => {
      if (e.detail > 1 || tooSoon(stood.current.since, undefined, performance.now())) {
        e.preventDefault()
        e.stopPropagation()
      }
    },
    onKeyDownCapture: (e: React.KeyboardEvent) => {
      if (e.repeat && (e.key === "Enter" || e.key === " ")) e.preventDefault()
    }
  }
}
