import { useId, useLayoutEffect, useRef, useState } from "react"
import { Check, ChevronDown, ChevronRight, Pause, Pencil, Play } from "lucide-react"
import type { MeetingPerson, MeetingView } from "@shared/types"
import { t } from "@shared/i18n"
import { api } from "@/lib/api"
import { becomesOneWith, howMany, isNamed, isSameName, personLabel } from "@/lib/people"
import { clock, playable } from "@/lib/player"
import { tooSoon } from "@/lib/toolbar"
import { cn } from "@/lib/utils"
import { Button } from "@/components/ui/button"
import { NameField, useKnownNames } from "./NameField"
import type { usePlayer } from "./Player"

/** What the user can do with the people of this meeting, beside naming them. */
interface Can {
  /** Null when there is no sound to hear them in. */
  player: ReturnType<typeof usePlayer> | null
  /** The app can tell voices apart on this computer, and so remember one. */
  remember: boolean
}

/** Where the focus goes as soon as a change is there: to this person, or to whoever has the name by then. */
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
 * "Remember this voice".
 */
export function People({ meeting, player, remember, onClip }: { meeting: MeetingView; onClip: () => void } & Can) {
  const { people } = meeting
  const [open, setOpen] = useState(() => !people.every(isNamed))
  const known = useKnownNames()
  const consent = useId()
  const box = useRef<HTMLElement>(null)
  const goal = useRef<Goal | null>(null)
  const [, look] = useState(0)
  // By the person's number, and not in their row: two people can become one while the app still works.
  const [told, setTold] = useState<Record<number, Told>>({})
  const tell = (speaker: number, news: Partial<Told>) => setTold((all) => ({ ...all, [speaker]: { ...NOTHING, ...news } }))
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

  // The control that was pressed goes with the change, and the user goes on in the same row, or in that of the person who two
  // have become.
  useLayoutEffect(() => {
    if (!goal.current) return
    const { speaker, name } = goal.current
    const person = name === null ? people.find((p) => p.speaker === speaker && p.name === null) : people.find((p) => isNamed(p) && isSameName(p.name!, name))
    if (!person) return
    goal.current = null
    const at = document.activeElement
    // Whoever has gone somewhere else meanwhile stays there.
    if (at && at !== document.body && !box.current?.contains(at)) return
    const row = box.current?.querySelector<HTMLElement>(`[data-person="${person.speaker}"]`)
    row?.scrollIntoView({ block: "nearest" })
    row?.querySelector<HTMLElement>("[data-next]")?.focus({ preventScroll: true })
  })

  const hasSound = Boolean(meeting.recording?.sound)
  return (
    <section ref={box} aria-label={howMany(people)} className="rounded-md border border-white/10 bg-white/[0.03] [container-type:inline-size]">
      <button
        type="button"
        aria-expanded={open}
        onClick={() => setOpen(!open)}
        className="flex w-full select-none items-center gap-1 rounded-md px-1.5 py-1 text-left text-[11.5px] text-white/60 hover:text-white focus:outline-none focus-visible:ring-1 focus-visible:ring-white/50"
      >
        {open ? <ChevronDown className="h-3 w-3 shrink-0" /> : <ChevronRight className="h-3 w-3 shrink-0" />}
        <span className="shrink-0 font-medium">{howMany(people)}{!open && ":"}</span>
        {!open && <span className="min-w-0 truncate text-white/80">{people.map((p) => personLabel(p, people)).join(", ")}</span>}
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
                told={told[person.speaker] ?? NOTHING}
                onClip={onClip}
                run={run}
                onSeen={() => tell(person.speaker, NOTHING)}
                onGoal={(next) => {
                  goal.current = next
                  // The change can be here already.
                  look((n) => n + 1)
                }}
              />
            ))}
          </ul>
          {/* Once for all boxes and there from the start: it is read before one is pressed, and no row grows. */}
          {remember && (
            <p id={consent} className="select-none border-t border-white/[0.06] px-1.5 py-1 text-[10.5px] leading-snug text-white/45">
              {hasSound
                ? t("A remembered voice print is sensitive personal data. Tell the person first and get their consent.")
                : t("The recording of this meeting is not there, and without it a voice cannot be remembered.")}
            </p>
          )}
        </>
      )}
    </section>
  )
}

