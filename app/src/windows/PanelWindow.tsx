import { Fragment, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from "react"
import { Camera, Check, CircleHelp, Copy, Eraser, FolderOpen, ListChecks, MessageSquareQuote, MessageSquareReply, Mic, PanelLeft, RefreshCw, SendHorizontal, Volume2, X, Zap } from "lucide-react"
import {
  ANSWER_LENGTHS,
  ANSWER_MEMORY_MINUTES,
  AUDIO_SOURCE_LABELS,
  AUTO_ANSWER_LABELS,
  OWN_KEY_PRESETS,
  QUICK_ACTIONS,
  segmentLabel,
  suggestionsVisible,
  type AnswerLength,
  type AudioSource,
  type AutoAnswerMode,
  type ChatChunk,
  type ChatMessage,
  type LanguageCode,
  type OwnKeyInput,
  type PanelTab,
  type PrivateModelView,
  type QuickActionId,
  type SettingsView,
  type SuggestionsState
} from "@shared/types"
import { t } from "@shared/i18n"
import { api, shortcutLabel } from "@/lib/api"
import { useAudioCapture, useLiveTranscript, type Interim, type TranscriptLine } from "@/lib/capture"
import { useEvent, useFeatures, useNotices, useSessionState, useSettings, useSuggestions } from "@/lib/hooks"
import { listAudioInputs, type AudioInputDevice, type AudioLevels } from "@/lib/audio"
import { languageNames, percent } from "@/lib/format"
import { speakerText, startsNewSession } from "@/lib/meetings"
import { ASK_MS, pressDiscard, type Asking } from "@/lib/toolbar"
import { cn, copyText } from "@/lib/utils"
import { markdownToPlain } from "@/lib/plain-text"
import { Button } from "@/components/ui/button"
import { Select, Toggle } from "@/components/ui/fields"
import { CopyNotice } from "@/components/CopyNotice"
import { Markdown } from "@/components/Markdown"
import { AboutMe, useAboutPage } from "./panel/AboutMe"
import { CalendarSettings } from "./panel/CalendarSettings"
import { CallSettings } from "./panel/CallSettings"
import { EndpointForm } from "./panel/EndpointForm"
import { KeyBar } from "./panel/KeyBar"
import { MeetingsTab } from "./panel/MeetingsTab"
import { RecordingSettings } from "./panel/RecordingSettings"
import { SavedPeople } from "./panel/SavedPeople"
import { SettingRow } from "./panel/SettingRow"
import { ShortcutList } from "./panel/Shortcuts"

/**
 * The panel attached under the toolbar: answers, the live transcript, meetings and settings as tabs, with
 * suggested questions on the left while listening. It also owns audio capture, which keeps
 * running on every tab and while hidden.
 */
export function PanelWindow() {
  const session = useSessionState()
  const [settings, update] = useSettings()
  const [tab, setTab] = useState<PanelTab>("answers")
  const capture = useAudioCapture(session)
  const notices = useNotices()
  const features = useFeatures()
  const transcript = useLiveTranscript(session)
  const suggestions = useSuggestions()

  useEffect(() => {
    void api.invoke("windows:state").then((s) => setTab(s.panelTab))
    // A page that broke off while new keys were recorded has left the shortcuts off (panel/Shortcuts.tsx).
    void api.invoke("shortcuts:pause", false).catch(() => {})
  }, [])
  // The page stays mounted while it is open, so typed text survives a tab switched from outside.
  const about = useAboutPage()
  useEvent("panel:tab", (next) => {
    setTab(next)
    // Its question was about what the user wanted to do before.
    about.stay()
  })
  /** Ways out of the page ask first while it holds unsaved text. */
  const fromAbout = (then: () => void) => (about.open && tab === "settings" ? about.leave(then) : then())
  const hide = () => fromAbout(() => void api.invoke("windows:hide", "chat"))
  const escape = useRef(hide)
  escape.current = hide
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") escape.current()
    }
    window.addEventListener("keydown", onKey)
    return () => window.removeEventListener("keydown", onKey)
  }, [])

  const choose = (next: PanelTab) => {
    const go = () => {
      setTab(next)
      void api.invoke("panel:set-tab", next)
    }
    if (next === "settings") go()
    else fromAbout(go)
  }
  const aiReady = Boolean(settings?.ownKey)
  const handsFree = aiReady && settings?.autoAnswer !== "off"
  const rail = suggestionsVisible(settings, session.status, session.practice)
  const dragToolbar = useDragToolbar()
  const [shortcutsOpen, setShortcutsOpen] = useState(false)
  const editShortcuts = () => {
    choose("settings")
    about.leave(() => {
      about.close()
      setShortcutsOpen(true)
    })
  }
  // What changes the width of the header's content; the header's own width is watched inside.
  const header = useCompactHeader([settings?.uiLocale, tab, session.status, handsFree])

  return (
    <div className="flex h-screen w-full flex-col p-1">
      <div className="glass flex h-full w-full flex-col overflow-hidden">
        <header ref={header} {...dragToolbar} className="group flex h-9 shrink-0 cursor-grab select-none items-center gap-1 border-b border-white/10 pl-1 pr-1">
          <div className="no-drag flex items-center rounded-md bg-white/[0.04] p-0.5 group-[.compact]:min-w-0">
            <TabButton active={tab === "answers"} onClick={() => choose("answers")}>{t("Answers")}</TabButton>
            <TabButton active={tab === "transcript"} onClick={() => choose("transcript")}>
              {t("Transcript")}
              {session.status === "recording" && !session.finishing && <span className="ml-1 inline-block h-1.5 w-1.5 animate-pulse rounded-full bg-rose-400" />}
            </TabButton>
            <TabButton active={tab === "meetings"} onClick={() => choose("meetings")}>{t("Meetings")}</TabButton>
            <TabButton active={tab === "settings"} onClick={() => choose("settings")}>{t("Settings")}</TabButton>
          </div>
          <div className="no-drag ml-auto flex shrink-0 items-center gap-0.5">
            {session.status !== "idle" && !session.practice && settings && (
              <Button
                variant={rail ? "secondary" : "ghost"}
                size="icon-sm"
                className="h-7 w-7 group-[.compact]:w-6"
                onClick={() => void update({ suggestions: !settings.suggestions })}
                title={rail ? t("Hide suggested questions") : t("Show suggested questions")}
              >
                <PanelLeft className="h-3.5 w-3.5" />
              </Button>
            )}
            {tab === "answers" && !session.practice ? (
              <button
                type="button"
                disabled={!aiReady}
                onClick={() => update({ autoAnswer: handsFree ? "off" : "questions" })}
                aria-label={handsFree ? t("Auto-answer on") : t("Auto-answer off")}
                title={!aiReady ? t("Add your API key first") : handsFree ? t("Questions heard in the meeting are answered automatically. Click to turn off.") : t("Click to answer questions from the meeting automatically.")}
                className={cn(
                  "flex h-6 items-center whitespace-nowrap rounded-full px-2 text-[11px] font-medium transition-colors disabled:opacity-40 group-[.compact]:px-1",
                  handsFree ? "bg-sky-500/80 text-white hover:bg-sky-400/80" : "text-white/55 enabled:hover:bg-white/10 enabled:hover:text-white"
                )}
              >
                <Zap className="hidden h-3.5 w-3.5 group-[.compact]:block" />
                <span className="group-[.compact]:hidden">{handsFree ? t("Auto-answer on") : t("Auto-answer off")}</span>
              </button>
            ) : tab === "transcript" ? (
              <Levels levels={capture.levels} />
            ) : null}
            <Button variant="ghost" size="icon-sm" className="h-7 w-7 group-[.compact]:w-6" onClick={hide} title={t("Close (Esc)")}>
              <X className="h-3.5 w-3.5" />
            </Button>
          </div>
        </header>
        {settings && settings.shortcutConflicts.length > 0 && (
          <div className="flex items-baseline gap-2 border-b border-amber-400/20 bg-amber-500/10 px-2.5 py-1 text-[11px] text-amber-200">
            <span className="min-w-0 flex-1">{t("{keys} does not work. Another app may be using it.", { keys: settings.shortcutConflicts.map((a) => shortcutLabel(settings.shortcuts[a])).join(", ") })}</span>
            <button type="button" className="shrink-0 font-medium text-amber-100 underline-offset-2 hover:underline" onClick={editShortcuts}>{t("Change")}</button>
          </div>
        )}
        <div className="flex min-h-0 flex-1">
          {rail && <Suggestions state={suggestions} aiReady={aiReady} onOff={() => void update({ suggestions: false })} />}
          <div className="flex min-w-0 flex-1 flex-col">
            {/* These tabs stay mounted: a reply keeps streaming and scroll positions survive tab switches. */}
            <div className={cn("min-h-0 flex-1 flex-col", tab === "answers" ? "flex" : "hidden")}>
              <Answers listening={session.status !== "idle"} handsFree={handsFree} aiReady={aiReady} />
            </div>
            <div className={cn("min-h-0 flex-1 flex-col", tab === "transcript" ? "flex" : "hidden")}>
              <Transcript
                status={session.status}
                connected={session.connected}
                source={session.audioSource}
                notice={capture.error ?? session.notice ?? notices.sound ?? notices.late ?? capture.warnings[0] ?? notices.recording ?? notices.model ?? notices.people ?? notices.screen ?? notices.voices ?? notices.calendar ?? null}
                lines={transcript.lines}
                interim={transcript.interim}
                onSource={(s) => void update({ audioSource: s })}
                deviceId={settings?.audioDeviceId ?? ""}
                onDevice={(id) => void update({ audioDeviceId: id })}
                suggestions={settings?.suggestions ?? false}
                onSuggestions={(on) => void update({ suggestions: on })}
                tellsOthers={settings && !session.practice && features.includes("calls") ? settings.audioLanguage : null}
                names={features.includes("people")}
              />
            </div>
            <div className={cn("min-h-0 flex-1 flex-col", tab === "meetings" ? "flex" : "hidden")}>
              <MeetingsTab />
            </div>
            {settings && (tab === "settings" || about.open) && (
              <div className={cn("min-h-0 flex-1 flex-col", tab === "settings" ? "flex" : "hidden")}>
                {about.open ? <AboutMe page={about} settings={settings} update={update} /> : <SettingsTab settings={settings} update={update} onAbout={about.show} shortcutsOpen={shortcutsOpen} onShortcuts={setShortcutsOpen} />}
              </div>
            )}
          </div>
        </div>
      </div>
    </div>
  )
}

