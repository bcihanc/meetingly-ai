import { useId, useLayoutEffect, useRef, useState } from "react"
import { createPortal } from "react-dom"
import { Check, ChevronDown, ChevronRight, Pause, Pencil, Play } from "lucide-react"
import type { MeetingPerson, MeetingView } from "@shared/types"
import { t } from "@shared/i18n"
import { api } from "@/lib/api"
import { becomesOneWith, howMany, isNamed, isSameName, personLabel } from "@/lib/people"
import { clock, playable } from "@/lib/player"
import { cn } from "@/lib/utils"
import { Button } from "@/components/ui/button"
import { NameField, useKnownNames } from "./NameField"
import { guard, hasScrolled } from "./meant"
import type { usePlayer } from "./Player"

/** What the user can do with the people of this meeting, beside naming them. */
interface Can {
  /** Null when there is no sound to hear them in. */
  player: ReturnType<typeof usePlayer> | null
  /** The app can tell voices apart on this computer, and so remember one. */
  remember: boolean
}

/** Whose change it is, and where the focus goes when it is there: to this person, or to whoever has the name by then. */
type Goal = { speaker: number; name: string | null }

/** What the app says to the last press on somebody. */
interface Told {
  /** "voice" while it listens to the recording, to remember them. */
  busy: "change" | "voice" | null
  error: string | null
  /** The voice is saved under another name already, and nothing is saved until the user says who it is. */
  same: { id: string; name: string; nameTaken: boolean } | null
}
const NOTHING: Told = { busy: null, error: null, same: null }
type Run = (speaker: number, busy: "change" | "voice", action: () => Promise<Told["same"] | void>) => Promise<void>

const SMALL = "h-6 shrink-0 px-2 text-[11px]"

/**
 * The people on the other side, above the report: one row for each, with what can be done next. It opens as one line when
 * everybody has a name that is certain. While the user works in it nothing folds, because the last name is often followed by
 * "Remember this voice". What the app says seconds after a press moves nothing and takes no focus.
 */
