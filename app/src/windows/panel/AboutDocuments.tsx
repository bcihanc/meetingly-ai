import { useEffect, useRef, useState } from "react"
import { Plus, Trash2 } from "lucide-react"
import type { DocumentInfo } from "@shared/types"
import { getLocale, t } from "@shared/i18n"
import { api } from "@/lib/api"
import { DOCUMENT_ENDINGS, fileRefusal } from "@/lib/meetings"
import { Button } from "@/components/ui/button"
import { Textarea, Toggle } from "@/components/ui/fields"

/** What an answer gets of the documents at most; over it, only parts of them go along (documents.rs). */
const ANSWER_CHARS = 12_000
const MAX_TEXT_CHARS = 1_000_000

/** A file's text that is read and not saved yet. */
type Extracted = { name: string; text: string }

const characters = (n: number) => t("{n} characters", { n: n.toLocaleString(getLocale()) })

const base64 = (file: File) =>
  new Promise<string>((resolve, reject) => {
    const reader = new FileReader()
    reader.onload = () => resolve((reader.result as string).split(",")[1] ?? "")
    reader.onerror = () => reject(new Error(t("This file could not be read.")))
    reader.readAsDataURL(file)
  })

export function useDocuments() {
  const [list, setList] = useState<DocumentInfo[]>([])
  const [reading, setReading] = useState<string | null>(null)
  const [extracted, setExtracted] = useState<Extracted | null>(null)
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState<string | null>(null)

  const run = async (action: () => Promise<void>) => {
    setError(null)
    try {
      await action()
    } catch (err) {
      setError((err as Error).message)
    }
  }
  useEffect(() => {
    void run(async () => setList(await api.invoke("documents:list")))
  }, [])

  const read = (file: File) =>
    run(async () => {
      const refusal = fileRefusal(file.name, file.size)
      if (refusal) throw new Error(refusal)
      setReading(file.name)
      try {
        const { text } = await api.invoke("documents:extract", file.name, await base64(file))
        setExtracted({ name: file.name, text })
      } finally {
        setReading(null)
      }
    })

  const save = () =>
    run(async () => {
      if (!extracted) return
      setSaving(true)
      try {
        setList(await api.invoke("documents:add", extracted.name, extracted.text))
        setExtracted(null)
      } finally {
        setSaving(false)
      }
    })

  return {
    list,
    reading,
    extracted,
    saving,
    error,
    read,
    save,
    edit: (text: string) => setExtracted((e) => e && { ...e, text }),
    discard: () => {
      setExtracted(null)
      setError(null)
    },
    toggle: (id: string, enabled: boolean) => run(async () => setList(await api.invoke("documents:toggle", id, enabled))),
    remove: (id: string) => run(async () => setList(await api.invoke("documents:remove", id)))
  }
}

export type Documents = ReturnType<typeof useDocuments>