/**
 * The panel hangs under the toolbar and can't be moved on its own: dragging the header's empty space moves the
 * toolbar, and the panel follows. One move per animation frame; offsets are from where the pointer went down.
 */
function useDragToolbar() {
  const drag = useRef<{ x: number; y: number; dx: number; dy: number; frame: number } | null>(null)
  const end = (e: React.PointerEvent<HTMLElement>) => {
    const d = drag.current
    if (!d) return
    cancelAnimationFrame(d.frame)
    drag.current = null
    if (e.currentTarget.hasPointerCapture(e.pointerId)) e.currentTarget.releasePointerCapture(e.pointerId)
    void api.invoke("windows:drag", { phase: "move", dx: d.dx, dy: d.dy }).then(() => api.invoke("windows:drag", { phase: "end", dx: 0, dy: 0 }))
  }
  return {
    onPointerDown: (e: React.PointerEvent<HTMLElement>) => {
      if (e.button !== 0 || (e.target as HTMLElement).closest("button, select, input, a, label")) return
      e.currentTarget.setPointerCapture(e.pointerId)
      drag.current = { x: e.screenX, y: e.screenY, dx: 0, dy: 0, frame: 0 }
      void api.invoke("windows:drag", { phase: "start", dx: 0, dy: 0 })
    },
    onPointerMove: (e: React.PointerEvent<HTMLElement>) => {
      const d = drag.current
      if (!d) return
      d.dx = e.screenX - d.x
      d.dy = e.screenY - d.y
      if (d.frame) return
      d.frame = requestAnimationFrame(() => {
        d.frame = 0
        if (drag.current === d) void api.invoke("windows:drag", { phase: "move", dx: d.dx, dy: d.dy })
      })
    },
    onPointerUp: end,
    onPointerCancel: end
  }
}

