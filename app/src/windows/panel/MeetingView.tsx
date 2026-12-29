import { Fragment, useEffect, useRef, useState } from "react"
import { ArrowDown, ArrowLeft, Check, Copy, FolderOpen } from "lucide-react"
import type { MeetingLine, MeetingView as Meeting, PracticeFeedback, TranscriptPlace } from "@shared/types"
import { t } from "@shared/i18n"
import { api } from "@/lib/api"
import { formatDate } from "@/lib/format"
import { useEvent, useFeatures, useSettings } from "@/lib/hooks"
import { meetingDuration, reportSections, reportText, transcriptText, type ReportPoint } from "@/lib/meetings"
import { lineOf, placeKey, placeTime, playable, playedLine, playedOf } from "@/lib/player"
import { cn, copyText } from "@/lib/utils"
import { Button } from "@/components/ui/button"
import { AfterMeeting, type AfterMeetings } from "./AfterMeeting"
import { AskBox, Answers, type Asking } from "./AskMeetings"
import { DeleteButton, DeleteChoices, useDeleting } from "./DeleteMeeting"
import { EventOfMeeting } from "./EventOfMeeting"
import { People } from "./People"
import { Player, usePlayer } from "./Player"
import { ReportAgain } from "./ReportAgain"
import { Transcript } from "./Transcript"

/** Where a meeting is opened: at a sentence, or at the top without one, and played from there. */
export interface Place {
  at: TranscriptPlace | null
  play?: boolean
}

/**
 * One stored meeting: its report, then its transcript, and a question field about it. It opens at `place`, or at the
 * top. An answer about this meeting takes the place of the report and the transcript. A practice has its feedback in
 * the report's place; `notice` says why it ended early.
 */
