import { memo, useLayoutEffect, useRef, useState } from "react"
import { ArrowUp, UserPen } from "lucide-react"
import { t } from "@shared/i18n"
import type { MeetingLine, MeetingPerson, TranscriptPlace } from "@shared/types"
import { Button } from "@/components/ui/button"
import { isYou, lineSpeaker } from "@/lib/meetings"
import { canBeGiven } from "@/lib/people"
import { lineOf, playable } from "@/lib/player"
import { cn } from "@/lib/utils"
import { WhoSaidThis } from "./WhoSaidThis"

/** The first click of a double click must not play: it selects a word. In ms. */
const SECOND_CLICK = 250

const selecting = () => getSelection()?.isCollapsed === false

/**
 * The lines of an opened meeting. A click on one plays from there, Enter does too, and the arrow keys go from line to
 * line. `length` is that of the sound in seconds, null while nobody knows it, and undefined when nothing can be played:
 * then the lines are only text. With `people` a line of the other side has a button that gives it to somebody else.
 * Memoized: the place in the sound changes several times a second.
 */
export const Transcript = memo(
  function Transcript({ lines, opened, heard, length, onPlay, source, onBack, people, onGive }: {
    lines: MeetingLine[]
    /** The line that the meeting was opened at, and the one that is heard now, by their `n`. */
    opened: number | null
    heard: number | null
    length: number | null | undefined
    onPlay: (line: MeetingLine) => void
    /** The time in the report that led to the opened line, which then has the way back to it. */
    source: string | null
    onBack: (source: string) => void
    /** Who can have said a line. Null when nobody can be told apart here. */
    people: MeetingPerson[] | null
    onGive: (line: MeetingLine, to: number | "new") => Promise<void>
  }) {
    const waiting = useRef(0)
    const plays = (line: MeetingLine) => length !== undefined && playable(line, length)
    const gives = (line: MeetingLine) => people !== null && canBeGiven(line, people)
    // The line that the keys are at, and the one whose menu is open, by their `n`.
    const [at, setAt] = useState<number | null>(null)
    const [asked, setAsked] = useState<number | null>(null)
    // One stop for the Tab key and its button, so that the question field under the transcript is not hundreds of lines away.
    const reached = (line: MeetingLine) => plays(line) || gives(line)
    const stop = [at, heard ?? opened].map((n) => lines.find((line) => line.n === n && reached(line))).find(Boolean) ?? lines.find(reached)

    const button = useRef<HTMLButtonElement>(null)
    const buttonOf = (n: number | null) => document.querySelector<HTMLElement>(`[data-line="${n}"] [data-who]`)
    // The sentence that went to somebody, and where it was on the screen. Its line can have another number then, and the user
    // goes on there.
    const given = useRef<{ place: TranscriptPlace; top: number } | null>(null)
    useLayoutEffect(() => {
      const now = given.current
      given.current = null
      if (!now) return
      setAsked(null)
      const next = buttonOf(lineOf(lines, now.place))
      // A new person has made the list above longer. A web view that holds what is read in its place by itself does not always do
      // it, and leaves it to the page that has done it.
      if (next) next.closest(".scroll")!.scrollTop += next.getBoundingClientRect().top - now.top
      const focused = document.activeElement
      if (!focused || focused === document.body || focused.closest("[data-who], [role=menu]")) next?.focus({ preventScroll: true })
    }, [lines])
    const close = (back: boolean) => {
      if (back) button.current?.focus({ preventScroll: true })
      setAsked(null)
    }

    const click = (e: React.MouseEvent, line: MeetingLine) => {
      clearTimeout(waiting.current)
      if (e.detail === 1 && !selecting()) waiting.current = window.setTimeout(() => !selecting() && onPlay(line), SECOND_CLICK)
    }
    const key = (e: React.KeyboardEvent<HTMLElement>, line: MeetingLine) => {
      const onButton = e.target !== e.currentTarget
      if (e.key === "Enter" && !onButton) return onPlay(line)
      const step = { ArrowDown: 1, ArrowUp: -1 }[e.key]
      if (!step) return
      e.preventDefault()
      const others = lines.filter(onButton ? gives : plays)
      const next = others[others.indexOf(line) + step]
      if (!next) return
      if (onButton) buttonOf(next.n)?.focus()
      else e.currentTarget.parentElement?.querySelector<HTMLElement>(`[data-line="${next.n}"]`)?.focus()
    }

    const menu = lines.find((line) => line.n === asked && gives(line))
    // It does not come back by itself, for example when the people have been found again.
    useLayoutEffect(() => {
      if (asked !== null && !menu) setAsked(null)
    })
    return lines.flatMap((line, i) => [
      <div
        key={line.n}
        data-line={line.n}
        aria-current={line.n === heard || undefined}
        className={cn(
          "group/line relative rounded px-1 py-0.5 focus:outline-none focus-visible:ring-1 focus-visible:ring-inset focus-visible:ring-white/50",
          // Room for the button on every line, so that all of them are equally wide.
          people && "pr-6",
          plays(line) && "cursor-pointer hover:bg-white/[0.07]",
          line.n === opened && "bg-amber-300/15 ring-1 ring-inset ring-amber-300/40",
          line.n === heard && "bg-sky-400/20 hover:bg-sky-400/20"
        )}
        onFocus={() => setAt(line.n)}
        onBlur={(e) => !e.currentTarget.parentElement?.contains(e.relatedTarget) && setAt(null)}
        onKeyDown={(e) => reached(line) && key(e, line)}
        {...(plays(line) && { tabIndex: line === stop ? 0 : -1, onClick: (e) => click(e, line) })}
      >
        {/* Two voices can have the same name as long as one of them is a guess. */}
        {line.label && (line.label !== lines[i - 1]?.label || line.speaker !== lines[i - 1]?.speaker) && (
          <span className={cn("mt-1 block text-[10.5px] font-medium", isYou(line) ? "text-sky-300/70" : "text-white/40")}>{lineSpeaker(line)}</span>
        )}
        <p className="break-words text-white/80">{line.text}</p>
        {gives(line) && (
          <button
            ref={line.n === asked ? button : undefined}
            type="button"
            data-who
            tabIndex={line === stop ? 0 : -1}
            title={t("Who said this?")}
            aria-label={t("Who said this?")}
            aria-haspopup="menu"
            aria-expanded={line.n === asked}
            onClick={(e) => {
              e.stopPropagation()
              // The second half of a double click would close it again.
              if (e.detail < 2) setAsked(line.n === asked ? null : line.n)
            }}
            className={cn(
              "absolute right-0.5 top-0.5 flex h-5 w-5 items-center justify-center rounded text-white/60 opacity-0 hover:bg-white/15 hover:text-white focus:opacity-100 focus:outline-none focus-visible:ring-1 focus-visible:ring-white/50 group-hover/line:opacity-100",
              line.n === asked && "bg-white/15 text-white opacity-100"
            )}
          >
            <UserPen className="h-3 w-3" />
          </button>
        )}
      </div>,
      // Not inside something of its line: it keeps the focus when that line gets another number.
      source !== null && line.n === opened && (
        <Button key="back" data-back variant="outline" size="sm" className="my-1 h-6 select-none px-2 text-[11px]" onClick={() => onBack(source)}>
          <ArrowUp className="h-3 w-3" />
          {t("Back to the report")}
        </Button>
      ),
      // Beside its line and not in it: a press in the menu is none on the line.
      line === menu && people && (
        <WhoSaidThis
          key="who"
          anchor={button}
          line={line}
          people={people}
          onClose={close}
          onGive={async (to) => {
            // Set before the answer, because the new lines can be here first.
            given.current = { place: { n: line.n, seg: line.seg, from: line.from, you: false }, top: button.current?.getBoundingClientRect().top ?? 0 }
            try {
              await onGive(line, to)
              if (given.current) close(true)
            } catch (err) {
              given.current = null
              throw err
            }
          }}
        />
      )
    ])
  },
  // `onPlay`, `onBack` and `onGive` are others at every render, and do the same.
  (a, b) => a.lines === b.lines && a.opened === b.opened && a.heard === b.heard && a.length === b.length && a.source === b.source && a.people === b.people
)