/**
 * Marks the header "compact" while its full labels don't fit, whatever the language and width: then the tabs
 * lose padding, the auto-answer button shows only its icon and the audio meters lose their bars.
 */
function useCompactHeader(content: unknown[]) {
  const ref = useRef<HTMLElement>(null)
  const fit = () => {
    const el = ref.current
    if (!el) return
    el.classList.remove("compact")
    el.classList.toggle("compact", el.scrollWidth > el.clientWidth)
  }
  useLayoutEffect(fit, content)
  useEffect(() => {
    const observer = new ResizeObserver(fit)
    observer.observe(ref.current!)
    // The bundled font can arrive after the first measure and widens the labels.
    void document.fonts.ready.then(fit)
    return () => observer.disconnect()
  }, [])
  return ref
}

function TabButton({ active, onClick, children }: { active: boolean; onClick: () => void; children: React.ReactNode }) {
  return (
    <button
      type="button"
      onClick={onClick}
      className={cn(
        "flex h-6 shrink-0 items-center whitespace-nowrap rounded px-2.5 text-[12px] font-medium transition-colors group-[.compact]:min-w-0 group-[.compact]:shrink group-[.compact]:px-1 group-[.compact]:text-[11.5px]",
        active ? "bg-white/[0.12] text-white shadow-sm" : "text-white/50 hover:text-white/80"
      )}
    >
      <span className="truncate">{children}</span>
    </button>
  )
}

const ACTION_ICONS: Record<QuickActionId, React.ReactNode> = {
  say: <MessageSquareQuote className="h-3 w-3" />,
  ask: <CircleHelp className="h-3 w-3" />,
  recap: <ListChecks className="h-3 w-3" />
}

/** Questions drawn from the conversation, then fixed quick actions; a click answers in the Answers tab. */
function Suggestions({ state, aiReady, onOff }: { state: SuggestionsState; aiReady: boolean; onOff: () => void }) {
  const [busy, setBusy] = useState(false)
  useEvent("chat:busy", setBusy)
  const use = (id: string) => void api.invoke("suggestions:use", id).catch(() => {})
  const failed = Boolean(state.error) && !state.updating

  return (
    <aside className="flex w-[200px] shrink-0 flex-col border-r border-white/10 bg-white/[0.02]">
      <div className="flex h-7 shrink-0 items-center gap-1 pl-2.5 pr-1">
        <span className="flex-1 text-[10.5px] font-medium uppercase tracking-wide text-white/35">{t("Suggested")}</span>
        <span className="flex items-center px-1" title={t("Turn off suggested questions: nothing is sent to the AI for them.")}>
          <Toggle size="sm" checked onChange={onOff} label={t("Suggested questions")} />
        </span>
        <button
          type="button"
          onClick={() => void api.invoke("suggestions:refresh").catch(() => {})}
          disabled={state.updating}
          title={t("Refresh from the conversation")}
          className="rounded p-1 text-white/35 transition-colors hover:bg-white/10 hover:text-white/80 disabled:hover:bg-transparent"
        >
          <RefreshCw className={cn("h-3 w-3", state.updating && "animate-spin")} />
        </button>
      </div>
      {state.topic && (
        <p className="truncate px-2.5 pb-1 text-[11px] text-sky-200/55" title={state.topic}>
          {state.topic}
        </p>
      )}
      <div className="scroll min-h-0 flex-1 space-y-0.5 px-1 pb-1">
        {failed && <p role="alert" className="break-words px-1.5 py-1 text-[11px] leading-snug text-rose-300">{state.error}</p>}
        {state.items.length === 0 && !failed && (
          <p className="px-1.5 py-1 text-[11px] leading-snug text-white/35">
            {!aiReady
              ? t("Suggested questions need an API key or a local model.")
              : state.updating
                ? t("Reading the conversation…")
                : t("Questions show up here as the conversation goes.")}
          </p>
        )}
        {state.items.map((s) => (
          <button
            key={s.id}
            type="button"
            disabled={busy}
            onClick={() => use(s.id)}
            title={s.text}
            className="line-clamp-3 w-full animate-fade-in rounded-md px-1.5 py-1 text-left text-[12px] leading-snug text-white/85 transition-colors hover:bg-white/[0.07] hover:text-white disabled:opacity-45"
          >
            {s.text}
          </button>
        ))}
      </div>
      <div className="space-y-px border-t border-white/10 p-1">
        {QUICK_ACTIONS.map((a) => (
          <button
            key={a.id}
            type="button"
            disabled={busy}
            onClick={() => use(a.id)}
            className="flex w-full items-center gap-1.5 rounded-md px-1.5 py-1 text-left text-[11.5px] text-white/60 transition-colors hover:bg-white/[0.07] hover:text-white disabled:opacity-45"
          >
            <span className="text-white/40">{ACTION_ICONS[a.id]}</span>
            {t(a.label)}
          </button>
        ))}
      </div>
    </aside>
  )
}