export function People({ meeting, player, remember, onClip }: { meeting: MeetingView; onClip: () => void } & Can) {
  const { people } = meeting
  const [open, setOpen] = useState(() => !people.every(isNamed))
  const known = useKnownNames()
  const consent = useId()
  const box = useRef<HTMLElement>(null)
  useLayoutEffect(() => guard(box.current!), [])
  const goal = useRef<Goal | null>(null)
  const [, look] = useState(0)
  // By the person's number, and not in their row: two people can become one while the app still works. The last news is last.
  const [told, setTold] = useState<ReadonlyMap<number, Told>>(new Map())
  const tell = (speaker: number, news: Partial<Told>) => setTold((all) => new Map([...all].filter(([other]) => other !== speaker)).set(speaker, { ...NOTHING, ...news }))
  const turns = useRef<Record<number, number>>({})
  /** Does something with a person, and says at their row what came of it: only the last one, because "no" does not wait. */
  const run: Run = async (speaker, busy, action) => {
    const turn = (turns.current[speaker] ?? 0) + 1
    const mine = (news: Partial<Told>) => turns.current[speaker] === turn && tell(speaker, news)
    turns.current[speaker] = turn
    goal.current = null
    tell(speaker, { busy })
    try {
      mine({ same: (await action()) ?? null })
    } catch (err) {
      mine({ error: (err as Error).message })
    }
  }

  // A new person can get the number of somebody who is gone, and nothing that was for the other one.
  useLayoutEffect(() => {
    const gone = [...told.keys()].filter((speaker) => !people.some((p) => p.speaker === speaker))
    if (!gone.length) return
    gone.forEach((speaker) => turns.current[speaker]++)
    setTold((all) => new Map([...all].filter(([speaker]) => !gone.includes(speaker))))
  }, [people])

  // Below the list is the room for what the app says about one of them. The first one keeps it until the user is done with that.
  const [place, setPlace] = useState<HTMLElement | null>(null)
  const about = [...told].find(([speaker, { error, same }]) => (error || same) && people.some((p) => p.speaker === speaker))?.[0]

  // The control that was pressed goes with the change, and the user goes on in the same row, or in that of the person who two
  // have become.
  useLayoutEffect(() => {
    if (!goal.current) return
    const { speaker, name } = goal.current
    const person = name === null ? people.find((p) => p.speaker === speaker && p.name === null) : people.find((p) => isNamed(p) && isSameName(p.name!, name))
    if (!person) return
    goal.current = null
    const at = document.activeElement
    // Whoever has gone somewhere else meanwhile stays there, also in another row.
    if (at && at !== document.body && !at.closest(`[data-person="${speaker}"]`)) return
    goTo(person.speaker)
  })
  /** The focus goes to what can be done next with a person. Only the list scrolls for it, and not the page. */
  const goTo = (speaker: number) => {
    const row = box.current?.querySelector<HTMLElement>(`[data-person="${speaker}"]`)
    if (!row) return
    const [list, frame, at] = [row.parentElement!, row.parentElement!.getBoundingClientRect(), row.getBoundingClientRect()]
    const by = Math.min(at.top - frame.top, 0) || Math.max(at.bottom - frame.bottom, 0)
    if (by) {
      list.scrollTop += by
      hasScrolled(box.current!)
    }
    row.querySelector<HTMLElement>("[data-next]")?.focus({ preventScroll: true })
  }

  const hasSound = Boolean(meeting.recording?.sound)
  return (
    <section ref={box} aria-label={howMany(people)} className="relative z-10 rounded-md border border-white/10 bg-white/[0.03] [container-type:inline-size]">
      <button
        type="button"
        aria-expanded={open}
        onClick={() => setOpen(!open)}
        className="flex w-full select-none items-center gap-1 rounded-md px-1.5 py-1 text-left text-[11.5px] text-white/60 hover:text-white focus:outline-none focus-visible:ring-1 focus-visible:ring-white/50"
      >
        {open ? <ChevronDown className="h-3 w-3 shrink-0" /> : <ChevronRight className="h-3 w-3 shrink-0" />}
        <span className="shrink-0 font-medium">{howMany(people)}{!open && ":"}</span>
        {!open && <span className="min-w-0 truncate text-white/80">{people.map((p) => personLabel(p, people)).join(", ")}</span>}
        {!open && about !== undefined && <News told={told.get(about)!} />}
      </button>
      {open && (
        <>
          {/* Little more than a quarter of the window, so that the report begins on the first screen also with ten people. */}
          <ul className="scroll max-h-[max(96px,28vh)] select-none px-1.5 pb-0.5">
            {people.map((person) => (
              <Row
                key={person.speaker}
                meeting={meeting}
                person={person}
                known={known}
                player={player}
                remember={remember && (hasSound || person.remembered)}
                consent={consent}
                told={told.get(person.speaker) ?? NOTHING}
                place={remember ? (person.speaker === about ? place : null) : undefined}
                onClip={onClip}
                run={run}
                onSeen={() => tell(person.speaker, NOTHING)}
                onNext={() => goTo(person.speaker)}
                onGoal={(next) => {
                  goal.current = next
                  // The change can be here already.
                  look((n) => n + 1)
                }}
              />
            ))}
          </ul>
          {remember && (
            <div className="relative select-none">
              {/* Once for all boxes and there from the start: it is read before one is pressed, and no row grows. */}
              <p id={consent} className={cn("border-t border-white/[0.06] px-1.5 py-1 text-[10.5px] leading-snug text-white/45", about !== undefined && "invisible")}>
                {hasSound
                  ? t("“Remember this voice” saves a voice print, which is sensitive personal data. Tell the person first and get their consent.")
                  : t("The recording of this meeting is not there, and without it a voice cannot be remembered.")}
              </p>
              {/* What the app says seconds after a press has the same room. Where that is too little, it lies over what follows. */}
              <div ref={setPlace} aria-live="polite" className="absolute inset-0" />
            </div>
          )}
        </>
      )}
    </section>
  )
}

