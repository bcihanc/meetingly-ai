import { memo, useRef } from "react"
import { ArrowUp } from "lucide-react"
import { t } from "@shared/i18n"
import type { MeetingLine } from "@shared/types"
import { Button } from "@/components/ui/button"
import { isYou, lineSpeaker } from "@/lib/meetings"
import { playable } from "@/lib/player"
import { cn } from "@/lib/utils"

/** The first click of a double click must not play: it selects a word. In ms. */
const SECOND_CLICK = 250

const selecting = () => getSelection()?.isCollapsed === false

/**
 * The lines of an opened meeting. A click on one plays from there, Enter does too, and the arrow keys go from line to
 * line. `length` is that of the sound in seconds, null while nobody knows it, and undefined when nothing can be played:
 * then the lines are only text. Memoized: the place in the sound changes several times a second.
 */
export const Transcript = memo(
  function Transcript({ lines, opened, heard, length, onPlay, source, onBack }: {
    lines: MeetingLine[]
    /** The line that the meeting was opened at, and the one that is heard now, by their `n`. */
    opened: number | null
    heard: number | null
    length: number | null | undefined
    onPlay: (line: MeetingLine) => void
    /** The time in the report that led to the opened line, which then has the way back to it. */
    source: string | null
    onBack: (source: string) => void
  }) {
    const waiting = useRef(0)
    const plays = (line: MeetingLine) => length !== undefined && playable(line, length)
    // One stop for the Tab key, so that the question field under the transcript is not hundreds of lines away.
    const stop = lines.find((line) => plays(line) && line.n === (heard ?? opened)) ?? lines.find(plays)

    const click = (e: React.MouseEvent, line: MeetingLine) => {
      clearTimeout(waiting.current)
      if (e.detail === 1 && !selecting()) waiting.current = window.setTimeout(() => !selecting() && onPlay(line), SECOND_CLICK)
    }
    const key = (e: React.KeyboardEvent<HTMLElement>, line: MeetingLine) => {
      if (e.key === "Enter") return onPlay(line)
      const step = { ArrowDown: 1, ArrowUp: -1 }[e.key]
      if (!step) return
      e.preventDefault()
      const others = lines.filter(plays)
      const next = others[others.indexOf(line) + step]
      e.currentTarget.parentElement?.querySelector<HTMLElement>(`[data-line="${next?.n}"]`)?.focus()
    }

    return lines.flatMap((line, i) => [
      <div
        key={line.n}
        data-line={line.n}
        aria-current={line.n === heard || undefined}
        className={cn(
          "rounded px-1 py-0.5 focus:outline-none focus-visible:ring-1 focus-visible:ring-inset focus-visible:ring-white/50",
          plays(line) && "cursor-pointer hover:bg-white/[0.07]",
          line.n === opened && "bg-amber-300/15 ring-1 ring-inset ring-amber-300/40",
          line.n === heard && "bg-sky-400/20 hover:bg-sky-400/20"
        )}
        {...(plays(line) && { tabIndex: line === stop ? 0 : -1, onClick: (e) => click(e, line), onKeyDown: (e) => key(e, line) })}
      >
        {/* Two voices can have the same name as long as one of them is a guess. */}
        {line.label && (line.label !== lines[i - 1]?.label || line.speaker !== lines[i - 1]?.speaker) && (
          <span className={cn("mt-1 block text-[10.5px] font-medium", isYou(line) ? "text-sky-300/70" : "text-white/40")}>{lineSpeaker(line)}</span>
        )}
        <p className="break-words text-white/80">{line.text}</p>
      </div>,
      // Not inside something of its line: it keeps the focus when that line gets another number.
      source !== null && line.n === opened && (
        <Button key="back" data-back variant="outline" size="sm" className="my-1 h-6 select-none px-2 text-[11px]" onClick={() => onBack(source)}>
          <ArrowUp className="h-3 w-3" />
          {t("Back to the report")}
        </Button>
      )
    ])
  },
  // `onPlay` and `onBack` are others at every render, and do the same.
  (a, b) => a.lines === b.lines && a.opened === b.opened && a.heard === b.heard && a.length === b.length && a.source === b.source
)
