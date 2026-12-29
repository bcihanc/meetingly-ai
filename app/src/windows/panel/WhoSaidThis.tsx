import { useLayoutEffect, useRef, useState, type RefObject } from "react"
import { Check } from "lucide-react"
import type { MeetingLine, MeetingPerson } from "@shared/types"
import { t } from "@shared/i18n"
import { personLabel } from "@/lib/people"
import { cn } from "@/lib/utils"
import { Popover } from "./Popover"

/**
 * The menu of a line of the other side: it goes to somebody of the meeting, or to somebody else, who then is a new person.
 * `onClose` says whether the focus goes back to the line.
 */
export function WhoSaidThis({ anchor, line, people, onGive, onClose }: {
  anchor: RefObject<HTMLElement | null>
  line: MeetingLine
  people: MeetingPerson[]
  onGive: (to: number | "new") => Promise<void>
  onClose: (back: boolean) => void
}) {
  const box = useRef<HTMLDivElement>(null)
  const [error, setError] = useState<string | null>(null)
  const items = () => [...(box.current?.querySelectorAll<HTMLElement>("[role^=menuitem]") ?? [])]
  useLayoutEffect(() => {
    const all = items()
    ;(all.find((item) => item.getAttribute("aria-checked") === "true") ?? all[0])?.focus({ preventScroll: true })
  }, [])

  const give = async (to: number | "new") => {
    if (to === line.speaker) return onClose(true)
    setError(null)
    try {
      await onGive(to)
    } catch (err) {
      setError((err as Error).message)
    }
  }
  const key = (e: React.KeyboardEvent) => {
    // Neither the line under it nor the panel hears these.
    e.stopPropagation()
    if (e.key === "Escape" || e.key === "Tab") {
      e.preventDefault()
      return onClose(true)
    }
    const all = items()
    const at = all.indexOf(document.activeElement as HTMLElement)
    const next = { ArrowDown: (at + 1) % all.length, ArrowUp: (at - 1 + all.length) % all.length, Home: 0, End: all.length - 1 }[e.key]
    if (next === undefined) return
    e.preventDefault()
    all[next].focus()
  }
  const item = (to: number | "new", text: string) => (
    <button
      key={to}
      type="button"
      role={to === "new" ? "menuitem" : "menuitemradio"}
      aria-checked={to === "new" ? undefined : to === line.speaker}
      onClick={() => void give(to)}
      className={cn("flex w-full items-center gap-1.5 rounded px-1.5 py-1 text-left hover:bg-white/10 focus:bg-white/15 focus:outline-none", to === "new" && "text-white/70")}
    >
      <Check className={cn("h-3 w-3 shrink-0 text-emerald-300", to !== line.speaker && "invisible")} />
      <span className="min-w-0 truncate" title={text}>{text}</span>
    </button>
  )
  return (
    <Popover anchor={anchor} onClose={() => onClose(false)} role="menu" aria-label={t("Who said this?")} onKeyDown={key}>
      <div ref={box} className="min-w-[160px] px-1">
        <p className="px-1.5 pb-0.5 text-[10.5px] text-white/40">{t("Who said this?")}</p>
        {people.map((person) => item(person.speaker, personLabel(person, people)))}
        {/* Always in sight, also under ten people. */}
        <div className="sticky -bottom-1 bg-[#141416] pb-1">
          {item("new", t("Somebody else"))}
          {error && <p role="alert" className="selectable max-w-[240px] break-words px-1.5 pt-1 text-[11px] leading-snug text-rose-300">{error}</p>}
        </div>
      </div>
    </Popover>
  )
}
