import { useEffect, useRef, useState } from "react"
import { ArrowLeft, Check, Copy } from "lucide-react"
import type { MeetingView as Meeting, PracticeFeedback } from "@shared/types"
import { t } from "@shared/i18n"
import { api } from "@/lib/api"
import { formatDate } from "@/lib/format"
import { useEvent, useSettings } from "@/lib/hooks"
import { meetingDuration, reportSections, reportText, speakerText, transcriptText } from "@/lib/meetings"
import { cn, copyText } from "@/lib/utils"
import { Button } from "@/components/ui/button"
import { AskBox, Answers, type Asking } from "./AskMeetings"

/**
 * One stored meeting: its report, then its transcript, and a question field about it. It opens at transcript line
 * `line`, or at the top. An answer about this meeting takes the place of the report and the transcript. A practice has
 * its feedback in the report's place; `notice` says why it ended early.
 */
export function MeetingView({ id, line, notice, asking, onBack }: {
  id: string
  line: number | null
  notice?: string | null
  asking: Asking
  onBack: () => void
}) {
  // `fromAnswer`: a citation led to the line, so Back goes to the answer and not to the list.
  const [at, setAt] = useState({ line, fromAnswer: false })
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
  const loaded = Boolean(meeting)
  useEffect(() => {
    const el = box.current
    if (!el || at.line === null) return
    // Once, as soon as the view has a height: the tab may still be hidden when the data arrives.
    const observer = new ResizeObserver(() => {
      const target = el.querySelector(`[data-line="${at.line}"]`)
      if (!target || !el.clientHeight) return
      el.scrollTop += target.getBoundingClientRect().top - el.getBoundingClientRect().top - el.clientHeight / 3
      observer.disconnect()
    })
    observer.observe(el)
    return () => observer.disconnect()
  }, [loaded, at.line])

  const conversation = asking.shows(id)
  // An opened line is read first, also when there is an answer.
  const answering = conversation && at.line === null
  const backToAnswer = conversation && at.fromAnswer
  const back = backToAnswer ? () => setAt({ line: null, fromAnswer: false }) : onBack
  const host = settings?.privateModel?.destination

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="flex shrink-0 items-start gap-1 border-b border-white/10 p-1.5">
        <Button variant="ghost" size="icon-sm" onClick={back} title={backToAnswer ? t("Back to the answer") : t("Back to the list")}>
          <ArrowLeft className="h-3.5 w-3.5" />
        </Button>
        {meeting && (
          <div className="min-w-0 flex-1 pt-0.5">
            <h2 className="selectable truncate text-[12.5px] font-semibold text-white" title={meeting.title}>{meeting.title || t("Untitled meeting")}</h2>
            <p className="text-[10.5px] text-white/40">{formatDate(meeting.startTime)} · {meetingDuration(meeting.duration)}</p>
            <div className={cn("mt-1 flex flex-wrap gap-1", answering && "hidden")}>
              {(meeting.summary || meeting.feedback) && <CopyButton label={meeting.feedback ? t("Copy feedback") : t("Copy report")} text={() => reportText(meeting)} />}
              {meeting.lines.length > 0 && <CopyButton label={t("Copy transcript")} text={() => transcriptText(meeting)} />}
            </div>
          </div>
        )}
      </div>
      {loadError && <p className="px-2.5 py-1 text-[11px] text-rose-300">{loadError}</p>}
      {meeting === null && <p className="px-4 py-6 text-center text-[11.5px] text-white/45">{t("This meeting is no longer there.")}</p>}
      {meeting && (
        <div ref={box} className={cn("scroll selectable min-h-0 flex-1 space-y-3 px-2.5 py-2 text-[12.5px] leading-relaxed", answering && "hidden")}>
          {/* A reason that the meeting keeps is shown with the report, not twice. */}
          {notice && notice !== meeting.reportError && <p className="break-words text-[11px] text-amber-200">{notice}</p>}
          {meeting.unfinished && <p className="break-words text-[11px] text-amber-200">{t("Meetingly was closed during this conversation, so its last part may be missing.")}</p>}
          <Report meeting={meeting} />
          {meeting.lines.length > 0 && (
            <section className="border-t border-white/10 pt-2">
              <h3 className={HEADING}>{t("Transcript")}</h3>
              {meeting.lines.map((l, i) => (
                <div key={l.n} data-line={l.n} className={cn("rounded px-1 py-0.5", l.n === at.line && "bg-amber-300/15 ring-1 ring-inset ring-amber-300/40")}>
                  {l.label && l.label !== meeting.lines[i - 1]?.label && (
                    <span className={cn("mt-1 block text-[10.5px] font-medium", l.label === "You" ? "text-sky-300/70" : "text-white/40")}>{speakerText(l.label)}</span>
                  )}
                  <p className="break-words text-white/80">{l.text}</p>
                </div>
              ))}
            </section>
          )}
        </div>
      )}
      {meeting && (
        <>
          <Answers asking={asking} hidden={!answering} onSource={(source) => setAt({ line: source.line, fromAnswer: true })} />
          <AskBox
            asking={asking}
            scope={id}
            label={t("Ask about this meeting")}
            includePrivate={false}
            disabled={meeting.localOnly && !host}
            onScreen={answering}
            onAsk={() => setAt({ line: null, fromAnswer: false })}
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
function Report({ meeting }: { meeting: Meeting }) {
  const [settings] = useSettings()
  const [asking, setAsking] = useState(false)
  const [error, setError] = useState<string | null>(null)

  const practice = meeting.kind === "practice"
  if (meeting.feedback) return <Feedback feedback={meeting.feedback} />
  if (meeting.summary) {
    return (
      <div className="space-y-2">
        {reportSections(meeting.summary).map(({ title, text, list }) => (
          <section key={title}>
            <h3 className={HEADING}>{title}</h3>
            {list ? (
              <ul className="ml-4 list-disc text-white/90">
                {list.map((entry, i) => <li key={i}>{entry}</li>)}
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
