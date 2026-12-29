import { useEffect, useRef, useState } from "react"
import { ArrowLeft } from "lucide-react"
import { DEFAULT_SYSTEM_PROMPT, type Prompt, type SettingsView } from "@shared/types"
import { t } from "@shared/i18n"
import { api } from "@/lib/api"
import { cn } from "@/lib/utils"
import { Button } from "@/components/ui/button"
import { Input, Textarea } from "@/components/ui/fields"
import { DocumentList, DocumentReview, useDocuments } from "./AboutDocuments"

/** Whether the page is open, and the question it asks before unsaved text on it is thrown away. */
export function useAboutPage() {
  const [open, setOpen] = useState(false)
  // Set by the page; a ref, so that the Escape key's listener reads the present value.
  const unsaved = useRef(false)
  // What was asked for while there was unsaved text; the question is on screen while this is set.
  const [leaving, setLeaving] = useState<{ then: () => void } | null>(null)

  const close = () => {
    unsaved.current = false
    setLeaving(null)
    setOpen(false)
  }
  return {
    open,
    leaving,
    unsaved,
    show: () => setOpen(true),
    close,
    /** Does `then` now, or first asks whether to throw the unsaved text away. */
    leave: (then: () => void) => (unsaved.current ? setLeaving({ then }) : then()),
    stay: () => setLeaving(null),
    discard: () => {
      const then = leaving?.then
      close()
      then?.()
    }
  }
}

export type AboutPage = ReturnType<typeof useAboutPage>

/** What is typed and differs from the stored prompt `id`. A field not typed in follows the settings. */
type Draft = { id?: string; content?: string; notes?: string; name?: string }

const promptOf = (settings: SettingsView, id: string | undefined): Prompt =>
  settings.prompts.find((p) => p.id === id) ?? settings.prompts.find((p) => p.id === settings.activePromptId) ?? settings.prompts[0]