export function MeetingView({ id, place, notice, asking, after, onBack, onDeleted }: {
  id: string
  place: Place
  notice?: string | null
  asking: Asking
  after: AfterMeetings
  onBack: () => void
  /** `stays` is a line for the user when something of it stays. */
  onDeleted: (stays: string | null) => void
}) {
  // `fromAnswer`: a citation led there, so Back goes to the answer and not to the list. Every new object scrolls
  // there again, also to the same sentence.
  const [opened, setOpened] = useState<Place & { fromAnswer: boolean }>({ ...place, fromAnswer: false })
  // The time in the report that led there, as its `data-source`. It is newer than the answer, so Back goes there first.
  const [source, setSource] = useState<string | null>(null)
  const [settings] = useSettings()
  // undefined while loading, null when there is no such meeting.
  const [meeting, setMeeting] = useState<Meeting | null | undefined>(undefined)
  const [loadError, setLoadError] = useState<string | null>(null)
  const [changes, setChanges] = useState(0)
  useEvent("meetings:changed", () => setChanges((n) => n + 1))
  // A reload replaces the data in place, so the scroll position stays.
  useEffect(() => {
    let stale = false
    api.invoke("meetings:get", id).then(
      (next) => {
        if (stale) return
        setMeeting(next)
        setLoadError(null)
      },
      (err: Error) => !stale && setLoadError(err.message)
    )
    return () => {
      stale = true
    }
  }, [id, changes])

  const box = useRef<HTMLDivElement>(null)
  // Whether the line that is heard is kept in view, and where the last scroll of our own ended.
  const follows = useRef(false)
  const scrolledTo = useRef(0)
  /** Scrolls to a line, or to what a selector finds, when it is out of sight or `always`. Null when there is nothing to scroll yet. */
  const bring = (what: number | string, always: boolean) => {
    const el = box.current
    const target = el?.querySelector<HTMLElement>(typeof what === "number" ? `[data-line="${what}"]` : what)
    if (!el || !target || !el.clientHeight) return null
    const [frame, row] = [el.getBoundingClientRect(), target.getBoundingClientRect()]
    if (always || row.top < frame.top || row.bottom > frame.bottom) el.scrollTop += row.top - frame.top - el.clientHeight / 3
    scrolledTo.current = el.scrollTop
    return target
  }

  // The address of a film that could not be played.
  const [broken, setBroken] = useState<string | null>(null)
  const played = meeting ? playedOf(meeting, broken) : null
  const player = usePlayer(played?.src ?? null, played?.picture && meeting?.recording?.sound ? () => setBroken(played.src) : null)
  const heard = meeting && (player.playing || player.time > 0) ? playedLine(meeting.lines, player.time) : null
  const follow = (seconds: number) => {
    follows.current = true
    scrolledTo.current = box.current?.scrollTop ?? 0
    const line = playedLine(meeting?.lines ?? [], seconds)
    if (line !== null) bring(line, false)
  }
  useEffect(() => {
    if (heard !== null && follows.current) bring(heard, false)
  }, [heard])
  const playFrom = ({ from }: Pick<MeetingLine, "from">) => {
    if (from === null || !playable({ from }, player.length)) return
    follow(from / 1000)
    player.playFrom(from / 1000)
  }

  // Undefined when nothing can be played, null as long as nobody knows it.
  const length = played && !player.listening ? player.length : undefined

  const loaded = Boolean(meeting)
  // Looked for in every new version of the meeting: people who are found put its lines together in another way.
  const openedLine = meeting && opened.at ? lineOf(meeting.lines, opened.at) : null
  const wanted = useRef<MeetingLine | undefined>(undefined)
  wanted.current = meeting?.lines.find((line) => line.n === openedLine)
  useEffect(() => {
    const el = box.current
    if (!el || !opened.at) return
    // Once, as soon as the view has a height: the tab may still be hidden when the data arrives.
    const observer = new ResizeObserver(() => {
      const line = wanted.current
      if (line && !bring(line.n, true)) return
      observer.disconnect()
      // From here Enter leads back at once, and Tab goes on.
      if (line && source) el.querySelector<HTMLElement>("[data-back]")?.focus({ preventScroll: true })
      // A line can hold several sentences, and the place is one of them.
      if (opened.play && played && line) playFrom({ from: opened.at?.from ?? line.from })
    })
    observer.observe(el)
    return () => observer.disconnect()
  }, [loaded, opened])

  // Deleting came with the recordings, and the app refuses it where they are not possible.
  const features = useFeatures()
  const canDelete = features.includes("recordings")
  // Names that a meeting has can be mended also while the model is not there. Without it nothing else of this is shown.
  const tellsApart = features.includes("people")
  const canMend = canDelete && meeting && meeting.kind !== "practice" && !meeting.findingPeople && (tellsApart || meeting.people.some((p) => p.name))
  const deleting = useDeleting(meeting, asking.shows(id) || asking.shows(""), onDeleted)
  const conversation = asking.shows(id)
  // An opened line is read first, also when there is an answer.
  const answering = conversation && opened.at === null
  const backToAnswer = conversation && opened.fromAnswer
  /** What is not opened from the report takes the way back to it away. */
  const open = (next: Place, fromAnswer: boolean) => {
    setSource(null)
    setOpened({ ...next, fromAnswer })
  }
  // The line stays marked and the sound goes on, but the page does not follow it any more.
  const backToReport = (source: string) => {
    follows.current = false
    setSource(null)
    // A report that has been written again since can have the place at another point, or nowhere.
    const samePlace = `[data-source$="${source.slice(source.indexOf("@"))}"]`
    const target = bring(`[data-source="${source}"]`, false) ?? bring(samePlace, false) ?? bring("[data-report]", false)
    target?.focus({ preventScroll: true })
  }
  // Without the line there is nothing to come back from.
  const cameFrom = openedLine === null ? null : source
  const [back, backLabel] = cameFrom !== null
    ? [() => backToReport(cameFrom), t("Back to the report")]
    : backToAnswer ? [() => open({ at: null }, false), t("Back to the answer")] : [onBack, t("Back to the list")]
  const host = settings?.privateModel?.destination

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="flex shrink-0 items-start gap-1 border-b border-white/10 p-1.5">
        <Button variant="ghost" size="icon-sm" onClick={back} title={backLabel}>
          <ArrowLeft className="h-3.5 w-3.5" />
        </Button>
        {meeting && (
          <div className="min-w-0 flex-1 pt-0.5">
            <h2 className="selectable truncate text-[12.5px] font-semibold text-white" title={meeting.title}>{meeting.title || t("Untitled meeting")}</h2>
            <p className="text-[10.5px] text-white/40">{formatDate(meeting.startTime)} · {meetingDuration(meeting.duration)}</p>
            {played && <Player player={player} picture={played.picture} lost={played.lost} onMove={follow} />}
            {meeting.recording?.notice && <p className="mt-1 break-words text-[10.5px] leading-snug text-white/50">{meeting.recording.notice}</p>}
            <div className={cn("mt-1 flex flex-wrap gap-1", answering && "hidden")}>
              {(meeting.summary || meeting.feedback) && <CopyButton label={meeting.feedback ? t("Copy feedback") : t("Copy report")} text={() => reportText(meeting)} />}
              {meeting.lines.length > 0 && <CopyButton label={t("Copy transcript")} text={() => transcriptText(meeting)} />}
              {(meeting.recording?.video || meeting.recording?.parts) && (
                <Button variant="outline" size="sm" className="h-6 px-2 text-[11px]" onClick={() => void api.invoke("recordings:reveal", id).then(() => setLoadError(null), (err: Error) => setLoadError(err.message))}>
                  <FolderOpen className="h-3 w-3" />
                  {t("Show in Finder")}
                </Button>
              )}
              {canDelete && <DeleteButton deleting={deleting} />}
            </div>
            {!answering && <DeleteChoices deleting={deleting} />}
          </div>
        )}
      </div>
      {loadError && <p className="px-2.5 py-1 text-[11px] text-rose-300">{loadError}</p>}
      {meeting && opened.at && openedLine === null && <p role="status" className="px-2.5 py-1 text-[11px] text-amber-200">{t("This place is no longer in the transcript.")}</p>}
      {meeting === null && <p className="px-4 py-6 text-center text-[11.5px] text-white/45">{t("This meeting is no longer there.")}</p>}
      {meeting && (
        <div
          ref={box}
          // A scroll that is not our own is the user's, who wants to read somewhere else.
          onScroll={(e) => {
            if (Math.abs(e.currentTarget.scrollTop - scrolledTo.current) > 1) follows.current = false
          }}
          className={cn("scroll selectable min-h-0 flex-1 space-y-3 px-2.5 py-2 text-[12.5px] leading-relaxed", answering && "hidden")}
        >
          {/* A reason that the meeting keeps is shown with the report, not twice. */}
          {notice && notice !== meeting.reportError && <p className="break-words text-[11px] text-amber-200">{notice}</p>}
          {meeting.unfinished && <p className="break-words text-[11px] text-amber-200">{t("Meetingly was closed during this conversation, so its last part may be missing.")}</p>}
          <EventOfMeeting meeting={meeting} />
          {meeting.findingPeople && <p role="status" className="animate-pulse text-white/45">{t("Finding out who spoke…")}</p>}
          {canMend && meeting.people.length > 0 && <People meeting={meeting} player={played ? player : null} remember={tellsApart} onClip={() => (follows.current = false)} />}
          <ReportAgain meeting={meeting} />
          <Report
            meeting={meeting}
            length={length}
            onPlace={(at, source) => {
              setSource(source)
              setOpened(({ fromAnswer }) => ({ at, play: true, fromAnswer }))
            }}
          />
          <AfterMeeting meeting={meeting} after={after} />
          {meeting.lines.length > 0 && (
            <section className="border-t border-white/10 pt-2">
              <h3 className={HEADING}>{t("Transcript")}</h3>
              <Transcript lines={meeting.lines} opened={openedLine} heard={heard} length={length} onPlay={playFrom} source={cameFrom} onBack={backToReport} people={canMend ? meeting.people : null} onGive={(line, to) => api.invoke("meetings:assign", id, line.seg!, line.lastSeg!, to)} />
            </section>
          )}
        </div>
      )}
      {meeting && (
        <>
          <Answers asking={asking} hidden={!answering} onSource={({ place }) => open({ at: place }, true)} />
          <AskBox
            asking={asking}
            scope={id}
            label={t("Ask about this meeting")}
            includePrivate={false}
            disabled={meeting.localOnly && !host}
            onScreen={answering}
            onAsk={() => open({ at: null }, false)}
          >
            {/* Nothing is said about the private model before the settings are here. */}
            {meeting.localOnly && settings && (
              <p className="mt-1 break-words px-1 text-[10.5px] leading-snug text-white/40">
                {host ? t("Answered by your private model ({host}).", { host }) : t("Set a private model first.")}
              </p>
            )}
          </AskBox>
        </>
      )}
    </div>
  )
}