function Answers({ listening, handsFree, aiReady }: { listening: boolean; handsFree: boolean; aiReady: boolean }) {
  const [history, setHistory] = useState<ChatMessage[]>([])
  const [stream, setStream] = useState<ChatChunk | null>(null)
  const [busy, setBusy] = useState(false)
  const [input, setInput] = useState("")
  const [heard, setHeard] = useState<string | null>(null)
  // The eraser's question: answers are kept nowhere else.
  const [erasing, setErasing] = useState<Asking | null>(null)
  const listRef = useRef<HTMLDivElement>(null)
  const inputRef = useRef<HTMLInputElement>(null)

  // What the Answer button would answer: the app picks it, so the user's own words don't replace a question.
  const readHeard = () => void api.invoke("session:last-utterance").then((u) => setHeard(u?.text ?? null))

  useEffect(() => {
    void api.invoke("chat:history").then(setHistory)
    readHeard()
    inputRef.current?.focus()
  }, [])
  useEvent("chat:message", (m) => {
    setHistory((h) => [...h, m])
    setStream(null)
  })
  useEvent("chat:chunk", (c) => setStream((s) => (s && s.id === c.id ? { id: c.id, text: s.text + c.text } : c)))
  useEvent("chat:busy", setBusy)
  useEvent("chat:cleared", () => {
    setHistory([])
    setStream(null)
  })
  useEvent("session:utterance", readHeard)
  useEvent("session:state", (s) => {
    if (s.status === "idle" || s.status === "connecting") setHeard(null)
    // Reconnecting after a pause: the same session, with the same last words.
    if (s.status === "connecting") readHeard()
  })
  useEffect(() => {
    listRef.current?.scrollTo({ top: listRef.current.scrollHeight })
  }, [history.length, stream?.text.length])

  useEffect(() => {
    if (!erasing) return undefined
    const timer = setTimeout(() => setErasing(null), erasing.since + ASK_MS - performance.now())
    return () => clearTimeout(timer)
  }, [erasing])
  const erase = () => {
    const press = pressDiscard(erasing, true, performance.now())
    setErasing(press.asking)
    if (press.discard) void api.invoke("chat:clear")
  }

  const send = (text: string) => {
    if (!text.trim() || busy) return
    setInput("")
    // An auto-answer can begin in the same moment. The text then waits in the field.
    void api.invoke("chat:send", text).then((taken) => taken === false && setInput((now) => now || text))
    inputRef.current?.focus()
  }

  return (
    <>
      <div ref={listRef} className="scroll min-h-0 flex-1 space-y-1.5 px-2.5 py-2">
        {history.length === 0 && !stream && (
          <p className="px-4 py-6 text-center text-[11.5px] leading-relaxed text-white/45">
            {handsFree
              ? t("Ask anything, or press Listen: questions from the meeting are answered here.")
              : aiReady
                ? t("Ask anything. Auto-answer is off.")
                : t("Add your API key or a local model below to get answers. Listening and transcripts work without it.")}
          </p>
        )}
        {history.map((m, i) => (
          <Fragment key={m.id}>
            {startsNewSession(history, i) && (
              <div className="flex items-center gap-2 px-1 py-1 text-[10.5px] text-white/35">
                <span className="h-px flex-1 bg-white/10" />
                {t("Earlier messages are not sent with new questions")}
                <span className="h-px flex-1 bg-white/10" />
              </div>
            )}
            <Message message={m} />
          </Fragment>
        ))}
        {stream && (
          <div className={ANSWER}>
            <Markdown text={stream.text} />
            <span className="ml-0.5 inline-block h-3.5 w-[2px] animate-pulse bg-white/70 align-middle" />
          </div>
        )}
        {busy && !stream && <p className="animate-pulse px-1 text-[11px] text-white/45">{t("Thinking…")}</p>}
      </div>

      {listening && heard && (
        <div className="flex items-center gap-1.5 border-t border-white/10 px-2 py-1">
          <span className="min-w-0 flex-1 truncate text-[11px] text-white/50" title={heard}>
            <span className="mr-1 text-white/35">{t("Heard")}</span>
            {heard}
          </span>
          <Button variant="ghost" size="sm" className="h-6 px-2 text-[11px]" disabled={busy} onClick={() => void api.invoke("chat:answer-last")} title={t("Answer the last thing heard")}>
            <MessageSquareReply className="h-3 w-3" /> {t("Answer")}
          </Button>
        </div>
      )}

      <KeyBar />

      <form
        className="flex items-center gap-1 border-t border-white/10 p-1.5"
        onSubmit={(e) => {
          e.preventDefault()
          send(input)
        }}
      >
        <Button type="button" variant="ghost" size="icon-sm" title={t("Analyze my screen")} disabled={busy} onClick={() => void api.invoke("chat:screenshot").catch(() => {})}>
          <Camera className="h-3.5 w-3.5" />
        </Button>
        <input
          ref={inputRef}
          value={input}
          onChange={(e) => setInput(e.target.value)}
          disabled={busy}
          placeholder={busy ? t("Waiting for reply…") : t("Type a message")}
          className="h-7 min-w-0 flex-1 rounded-md border border-white/[0.12] bg-white/5 px-2.5 text-[13px] text-white placeholder:text-white/35 focus:border-white/35 focus:outline-none"
        />
        <Button type="button" variant={erasing ? "danger" : "ghost"} size={erasing ? "sm" : "icon-sm"} onClick={erase} onBlur={() => setErasing(null)} title={t("Clear conversation")} disabled={history.length === 0}>
          {erasing ? t("Discard?") : <Eraser className="h-3.5 w-3.5" />}
        </Button>
        <Button type="submit" variant="primary" size="icon-sm" title={t("Send (Enter)")} disabled={busy || !input.trim()}>
          <SendHorizontal className="h-3.5 w-3.5" />
        </Button>
      </form>
    </>
  )
}