/**
 * One person: who it is, how they sound, and the one thing to do next. Every state of it has the same height, so that nothing
 * moves when the user presses.
 */
function Row({ meeting, person, known, player, remember, consent, told, place, run, onSeen, onNext, onClip, onGoal }: {
  meeting: MeetingView
  person: MeetingPerson
  known: ReturnType<typeof useKnownNames>
  consent: string
  told: Told
  /** Where the news of this person stands, and null when it is not their turn. Undefined where that room is not there. */
  place: HTMLElement | null | undefined
  run: Run
  /** What was told is done with. */
  onSeen: () => void
  /** The focus goes to what can be done next here. */
  onNext: () => void
  onClip: () => void
  onGoal: (goal: Goal) => void
} & Can) {
  const { id, people } = meeting
  const { speaker, name, confirmed, offered } = person
  const { busy, error, same } = told
  const [editing, setEditing] = useState(false)
  // The name that they are not called, as the user has said here.
  const [refused, setRefused] = useState("")
  const toPencil = useRef(false)
  const row = useRef<HTMLLIElement>(null)
  const label = personLabel(person, people)
  useLayoutEffect(() => {
    if (!editing && toPencil.current) row.current?.querySelector<HTMLElement>("[data-pencil]")?.focus()
    toPencil.current = false
  }, [editing])

  // It ends without a word also when the user has said no meanwhile. Whether it is saved is what the meeting says.
  const listen = (who: number, anyway?: boolean) => run(who, "voice", async () => (await api.invoke("meetings:remember", id, who, true, anyway))?.same)
  /** `wanted`: the voice is to be remembered under this name. With the name two people can become one, so it is that one's. */
  const giveName = async (next: string, wanted: boolean) => {
    let who: MeetingPerson | undefined
    await run(speaker, wanted ? "voice" : "change", async () => {
      await api.invoke("meetings:name", id, speaker, next)
      setEditing(false)
      onGoal({ speaker, name: next || null })
      if (wanted) who = (await api.invoke("meetings:get", id))?.people.find((p) => isNamed(p) && isSameName(p.name!, next))
    })
    if (who && !who.remembered) await listen(who.speaker)
  }

  // A second press while something runs does nothing. The buttons stay as they are, because one that is off loses the focus.
  // Only a name does not wait for the voice: the app gives up a voice whose person changes meanwhile, and so it listens again.
  // It does that also when it has asked something about the voice: the user has answered with a name.
  const setName = (next: string) => {
    if (busy !== "change") void giveName(next, next !== "" && (busy === "voice" || same !== null))
  }
  const answer = (yes: boolean) => {
    if (busy) return
    setRefused(yes ? "" : name ?? "")
    void run(speaker, "change", async () => {
      await api.invoke("meetings:confirm", id, speaker, yes)
      onGoal({ speaker, name: yes ? name : null })
    })
  }
  const setRemembered = (yes: boolean) => {
    if (!yes) void run(speaker, "change", async () => void (await api.invoke("meetings:remember", id, speaker, false)))
    else if (!busy) void listen(speaker)
  }
  // Somebody else can be saved under the name that was entered. Then this person gets the name of the voice.
  const itIsThem = (them: NonNullable<Told["same"]>) =>
    them.nameTaken ? giveName(them.name, true) : run(speaker, "voice", () => api.invoke("people:rename", them.id, name!, id, speaker))

  /** Before the pressed button goes. */
  const leaveNews = (action: () => void) => {
    onNext()
    action()
  }

  const joins = (other: string) => becomesOneWith(people, speaker, other)
  const field = editing || (!name && !offered.length)
  const pencil = !field && (
    <Button
      variant="ghost"
      size="icon-sm"
      className="ml-auto h-6 w-6 shrink-0"
      data-pencil
      data-next={confirmed && !remember ? "" : undefined}
      title={name ? t("Change the name") : t("Somebody else")}
      aria-label={`${name ? t("Change the name") : t("Somebody else")}: ${label}`}
      onClick={() => setEditing(true)}
    >
      <Pencil className="h-3 w-3" />
    </Button>
  )
  const leave = (byKey: boolean) => {
    toPencil.current = byKey
    setEditing(false)
  }

  return (
    <li ref={row} data-person={speaker} aria-label={label} className="border-t border-white/[0.06] py-0.5 first:border-t-0">
      <div className="grid grid-cols-[16px_minmax(0,1fr)_auto] items-center gap-x-1.5 [@container(min-width:450px)]:grid-cols-[16px_minmax(0,1fr)_auto_236px]">
        {error || same ? <News told={told} /> : <Mark person={person} />}
        <span className={cn("selectable truncate text-[12px]", name ? "text-white/90" : "text-white/60")} title={label}>{label}</span>
        <span className="flex h-6 items-center gap-1">
          {player && person.clips.filter((clip) => playable(clip, player.length)).map(({ from, to }, i) => {
            const plays = player.clip === from / 1000
            const long = clock(Math.round((to - from) / 1000))
            return (
              <button
                key={i}
                type="button"
                disabled={player.listening}
                title={plays ? t("Pause") : t("Hear this voice")}
                aria-label={`${plays ? t("Pause") : t("Hear this voice")}: ${label}, ${long}`}
                onClick={() => {
                  onClip()
                  player.playClip(from / 1000, to / 1000)
                }}
                className={cn(
                  "flex h-5 items-center gap-1 rounded px-1 text-[10.5px] tabular-nums focus:outline-none focus-visible:ring-1 focus-visible:ring-white/50 disabled:opacity-40",
                  plays ? "bg-sky-400/20 text-sky-200" : "bg-white/[0.08] text-sky-200 enabled:hover:bg-white/15"
                )}
              >
                {plays ? <Pause className="h-2.5 w-2.5" /> : <Play className="h-2.5 w-2.5" />}
                {long}
              </button>
            )
          })}
        </span>
        <div className="col-span-2 col-start-2 flex h-6 min-w-0 items-center gap-1 [@container(min-width:450px)]:col-span-1 [@container(min-width:450px)]:col-start-4">
          {field ? (
            <div className="min-w-0 flex-1">
              <NameField person={person} view={meeting} known={known} refused={refused} onName={setName} onLeave={editing ? leave : undefined} />
            </div>
          ) : !name ? (
            offered.map((other, i) => (
              <Button key={other} variant="secondary" size="sm" data-next={i === 0 ? "" : undefined} className={cn(SMALL, "min-w-0 shrink")} title={joins(other) ? t("The same person as {name}", { name: other }) : other} onClick={() => setName(other)}>
                <span className="truncate">{joins(other) ? t("The same person as {name}", { name: other }) : other}</span>
              </Button>
            ))
          ) : !confirmed ? (
            <>
              {/* First, so that it keeps its place when the text of the other one grows. */}
              <Button variant="secondary" size="sm" className={SMALL} aria-label={`${label} ${t("No")}`} onClick={() => answer(false)}>{t("No")}</Button>
              <Button variant="secondary" size="sm" className={SMALL} aria-label={`${label} ${joins(name) ? t("Yes, the same person") : t("Yes")}`} title={joins(name) ? t("The two people with this name become one.") : undefined} onClick={() => answer(true)}>
                {joins(name) ? t("Yes, the same person") : t("Yes")}
              </Button>
            </>
          ) : (
            remember && (
              <label className="flex min-w-0 cursor-pointer items-center gap-1.5 text-[11px] text-white/70 hover:text-white">
                <input
                  type="checkbox"
                  data-next
                  checked={busy === "voice" || person.remembered}
                  aria-describedby={consent}
                  onChange={(e) => setRemembered(e.target.checked)}
                  className="h-3.5 w-3.5 shrink-0 cursor-pointer accent-sky-500 focus:outline-none focus-visible:ring-1 focus-visible:ring-white/50"
                />
                <span className={cn("truncate", busy === "voice" && "animate-pulse")} role="status">{busy === "voice" ? t("Learning the voice in the recording…") : t("Remember this voice")}</span>
              </label>
            )
          )}
          {pencil}
        </div>
      </div>
      {/* Only where no voice can be remembered, so it comes at once. */}
      {error && place === undefined && <p role="alert" className="selectable break-words pb-1 pl-[22px] text-[11px] leading-snug text-rose-300">{error}</p>}
      {place && (error || same) && createPortal(
        <Below
          style={error ? "border-white/10 bg-rose-500/15 text-rose-300" : "border-amber-400/25 bg-amber-500/10 text-amber-100"}
          onLeave={() => leaveNews(onSeen)}
          buttons={
            <>
              {same && <Button variant="secondary" size="sm" className={SMALL} onClick={() => leaveNews(() => void itIsThem(same))}>{t("The same person")}</Button>}
              {same && <Button variant="secondary" size="sm" className={SMALL} onClick={() => leaveNews(() => void listen(speaker, true))}>{t("Somebody else")}</Button>}
              <Button variant="ghost" size="sm" className={SMALL} onClick={() => leaveNews(onSeen)}>{same ? t("Cancel") : t("Close")}</Button>
            </>
          }
        >
          {error ? `${label}: ${error}` : same && name && savedAs(same, name, Boolean(joins(same.name)))}
        </Below>,
        place
      )}
    </li>
  )
}