const HEADING = "text-[10.5px] font-medium uppercase tracking-wide text-white/35"

/**
 * The report, or why there is none, with the button that makes it; of a practice the same for its feedback. Only the
 * private model may read a meeting kept on this computer, so that button says where its text goes.
 */
function Report({ meeting, length, onPlace }: {
  meeting: Meeting
  /** Of the sound, as in Transcript: a place that is opened is played, too. */
  length: number | null | undefined
  /** `source` names the time that was clicked: which one it is in this report, "@" and its place. */
  onPlace: (place: TranscriptPlace, source: string) => void
}) {
  const [settings] = useSettings()
  const [asking, setAsking] = useState(false)
  const [error, setError] = useState<string | null>(null)

  const practice = meeting.kind === "practice"
  if (meeting.feedback) return <Feedback feedback={meeting.feedback} />
  if (meeting.summary) {
    const { generatedAt } = meeting.summary
    const sections = reportSections(meeting.summary, meeting)
    return (
      <div className="space-y-2">
        {sections.some(({ list }) => list?.some((point) => point.unsure)) && (
          <p className="break-words text-[11px] leading-snug text-white/45">{t("A time with a question mark: none of the words in the point were found there. Check it before you rely on it.")}</p>
        )}
        {sections.map(({ title, text, list }, section) => (
          <section key={title}>
            {/* The first one is the report's own, for whoever comes back to a report that has changed. */}
            <h3 {...(section === 0 && { "data-report": "", tabIndex: -1 })} className={cn(HEADING, "focus:outline-none focus-visible:ring-1 focus-visible:ring-white/50")}>{title}</h3>
            {list ? (
              <ul className="ml-4 list-disc break-words text-white/90">
                {list.map((point, i) => (
                  <li key={i}>
                    {point.text}
                    <Source id={`${generatedAt}-${section}-${i}`} point={point} lines={meeting.lines} length={length} onPlace={onPlace} />
                  </li>
                ))}
              </ul>
            ) : (
              <p className="text-white/90">{text}</p>
            )}
          </section>
        ))}
      </div>
    )
  }
  if (meeting.status === "processing") return <p className="animate-pulse text-white/45">{practice ? t("Writing the feedback…") : t("Making the report… A local model can take a few minutes.")}</p>
  const host = settings?.privateModel?.destination
  if (meeting.localOnly && !host) {
    // Without settings it is not known yet which button belongs here.
    return settings && (
      <div className="flex flex-wrap items-center gap-2">
        <p className="text-white/45">{practice ? t("Kept on this computer: no feedback.") : t("Kept on this computer: no report.")}</p>
        <Button variant="primary" size="sm" onClick={() => void api.invoke("panel:show", "settings")}>
          {t("Set up a private model")}
        </Button>
      </div>
    )
  }

  const make = async () => {
    setAsking(true)
    setError(null)
    try {
      await api.invoke("meetings:report", meeting.id)
    } catch (err) {
      setError((err as Error).message)
    } finally {
      setAsking(false)
    }
  }
  const failed = meeting.status === "failed"
  const label = practice
    ? meeting.localOnly && host ? t("Write the feedback with {host}", { host }) : t("Write the feedback")
    : meeting.localOnly && host ? t("Make report with {host}", { host }) : failed ? t("Try again") : t("Make report")
  return (
    <div className="flex flex-wrap items-center gap-2">
      {failed && (
        <div className="w-full min-w-0">
          {!practice && <p className="text-white/45">{t("The report was not finished.")}</p>}
          {meeting.reportError && <p className="break-words text-[11px] text-rose-300">{meeting.reportError}</p>}
        </div>
      )}
      <Button variant="primary" size="sm" className="max-w-full" disabled={asking} onClick={() => void make()} title={label}>
        <span className="truncate">{label}</span>
      </Button>
      {error && <p className="min-w-0 flex-1 text-[11px] text-rose-300">{error}</p>}
    </div>
  )
}