/** Answer bubbles: deep navy so they stand apart from everything else; what was heard is a quiet line above. */
const ANSWER = "rounded-lg bg-[#132238] px-3 py-2 ring-1 ring-inset ring-sky-300/10"

function Message({ message }: { message: ChatMessage }) {
  const [copied, setCopied] = useState(false)
  if (message.role === "user") {
    if (message.kind === "auto") {
      return (
        <p className="selectable px-1 pt-1 text-[11.5px] leading-snug text-white/55">
          <span className="mr-1.5 text-[10.5px] font-medium text-white/35">{t("Heard")}</span>
          {message.text}
        </p>
      )
    }
    return <p className="selectable ml-10 rounded-lg bg-white/[0.08] px-3 py-1.5 text-[12.5px] text-white/90">{message.text}</p>
  }
  const copy = async () => {
    if (await copyText(markdownToPlain(message.text))) {
      setCopied(true)
      setTimeout(() => setCopied(false), 1200)
    }
  }
  return (
    <div className={cn("group relative", message.kind === "error" ? "rounded-lg bg-rose-500/15 px-3 py-2 text-rose-200" : ANSWER)}>
      {message.kind === "screenshot" && <div className="mb-0.5 flex items-center gap-1 text-[10.5px] text-sky-200/50"><Camera className="h-3 w-3" /> {t("Screen")}</div>}
      {message.kind === "error" ? <p className="selectable text-[12.5px]">{message.text}</p> : <Markdown text={message.text} />}
      {message.kind !== "error" && (
        <button
          type="button"
          onClick={copy}
          title={t("Copy")}
          className="absolute right-1 top-1 rounded p-1 text-white/40 opacity-0 transition-opacity hover:bg-white/10 hover:text-white group-hover:opacity-100"
        >
          {copied ? <Check className="h-3 w-3 text-emerald-300" /> : <Copy className="h-3 w-3" />}
        </button>
      )}
    </div>
  )
}

interface Turn {
  side: "you" | "them" | "other"
  label: string
  lines: { text: string; name: string | null }[]
}

/** Consecutive lines from the same side become one turn, like a chat. */
function toTurns(lines: TranscriptLine[]): Turn[] {
  const turns: Turn[] = []
  for (const l of lines) {
    const side = l.channel ?? "other"
    const label = segmentLabel(l) || ""
    const last = turns[turns.length - 1]
    if (last && last.side === side && last.label === label) last.lines.push(l)
    else turns.push({ side, label, lines: [l] })
  }
  return turns
}

function Transcript(props: {
  status: string
  connected: boolean
  source: AudioSource
  notice: string | null
  lines: TranscriptLine[]
  interim: Interim
  onSource: (s: AudioSource) => void
  deviceId: string
  onDevice: (id: string) => void
  /** Suggested questions while listening; off sends nothing to the AI for them. */
  suggestions: boolean
  onSuggestions: (on: boolean) => void
  /** The language of the sentence for the chat of the call. Null without a call. */
  tellsOthers: LanguageCode | null
  /** People can be recognised by their voice on this computer. */
  names: boolean
}) {
  const { status, connected, source, notice, lines, interim, onSource, deviceId, onDevice, suggestions, onSuggestions, tellsOthers, names } = props
  const ref = useRef<HTMLDivElement>(null)
  const [copied, setCopied] = useState(false)
  const live = [interim.them, interim.you, interim.other].filter(Boolean).join(" ")
  useEffect(() => {
    ref.current?.scrollTo({ top: ref.current.scrollHeight })
  }, [lines.length, live])

  const turns = toTurns(lines)
  const said = (turn: Turn) => turn.lines.map((line) => line.text).join(" ")
  const text = turns.map((turn) => (turn.label ? `${speakerText(turn.label)}: ${said(turn)}` : said(turn))).join("\n")
  const copy = async () => {
    if (await copyText(text)) {
      setCopied(true)
      setTimeout(() => setCopied(false), 1200)
    }
  }

  return (
    <>
      {notice && <div className="mx-2 mt-1.5 rounded-md border border-amber-400/25 bg-amber-500/10 px-2.5 py-1 text-[11px] text-amber-200">{notice}</div>}
      {status !== "idle" && tellsOthers && <CopyNotice language={tellsOthers} className="mx-auto mt-1 flex shrink-0" />}
      {status === "idle" ? (
        <div className="flex flex-1 flex-col items-center justify-center gap-2 p-4 text-center">
          <p className="text-[11.5px] text-white/50">{t("The live transcript shows here while listening.")}</p>
          <Button variant="primary" size="sm" onClick={() => void api.invoke("session:start").catch(() => {})}>
            <Mic className="h-3.5 w-3.5" /> {t("Start listening")}
          </Button>
        </div>
      ) : (
        <div ref={ref} className="scroll selectable min-h-0 flex-1 space-y-2 px-2.5 py-2 text-[12.5px] leading-relaxed">
          {turns.map((turn, i) => <TurnView key={i} turn={turn} room={names} />)}
          {(["them", "other", "you"] as const).map((side) => {
            const words = interim[side]
            return words ? <TurnView key={`live-${side}`} turn={{ side, label: "", lines: [{ text: words, name: null }] }} live room={names} /> : null
          })}
          {!text && !live && <p className="text-white/40">{connected ? t("Listening…") : t("Starting…")}</p>}
        </div>
      )}
      <div className="flex items-center gap-1 border-t border-white/10 p-1.5">
        <Select value={source} onChange={(e) => onSource(e.target.value as AudioSource)} className="h-7 min-w-0 flex-[3] bg-black/30 px-1 py-0 text-[11px]" title={t("What to transcribe")}>
          {(Object.keys(AUDIO_SOURCE_LABELS) as AudioSource[]).map((s) => <option key={s} value={s}>{t(AUDIO_SOURCE_LABELS[s])}</option>)}
        </Select>
        {source !== "system" && <MicPicker value={deviceId} onChange={onDevice} />}
        <label
          className="flex shrink-0 cursor-pointer items-center gap-1.5 px-1.5 text-[11px] text-white/55"
          title={t("Suggested questions while listening. When this is off, nothing is sent to the AI for them.")}
        >
          {t("Suggestions")}
          <Toggle size="sm" checked={suggestions} onChange={onSuggestions} label={t("Suggested questions")} />
        </label>
        <Button variant="ghost" size="icon-sm" onClick={copy} disabled={!text} title={t("Copy transcript")}>
          {copied ? <Check className="h-3.5 w-3.5 text-emerald-300" /> : <Copy className="h-3.5 w-3.5" />}
        </Button>
      </div>
    </>
  )
}

