import { useEffect, useId, useRef, useState, type ReactNode } from "react"
import { KeyRound } from "lucide-react"
import { OWN_KEY_PRESETS, type OwnKeyInput, type OwnKeyView } from "@shared/types"
import { t } from "@shared/i18n"
import { onThisNetwork } from "@/lib/address"
import { cn } from "@/lib/utils"
import { Button } from "@/components/ui/button"

/**
 * One OpenAI-compatible endpoint: address, key and model. The model list loads from the endpoint when the model field
 * gets the focus: by then the address and the key belong together, because a new address clears a typed key. Save checks
 * everything with one tiny request. Extra fields passed as children sit under the model, in the same grid. When onSave
 * answers with a confirmHost, nothing was sent or saved: the form asks `question` first and then sends the same input
 * again as confirmed. Whatever onSave throws is shown under the fields; the browser's own checks are off.
 */
export function EndpointForm({ title, note, current, defaultBaseUrl = OWN_KEY_PRESETS[0].baseUrl, localHint, question, onModels, onSave, onClose, children }: {
  title: string
  note: string
  current: OwnKeyView | null
  defaultBaseUrl?: string
  /** What to look out for with a server on this computer or network. */
  localHint?: string
  question: (asked: { host: string; unencrypted: boolean }) => string
  onModels: (input: OwnKeyInput) => Promise<string[]>
  onSave: (input: OwnKeyInput) => Promise<{ confirmHost: string | null; unencrypted: boolean } | void>
  onClose?: () => void
  children?: ReactNode
}) {
  const id = useId()
  const [baseUrl, setBaseUrl] = useState<string>(current?.baseUrl ?? defaultBaseUrl)
  const [key, setKey] = useState("")
  const [model, setModel] = useState(current?.model ?? "")
  const [models, setModels] = useState<string[]>([])
  const [modelsNote, setModelsNote] = useState<string | null>(null)
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState<string | null>(null)
  // What waits for a yes; any edit drops it, so the yes is always to the host that was named.
  const [confirm, setConfirm] = useState<{ host: string; unencrypted: boolean; input: OwnKeyInput } | null>(null)
  const keepsSavedKey = Boolean(current?.hasKey && current.baseUrl === baseUrl.trim().replace(/\/+$/, ""))
  const preset = OWN_KEY_PRESETS.find((p) => p.baseUrl === baseUrl)?.label

  // The address and key that the list is asked for, so that a late answer is not taken for that of a newer pair.
  const listed = useRef("")
  const loadModels = async () => {
    const pair = `${baseUrl}\n${key}`
    if (!/^https?:\/\/\S+/i.test(baseUrl.trim()) || listed.current === pair) return
    listed.current = pair
    setModelsNote(null)
    try {
      const list = await onModels({ baseUrl, key })
      if (listed.current !== pair) return
      setModels(list)
      setModelsNote(list.length ? null : t("This endpoint lists no models: type the model name."))
    } catch (err) {
      if (listed.current !== pair) return
      // Asked again the next time.
      listed.current = ""
      setModels([])
      setModelsNote(`${invokeError(err)} ${t("Couldn't load the model list: type the model name.")}`)
    }
  }
  const changeAddress = (url: string) => {
    if (url === baseUrl) return
    // A key typed for one address never goes to another one.
    setModelsNote(key ? t("Enter the key again: it was for the address before.") : null)
    setKey("")
    setBaseUrl(url)
    setModels([])
    setConfirm(null)
    listed.current = ""
  }
  useEffect(() => {
    if (current) void loadModels()
  }, [])

  const save = async (input: OwnKeyInput = { baseUrl, key, model }, confirmed?: boolean) => {
    setSaving(true)
    setError(null)
    setConfirm(null)
    try {
      const answer = await onSave(confirmed ? { ...input, confirmed } : input)
      if (answer?.confirmHost) setConfirm({ host: answer.confirmHost, unencrypted: answer.unencrypted, input })
      else onClose?.()
    } catch (err) {
      setError(invokeError(err))
    } finally {
      setSaving(false)
    }
  }

  const field = "h-6 min-w-0 rounded border border-white/[0.12] bg-white/5 px-2 text-[11.5px] text-white placeholder:text-white/30 focus:border-white/35 focus:outline-none"
  return (
    <form
      className="border-t border-white/10 bg-white/[0.03] px-2.5 py-2 text-[11.5px] text-white/70"
      noValidate
      onSubmit={(e) => {
        e.preventDefault()
        void save()
      }}
      onChange={() => setConfirm(null)}
    >
      <div className="mb-1.5 flex items-center gap-1.5">
        <KeyRound className="h-3 w-3 text-white/50" />
        <span className="font-medium text-white/90">{title}</span>
        <span className="ml-auto flex gap-1">
          {OWN_KEY_PRESETS.map((p) => (
            <button
              key={p.label}
              type="button"
              className={cn("rounded px-1.5 py-0.5 text-[10.5px]", baseUrl === p.baseUrl ? "bg-white/15 text-white" : "text-white/50 hover:bg-white/10 hover:text-white")}
              onClick={() => changeAddress(p.baseUrl)}
            >
              {p.label}
            </button>
          ))}
        </span>
      </div>
      <div className="grid grid-cols-[auto_1fr] items-center gap-x-2 gap-y-1">
        <label htmlFor={`${id}url`} className="text-white/50">{t("API address")}</label>
        <input id={`${id}url`} className={field} value={baseUrl} onChange={(e) => changeAddress(e.target.value)} spellCheck={false} />
        <label htmlFor={`${id}key`} className="text-white/50">{t("API key")}</label>
        <input
          id={`${id}key`}
          type="password"
          className={field}
          value={key}
          onChange={(e) => {
            setKey(e.target.value)
            setModelsNote(null)
          }}
          placeholder={keepsSavedKey ? t("Saved. Leave empty to keep it.") : preset && preset !== "Ollama" ? t("The key from your provider") : t("Not needed for Ollama")}
          autoComplete="off"
        />
        <label htmlFor={`${id}model`} className="text-white/50">{t("Model")}</label>
        <input id={`${id}model`} className={field} value={model} onChange={(e) => setModel(e.target.value)} onFocus={() => void loadModels()} list={`${id}models`} placeholder={t("Pick or type a model")} spellCheck={false} />
        <datalist id={`${id}models`}>
          {models.map((m) => (
            <option key={m} value={m} />
          ))}
        </datalist>
        {children}
        {localHint && onThisNetwork(baseUrl) && <p className="col-start-2 text-[10.5px] leading-snug text-white/40">{localHint}</p>}
      </div>
      {modelsNote && <p role="status" className="mt-1 break-words text-[11px] text-white/45">{modelsNote}</p>}
      {error && <p className="selectable mt-1 text-[11px] text-rose-300">{error}</p>}
      {confirm && (
        <p role="alert" className="mt-1.5 break-words rounded-md border border-amber-400/25 bg-amber-500/10 px-2 py-1 text-[11px] text-amber-200">
          {question(confirm)}
        </p>
      )}
      <div className="mt-1.5 flex items-center gap-1">
        <span className="min-w-0 flex-1 text-[10.5px] leading-snug text-white/35">{note}</span>
        {confirm ? (
          <>
            <Button variant="ghost" size="sm" className="h-6 px-2 text-[11px]" onClick={() => setConfirm(null)}>
              {t("Cancel")}
            </Button>
            <Button variant="primary" size="sm" className="h-6 px-2.5 text-[11px]" onClick={() => void save(confirm.input, true)}>
              {t("Use it anyway")}
            </Button>
          </>
        ) : (
          <>
            {onClose && (
              <Button variant="ghost" size="sm" className="h-6 px-2 text-[11px]" onClick={onClose}>
                {t("Cancel")}
              </Button>
            )}
            <Button type="submit" variant="primary" size="sm" className="h-6 px-2.5 text-[11px]" disabled={saving || !model.trim() || !baseUrl.trim()}>
              {saving ? t("Checking…") : t("Save")}
            </Button>
          </>
        )}
      </div>
    </form>
  )
}

/** IPC rejections arrive as "Error invoking remote method '…': Error: <message>". */
function invokeError(err: unknown): string {
  const message = err instanceof Error ? err.message : String(err)
  return message.replace(/^Error invoking remote method '[^']+': (Error: )?/, "")
}
