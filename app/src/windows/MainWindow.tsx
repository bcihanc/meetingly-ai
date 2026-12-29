import { useEffect, useLayoutEffect, useRef, useState } from "react"
import { Camera, Captions, Check, EyeOff, MessageSquare, Mic, MonitorDot, Pause, Play, Power, Settings, X } from "lucide-react"
import { DEFAULT_SHORTCUTS } from "@shared/types"
import { t } from "@shared/i18n"
import { api, isMac, shortcutLabel } from "@/lib/api"
import { useElapsed, useEvent, useFitWindow, useNotices, useSessionState, useSettings, useWindowsState } from "@/lib/hooks"
import type { PanelTab, UpdateState } from "@shared/types"
import { Button } from "@/components/ui/button"
import { Dot } from "@/components/ui/badge"
import { ASK_MS, pressDiscard, pressPicture, tooSoon, toolbarLine, type Asking } from "@/lib/toolbar"
import { cn } from "@/lib/utils"

/** The always-on-top toolbar. Everything else hangs off it. */
export function MainWindow() {
  const ref = useFitWindow<HTMLDivElement>()
  const session = useSessionState()
  const windows = useWindowsState()
  const notices = useNotices()
  const [settings] = useSettings()
  const KEYS = settings?.shortcuts ?? DEFAULT_SHORTCUTS[isMac ? "mac" : "other"]
  const elapsed = useElapsed(session.startedAt)
  const [error, setError] = useState<string | null>(null)
  const [update, setUpdate] = useState<UpdateState | null>(null)
  useEvent("update:state", setUpdate)
  const updateNotice =
    update?.status === "installing"
      ? t("Updating Meetingly to {version}…", { version: update.version ?? "" })
      : update?.status === "needs-move"
        ? t("Move Meetingly to the Applications folder to get updates.")
        : null

  const run = async (action: () => Promise<unknown>) => {
    try {
      setError(null)
      await action()
    } catch (err) {
      setError((err as Error).message)
      setTimeout(() => setError(null), 6000)
    }
  }

  const listen = () =>
    run(async () => {
      await api.invoke("panel:show", "transcript")
      await api.invoke("session:start")
    })
  const finish = () =>
    run(async () => {
      // Every finished session becomes a meeting and a .txt in Documents/Meetingly; the panel opens on the meeting.
      const meeting = await api.invoke("session:finish")
      if (meeting) return api.invoke("meetings:show", meeting.id)
      // There is no meeting either when the X was pressed while Finish waited. That needs no words.
      if ((await api.invoke("session:state")).heard === false) throw new Error(t("Nothing was heard, so no meeting was saved."))
    })
  const screenshot = () =>
    run(async () => {
      await api.invoke("panel:show", "answers")
      await api.invoke("chat:screenshot")
    })
  const showing = (tab: PanelTab) => windows.chat && windows.panelTab === tab

  // The window keeps its middle when the toolbar gets wider or narrower, so another button can land under the pointer.
  // A press that was meant for the one before does nothing. Hiding the windows and quitting always work.
  const layout = session.status === "idle" || session.status === "connecting" ? session.status : "session"
  const moved = useRef(0)
  useLayoutEffect(() => {
    moved.current = performance.now()
  }, [layout, session.practice])
  const ignoreEarlyPress = (e: React.MouseEvent) => {
    const button = (e.target as Element).closest<HTMLElement>("[data-press]")?.dataset.press
    if (tooSoon(moved.current, button, performance.now())) e.stopPropagation()
  }

  const [asking, setAsking] = useState<Asking | null>(null)
  const discardRef = useRef<HTMLButtonElement | null>(null)
  const discard = () => {
    const press = pressDiscard(asking, session.heard !== false, performance.now())
    setAsking(press.asking)
    if (press.discard) void run(() => api.invoke("session:cancel"))
  }
  // The question goes away after a while, with a press anywhere else, and with its session.
  useEffect(() => {
    if (!asking) return undefined
    const back = () => setAsking(null)
    const elsewhere = (e: PointerEvent) => {
      if (!discardRef.current?.contains(e.target as Node)) back()
    }
    const timer = setTimeout(back, asking.since + ASK_MS - performance.now())
    window.addEventListener("pointerdown", elsewhere, true)
    window.addEventListener("blur", back)
    return () => {
      clearTimeout(timer)
      window.removeEventListener("pointerdown", elsewhere, true)
      window.removeEventListener("blur", back)
    }
  }, [asking])
  useEffect(() => setAsking(null), [session.startedAt])

  // Pictures of the call's window are only there where the app says how it stands with them.
  const picturePressed = useRef(0)
  // From the press until there is a picture, or no session any more.
  const [asksForPicture, setAsksForPicture] = useState(false)
  const picture = () => {
    const press = pressPicture(session.screen, picturePressed.current, performance.now())
    if (!press) return
    picturePressed.current = performance.now()
    setAsksForPicture(press === "screen:start")
    void run(() => api.invoke(press))
  }
  useEffect(() => {
    if (session.screen === "on" || session.status === "idle") setAsksForPicture(false)
  }, [session.screen, session.status])
  const pictureTitle = session.screen === "on" ? t("Stop recording the call’s window") : session.screen === "starting" ? t("Looking for the call’s window. Press to leave it.") : t("Record the call’s window")

  const finishing = Boolean(session.finishing)
  const live = session.status === "recording"
  const paused = session.status === "paused"
  const connecting = session.status === "connecting"

  const line = toolbarLine(notices, { error, session: session.notice, update: updateNotice }, asksForPicture)
  const closes = line === notices.sound ? "sound" : line === notices.recording ? "recording" : line === notices.screen ? "screen" : line === notices.damaged ? "damaged" : line === notices.calendar ? "calendar" : null

  return (
    <div ref={ref} className="inline-block p-1">
      <div className="glass drag flex h-10 items-center gap-0.5 px-1" onClickCapture={ignoreEarlyPress}>
        <Grip />
        <Button data-press="always" variant="ghost" size="icon" onClick={() => api.invoke("windows:toggle-all")} title={t("Hide all windows ({shortcut})", { shortcut: shortcutLabel(KEYS.toggleAll) })}>
          <EyeOff className="h-4 w-4" />
        </Button>

        <Divider />

        {session.status === "idle" ? (
          <Button data-press="listen" variant="ghost" size="md" onClick={listen} title={t("Start listening ({shortcut})", { shortcut: shortcutLabel(KEYS.listen) })}>
            <Mic className="h-4 w-4" />
            {t("Listen")}
          </Button>
        ) : (
          <div className="flex items-center gap-1">
            {/* While Finish waits, everything keeps its place: a second click on Finish must not hit the X. */}
            <div className="relative">
              {/* The timer doubles as the live-transcript toggle: closing that window must not strand the session. */}
              <Button
                variant={showing("transcript") ? "secondary" : "ghost"}
                size="md"
                disabled={finishing}
                className={cn("gap-1.5 text-xs tabular-nums", live ? "text-rose-300" : "text-white/70", finishing && "invisible")}
                onClick={() => api.invoke("panel:toggle", "transcript")}
                title={showing("transcript") ? t("Hide the live transcript") : t("Show the live transcript")}
              >
                <Dot className={cn(live && "animate-pulse bg-rose-400", paused && "bg-amber-400", connecting && "animate-pulse bg-sky-400")} />
                {elapsed}
                <Captions className="h-4 w-4 opacity-80" />
              </Button>
              {finishing && <span role="status" className="absolute inset-0 grid place-items-center text-xs font-medium text-white/70">{t("Finishing…")}</span>}
            </div>
            {session.practice && <span className="px-1 text-xs font-medium text-white/70">{t("Practice")}</span>}
            {live && !session.practice && (
              <Button variant="ghost" size="icon" disabled={finishing} onClick={() => run(() => api.invoke("session:pause"))} title={t("Pause")}>
                <Pause className="h-4 w-4" />
              </Button>
            )}
            {paused && !session.practice && (
              <Button variant="ghost" size="icon" disabled={finishing} onClick={() => run(() => api.invoke("session:resume"))} title={t("Resume")}>
                <Play className="h-4 w-4" />
              </Button>
            )}
            {/* The same place and size in every state, because the user presses it in the middle of a call. */}
            {session.screen && !session.practice && (
              <Button
                variant="ghost"
                size="icon"
                disabled={finishing}
                aria-pressed={session.screen === "on"}
                className={cn(session.screen === "on" && (paused ? "bg-amber-400/15 text-amber-300 hover:text-amber-200" : "bg-rose-500/20 text-rose-300 hover:text-rose-200"))}
                onClick={picture}
                title={pictureTitle}
                aria-label={pictureTitle}
              >
                <MonitorDot className={cn("h-4 w-4", session.screen === "starting" && "animate-pulse text-sky-300")} />
              </Button>
            )}
            {!session.practice && (
              <Button variant="ghost" size="icon" disabled={finishing} className="text-emerald-300 hover:text-emerald-200" onClick={finish} title={t("Finish and save meeting")}>
                <Check className="h-4 w-4" />
              </Button>
            )}
            {/* As wide as its question from the start, so that asking moves nothing. */}
            <Button
              ref={discardRef}
              variant={asking ? "danger" : "ghost"}
              className={cn("grid px-1.5 text-xs", !asking && "text-white/50")}
              onClick={discard}
              onKeyDown={(e) => e.repeat && e.preventDefault()}
              title={t("Discard session")}
            >
              <X className={cn("col-start-1 row-start-1 h-4 w-4 justify-self-center", asking && "invisible")} />
              <span className={cn("col-start-1 row-start-1", !asking && "invisible")}>{t("Discard?")}</span>
            </Button>
          </div>
        )}

        <Divider />

        <Button variant={showing("answers") ? "secondary" : "ghost"} size="icon" onClick={() => api.invoke("panel:toggle", "answers")} title={t("Answers and chat ({shortcut})", { shortcut: shortcutLabel(KEYS.chat) })}>
          <MessageSquare className="h-4 w-4" />
        </Button>
        <Button variant="ghost" size="icon" onClick={screenshot} title={t("Analyze screen ({shortcut})", { shortcut: shortcutLabel(KEYS.screenshot) })}>
          <Camera className="h-4 w-4" />
        </Button>
        <Button variant={showing("settings") ? "secondary" : "ghost"} size="icon" onClick={() => api.invoke("panel:toggle", "settings")} title={t("Settings")}>
          <Settings className="h-4 w-4" />
        </Button>

        <Divider />

        <Button data-press="always" variant="ghost" size="icon" className="text-rose-300/80 hover:text-rose-300" onClick={() => api.invoke("app:quit")} title={t("Quit Meetingly")}>
          <Power className="h-4 w-4" />
        </Button>
        <Grip />
      </div>
      {line && (
        // While something runs, a line is as wide as the buttons: a wider one would move them under the pointer.
        <div className={cn("mt-1 flex items-start gap-1 rounded-md bg-black/80 px-3 py-1 text-xs text-amber-200", session.status === "idle" ? "max-w-[520px]" : "w-0 min-w-full")}>
          <p className="line-clamp-3 min-w-0 flex-1" title={line}>{line}</p>
          {closes && (
            <button type="button" className="rounded p-0.5 text-white/60 hover:bg-white/10 hover:text-white" title={t("Close")} onClick={() => void api.invoke("app:notice-seen", closes)}>
              <X className="h-3 w-3" />
            </button>
          )}
        </div>
      )}
    </div>
  )
}

/** A faint handle at each end of the toolbar: a spot to drag it by that is never a button. */
function Grip() {
  return (
    <span aria-hidden className="grid h-6 w-3 shrink-0 grid-cols-2 content-center justify-items-center gap-y-[3px] opacity-25">
      {[0, 1, 2, 3, 4, 5].map((i) => (
        <i key={i} className="block h-[2px] w-[2px] rounded-full bg-white" />
      ))}
    </span>
  )
}

function Divider() {
  return <span className="mx-0.5 h-4 w-px bg-white/15" />
}