const PICK = "h-7 w-[190px] shrink-0 bg-black/30 px-2 py-0 text-[11.5px]"

/** What changes from one meeting to the next. */
function SettingsTab({ settings, update, onAbout, shortcutsOpen, onShortcuts }: {
  settings: SettingsView
  update: (patch: Partial<SettingsView>) => Promise<void>
  onAbout: () => void
  shortcutsOpen: boolean
  onShortcuts: (open: boolean) => void
}) {
  const languages = useMemo(() => languageNames(settings.uiLocale), [settings.uiLocale])
  const features = useFeatures()
  const shortcuts = useRef<HTMLDivElement>(null)
  useEffect(() => {
    if (shortcutsOpen) shortcuts.current?.scrollIntoView({ block: "start" })
  }, [shortcutsOpen])
  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="scroll min-h-0 flex-1 divide-y divide-white/[0.06] px-2.5">
        <SettingRow label={t("About me and instructions")} hint={t("Your CV, notes and instructions, used in every answer.")}>
          <Button variant="secondary" size="sm" className="h-6 px-2 text-[11px]" onClick={onAbout}>{t("Edit")}</Button>
        </SettingRow>
        <SettingRow label={t("Meeting language")} hint={t("The language spoken in the meeting.")}>
          <Select value={settings.audioLanguage} onChange={(e) => void update({ audioLanguage: e.target.value as LanguageCode })} className={PICK} aria-label={t("Meeting language")}>
            {languages.map((l) => <option key={l.code} value={l.code}>{l.name}</option>)}
          </Select>
        </SettingRow>
        <SettingRow label={t("Answer language")} hint={t("For answers and the meeting report.")}>
          <Select value={settings.outputLanguage} onChange={(e) => void update({ outputLanguage: e.target.value as LanguageCode })} className={PICK} aria-label={t("Answer language")}>
            {languages.map((l) => <option key={l.code} value={l.code}>{l.name}</option>)}
          </Select>
        </SettingRow>
        <SettingRow label={t("Audio source")} hint={t("System audio is the call; the microphone is you.")}>
          <Select value={settings.audioSource} onChange={(e) => void update({ audioSource: e.target.value as AudioSource })} className={PICK} aria-label={t("Audio source")}>
            {(Object.keys(AUDIO_SOURCE_LABELS) as AudioSource[]).map((s) => <option key={s} value={s}>{t(AUDIO_SOURCE_LABELS[s])}</option>)}
          </Select>
        </SettingRow>
        {settings.audioSource !== "system" && (
          <SettingRow label={t("Microphone")}>
            <MicPicker value={settings.audioDeviceId} onChange={(id) => void update({ audioDeviceId: id })} className={PICK} />
          </SettingRow>
        )}
        {settings.audioSource === "both" && features.includes("echo") && (
          <SettingRow label={t("Remove the other side’s voice from my microphone")} hint={t("For calls without headphones.")}>
            <Toggle checked={settings.removeEcho} onChange={(on) => void update({ removeEcho: on })} label={t("Remove the other side’s voice from my microphone")} />
          </SettingRow>
        )}
        <SettingRow label={t("Auto-answer")} hint={t("Answers questions heard in the meeting by itself.")}>
          <Select value={settings.autoAnswer} onChange={(e) => void update({ autoAnswer: e.target.value as AutoAnswerMode })} disabled={!settings.ownKey} title={settings.ownKey ? undefined : t("Add your API key first")} className={PICK} aria-label={t("Auto-answer")}>
            {(Object.keys(AUTO_ANSWER_LABELS) as AutoAnswerMode[]).map((m) => <option key={m} value={m}>{t(AUTO_ANSWER_LABELS[m])}</option>)}
          </Select>
        </SettingRow>
        <SettingRow label={t("Answer length")}>
          <Select value={settings.answerLength} onChange={(e) => void update({ answerLength: e.target.value as AnswerLength })} className={PICK} aria-label={t("Answer length")}>
            {(Object.keys(ANSWER_LENGTHS) as AnswerLength[]).map((l) => <option key={l} value={l}>{t(ANSWER_LENGTHS[l].label)}</option>)}
          </Select>
        </SettingRow>
        <SettingRow label={t("Conversation memory")} hint={t("How far back answers look. Longer memory sends more text with every request. A local model also needs a larger context size.")}>
          <Select value={settings.answerMemoryMinutes} onChange={(e) => void update({ answerMemoryMinutes: Number(e.target.value) })} className={PICK} aria-label={t("Conversation memory")}>
            {ANSWER_MEMORY_MINUTES.map((minutes) => <option key={minutes} value={minutes}>{t("{minutes} min", { minutes })}</option>)}
          </Select>
        </SettingRow>
        <SettingRow label={t("Suggested questions")} hint={t("When this is off, nothing is sent to the AI for them.")}>
          <Toggle checked={settings.suggestions} onChange={(on) => void update({ suggestions: on })} label={t("Suggested questions")} />
        </SettingRow>
        <SettingRow
          label={t("Keep meetings on this computer")}
          hint={settings.privateModel
            ? t("These meetings are private: the text file stays out of Documents, and nothing is synced. During the meeting, answers, suggested questions and screen analysis still go to your main AI. The report is made by your private model ({host}).", { host: settings.privateModel.destination })
            : t("These meetings are private: the text file stays out of Documents, and nothing is synced. During the meeting, answers, suggested questions and screen analysis still go to your main AI. No report is made.")}
        >
          <Toggle checked={settings.keepMeetingsLocal} onChange={(on) => void update({ keepMeetingsLocal: on })} label={t("Keep meetings on this computer")} />
        </SettingRow>
        {features.includes("recordings") && (
          <SettingRow label={t("Keep recordings of meetings")} hint={t("The sound stays on this computer, in the app's own folder. When this is off, it is deleted after the meeting, once the report is done.")}>
            <Toggle checked={settings.keepRecordings} onChange={(on) => void update({ keepRecordings: on })} label={t("Keep recordings of meetings")} />
          </SettingRow>
        )}
        {features.includes("screen") && (
          <SettingRow
            label={t("Record the call’s window in every meeting")}
            hint={t("A picture of the call’s window, until the call ends. For a call that begins more than 5 minutes after Listen, press the button on the toolbar. When the window is not certain, as in Teams, macOS lets you choose. An hour takes up to 700 MB, and stays also when recordings are not kept. macOS asks for the permission, and again every month.")}
          >
            <Toggle checked={settings.recordScreen} onChange={(on) => void update({ recordScreen: on })} label={t("Record the call’s window in every meeting")} />
          </SettingRow>
        )}
        {features.includes("recordings") && <RecordingSettings />}
        <SavedPeople />
        <PrivateModelRow current={settings.privateModel} />
        {features.includes("calls") && <CallSettings settings={settings} update={update} />}
        {features.includes("calendar") && <CalendarSettings reminds={settings.remindEvents} onReminds={(on) => void update({ remindEvents: on })} />}
        <SettingRow label={t("Stealth mode")} hint={t("Normally hidden from screen sharing, recordings and screenshots. Newer versions of macOS can show the windows all the same, so try it before you rely on it.")}>
          <Toggle checked={settings.stealth} onChange={(on) => void update({ stealth: on })} label={t("Stealth mode")} />
        </SettingRow>
        <div ref={shortcuts}>
          <SettingRow label={t("Shortcuts")} hint={t("Keys for the toolbar, listening and answers.")}>
            <Button variant="secondary" size="sm" className="h-6 px-2 text-[11px]" aria-expanded={shortcutsOpen} onClick={() => onShortcuts(!shortcutsOpen)}>
              {shortcutsOpen ? t("Close") : t("Edit")}
            </Button>
          </SettingRow>
          {shortcutsOpen && <ShortcutList settings={settings} update={update} />}
        </div>
      </div>
      <div className="flex items-center gap-1 border-t border-white/10 p-1.5">
        <Button variant="ghost" size="sm" className="h-6 px-2 text-[11px]" onClick={() => void api.invoke("transcripts:reveal")} title={t("Every session is saved as a text file in Documents/Meetingly. Meetings kept on this computer are saved in the app's own folder.")}>
          <FolderOpen className="h-3 w-3" /> {t("Saved transcripts")}
        </Button>
        <span className="min-w-0 flex-1 truncate pr-1.5 text-right text-[10.5px] text-white/30" title={`Meetingly ${settings.version}`}>v{settings.version}</span>
      </div>
    </div>
  )
}

