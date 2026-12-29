import { useRef } from "react"
import { t } from "@shared/i18n"
import { tooSoon } from "@/lib/toolbar"
import { Button } from "@/components/ui/button"

/**
 * The one question before something goes for good. It stands where the button before it was, so a press that comes too
 * soon is a double click and no answer.
 */
export function AskFirst({ question, busy, onYes, onNo }: { question: string; busy: boolean; onYes: () => void; onNo: () => void }) {
  const shown = useRef(performance.now())
  return (
    <div
      role="alertdialog"
      aria-label={question}
      className="mt-1 rounded-md border border-amber-400/25 bg-amber-500/10 p-1.5"
      onKeyDown={(e) => {
        if (e.key !== "Escape") return
        // Not the panel's own Escape, which would hide it.
        e.stopPropagation()
        onNo()
      }}
    >
      <p className="whitespace-pre-line break-words text-[11px] leading-snug text-amber-100">{question}</p>
      <div className="mt-1 flex justify-end gap-1">
        <Button variant="danger" size="sm" className="h-6 px-2 text-[11px]" disabled={busy} onClick={() => !tooSoon(shown.current, undefined, performance.now()) && onYes()}>{t("Delete")}</Button>
        <Button autoFocus variant="ghost" size="sm" className="h-6 px-2 text-[11px]" disabled={busy} onClick={onNo}>{t("Cancel")}</Button>
      </div>
    </div>
  )
}
