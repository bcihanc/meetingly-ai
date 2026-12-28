import { useEffect, useLayoutEffect, useRef, useState } from "react"
import { ArrowLeft, Mic } from "lucide-react"
import type { PracticeState, SettingsView } from "@shared/types"
import { t } from "@shared/i18n"
import { api } from "@/lib/api"
import { listAudioInputs } from "@/lib/audio"
import { useEvent, useSessionState } from "@/lib/hooks"
import { deafMicrophone, practiceArrival, practiceControls, practiceModel } from "@/lib/meetings"
import { Button } from "@/components/ui/button"
import { Input, Select, Toggle } from "@/components/ui/fields"

const IDLE: PracticeState = { phase: "idle", n: 0, total: 0, question: "", voice: true, meetingId: null, error: null }
const BLANK = { who: "", topic: "", questions: 5, useDocuments: true }

/**
 * The running practice and the form that starts one. The Meetings tab holds this, and the tab is always mounted, so
 * the typed values stay while the app runs. `onDone` opens the stored practice, `notice` says why it ended early.
 */
export function usePractice(onDone: (meetingId: string, notice: string | null) => void) {
  const [state, setState] = useState(IDLE)
  const [formOpen, setFormOpen] = useState(false)
  const [input, setInput] = useState(BLANK)
  const [starting, setStarting] = useState(false)
  const [error, setError] = useState<string | null>(null)
  // The phase of the newest event; null until one came or the state was read.
  const phase = useRef<PracticeState["phase"] | null>(null)
  // The user has pressed Cancel or "End now": the start that then fails has nothing to tell.
  const left = useRef(false)

  useEvent("practice:state", (next) => {
    const arrival = practiceArrival(phase.current ?? "idle", next)
    phase.current = next.phase
    setState(next)
    if (!arrival) return
    if ("open" in arrival) {
      setFormOpen(false)
      onDone(arrival.open, arrival.notice)
    } else {
      setError(arrival.error)
      setFormOpen(true)
    }
  })
  useEffect(() => {
    void api.invoke("practice:state").then(
      (now) => {
        // An event that came meanwhile is newer.
        if (phase.current !== null) return
        phase.current = now.phase
        setState(now)
      },
      () => {}
    )
  }, [])

  const running = state.phase !== "idle"
  return {
    state,
    running,
    /** Whether the practice takes the list's place. */
    shown: running || formOpen,
    input,
    starting,
    error,
    open: () => {
      setError(null)
      setFormOpen(true)
    },
    back: () => setFormOpen(false),
    edit: (patch: Partial<typeof BLANK>) => {
      setError(null)
      setInput((now) => ({ ...now, ...patch }))
    },
    start: async () => {
      left.current = false
      setStarting(true)
      setError(null)
      try {
        await api.invoke("practice:start", input)
        // A practice that ended before this answer came has opened the form again, to say why.
        if (phase.current !== "idle") setFormOpen(false)
      } catch (err) {
        if (!left.current) setError((err as Error).message)
      } finally {
        setStarting(false)
      }
    },
    next: () => void api.invoke("practice:next"),
    finish: () => {
      left.current = true
      void api.invoke("practice:finish")
    },
    cancel: () => {
      left.current = true
      setFormOpen(false)
      void api.invoke("practice:cancel")
    }
  }
}

type Practice = ReturnType<typeof usePractice>

export function PracticeView({ practice, settings }: { practice: Practice; settings: SettingsView | null }) {
  if (practice.running) return <Running practice={practice} />
  return <Form practice={practice} settings={settings} />
}