/** The second model, for meetings kept on this computer; its form opens under the row. */
function PrivateModelRow({ current }: { current: PrivateModelView | null }) {
  const [open, setOpen] = useState(false)
  const [size, setSize] = useState("")
  const sizeId = useId()
  const show = () => {
    setSize(String(current?.contextTokens ?? 4096))
    setOpen(true)
  }
  const save = async (input: OwnKeyInput) => {
    const contextTokens = Number(size)
    if (!Number.isInteger(contextTokens) || contextTokens < 2048 || contextTokens > 1_000_000) throw new Error(t("Use a number from 2048 to 1000000."))
    return api.invoke("private:save", { ...input, contextTokens })
  }
  return (
    <div>
      <SettingRow
        label={t("Private model")}
        hint={t("Makes reports and answers questions about meetings kept on this computer.")}
        detail={current ? t("{model} at {destination}, context size {size}", { model: current.model, destination: current.destination, size: current.contextTokens }) : undefined}
      >
        {!open && (
          <div className="flex shrink-0 gap-1">
            <Button variant="secondary" size="sm" className="h-6 px-2 text-[11px]" onClick={show}>
              {current ? t("Change") : t("Set up")}
            </Button>
            {current && (
              <Button variant="ghost" size="sm" className="h-6 px-2 text-[11px]" onClick={() => void api.invoke("private:clear").catch(() => {})}>
                {t("Remove")}
              </Button>
            )}
          </div>
        )}
      </SettingRow>
      {open && (
        <div className="-mx-2.5">
          <EndpointForm
            title={t("Private model")}
            note={t("The key stays on this computer.")}
            current={current}
            defaultBaseUrl={OLLAMA_URL}
            question={({ host, unencrypted }) => [t("Text from private meetings will leave this computer and go to {host}. Use it anyway?", { host }), unencrypted && t("The connection is not encrypted.")].filter(Boolean).join(" ")}
            onModels={(input) => api.invoke("private:models", input)}
            onSave={save}
            onClose={() => setOpen(false)}
          >
            <label htmlFor={sizeId} className="text-white/50">{t("Context size")}</label>
            <input
              id={sizeId}
              type="number"
              min={2048}
              max={1000000}
              className="h-6 min-w-0 rounded border border-white/[0.12] bg-white/5 px-2 text-[11.5px] text-white focus:border-white/35 focus:outline-none"
              value={size}
              onChange={(e) => setSize(e.target.value)}
            />
            <p className="col-start-2 text-[10.5px] leading-snug text-white/40">{t("Must match the model's own context setting. Ollama often uses 4096.")}</p>
          </EndpointForm>
        </div>
      )}
    </div>
  )
}