/** Where a point of the report was said, or that a promise has no source. None of it is copied along with the text. */
function Source({ id, point, lines, length, onPlace }: {
  id: string
  point: ReportPoint
  lines: MeetingLine[]
  length: number | null | undefined
  onPlace: (place: TranscriptPlace, source: string) => void
}) {
  if (point.unsourced) return <span className="select-none text-[10.5px] text-amber-200/80"> {t("No source found in the transcript")}</span>
  const why = point.unsure ? t("None of the words in this point were found at this place.") : null
  return (
    <span className="select-none">
      {point.places.map((place, i) => {
        const source = `${id}-${i}@${placeKey(place)}`
        const time = placeTime(lines, place)
        const what = length !== undefined && playable(place, length) ? t("Play this place") : t("Show this place in the transcript")
        return (
          <Fragment key={i}>
            {" "}
            <button
              type="button"
              data-source={source}
              onClick={() => onPlace(place, source)}
              title={why ? `${why} ${what}` : what}
              aria-label={[time, what, why].filter(Boolean).join(". ")}
              className={cn(
                "inline-flex min-h-[17px] items-center whitespace-nowrap rounded px-1 text-[10.5px] tabular-nums transition-colors",
                // Also after a click: whoever comes back sees where they were.
                "focus:outline-none focus:ring-1 focus:ring-white/50",
                point.unsure ? "bg-amber-300/15 text-amber-200 hover:bg-amber-300/25" : "bg-white/[0.08] text-sky-200 hover:bg-white/15"
              )}
            >
              {time ?? <ArrowDown className="h-2.5 w-2.5" />}
              {point.unsure && "?"}
            </button>
          </Fragment>
        )
      })}
    </span>
  )
}

