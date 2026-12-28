import { useEffect, useState } from "react"
import { X } from "lucide-react"
import { DEFAULT_SHORTCUTS, SHORTCUT_LABELS, type SettingsView, type ShortcutAction } from "@shared/types"
import { t } from "@shared/i18n"
import { api, isMac, shortcutLabel } from "@/lib/api"
import { readKeys, sameKeysAs, SHORTCUT_ACTIONS, takenFromApps } from "@/lib/shortcuts"
import { cn } from "@/lib/utils"
import { Button } from "@/components/ui/button"

/**
 * The keys of every action. A press on them records new ones: until keys are chosen, Escape, a click elsewhere or
 * another window, the app's own shortcuts are off, so that pressing the present ones does nothing.
 */
export function ShortcutList({ settings, update }: {
  settings: SettingsView
  update: (patch: Partial<SettingsView>) => Promise<void>
}) {
  const { shortcuts, shortcutConflicts } = settings
  const [recording, setRecording] = useState<ShortcutAction | null>(null)
  const [refused, setRefused] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)

  const save = async (patch: Partial<SettingsView["shortcuts"]>) => {
    setError(null)
    try {
      await update({ shortcuts: { ...shortcuts, ...patch } })
    } catch (err) {
      setError((err as Error).message)
    }
  }

  // Going from one row to the next is one recording: an off and an on right after each other could change places.
  const on = recording !== null
  useEffect(() => {
    if (!on) return undefined
    void api.invoke("shortcuts:pause", true)
    return () => void api.invoke("shortcuts:pause", false)
  }, [on])
  useEffect(() => {
    if (!recording) return undefined
    setRefused(null)
    const stop = () => setRecording(null)
    let chosen = false
    // Before anything else on the page: Escape would hide the panel, and Enter would press the button.
    const onKey = (e: KeyboardEvent) => {
      e.preventDefault()
      e.stopImmediatePropagation()
      if (e.type === "keyup" || e.repeat || chosen) return
      if (e.code === "Escape") return stop()
      const pressed = readKeys(e, isMac)
      if (!pressed) return
      if ("refused" in pressed) return setRefused(pressed.refused)
      chosen = true
      void save({ [recording]: pressed.keys }).then(stop)
    }
    const onPress = (e: PointerEvent) => {
      if (!(e.target as Element).closest("[data-keys]")) stop()
    }
    window.addEventListener("keydown", onKey, true)
    window.addEventListener("keyup", onKey, true)
    window.addEventListener("pointerdown", onPress, true)
    window.addEventListener("blur", stop)
    return () => {
      window.removeEventListener("keydown", onKey, true)
      window.removeEventListener("keyup", onKey, true)
      window.removeEventListener("pointerdown", onPress, true)
      window.removeEventListener("blur", stop)
    }
  }, [recording])

  const note = (action: ShortcutAction) => {
    if (recording === action) return refused
    const other = sameKeysAs(action, shortcuts)
    if (other) return t("Same keys as “{action}”.", { action: t(SHORTCUT_LABELS[other]) })
    if (shortcutConflicts.includes(action)) return t("These keys do not work. Another app may be using them.")
    return takenFromApps(shortcuts[action]) ? t("{keys} no longer works in other apps.", { keys: shortcutLabel(shortcuts[action]) }) : null
  }

  return (
    <div className="pb-2">
      <ul>
        {SHORTCUT_ACTIONS.map((action) => {
          const keys = shortcuts[action]
          const label = t(SHORTCUT_LABELS[action])
          const problem = note(action)
          return (
            <li key={action} className="py-0.5">
              <div className="flex items-center gap-1.5">
                <span className="min-w-0 flex-1 truncate text-[11.5px] text-white/75" title={label}>{label}</span>
                <button
                  type="button"
                  data-keys
                  onClick={() => setRecording(recording === action ? null : action)}
                  aria-label={`${label}: ${shortcutLabel(keys)}`}
                  title={t("Click, then press the new keys")}
                  className={cn(
                    "h-6 min-w-[84px] shrink-0 rounded border px-2 text-[11.5px] transition-colors",
                    recording === action
                      ? "border-sky-400/60 bg-sky-500/20 text-sky-100"
                      : problem
                        ? "border-amber-400/40 bg-amber-500/10 text-amber-100 hover:bg-amber-500/20"
                        : "border-white/[0.12] bg-white/5 hover:bg-white/10",
                    recording !== action && !problem && (keys ? "text-white" : "text-white/40")
                  )}
                >
                  {recording === action ? t("Press the keys…") : keys ? shortcutLabel(keys) : t("Off")}
                </button>
                <Button
                  variant="ghost"
                  size="icon-sm"
                  className={cn("h-6 w-6", !keys && "invisible")}
                  disabled={!keys}
                  onClick={() => void save({ [action]: "" })}
                  title={t("Turn the shortcut off")}
                  aria-label={`${t("Turn the shortcut off")}: ${label}`}
                >
                  <X className="h-3 w-3" />
                </Button>
              </div>
              {problem && <p role="status" className="text-right text-[10.5px] leading-snug text-amber-200/90">{problem}</p>}
            </li>
          )
        })}
      </ul>
      {error && <p role="alert" className="mt-1 break-words text-[11px] text-rose-300">{error}</p>}
      <div className="mt-1 flex items-center gap-2">
        <p className="min-w-0 flex-1 text-[10.5px] leading-snug text-white/40">{t("These keys work everywhere. Change them when another app uses them too.")}</p>
        <Button variant="ghost" size="sm" className="h-6 px-2 text-[11px]" onClick={() => void save(DEFAULT_SHORTCUTS[isMac ? "mac" : "other"])}>{t("Reset")}</Button>
      </div>
    </div>
  )
}