function Form({ practice, settings }: { practice: Practice; settings: SettingsView | null }) {
  const { input, edit } = practice
  const model = settings && practiceModel(settings)
  const filled = input.who.trim() !== "" && input.topic.trim() !== ""
  const [devices, setDevices] = useState<Awaited<ReturnType<typeof listAudioInputs>>>([])
  useEffect(() => {
    void listAudioInputs().then(setDevices, () => {})
  }, [settings?.audioDeviceId])
  const ready = filled && model !== null && !model.missing && !practice.starting

  return (
    <form
      className="scroll min-h-0 flex-1 space-y-2 px-2.5 py-2"
      onSubmit={(e) => {
        e.preventDefault()
        if (ready) void practice.start()
      }}
    >
      <div className="flex items-center gap-1">
        <Button variant="ghost" size="icon-sm" onClick={practice.back} title={t("Back to the list")}>
          <ArrowLeft className="h-3.5 w-3.5" />
        </Button>
        <h2 className="text-[12.5px] font-semibold text-white">{t("Practice")}</h2>
      </div>
      <p className="text-[11px] leading-snug text-white/45">{t("The app reads the questions aloud, and you answer aloud. At the end you get feedback.")}</p>
      <label className="block">
        <span className={LABEL}>{t("Who are you talking to?")}</span>
        <Input value={input.who} onChange={(e) => edit({ who: e.target.value })} className={FIELD} />
      </label>
      <label className="block">
        <span className={LABEL}>{t("What is it about?")}</span>
        <Input value={input.topic} onChange={(e) => edit({ topic: e.target.value })} className={FIELD} />
      </label>
      <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-1.5">
        <label className="flex items-center gap-2">
          <span className={LABEL}>{t("Number of questions")}</span>
          <Select value={input.questions} onChange={(e) => edit({ questions: Number(e.target.value) })} className={`${FIELD} w-16 px-2`}>
            {[3, 5, 8].map((n) => <option key={n} value={n}>{n}</option>)}
          </Select>
        </label>
        <div className="flex items-center gap-1.5">
          <Toggle size="sm" checked={input.useDocuments} onChange={(useDocuments) => edit({ useDocuments })} label={t("Use my notes and documents")} />
          <span className="text-[11.5px] text-white/70">{t("Use my notes and documents")}</span>
        </div>
      </div>
      {settings && deafMicrophone(devices, settings.audioDeviceId) && (
        <p className="text-[11px] leading-snug text-amber-200">{t("Your chosen microphone records the computer's sound, not you. Pick another one in Settings.")}</p>
      )}
      {model?.note && <p className="break-words text-[11px] leading-snug text-white/45">{model.note}</p>}
      <div className="flex items-center gap-2">
        <Button type="submit" variant="primary" size="sm" disabled={!ready}>{t("Start")}</Button>
        <p className="min-w-0 flex-1 break-words text-[11px] leading-snug text-amber-200">
          {model?.missing ?? (!filled && <span className="text-white/40">{t("Fill in both fields to start.")}</span>)}
        </p>
      </div>
      {practice.error && <p className="break-words text-[11px] leading-snug text-rose-300">{practice.error}</p>}
    </form>
  )
}

const LABEL = "text-[11.5px] text-white/60"
const FIELD = "h-7 py-0 text-[13px]"