/** What the model said about a practice: the points, then every question with what was said and a stronger answer. */
function Feedback({ feedback }: { feedback: PracticeFeedback }) {
  const points = [
    { title: t("What worked"), list: feedback.worked },
    { title: t("What to improve"), list: feedback.improve }
  ].filter((section) => section.list.length)
  return (
    <div className="space-y-2">
      {feedback.shortened && <p className="text-[11px] text-amber-200">{t("Long answers were shortened to fit the model.")}</p>}
      {points.map(({ title, list }) => (
        <section key={title}>
          <h3 className={HEADING}>{title}</h3>
          <ul className="ml-4 list-disc break-words text-white/90">
            {list.map((entry, i) => <li key={i}>{entry}</li>)}
          </ul>
        </section>
      ))}
      {feedback.answers.map((answer, i) => (
        <section key={i} className="space-y-1 break-words border-t border-white/10 pt-2">
          <h3 className="font-medium text-white">{answer.question}</h3>
          <div>
            <h4 className={HEADING}>{t("You said")}</h4>
            <p className={cn("whitespace-pre-wrap", answer.said ? "text-white/70" : "text-white/40")}>{answer.said || t("(no answer)")}</p>
          </div>
          {answer.better && (
            <div>
              <div className="flex items-center justify-between gap-2">
                <h4 className={HEADING}>{t("Stronger")}</h4>
                <CopyButton label={t("Copy")} text={() => answer.better} />
              </div>
              <p className="whitespace-pre-wrap text-white/90">{answer.better}</p>
            </div>
          )}
        </section>
      ))}
    </div>
  )
}

function CopyButton({ label, text }: { label: string; text: () => string }) {
  const [copied, setCopied] = useState(false)
  const copy = async () => {
    if (await copyText(text())) {
      setCopied(true)
      setTimeout(() => setCopied(false), 1200)
    }
  }
  return (
    <Button variant="outline" size="sm" className="h-6 px-2 text-[11px]" onClick={() => void copy()}>
      {copied ? <Check className="h-3 w-3 text-emerald-300" /> : <Copy className="h-3 w-3" />}
      {label}
    </Button>
  )
}
