import { useEffect, useId, useRef, useState } from "react"
import { Check } from "lucide-react"
import type { MeetingPerson } from "@shared/types"
import { t } from "@shared/i18n"
import { api } from "@/lib/api"
import { useNotices } from "@/lib/hooks"
import { becomesOneWith, cleanName, nameOffers, personLabel, whereIs, type OfferGroup } from "@/lib/people"
import { cn } from "@/lib/utils"
import { Popover } from "./Popover"

/** The names that the app knows, for the suggestions. `load` is called whenever a field is opened, because they change. */
export function useKnownNames() {
  const [saved, setSaved] = useState<string[]>([])
  const [earlier, setEarlier] = useState<string[]>([])
  const locked = Boolean(useNotices().voices)
  const load = () => {
    void api.invoke("people:names").then(setEarlier).catch(() => {})
    // Asking for voices that cannot be opened makes macOS ask the user each time.
    if (!locked) void api.invoke("people:list").then((people) => setSaved(people.map((p) => p.name))).catch(() => setSaved([]))
  }
  return { saved, earlier, load }
}

const groupName = (group: OfferGroup) =>
  ({ guests: t("Invited to this meeting"), saved: t("People I know"), earlier: t("From earlier meetings"), same: t("The same person as") })[group]

/**
 * The name of somebody on the other side. The suggestions come when the user types, clicks into it or presses an arrow key, and
 * not with the focus, which the page gives too: they lie over the rows below. Enter takes what is typed, or the suggestion that
 * the arrow keys have chosen. Escape leaves the name as it was. `refused` is what the user has just said they are not called.
 * `onLeave` is there for a field that can be closed: `byKey` when the user has left it so, and not by going somewhere else.
 */
