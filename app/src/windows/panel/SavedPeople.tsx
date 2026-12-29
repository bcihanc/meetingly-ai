import { useEffect, useLayoutEffect, useRef, useState } from "react"
import { Pencil } from "lucide-react"
import type { SavedPerson } from "@shared/types"
import { getLocale, t } from "@shared/i18n"
import { api } from "@/lib/api"
import { useEvent, useFeatures } from "@/lib/hooks"
import { cleanName } from "@/lib/people"
import { Button } from "@/components/ui/button"
import { AskFirst } from "./AskFirst"
import { guard } from "./meant"
import { SaveName } from "./NameField"
import { SettingRow } from "./SettingRow"

const SMALL = "h-6 shrink-0 px-2 text-[11px]"
/** Where the focus goes when there is nobody left in the list. */
const TOP = "[data-row]"

/** Everybody whose voice is saved, to rename or to forget. */
export function SavedPeople() {
  const tellsApart = useFeatures().includes("people")
  const [people, setPeople] = useState<SavedPerson[] | null>(null)
  // Why they cannot be opened. "Forget all" works then too.
  const [locked, setLocked] = useState<string | null>(null)
  const [open, setOpen] = useState(false)
  const [asking, setAsking] = useState(false)
  // Whose name is being changed, with what is typed, and whose voice is about to go.
  const [renaming, setRenaming] = useState<{ id: string; typed: string } | null>(null)
  const [forgetting, setForgetting] = useState<string | null>(null)
  // At the person that it is about, or at the button for all.
  const [error, setError] = useState<{ id: string | null; text: string } | null>(null)
  const [busy, setBusy] = useState(false)
  const box = useRef<HTMLDivElement>(null)
  const some = Boolean(people?.length)
  // Where voices cannot be told apart, only those that are saved already are worth a row: the user can want them gone.
  const shown = tellsApart || some || locked !== null
  useLayoutEffect(() => (shown ? guard(box.current!) : undefined), [shown])
  // Where the focus goes when the pressed button is gone: to the first of these that is there.
  const goal = useRef<string[] | null>(null)

  const look = () =>
    api.invoke("people:list").then(
      (list) => {
        setPeople([...list].sort((a, b) => a.name.localeCompare(b.name, getLocale())))
        setLocked(null)
      },
      (err: Error) => {
        setPeople(null)
        setLocked(err.message)
      }
    )
  useEffect(() => void look(), [])
  // Not while they are locked: each look at them makes macOS ask the user.
  useEvent("meetings:changed", () => locked === null && void look())
  useLayoutEffect(() => {
    const target = goal.current?.map((what) => box.current?.querySelector<HTMLElement>(what)).find(Boolean)
    goal.current = null
    target?.focus()
  })

  const run = async (id: string | null, action: () => Promise<void>, then: string[]) => {
    setBusy(true)
    setError(null)
    try {
      await action()
      await look()
      setRenaming(null)
      setForgetting(null)
      goal.current = then
    } catch (err) {
      setError({ id, text: (err as Error).message })
    } finally {
      setBusy(false)
      setAsking(false)
    }
  }
  const forget = (person: SavedPerson, i: number) => {
    // A row and no button of it, so that no key does anything there.
    const next = people?.[i + 1] ?? people?.[i - 1]
    void run(person.id, () => api.invoke("people:forget", person.id), [`[data-saved="${next?.id}"]`, TOP])
  }
  const keep = (person: SavedPerson) => {
    goal.current = [`[data-forget="${person.id}"]`]
    setError(null)
    setForgetting(null)
  }
  const rename = (person: SavedPerson, typed: string) => {
    const name = cleanName(typed)
    if (busy) return
    if (!name || name === person.name) return leave(person)
    void run(person.id, () => api.invoke("people:rename", person.id, name), [`[data-rename="${person.id}"]`])
  }
  const leave = (person: SavedPerson) => {
    goal.current = [`[data-rename="${person.id}"]`]
    setError(null)
    setRenaming(null)
  }

  if (!shown) return null
  const count = people?.length ?? 0
  return (
    <div ref={box}>
      <div data-row tabIndex={-1} className="focus:outline-none">
        <SettingRow
          label={t("People I know")}
          hint={some || people === null
            ? t("Meetingly recognises these voices in later meetings. The name stands there with a question mark until you confirm it. During a meeting, the names it recognises go to the AI along with the questions.")
            : t("Nobody yet. Open a meeting, confirm the name of a person and tick “Remember this voice”.")}
          detail={some ? (count === 1 ? t("1 voice is remembered") : t("{n} voices are remembered", { n: count })) : undefined}
        >
          {some && (
            <Button variant="secondary" size="sm" className={SMALL} aria-expanded={open} onClick={() => { setOpen(!open); setAsking(false); setForgetting(null); setError(null) }}>
              {open ? t("Close") : t("Show")}
            </Button>
          )}
        </SettingRow>
      </div>
      {locked && <p role="alert" className="selectable break-words pb-1 text-[11px] leading-snug text-rose-300">{locked}</p>}
      {open && some && (
        <ul className="scroll max-h-[50vh] pb-1">
          {people!.map((person, i) => (
            <li
              key={person.id}
              data-saved={person.id}
              tabIndex={-1}
              aria-label={person.name}
              className="flex min-h-[32px] flex-wrap items-center gap-x-1.5 border-t border-white/[0.06] py-0.5 focus:outline-none focus-visible:ring-1 focus-visible:ring-inset focus-visible:ring-white/50"
              onKeyDown={(e) => {
                if (e.key !== "Escape" || forgetting !== person.id) return
                // Not the panel's own Escape, which would hide it.
                e.stopPropagation()
                keep(person)
              }}
            >
              {renaming?.id === person.id ? (
                <div className="relative min-w-0 flex-1">
                  <input
                    autoFocus
                    type="text"
                    value={renaming.typed}
                    aria-label={t("Another name for {name}", { name: person.name })}
                    autoComplete="off"
                    spellCheck={false}
                    onFocus={(e) => e.target.select()}
                    onChange={(e) => setRenaming({ id: person.id, typed: e.target.value })}
                    onBlur={() => renaming.typed === person.name && setRenaming(null)}
                    onKeyDown={(e) => {
                      if (e.nativeEvent.isComposing) return
                      if (e.key !== "Enter" && e.key !== "Escape") return
                      // Else it also presses the button that gets the focus now.
                      e.preventDefault()
                      if (e.key === "Enter") return rename(person, renaming.typed)
                      // Not the panel's own Escape, which would hide it.
                      e.stopPropagation()
                      leave(person)
                    }}
                    className="h-6 w-full rounded border border-white/[0.12] bg-white/5 pl-2 pr-6 text-[11.5px] text-white focus:border-white/35 focus:outline-none"
                  />
                  {renaming.typed !== person.name && <SaveName title={t("Save")} onSave={() => rename(person, renaming.typed)} />}
                </div>
              ) : (
                <div className="min-w-0 flex-1">
                  <p className="truncate text-[11.5px] leading-tight text-white/85" title={person.name}>{person.name}</p>
                  {/* In one of its lines, so that no row moves. */}
                  {forgetting === person.id
                    ? <p role="alert" className="truncate text-[10.5px] leading-tight text-amber-200">{t("Delete this voice?")}</p>
                    : <p className="truncate text-[10.5px] leading-tight text-white/40">{knownFor(person)}</p>}
                </div>
              )}
              {forgetting === person.id ? (
                <>
                  <Button variant="danger" size="sm" className={SMALL} aria-label={`${t("Delete")}: ${person.name}`} onClick={() => !busy && forget(person, i)}>{t("Delete")}</Button>
                  <Button autoFocus variant="ghost" size="sm" className={SMALL} onClick={() => keep(person)}>{t("Cancel")}</Button>
                </>
              ) : (
                <>
                  {renaming?.id !== person.id && (
                    <Button variant="ghost" size="icon-sm" className="h-6 w-6 shrink-0" data-rename={person.id} title={t("Change the name")} aria-label={`${t("Change the name")}: ${person.name}`} onClick={() => { setError(null); setForgetting(null); setRenaming({ id: person.id, typed: person.name }) }}>
                      <Pencil className="h-3 w-3" />
                    </Button>
                  )}
                  <Button variant="secondary" size="sm" className={SMALL} data-forget={person.id} aria-label={`${t("Forget")}: ${person.name}`} onClick={() => { setError(null); setRenaming(null); setForgetting(person.id) }}>{t("Forget")}</Button>
                </>
              )}
              {error?.id === person.id && <p role="alert" className="selectable w-full break-words pb-1 text-[11px] leading-snug text-rose-300">{error.text}</p>}
            </li>
          ))}
        </ul>
      )}
      {error?.id === null && <p role="alert" className="selectable break-words pb-1 text-[11px] leading-snug text-rose-300">{error.text}</p>}
      {((open && some) || locked) && (
        asking ? (
          <div className="pb-2">
            <AskFirst
              question={[t("All remembered voices will be deleted."), t("The names in old meetings stay."), t("This cannot be undone.")].join(" ")}
              busy={busy}
              onYes={() => void run(null, () => api.invoke("people:forget-all"), [TOP])}
              onNo={() => {
                goal.current = ["[data-all]"]
                setAsking(false)
              }}
            />
          </div>
        ) : (
          <div className="flex items-center gap-2 pb-2">
            <p className="min-w-0 flex-1 text-[10.5px] leading-snug text-white/40">{t("Forgetting deletes the voice. The names in old meetings stay.")}</p>
            <Button variant="secondary" size="sm" className={SMALL} data-all onClick={() => setAsking(true)}>{t("Forget all")}</Button>
          </div>
        )
      )}
    </div>
  )
}

/** "from 3 meetings, since Nov 2, 2026" */
function knownFor({ meetings, since }: SavedPerson): string {
  const date = new Date(since).toLocaleDateString(getLocale(), { year: "numeric", month: "short", day: "numeric" })
  return meetings === 1 ? t("from 1 meeting, since {date}", { date }) : t("from {n} meetings, since {date}", { n: meetings, date })
}