function Running({ practice }: { practice: Practice }) {
  const { state } = practice
  const { phase, n, total } = state
  const { main, end, confirm, cancel } = practiceControls(state)
  const [asking, setAsking] = useState(false)
  // A press that was meant for the phase before is dropped: the second click of a double click, or one that comes
  // just as the voice ends.
  const since = useRef(0)
  useLayoutEffect(() => {
    since.current = performance.now()
  }, [phase, n])
  const press = () => {
    if (performance.now() - since.current > 400) practice.next()
  }
  // What the session is busy with while nothing else shows: the speech model's download, a lost connection.
  const { notice } = useSessionState()
  // Once the feedback is due, the questions are over.
  const atQuestion = phase !== "feedback" && !state.meetingId

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      {/* Outside the answer's scroll area, so that a long answer does not push the question out of sight. */}
      {atQuestion && (
        <div className="scroll selectable max-h-[50%] shrink-0 space-y-2 border-b border-white/10 px-2.5 py-2">
          <p className="text-[10.5px] font-medium uppercase tracking-wide text-white/35">{t("Question {n} of {total}", { n, total })}</p>
          {state.question && <p className="break-words text-[14px] leading-snug text-white">{state.question}</p>}
        </div>
      )}
      <div className="scroll selectable min-h-0 flex-1 space-y-2 px-2.5 py-2">
        {phase === "preparing" && <p className={WAITING}>{t("Preparing the question…")}</p>}
        {phase === "preparing" && notice && <p className="break-words text-[11px] leading-snug text-white/45">{notice}</p>}
        {phase === "error" && state.meetingId && <p className="text-[12.5px] text-white">{t("The feedback could not be written. Your practice is saved.")}</p>}
        {phase === "feedback" && <p className={WAITING}>{t("Writing the feedback…")}</p>}
        {phase === "speaking" && <p className="text-[11.5px] text-sky-300">{t("Speaking…")}</p>}
        {phase === "answering" && (
          <>
            {!state.voice && <p className="text-[11px] text-amber-200">{t("No voice for this language: read the question.")}</p>}
            <div className="flex items-center gap-2">
              <p className="text-[11.5px] font-medium text-emerald-300">{t("Your turn")}</p>
              <MicrophoneLevel />
            </div>
            <LiveWords key={n} />
          </>
        )}
        {state.error && <p className="break-words text-[11.5px] leading-snug text-rose-300">{state.error}</p>}
      </div>
      <div className="flex shrink-0 flex-wrap items-center gap-1.5 border-t border-white/10 p-1.5">
        {asking && confirm ? (
          <>
            <p className="mr-auto pl-1 text-[11.5px] text-white/80">{t("Throw this practice away?")}</p>
            <Button variant="danger" size="sm" onClick={practice.cancel}>{t("Discard")}</Button>
            <Button variant="ghost" size="sm" onClick={() => setAsking(false)}>{t("Keep going")}</Button>
          </>
        ) : (
          <>
            {main && (
              <Button variant="primary" size="sm" className="min-w-[7.5rem]" disabled={!main.enabled} onClick={press}>{main.label}</Button>
            )}
            {end && <Button variant="outline" size="sm" onClick={practice.finish}>{end}</Button>}
            <Button variant="ghost" size="sm" className="ml-auto" onClick={() => (confirm ? setAsking(true) : practice.cancel())}>{cancel}</Button>
          </>
        )}
      </div>
    </div>
  )
}

const WAITING = "animate-pulse text-[11.5px] text-white/45"

/** The words of the answer as they are heard. A help for the user; what is stored comes from the app. */
function LiveWords() {
  const [words, setWords] = useState({ said: "", coming: "" })
  useEvent("session:transcript", (e) => {
    if (e.channel === "them") return
    setWords((now) => (e.isFinal ? { said: `${now.said} ${e.text}`.trim(), coming: "" } : { ...now, coming: e.text }))
  })
  const end = useRef<HTMLSpanElement>(null)
  // In braces: a newer WebView returns a promise here, which React would take for the effect's clean-up.
  useEffect(() => {
    end.current?.scrollIntoView({ block: "nearest" })
  }, [words])
  return (
    <p className="break-words text-[12.5px] leading-relaxed text-white/80">
      {words.said} <span className="text-white/45">{words.coming}</span>
      <span ref={end} />
    </p>
  )
}

/** So the user sees that they are heard. */
function MicrophoneLevel() {
  const [level, setLevel] = useState(0)
  useEvent("audio:levels", (levels) => setLevel(levels.microphone ?? 0))
  return (
    <div className="flex items-center gap-1 text-white/60" title={t("Microphone")}>
      <Mic className="h-3 w-3" />
      <div className="h-1 w-16 overflow-hidden rounded-full bg-white/10">
        <div className="h-full rounded-full bg-emerald-400 transition-[width] duration-100" style={{ width: `${Math.round(level * 100)}%` }} />
      </div>
    </div>
  )
}
