import { useLayoutEffect, useRef, useState } from "react"
import type { MeetingView } from "@shared/types"
import { t } from "@shared/i18n"
import { api } from "@/lib/api"
import { useSettings } from "@/lib/hooks"
import { reportAgain } from "@/lib/meetings"
import { cn } from "@/lib/utils"
import { Button } from "@/components/ui/button"

/**
 * Above a report: the names in it that may be wrong, and that it is not whole or older than the meeting, with the button that
 * writes it again. That costs a request, so the app never does it by itself.
 */
export function ReportAgain({ meeting }: { meeting: MeetingView }) {
  const [settings] = useSettings()
  const [asking, setAsking] = useState(false)
  const [refused, setRefused] = useState<string | null>(null)
  const { openNames } = meeting
  const again = reportAgain(meeting, settings ? (settings.privateModel?.destination ?? null) : undefined)
  const off = asking || Boolean(again?.writing)

  // The button goes when the new report is there, and the user goes on at its beginning.
  const pressed = useRef(false)
  useLayoutEffect(() => {
    if (again || !pressed.current) return
    pressed.current = false
    if (document.activeElement === document.body) document.querySelector<HTMLElement>("[data-report]")?.focus({ preventScroll: true })
  })
  if (!again && !openNames.length) return null

  const write = async () => {
    if (off) return
    pressed.current = true
    setAsking(true)
    setRefused(null)
    try {
      await api.invoke("meetings:report", meeting.id, true)
    } catch (err) {
      setRefused((err as Error).message)
    } finally {
      setAsking(false)
    }
  }
  const error = refused ?? again?.error
  return (
    <div role="group" aria-label={t("About this report")} className="space-y-1 rounded-md border border-amber-400/25 bg-amber-500/10 px-2 py-1.5 text-[11px] leading-snug text-amber-100">
      {openNames.length > 0 && <p className="break-words">{t("This report uses names that nobody has confirmed: {names}", { names: openNames.join(", ") })}</p>}
      {again?.cut && <p className="break-words">{again.cut}</p>}
      {again?.outdated && !again.writing && <p className="break-words">{t("The names or the transcript have changed since this report was written.")}</p>}
      {again?.writing && <p role="status" className="animate-pulse">{t("Making the report… A local model can take a few minutes.")}</p>}
      {error && !again?.writing && <p role="alert" className="break-words text-rose-300">{error}</p>}
      {again?.label && (
        <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
          <Button variant="secondary" size="sm" className={cn("h-6 max-w-full px-2 text-[11px]", off && "opacity-40")} disabled={again.missing !== null} aria-disabled={off} title={again.label} onClick={() => void write()}>
            <span className="truncate">{again.label}</span>
          </Button>
          {again.missing && (
            <>
              <span>{again.missing}</span>
              <Button variant="outline" size="sm" className="h-6 px-2 text-[11px]" onClick={() => void api.invoke("panel:show", "settings")}>{t("Set up a private model")}</Button>
            </>
          )}
        </div>
      )}
    </div>
  )
}