/**
 * One person: who it is, how they sound, and the one thing to do next. Every state of it has the same height, so that nothing
 * moves when the user presses. Only an error or a question of the app comes below it.
 */
function Row({ meeting, person, known, player, remember, consent, told, run, onSeen, onClip, onGoal }: {
  meeting: MeetingView
  person: MeetingPerson
  known: ReturnType<typeof useKnownNames>
  consent: string
  told: Told
  run: Run
  /** What was told is done with. */
  onSeen: () => void
  onClip: () => void
  onGoal: (goal: Goal) => void
} & Can) {
  const { id, people } = meeting
  const { speaker, name, confirmed, offered } = person
  const { busy, error, same } = told
  const [editing, setEditing] = useState(false)
  const toPencil = useRef(false)
  const row = useRef<HTMLLIElement>(null)
  const label = personLabel(person, people)
  useLayoutEffect(() => {
    if (!editing && toPencil.current) row.current?.querySelector<HTMLElement>("[data-pencil]")?.focus()
    toPencil.current = false
  }, [editing])

  // A second press while something runs does nothing. The buttons stay as they are, because one that is off loses the focus.
  const setName = (next: string) => {
    if (busy) return
    void run(speaker, "change", async () => {
      await api.invoke("meetings:name", id, speaker, next)
      setEditing(false)
      onGoal({ speaker, name: next || null })
    })
  }
  const answer = (yes: boolean) => {
    if (busy) return
    void run(speaker, "change", async () => {
      await api.invoke("meetings:confirm", id, speaker, yes)
      onGoal({ speaker, name: yes ? name : null })
    })
  }

  // It ends without a word also when the user has said no meanwhile. Whether it is saved is what the meeting says.
  const listen = (who: number, anyway?: boolean) => run(who, "voice", async () => (await api.invoke("meetings:remember", id, who, true, anyway))?.same)
  const setRemembered = (yes: boolean) => {
    if (!yes) void run(speaker, "change", async () => void (await api.invoke("meetings:remember", id, speaker, false)))
    else if (!busy) void listen(speaker)
  }
  /** Before the buttons of the question go. */
  const toBox = () => row.current?.querySelector<HTMLElement>("[data-next]")?.focus({ preventScroll: true })
  const itIsThem = async (them: NonNullable<Told["same"]>) => {
    toBox()
    if (!them.nameTaken) return run(speaker, "voice", () => api.invoke("people:rename", them.id, name!, id, speaker))
    // Somebody else is saved under the name that was entered, so this person gets the name of the voice. With that they can
    // become one with somebody else in the meeting.
    let who: MeetingPerson | undefined
    await run(speaker, "voice", async () => {
      await api.invoke("meetings:name", id, speaker, them.name)
      onGoal({ speaker, name: them.name })
      who = (await api.invoke("meetings:get", id))?.people.find((p) => isNamed(p) && isSameName(p.name!, them.name))
    })
    if (who && !who.remembered) await listen(who.speaker)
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
      onClick={() => {
        setEditing(true)
        if (!busy) onSeen()
      }}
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
        <Mark person={person} />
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
              <NameField person={person} view={meeting} known={known} onName={setName} onLeave={editing ? leave : undefined} />
            </div>
          ) : !name ? (
            offered.map((other, i) => (
              <Button key={other} variant="secondary" size="sm" data-next={i === 0 ? "" : undefined} className={cn(SMALL, "min-w-0 shrink")} title={joins(other) ? t("The same person as {name}", { name: other }) : other} onClick={() => setName(other)}>
                <span className="truncate">{joins(other) ? t("The same person as {name}", { name: other }) : other}</span>
              </Button>
            ))
          ) : !confirmed ? (
            <>
              <Button variant="secondary" size="sm" className={SMALL} aria-label={`${label} ${joins(name) ? t("Yes, the same person") : t("Yes")}`} title={joins(name) ? t("The two people with this name become one.") : undefined} onClick={() => answer(true)}>
                {joins(name) ? t("Yes, the same person") : t("Yes")}
              </Button>
              <Button variant="secondary" size="sm" className={SMALL} aria-label={`${label} ${t("No")}`} onClick={() => answer(false)}>{t("No")}</Button>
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
                <span className={cn("truncate", busy === "voice" && "animate-pulse")} role="status">{busy === "voice" ? t("Listening to the voice…") : t("Remember this voice")}</span>
              </label>
            )
          )}
          {pencil}
        </div>
      </div>
      {error && <p role="alert" className="selectable break-words pb-1 pl-[22px] text-[11px] leading-snug text-rose-300">{error}</p>}
      {same && name && (
        <SavedAs
          same={same}
          name={name}
          joins={same.nameTaken && Boolean(joins(same.name))}
          onThem={() => void itIsThem(same)}
          onSomebodyElse={() => {
            toBox()
            void listen(speaker, true)
          }}
          onCancel={() => {
            toBox()
            onSeen()
          }}
        />
      )}
    </li>
  )
}

