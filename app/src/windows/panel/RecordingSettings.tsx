import { useEffect, useState } from "react"
import { t } from "@shared/i18n"
import { api } from "@/lib/api"
import { formatSize } from "@/lib/format"
import { useEvent } from "@/lib/hooks"
import { cn } from "@/lib/utils"
import { Button } from "@/components/ui/button"
import { AskFirst } from "./AskFirst"
import { SettingRow } from "./SettingRow"

/** The space that all recordings take, and the button that gives it back. */
export function RecordingSettings() {
  const [bytes, setBytes] = useState<number | null>(null)
  const [asking, setAsking] = useState(false)
  const [busy, setBusy] = useState(false)
  const [line, setLine] = useState<{ text: string; failed: boolean } | null>(null)

  const look = () => void api.invoke("recordings:size").then(setBytes)
  useEffect(look, [])
  // Also when a recording was packed or deleted.
  useEvent("meetings:changed", look)

  const run = async () => {
    setBusy(true)
    try {
      const stays = await api.invoke("recordings:delete-all")
      setLine(stays === null ? null : { text: stays, failed: false })
    } catch (err) {
      setLine({ text: (err as Error).message, failed: true })
    } finally {
      setBusy(false)
      setAsking(false)
      look()
    }
  }

  const size = bytes === null ? "" : formatSize(bytes)
  return (
    <div>
      <SettingRow label={t("Recordings")} detail={bytes === null ? undefined : bytes ? t("Recordings take {size}.", { size }) : t("There are no recordings.")}>
        {Boolean(bytes) && !asking && (
          <Button variant="secondary" size="sm" className="h-6 shrink-0 px-2 text-[11px]" onClick={() => { setLine(null); setAsking(true) }}>
            {t("Delete all recordings")}
          </Button>
        )}
      </SettingRow>
      {asking && (
        <div className="pb-2">
          <AskFirst
            question={[t("The sound and the picture of every meeting will be deleted ({size}).", { size }), t("The transcripts and the reports stay."), t("This cannot be undone.")].join(" ")}
            busy={busy}
            onYes={() => void run()}
            onNo={() => setAsking(false)}
          />
        </div>
      )}
      {line && <p role={line.failed ? "alert" : "status"} className={cn("break-words pb-1.5 text-[11px]", line.failed ? "text-rose-300" : "text-amber-200")}>{line.text}</p>}
    </div>
  )
}
