import { useEffect, useState } from "react"
import { KeyRound } from "lucide-react"
import { t } from "@shared/i18n"
import { api } from "@/lib/api"
import { useEvent, useSettings } from "@/lib/hooks"
import { EndpointForm } from "./EndpointForm"

/**
 * The endpoint under the answers: the form until one is saved or when the tray menu asks for it
 * ("Use your own API key…"), otherwise one line naming it.
 */
export function KeyBar() {
  const [settings] = useSettings()
  const [open, setOpen] = useState(false)
  // Opened from the tray; the pending flag covers a panel that wasn't loaded yet when the tray asked.
  useEffect(() => {
    void api.invoke("ownkey:pending").then((pending) => pending && setOpen(true))
  }, [])
  useEvent("ownkey:open", () => {
    setOpen(true)
    void api.invoke("ownkey:pending")
  })

  // The form reads the saved endpoint only when it mounts, so wait for the settings.
  if (!settings) return null
  const ownKey = settings.ownKey
  if (open || !ownKey) {
    return (
      <EndpointForm
        title={t("Use your own API key")}
        note={t("Answers go straight to this provider. The key stays on this computer.")}
        current={ownKey}
        onModels={(input) => api.invoke("ownkey:models", input)}
        onSave={async (input) => {
          await api.invoke("ownkey:save", input)
          setOpen(false)
        }}
        onClose={ownKey ? () => setOpen(false) : undefined}
      />
    )
  }
  return (
    <div className="flex items-center gap-1.5 border-t border-white/10 px-2.5 py-1 text-[11px] text-white/45">
      <KeyRound className="h-3 w-3 shrink-0" />
      <span className="min-w-0 flex-1 truncate" title={ownKey.baseUrl}>
        {t("Your own key: {model} at {host}", { model: ownKey.model, host: hostOf(ownKey.baseUrl) })}
      </span>
      <button type="button" className="font-medium text-sky-300 hover:text-sky-200" onClick={() => setOpen(true)}>
        {t("Change")}
      </button>
      <button type="button" className="font-medium text-white/55 hover:text-white" onClick={() => void api.invoke("ownkey:clear").catch(() => {})}>
        {t("Stop using")}
      </button>
    </div>
  )
}

function hostOf(url: string): string {
  try {
    return new URL(url).host
  } catch {
    return url
  }
}