/** The name of the user, the instructions and background notes of the active prompt, and the documents that go along with answers. */
export function AboutMe({ page, settings, update }: {
  page: AboutPage
  settings: SettingsView
  update: (patch: Partial<SettingsView>) => Promise<void>
}) {
  const documents = useDocuments()
  const [draft, setDraft] = useState<Draft>({})
  const [saving, setSaving] = useState(false)
  const [saved, setSaved] = useState(false)
  const [error, setError] = useState<string | null>(null)

  // The draft's own prompt, so that a change of the active one from outside cannot move typed text to another.
  const prompt = promptOf(settings, draft.id)
  const stored = { content: prompt.content, notes: prompt.notes ?? "", name: settings.userName }
  const content = draft.content ?? stored.content
  const notes = draft.notes ?? stored.notes
  const name = draft.name ?? stored.name
  const changed = content !== stored.content || notes !== stored.notes || name !== stored.name

  const edit = (field: "content" | "notes" | "name", value: string) => {
    setSaved(false)
    setDraft((d) => {
      const next: Draft = { ...d, [field]: value === stored[field] ? undefined : value }
      next.id = next.content === undefined && next.notes === undefined ? undefined : prompt.id
      return next
    })
  }

  const unsaved = changed || documents.extracted !== null
  useEffect(() => {
    page.unsaved.current = unsaved
    // Nothing left to ask about.
    if (!unsaved && page.leaving) page.stay()
  })
  useEffect(() => () => void (page.unsaved.current = false), [])

  useEffect(() => {
    if (!saved) return
    const timer = setTimeout(() => setSaved(false), 1500)
    return () => clearTimeout(timer)
  }, [saved])

  const save = async () => {
    setSaving(true)
    setError(null)
    try {
      // The newest list, so that whatever else changed in it since the page opened stays.
      const now = await api.invoke("settings:get")
      const id = promptOf(now, draft.id).id
      const sent = draft
      const prompts = now.prompts.map((p) => (p.id === id ? { ...p, content: sent.content ?? p.content, notes: sent.notes ?? p.notes } : p))
      await update({ prompts, userName: sent.name ?? now.userName })
      // What was typed while saving stays.
      setDraft((d) => {
        const next: Draft = { content: d.content === sent.content ? undefined : d.content, notes: d.notes === sent.notes ? undefined : d.notes, name: d.name === sent.name ? undefined : d.name }
        return next.content === undefined && next.notes === undefined ? { name: next.name } : { ...next, id: d.id }
      })
      setSaved(true)
    } catch (err) {
      setError((err as Error).message)
    } finally {
      setSaving(false)
    }
  }

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="flex shrink-0 items-center gap-1 border-b border-white/10 p-1.5">
        <Button variant="ghost" size="icon-sm" onClick={() => page.leave(page.close)} title={t("Back to the settings")} aria-label={t("Back to the settings")}>
          <ArrowLeft className="h-3.5 w-3.5" />
        </Button>
        <h2 className="min-w-0 flex-1 truncate text-[12.5px] font-semibold text-white">{t("About me and instructions")}</h2>
      </div>
      {documents.extracted && <DocumentReview documents={documents} extracted={documents.extracted} />}
      {/* Stays mounted under a file's text, so the page is at the same place afterwards. */}
      <div className={cn("scroll min-h-0 flex-1 space-y-3 px-2.5 py-2", documents.extracted && "hidden")}>
        <Field label={t("Your name")} hint={t("A task that somebody gives you by name is then yours in the report. Your name goes only to the model that writes the report.")}>
          <Input value={name} maxLength={60} autoComplete="off" spellCheck={false} onChange={(e) => edit("name", e.target.value)} aria-label={t("Your name")} className="h-8 px-2 py-1 text-[12px]" />
        </Field>
        <Field label={t("Instructions")} hint={t("How answers should sound and what to look out for.")}>
          <Textarea value={content} onChange={(e) => edit("content", e.target.value)} aria-label={t("Instructions")} className={cn(TEXT, "min-h-[104px]")} />
          <Button variant="ghost" size="sm" className="h-6 px-2 text-[11px]" disabled={content === DEFAULT_SYSTEM_PROMPT} onClick={() => edit("content", DEFAULT_SYSTEM_PROMPT)}>
            {t("Reset instructions")}
          </Button>
        </Field>
        <Field label={t("Background notes")} hint={t("Facts about you: role, company, projects, numbers.")}>
          <Textarea value={notes} onChange={(e) => edit("notes", e.target.value)} aria-label={t("Background notes")} className={cn(TEXT, "min-h-[80px]")} />
        </Field>
        <DocumentList documents={documents} />
      </div>
      {page.leaving ? (
        <div role="alertdialog" aria-label={t("Discard your changes?")} className="flex shrink-0 items-center gap-1 border-t border-amber-400/25 bg-amber-500/10 p-1.5">
          <p className="min-w-0 flex-1 pl-1 text-[12px] text-amber-100">{t("Discard your changes?")}</p>
          <Button variant="danger" size="sm" onClick={page.discard}>{t("Discard")}</Button>
          <Button variant="secondary" size="sm" onClick={page.stay}>{t("Keep editing")}</Button>
        </div>
      ) : !documents.extracted && (
        <div className="flex shrink-0 items-center gap-2 border-t border-white/10 p-1.5">
          <p role="alert" className="selectable min-w-0 flex-1 break-words pl-1 text-[11px] text-rose-300">{error}</p>
          <Button variant="primary" size="sm" disabled={saving || !changed || !content.trim()} onClick={() => void save()}>
            {saved && !changed ? t("Saved") : t("Save")}
          </Button>
        </div>
      )}
    </div>
  )
}

const TEXT = "scroll px-2 py-1.5 text-[12px]"

function Field({ label, hint, children }: { label: string; hint: string; children: React.ReactNode }) {
  return (
    <section>
      <h3 className="text-[12px] font-medium text-white/90">{label}</h3>
      <p className="mb-1 text-[10.5px] leading-snug text-white/40">{hint}</p>
      {children}
    </section>
  )
}