export function DocumentList({ documents }: { documents: Documents }) {
  const { list, reading, error } = documents
  const input = useRef<HTMLInputElement>(null)
  // The document whose removal waits for the second click.
  const [removing, setRemoving] = useState<string | null>(null)
  // Both appear under the button that was pressed, which may be at the bottom of the page.
  const status = useRef<HTMLDivElement>(null)
  useEffect(() => {
    if (error || reading !== null) status.current?.scrollIntoView({ block: "nearest" })
  }, [error, reading])
  const on = list.reduce((sum, d) => sum + (d.enabled ? d.chars : 0), 0)

  return (
    <section className="space-y-1 border-t border-white/10 pt-2">
      <div className="flex items-start gap-2">
        <div className="min-w-0 flex-1">
          <h3 className="text-[12px] font-medium text-white/90">{t("Documents")}</h3>
          <p className="text-[10.5px] leading-snug text-white/40">{t("Files are read on this computer. Their text goes to your AI with every answer and every automatic check of what was heard.")}</p>
        </div>
        <Button variant="secondary" size="sm" className="h-6 px-2 text-[11px]" disabled={reading !== null} onClick={() => input.current?.click()}>
          <Plus className="h-3 w-3" /> {t("Add file")}
        </Button>
        <input
          ref={input}
          type="file"
          accept={DOCUMENT_ENDINGS.join(",")}
          className="hidden"
          onChange={(e) => {
            const file = e.target.files?.[0]
            // So that the same file can be chosen again.
            e.target.value = ""
            if (file) void documents.read(file)
          }}
        />
      </div>
      <div ref={status}>
        {error && <p role="alert" className="selectable break-words text-[11px] text-rose-300">{error}</p>}
        {reading !== null && <p className="animate-pulse break-all text-[11.5px] text-white/45">{t("Reading {name}…", { name: reading })}</p>}
      </div>
      {list.length > 0 && (
        <ul>
          {list.map((d) => (
            <li key={d.id} className="flex items-center gap-2 py-0.5">
              <span className="min-w-0 flex-1 truncate text-[12px] text-white/85" title={d.name}>{d.name}</span>
              <span className="shrink-0 text-[10.5px] tabular-nums text-white/40">{characters(d.chars)}</span>
              <Toggle size="sm" checked={d.enabled} onChange={(enabled) => void documents.toggle(d.id, enabled)} label={d.name} />
              {removing === d.id ? (
                <Button
                  key="confirm"
                  variant="danger"
                  size="sm"
                  className="h-6 px-2 text-[11px]"
                  autoFocus
                  onBlur={() => setRemoving(null)}
                  onClick={() => {
                    setRemoving(null)
                    void documents.remove(d.id)
                  }}
                >
                  {t("Remove?")}
                </Button>
              ) : (
                <Button key="remove" variant="ghost" size="icon-sm" className="h-6 w-6" onClick={() => setRemoving(d.id)} title={t("Remove")} aria-label={t("Remove")}>
                  <Trash2 className="h-3 w-3" />
                </Button>
              )}
            </li>
          ))}
        </ul>
      )}
      {on > ANSWER_CHARS && (
        <p className="text-[10.5px] leading-snug text-amber-200/80">{t("Together these are longer than 12,000 characters, so each answer gets the parts that match the question, and the beginning of each document as far as there is room.")}</p>
      )}
    </section>
  )
}

/** The text of the file just read, to correct before it is saved. It takes the page's place until then. */
export function DocumentReview({ documents, extracted }: { documents: Documents; extracted: Extracted }) {
  const chars = [...extracted.text].length
  const tooLong = chars > MAX_TEXT_CHARS
  return (
    <div className="flex min-h-0 flex-1 flex-col gap-1 px-2.5 py-2">
      <div className="flex items-baseline gap-2">
        <h3 className="min-w-0 flex-1 truncate text-[12px] font-medium text-white/90" title={extracted.name}>{extracted.name}</h3>
        <span className="shrink-0 text-[10.5px] tabular-nums text-white/40">{characters(chars)}</span>
      </div>
      <p className="text-[10.5px] leading-snug text-white/40">{t("The text read from the file. Correct it if needed, then save it.")}</p>
      <Textarea
        value={extracted.text}
        onChange={(e) => documents.edit(e.target.value)}
        aria-label={extracted.name}
        className="scroll min-h-0 flex-1 resize-none px-2 py-1.5 text-[12px]"
      />
      {tooLong && <p className="text-[11px] text-rose-300">{t("The text of this file is too long. Split it into smaller files.")}</p>}
      {documents.error && <p role="alert" className="selectable break-words text-[11px] text-rose-300">{documents.error}</p>}
      <div className="flex justify-end gap-1">
        <Button variant="ghost" size="sm" onClick={documents.discard}>{t("Cancel")}</Button>
        <Button variant="primary" size="sm" disabled={documents.saving || tooLong || !extracted.text.trim()} onClick={() => void documents.save()}>{t("Save")}</Button>
      </div>
    </div>
  )
}