/** The question whether somebody is the one whose voice is saved under another name, with what a yes does. */
function savedAs(same: NonNullable<Told["same"]>, name: string, joins: boolean): string {
  return [
    t("{person}: this voice is already saved as {name}.", { person: name, name: same.name }),
    same.nameTaken ? t("If it is the same person, they get the name {name} here too.", { name: same.name }) : t("If it is the same person, they are saved as {name} from now on.", { name }),
    same.nameTaken && joins && t("The two people with this name become one.")
  ].filter(Boolean).join(" ")
}

const ASKS = "bg-amber-300/15 text-amber-200"

function Sign({ style, children }: { style: string; children: React.ReactNode }) {
  return <span aria-hidden className={cn("flex h-4 w-4 shrink-0 items-center justify-center rounded-full text-[10px] font-medium tabular-nums", style)}>{children}</span>
}

/** The app has said something about them, which stands below the list. */
function News({ told }: { told: Told }) {
  return told.error ? <Sign style="bg-rose-500/20 text-rose-300">!</Sign> : <Sign style={cn(ASKS, "ring-1 ring-amber-300/60")}>?</Sign>
}

/** Certain, a guess, or nobody yet, also for those who see no colours. */
function Mark({ person }: { person: MeetingPerson }) {
  if (isNamed(person)) return <Sign style="bg-emerald-500/20 text-emerald-300"><Check className="h-2.5 w-2.5" /></Sign>
  if (person.name || person.offered.length) return <Sign style={ASKS}>?</Sign>
  return <Sign style="bg-white/10 text-white/50">{person.speaker + 1}</Sign>
}

/** What the app says about somebody, in the room below the list. */
function Below({ style, onLeave, buttons, children }: { style: string; onLeave: () => void; buttons: React.ReactNode; children: React.ReactNode }) {
  const text = useId()
  return (
    <div
      role="group"
      aria-labelledby={text}
      // In a narrow window it lies over what follows.
      className="grid min-h-full rounded-md bg-[#141416] shadow-2xl [@container(min-width:450px)]:shadow-none"
      onKeyDown={(e) => {
        if (e.key !== "Escape") return
        // Not the panel's own Escape, which would hide it.
        e.stopPropagation()
        onLeave()
      }}
    >
      <div className={cn("flex flex-col justify-center gap-x-2 gap-y-1 rounded-md border px-1.5 py-0.5 [@container(min-width:450px)]:flex-row [@container(min-width:450px)]:items-center", style)}>
        <p id={text} className="selectable min-w-0 flex-1 break-words text-[10.5px] leading-snug">{children}</p>
        <div className="flex shrink-0 justify-end gap-1">{buttons}</div>
      </div>
    </div>
  )
}