export function NameField({ person, view, known, refused, onName, onLeave }: {
  person: MeetingPerson
  view: { people: MeetingPerson[]; guests?: string[] }
  known: ReturnType<typeof useKnownNames>
  refused?: string
  onName: (name: string) => void
  onLeave?: (byKey: boolean) => void
}) {
  const { speaker } = person
  const before = person.name ?? ""
  // The field with its button: a press there does not close the list.
  const box = useRef<HTMLDivElement>(null)
  const input = useRef<HTMLInputElement>(null)
  const list = useRef<HTMLDivElement>(null)
  const id = useId()
  const [typed, setTyped] = useState(before)
  const [open, setOpen] = useState(false)
  // The suggestion that the keys are at. None is what is typed.
  const [at, setAt] = useState<string | null>(null)
  // Names that arrive meanwhile wait: they could push it out of the first ones.
  const shown = useRef(known)
  if (at === null) shown.current = known

  useEffect(() => {
    if (!onLeave) return
    input.current?.focus()
    input.current?.select()
  }, [])
  useEffect(() => {
    list.current?.querySelector("[aria-selected=true]")?.scrollIntoView({ block: "nearest" })
  }, [at])

  const isTyped = typed !== before
  const own = isTyped ? cleanName(typed) : ""
  const groups = nameOffers(view, shown.current.saved, shown.current.earlier, speaker, isTyped ? typed : "", refused)
  const joins = becomesOneWith(view.people, speaker, own)
  const names = groups.flatMap((group) => group.names)
  const choices = own ? [own, ...names] : names
  const kept = at === null ? -1 : whereIs(names, at)
  const chosen = kept >= 0 ? kept + (choices.length - names.length) : own ? 0 : null

  const take = (name: string) => {
    setOpen(false)
    setAt(null)
    // Nothing typed where there was no name, or the name as it was.
    if (name === before && (person.confirmed || !name)) return onLeave?.(true)
    onName(name)
  }
  /** Takes what is typed. That it makes two people one is said in the list, so that comes first. */
  const save = () => {
    if (!joins || open) return take(cleanName(typed))
    input.current?.focus()
    setOpen(true)
  }
  const key = (e: React.KeyboardEvent) => {
    if (e.nativeEvent.isComposing) return
    if (e.key === "Enter") {
      e.preventDefault()
      if (open && chosen !== null) take(choices[chosen])
      else save()
    } else if (e.key === "Escape") {
      if (!open && !isTyped && !onLeave) return
      // Not the panel's own Escape, which would hide it.
      e.stopPropagation()
      setTyped(before)
      setOpen(false)
      setAt(null)
      onLeave?.(true)
    } else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault()
      if (!open) return setOpen(true)
      if (!choices.length) return
      const step = e.key === "ArrowDown" ? 1 : -1
      const next = chosen === null ? (step > 0 ? 0 : choices.length - 1) : (chosen + step + choices.length) % choices.length
      setAt(own && next === 0 ? null : choices[next])
    }
  }

  const option = (name: string, i: number, text: React.ReactNode) => (
    <div
      key={i}
      id={`${id}-${i}`}
      role="option"
      aria-selected={i === chosen}
      onClick={() => take(name)}
      className={cn("mx-1 flex cursor-pointer items-baseline gap-2 rounded px-1.5 py-1 hover:bg-white/10", i === chosen && "bg-white/15")}
    >
      {text}
    </div>
  )
  const oneOfTwo = <span className="shrink-0 text-[10.5px] text-amber-200">{t("the two become one")}</span>
  let next = own ? 1 : 0
  return (
    <div ref={box} className="relative">
      <input
        ref={input}
        data-next
        type="text"
        role="combobox"
        aria-expanded={open && choices.length > 0}
        aria-controls={id}
        aria-autocomplete="list"
        aria-activedescendant={open && chosen !== null ? `${id}-${chosen}` : undefined}
        aria-label={t("Name for {person}", { person: personLabel(person, view.people) })}
        placeholder={t("Enter the name")}
        autoComplete="off"
        spellCheck={false}
        value={typed}
        onFocus={known.load}
        onClick={() => setOpen(true)}
        onBlur={() => {
          setOpen(false)
          setAt(null)
          if (!isTyped) onLeave?.(false)
        }}
        onChange={(e) => {
          setTyped(e.target.value)
          setOpen(true)
          setAt(null)
        }}
        onKeyDown={key}
        className={cn("block h-6 w-full min-w-0 rounded border border-white/[0.12] bg-white/5 pl-2 text-[11.5px] text-white placeholder:text-white/35 focus:border-white/35 focus:outline-none", isTyped ? "pr-6" : "pr-2")}
      />
      {/* What is typed is not saved until the user says so, which also shows here. */}
      {isTyped && (
        <SaveName title={joins ? `${t("Save")}. ${t("The two people with this name become one.")}` : t("Save")} onSave={save} />
      )}
      {open && choices.length > 0 && (
        <Popover anchor={box} onClose={() => setOpen(false)} id={id} role="listbox" aria-label={t("Names")} onMouseDown={(e) => e.preventDefault()}>
          <div ref={list}>
            {own &&
              option(own, 0, joins
                ? <><span className="min-w-0 flex-1 truncate">{t("The same person as {name}", { name: joins.name! })}</span>{oneOfTwo}</>
                : <span className="truncate">{t("Use “{name}”", { name: own })}</span>)}
            {groups.map(({ group, names, more }) => (
              <div key={group} role="group" aria-label={groupName(group)}>
                <div className="px-2.5 pb-0.5 pt-1.5 text-[10.5px] text-white/40">{groupName(group)}</div>
                {names.map((name) => option(name, next++, <><span className="min-w-0 flex-1 truncate" title={name}>{name}</span>{group === "same" && oneOfTwo}</>))}
                {more > 0 && <div className="px-2.5 py-0.5 text-[10.5px] text-white/40">{t("{n} more: type to find them", { n: more })}</div>}
              </div>
            ))}
          </div>
        </Popover>
      )}
    </div>
  )
}

/** At the end of a field: what is typed there is not saved yet. */
export function SaveName({ title, onSave }: { title: string; onSave: () => void }) {
  return (
    <button
      type="button"
      title={title}
      aria-label={title}
      onMouseDown={(e) => e.preventDefault()}
      onClick={onSave}
      className="absolute right-0.5 top-0.5 flex h-5 w-5 items-center justify-center rounded text-white/70 hover:bg-white/10 hover:text-white focus:outline-none focus-visible:ring-1 focus-visible:ring-white/50"
    >
      <Check className="h-3 w-3" />
    </button>
  )
}
