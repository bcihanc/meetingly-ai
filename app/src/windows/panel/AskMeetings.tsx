import { useEffect, useRef, useState, type ReactNode } from "react"
import { ArrowUp } from "lucide-react"
import type { MeetingAnswer } from "@shared/types"
import { getLocale, t } from "@shared/i18n"
import { api } from "@/lib/api"
import { cn } from "@/lib/utils"
import { Markdown } from "@/components/Markdown"
import { Button } from "@/components/ui/button"

type Source = MeetingAnswer["sources"][number]
type Exchange = { question: string; answer: MeetingAnswer }

/** The conversation on screen. Its scope is one meeting's id, or "" for all meetings. */
interface Chat {
  scope: string
  exchanges: Exchange[]
  /** The question that is running; there is only one at a time. */
  pending: string | null
  error: string | null
}

const EMPTY: Chat = { scope: "", exchanges: [], pending: null, error: null }

/**
 * The questions about stored meetings. The app keeps one conversation and drops it for a question of another scope, so
 * this holds one too and clears it at the same moments.
 */
export function useAsking() {
  const [chat, setChat] = useState(EMPTY)
  // Typed and not sent yet, by scope.
  const [drafts, setDrafts] = useState<Record<string, string>>({})
  // Counts questions and clears, so that the answer to an earlier one is dropped.
  const turn = useRef(0)

  const setDraft = (scope: string, text: string) => setDrafts((all) => ({ ...all, [scope]: text }))

  const ask = async (scope: string, includePrivate: boolean) => {
    const question = drafts[scope]?.trim()
    if (!question || chat.pending !== null) return
    const mine = ++turn.current
    const other = chat.scope !== scope && chat.exchanges.length > 0
    setDraft(scope, "")
    setChat({ scope, exchanges: chat.scope === scope ? chat.exchanges : [], pending: question, error: null })
    try {
      // The app keeps its conversation when it refuses a question, and the one on screen is gone already.
      if (other) await api.invoke("meetings:ask-clear")
      if (mine !== turn.current) return
      const answer = await api.invoke("meetings:ask", { question, meetingId: scope || null, includePrivate })
      if (mine !== turn.current) return
      setChat((c) => ({ ...c, pending: null, exchanges: [...c.exchanges, { question, answer }] }))
    } catch (err) {
      if (mine !== turn.current) return
      setChat((c) => ({ ...c, pending: null, error: (err as Error).message }))
      setDraft(scope, question)
    }
  }

  /** Cancels the question that is running; the answers before it stay, and it goes back into its empty field. */
  const cancel = () => {
    turn.current++
    const { scope, pending } = chat
    setChat((c) => ({ ...c, pending: null }))
    if (pending !== null) setDrafts((all) => (all[scope]?.trim() ? all : { ...all, [scope]: pending }))
    void api.invoke("meetings:ask-cancel")
  }

  /** Forgets the conversation and cancels the question that is running. */
  const clear = () => {
    turn.current++
    setChat(EMPTY)
    void api.invoke("meetings:ask-clear")
  }

  /** Whether this scope has something to show in place of what is under it. */
  const shows = (scope: string) => chat.scope === scope && (chat.exchanges.length > 0 || chat.pending !== null)

  return { chat, drafts, setDraft, ask, cancel, clear, shows }
}

export type Asking = ReturnType<typeof useAsking>