const OLLAMA_URL = OWN_KEY_PRESETS.find((p) => p.label === "Ollama")!.baseUrl

/** The microphone to listen with; the list is read again whenever it is opened, so new devices show up. */
function MicPicker({ value, onChange, className }: { value: string; onChange: (id: string) => void; className?: string }) {
  const [devices, setDevices] = useState<AudioInputDevice[]>([])
  const refresh = () => void listAudioInputs().then(setDevices).catch(() => setDevices([]))
  useEffect(refresh, [])
  const names = [
    { id: "", name: t("Default microphone") },
    ...devices.map((d) => ({ id: d.id, name: d.isMonitor ? t("{label} (system audio)", { label: d.label }) : d.label }))
  ]
  if (!names.some((d) => d.id === value)) names.push({ id: value, name: t("Previously selected device (unplugged)") })
  // The box is narrow, so its title has the whole name.
  const chosen = names.find((d) => d.id === value)?.name
  return (
    <Select
      value={value}
      onChange={(e) => onChange(e.target.value)}
      onFocus={refresh}
      className={className ?? "h-7 min-w-0 flex-[2] bg-black/30 px-1 py-0 text-[11px]"}
      title={`${t("Microphone")}: ${chosen}`}
      aria-label={t("Microphone")}
    >
      {names.map((d) => <option key={d.id} value={d.id}>{d.name}</option>)}
    </Select>
  )
}

/**
 * The other side on the left, you on the right; unlabelled (cloud) speakers on the left with their label. A name comes after
 * its sentence is there, so it stands beside it, where the bubbles leave `room` from the start: nothing that is read moves.
 */
function TurnView({ turn, live, room }: { turn: Turn; live?: boolean; room: boolean }) {
  const mine = turn.side === "you"
  return (
    <div className={cn("flex flex-col", mine ? "items-end" : "items-start")}>
      {turn.label && <span className="mb-0.5 px-1 text-[10.5px] font-medium text-white/40">{speakerText(turn.label)}</span>}
      <div
        className={cn(
          "max-w-[88%] space-y-1 rounded-lg px-2.5 py-1.5",
          mine ? "rounded-br-sm bg-sky-500/15 text-sky-50/90" : "rounded-bl-sm bg-white/[0.06] text-white/90",
          room && turn.side === "them" && "max-w-[calc(100%-84px)]",
          live && "italic opacity-70"
        )}
      >
        {turn.lines.map(({ text, name }, i) => (
          <p key={i} className="relative">
            {text}
            {name && <LiveName name={name} />}
          </p>
        ))}
      </div>
    </div>
  )
}

/** Somebody whose voice the app knows. A long name is cut, and its question mark is not. */
function LiveName({ name }: { name: string }) {
  const guess = name.endsWith("?")
  return (
    <span title={name} className="absolute bottom-0 left-full ml-4 flex max-w-[72px] select-none text-[10.5px] text-white/50">
      <span className="truncate">{guess ? name.slice(0, -1) : name}</span>
      {guess && "?"}
    </span>
  )
}

/** Microphone and system-audio meters; dimmed when that source is not captured. */
function Levels({ levels }: { levels: AudioLevels }) {
  return (
    <div className="mr-1 flex items-center gap-2">
      <Meter icon={<Mic className="h-3 w-3" />} level={levels.microphone} title={t("Microphone")} />
      <Meter icon={<Volume2 className="h-3 w-3" />} level={levels.system} title={t("System audio")} />
    </div>
  )
}

function Meter({ icon, level, title }: { icon: React.ReactNode; level: number | null; title: string }) {
  const active = level !== null
  const pct = Math.round((level ?? 0) * 100)
  return (
    <div className={cn("flex items-center gap-1", active ? "text-white/70" : "text-white/25")} title={active ? `${title}: ${percent(pct / 100)}` : t("{title}: not captured", { title })}>
      {icon}
      <div className="h-1 w-9 overflow-hidden rounded-full bg-white/10 group-[.compact]:hidden">
        <div className={cn("h-full rounded-full transition-[width] duration-100", pct > 70 ? "bg-rose-400" : "bg-emerald-400")} style={{ width: `${active ? Math.max(pct, 2) : 0}%` }} />
      </div>
    </div>
  )
}
