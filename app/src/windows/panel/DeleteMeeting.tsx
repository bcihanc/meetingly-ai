import { useState } from "react"
import { Trash2 } from "lucide-react"
import type { MeetingView, TextFate } from "@shared/types"
import { t } from "@shared/i18n"
import { api } from "@/lib/api"
import { deletions, type Deletion } from "@/lib/deletion"
import { cn } from "@/lib/utils"
import { Button } from "@/components/ui/button"
import { AskFirst } from "./AskFirst"

/** "Delete…" on an opened meeting: what goes, when there is a choice, and then one question. */
export function useDeleting(meeting: MeetingView | null | undefined, answers: boolean, onDeleted: (stays: string | null) => void) {
  const [open, setOpen] = useState(false)
  const [chosen, setChosen] = useState<Deletion["what"] | null>(null)
  const [textFile, setTextFile] = useState<TextFate | null>(null)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)

  const choices = meeting ? deletions(meeting, answers, textFile) : []
  // By its name, so that the question says what is there now.
  const deletion = choices.find((choice) => choice.what === chosen)
  const close = () => {
    setOpen(false)
    setChosen(null)
  }
  const choose = async (what: Deletion["what"]) => {
    if (!meeting) return
    if (what === "meeting") {
      setBusy(true)
      try {
        // Asked only now, because macOS can want to know from the user whether the app may look into Documents.
        setTextFile(await api.invoke("meetings:text-file", meeting.id))
      } catch (err) {
        setError((err as Error).message)
        return close()
      } finally {
        setBusy(false)
      }
    }
    setOpen(true)
    setChosen(what)
  }
  const press = () => {
    setError(null)
    if (open) return close()
    if (choices.length === 1) return void choose(choices[0].what)
    setOpen(true)
  }
  const run = async ({ what }: Deletion) => {
    if (!meeting) return
    setBusy(true)
    try {
      if (what === "meeting") return onDeleted(await api.invoke("meetings:delete", meeting.id))
      await api.invoke("meetings:delete-recording", meeting.id, what)
    } catch (err) {
      setError((err as Error).message)
    } finally {
      setBusy(false)
      close()
    }
  }
  return { open, choices, deletion, busy, error, press, close, choose, run }
}

type Deleting = ReturnType<typeof useDeleting>

export function DeleteButton({ deleting }: { deleting: Deleting }) {
  return (
    <Button variant="outline" size="sm" className={cn("h-6 px-2 text-[11px]", deleting.open && "bg-white/15")} disabled={deleting.busy} aria-expanded={deleting.open} onClick={deleting.press}>
      <Trash2 className="h-3 w-3" />
      {t("Delete…")}
    </Button>
  )
}

export function DeleteChoices({ deleting }: { deleting: Deleting }) {
  const { open, choices, deletion, busy, error, close, choose, run } = deleting
  if (error) return <p role="alert" className="selectable mt-1 break-words text-[11px] text-rose-300">{error}</p>
  if (!open) return null
  // Without a choice made, or when what was chosen is gone meanwhile.
  if (deletion) return <AskFirst key={deletion.what} question={deletion.question} busy={busy} onYes={() => void run(deletion)} onNo={close} />
  return (
    <div role="group" aria-label={t("Delete…")} className="mt-1 flex flex-wrap gap-1 rounded-md border border-white/10 bg-white/5 p-1.5">
      {choices.map(({ what, label }) => (
        <Button key={what} variant="secondary" size="sm" className="h-6 px-2 text-[11px]" disabled={busy} onClick={() => void choose(what)}>{label}</Button>
      ))}
      <Button variant="ghost" size="sm" className="h-6 px-2 text-[11px]" disabled={busy} onClick={close}>{t("Cancel")}</Button>
    </div>
  )
}