/** The conversation's questions and answers, each answer with the meetings it cites. */
export function Answers({ asking, hidden, onSource }: { asking: Asking; hidden: boolean; onSource: (source: Source) => void }) {
  const { exchanges, pending } = asking.chat
  const box = useRef<HTMLDivElement>(null)
  // A new question shows at the bottom, a new answer from its top. Nothing else moves the reader.
  useEffect(() => {
    const el = box.current
    const last = el?.lastElementChild
    if (!el || !last) return
    el.scrollTop += last.getBoundingClientRect().top - el.getBoundingClientRect().top
  }, [exchanges.length, pending])

  return (
    <div ref={box} className={cn("scroll selectable min-h-0 flex-1 space-y-3 px-2.5 py-2", hidden && "hidden")}>
      {exchanges.map(({ question, answer }, i) => (
        <div key={i} className="space-y-1.5">
          <Question text={question} />
          <Markdown
            text={answer.text}
            className="break-words text-[12.5px]"
            citations={Math.max(0, ...answer.sources.map((s) => s.n))}
            onCite={(n) => {
              const source = answer.sources.find((s) => s.n === n)
              if (source) onSource(source)
            }}
          />
          {answer.cut && <p className="break-words text-[11px] leading-snug text-amber-200">{t("This answer is not complete: it was cut off.")}</p>}
          {answer.sources.length > 0 && (
            <ul className="border-t border-white/10 pt-1">
              {answer.sources.map((source) => {
                const title = source.title || t("Untitled meeting")
                return (
                  <li key={source.n}>
                    <button type="button" onClick={() => onSource(source)} title={title} className="flex w-full items-baseline gap-1.5 rounded px-1 py-0.5 text-left transition-colors hover:bg-white/[0.07]">
                      <span className="shrink-0 text-[10px] font-medium tabular-nums text-sky-200">{source.n}</span>
                      <span className="min-w-0 flex-1 truncate text-[11.5px] text-white/70">{title}</span>
                      <span className="shrink-0 text-[11px] text-white/40">{new Date(source.startTime).toLocaleDateString(getLocale(), { month: "short", day: "numeric" })}</span>
                    </button>
                  </li>
                )
              })}
            </ul>
          )}
          {answer.leftOut > 0 && <p className="text-[11px] text-white/40">{t("Private meetings left out: {n}", { n: answer.leftOut })}</p>}
        </div>
      ))}
      {pending !== null && (
        <div className="space-y-1.5">
          <Question text={pending} />
          <p className="animate-pulse text-[12px] text-white/45">{t("Thinking…")}</p>
        </div>
      )}
    </div>
  )
}

function Question({ text }: { text: string }) {
  return <p className="break-words rounded-md bg-white/[0.07] px-2 py-1 text-[12px] leading-snug text-white/70">{text}</p>
}

/** The question field of one scope; `children` go under it. */
export function AskBox({
  asking,
  scope,
  label,
  includePrivate,
  disabled,
  onScreen,
  onAsk,
  children
}: {
  asking: Asking
  scope: string
  label: string
  includePrivate: boolean
  disabled?: boolean
  /** Whether this scope's conversation is on screen. */
  onScreen: boolean
  onAsk: () => void
  children?: ReactNode
}) {
  const { chat, drafts } = asking
  const running = chat.pending !== null
  const draft = drafts[scope] ?? ""
  return (
    <form
      className="shrink-0 border-t border-white/10 p-1.5"
      onSubmit={(e) => {
        e.preventDefault()
        if (disabled || running || !draft.trim()) return
        onAsk()
        void asking.ask(scope, includePrivate)
      }}
    >
      {chat.scope === scope && chat.error && (
        <p role="alert" className="scroll selectable mb-1 max-h-9 break-words px-1 text-[11px] leading-snug text-rose-300">{chat.error}</p>
      )}
      <div className="flex gap-1">
        <input
          type="text"
          value={draft}
          disabled={disabled || running}
          onChange={(e) => asking.setDraft(scope, e.target.value)}
          placeholder={label}
          aria-label={label}
          className="h-7 min-w-0 flex-1 rounded-md border border-white/[0.12] bg-white/5 px-2 text-[13px] text-white placeholder:text-white/35 focus:border-white/35 focus:outline-none disabled:opacity-50"
        />
        {/* Keys, so that a click on one button cannot reach the one that takes its place. */}
        {running ? (
          <>
            {chat.scope !== scope && (
              <p key="elsewhere" className="min-w-0 max-w-[45%] self-center text-[10.5px] leading-tight text-white/45">{t("Another question is still running.")}</p>
            )}
            <Button key="cancel" variant="secondary" size="sm" onClick={asking.cancel}>{t("Cancel")}</Button>
          </>
        ) : (
          <>
            {onScreen && (
              <Button key="new" variant="ghost" size="sm" className="px-1.5" onClick={asking.clear}>{t("New question")}</Button>
            )}
            <Button key="ask" type="submit" variant="primary" size="icon-sm" disabled={disabled || !draft.trim()} title={t("Ask")} aria-label={t("Ask")}>
              <ArrowUp className="h-3.5 w-3.5" />
            </Button>
          </>
        )}
      </div>
      {children}
    </form>
  )
}