/** Certain, a guess, or nobody yet, also for those who see no colours. */
function Mark({ person }: { person: MeetingPerson }) {
  const [style, text] = isNamed(person)
    ? ["bg-emerald-500/20 text-emerald-300", <Check key="is" className="h-2.5 w-2.5" />]
    : person.name || person.offered.length ? ["bg-amber-300/15 text-amber-200", "?"] : ["bg-white/10 text-white/50", person.speaker + 1]
  return <span aria-hidden className={cn("flex h-4 w-4 items-center justify-center rounded-full text-[10px] font-medium tabular-nums", style)}>{text}</span>
}

/** The question whether somebody is the one whose voice is saved under another name. */
function SavedAs({ same, name, joins, onThem, onSomebodyElse, onCancel }: { same: NonNullable<Told["same"]>; name: string; joins: boolean; onThem: () => void; onSomebodyElse: () => void; onCancel: () => void }) {
  const first = useRef<HTMLButtonElement>(null)
  // It comes by itself, and the user can be about to press the box above it.
  const shown = useRef(performance.now())
  const unlessTooSoon = (answer: () => void) => () => !tooSoon(shown.current, undefined, performance.now()) && answer()
  useLayoutEffect(() => {
    const [row, at] = [first.current?.closest("li"), document.activeElement]
    row?.scrollIntoView({ block: "nearest" })
    // It comes after some seconds, and the user can be at something else by then.
    if (at === document.body || row?.contains(at)) first.current?.focus({ preventScroll: true })
  }, [])
  const question = t("This voice is already saved as {name}.", { name: same.name })
  const then = !same.nameTaken
    ? t("If it is the same person, they are saved as {name} from now on.", { name })
    : [t("If it is the same person, they get the name {name} here too.", { name: same.name }), joins && t("The two people with this name become one.")].filter(Boolean).join(" ")
  return (
    <div
      role="alertdialog"
      aria-label={`${question} ${then}`}
      className="mb-1 rounded-md border border-amber-400/25 bg-amber-500/10 p-1.5"
      onKeyDown={(e) => {
        if (e.key !== "Escape") return
        // Not the panel's own Escape, which would hide it.
        e.stopPropagation()
        onCancel()
      }}
    >
      <p className="break-words text-[11px] leading-snug text-amber-100">{question} {then}</p>
      <div className="mt-1 flex flex-wrap justify-end gap-1">
        <Button ref={first} variant="secondary" size="sm" className={SMALL} onClick={unlessTooSoon(onThem)}>{t("The same person")}</Button>
        <Button variant="secondary" size="sm" className={SMALL} onClick={unlessTooSoon(onSomebodyElse)}>{t("Somebody else")}</Button>
        <Button variant="ghost" size="sm" className={SMALL} onClick={onCancel}>{t("Cancel")}</Button>
      </div>
    </div>
  )
}
