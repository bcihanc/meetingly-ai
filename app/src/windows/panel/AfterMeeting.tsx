import { useEffect, useRef, useState, type ReactNode } from "react"
import { Check, Copy, FileDown, ListTodo, LoaderCircle, Mail as MailIcon } from "lucide-react"
import type { MeetingView } from "@shared/types"
import { t } from "@shared/i18n"
import { answerDraft, arrived, asked, failed, NO_MAIL, tasksOf, typed, unconfirmed, type Mail } from "@/lib/after-meeting"
import { api } from "@/lib/api"
import { useFeatures, useSettings } from "@/lib/hooks"
import { cn, copyText } from "@/lib/utils"
import { Button } from "@/components/ui/button"

/**
 * The mails about the meetings that were opened, by meeting. They live here and nowhere else, so whoever keeps this must
 * stay on the page while a meeting is closed and another tab is shown.
 */
export function useMails() {
  const [mails, setMails] = useState<Record<string, Mail>>({})
  /** Does nothing for a mail that was forgotten meanwhile. */
  const change = (id: string, next: (mail: Mail) => Mail) => setMails((all) => (all[id] ? { ...all, [id]: next(all[id]) } : all))
  const write = async (id: string) => {
    setMails((all) => ({ ...all, [id]: asked(all[id] ?? NO_MAIL) }))
    try {
      const draft = await api.invoke("after:mail", id)
      change(id, (mail) => arrived(mail, draft))
    } catch (err) {
      change(id, (mail) => failed(mail, (err as Error).message))
    }
  }
  const forget = (id: string) => setMails(({ [id]: _, ...others }) => others)
  return { of: (id: string) => mails[id] ?? NO_MAIL, change, write, forget }
}

export type Mails = ReturnType<typeof useMails>

const SMALL = "h-6 px-2 text-[11px]"
const LINE = "break-words text-[11px] leading-snug"

/** What can be done with a report: keep it as a PDF, send it by mail, put its tasks into the Reminders app. */
export function AfterMeeting({ meeting, mails }: { meeting: MeetingView; mails: Mails }) {
  const features = useFeatures()
  const [open, setOpen] = useState<"mail" | "reminders" | null>(null)
  const [saving, setSaving] = useState(false)
  const [line, setLine] = useState<{ text: string; isError: boolean } | null>(null)

  const { id } = meeting
  const mail = mails.of(id)
  const hasTasks = Boolean(meeting.summary?.actionItems.length)
  const can = { pdf: features.includes("pdf"), mail: features.includes("mail"), reminders: features.includes("reminders") && hasTasks }
  if (!meeting.summary || !(can.pdf || can.mail || can.reminders)) return null

  const savePdf = async () => {
    setSaving(true)
    setLine(null)
    try {
      if (await api.invoke("after:pdf", id)) setLine({ text: t("The PDF is saved."), isError: false })
    } catch (err) {
      setLine({ text: (err as Error).message, isError: true })
    } finally {
      setSaving(false)
    }
  }
  const toggle = (what: "mail" | "reminders") => {
    setOpen(open === what ? null : what)
    if (what === "mail" && open !== "mail" && !mail.draft && !mail.writing) void mails.write(id)
  }

  return (
    <div className="space-y-1.5">
      <div className="flex flex-wrap gap-1">
        {can.pdf && (
          <Button variant="outline" size="sm" className={SMALL} disabled={saving} onClick={() => void savePdf()} title={t("Save the report as a PDF")}>
            {saving ? <LoaderCircle className="h-3 w-3 animate-spin" /> : <FileDown className="h-3 w-3" />}
            PDF
          </Button>
        )}
        {can.mail && (
          <Button variant="outline" size="sm" className={cn(SMALL, open === "mail" && "bg-white/15")} aria-expanded={open === "mail"} onClick={() => toggle("mail")}>
            <MailIcon className="h-3 w-3" />
            {t("Mail draft")}
          </Button>
        )}
        {can.reminders && (
          <Button variant="outline" size="sm" className={cn(SMALL, open === "reminders" && "bg-white/15")} aria-expanded={open === "reminders"} onClick={() => toggle("reminders")}>
            <ListTodo className="h-3 w-3" />
            {t("Reminders")}
          </Button>
        )}
      </div>
      {line && <p role={line.isError ? "alert" : "status"} className={cn(LINE, line.isError ? "text-rose-300" : "text-white/55")}>{line.text}</p>}
      {open === "mail" && <MailBox meeting={meeting} mail={mail} mails={mails} />}
      {open === "reminders" && <ReminderBox meeting={meeting} />}
    </div>
  )
}

/** Scrolls itself into view when it opens and with `news`, unless the user reads something else by then. */
function Box({ news, children }: { news: string; children: ReactNode }) {
  const box = useRef<HTMLDivElement>(null)
  useEffect(() => {
    const { top, bottom } = box.current!.getBoundingClientRect()
    if (bottom > 0 && top < window.innerHeight) box.current!.scrollIntoView({ block: "nearest" })
  }, [news])
  return <div ref={box} className="space-y-1.5 rounded-md border border-white/10 bg-white/[0.03] p-2">{children}</div>
}

const FIELD = "w-full rounded-md border border-white/[0.12] bg-white/5 px-2 text-[12px] text-white placeholder:text-white/35 focus:border-white/35 focus:outline-none"

/** The draft, which the user can change, copy and hand to their mail program. */
function MailBox({ meeting, mail, mails }: { meeting: MeetingView; mail: Mail; mails: Mails }) {
  const { id, localOnly, people } = meeting
  const [settings] = useSettings()
  const [copied, setCopied] = useState(false)
  // What happened when the draft was handed over, until the text changes.
  const [line, setLine] = useState<{ text: string; isError: boolean } | null>(null)
  const edit = (change: { subject?: string; body?: string }) => {
    setLine(null)
    mails.change(id, (mail) => typed(mail, change))
  }
  const copy = async () => {
    if (!(await copyText(mail.body))) return
    setCopied(true)
    setTimeout(() => setCopied(false), 1200)
  }
  const hand = async () => {
    setLine(null)
    try {
      const onClipboard = await api.invoke("after:open-mail", id, { subject: mail.subject, body: mail.body })
      if (onClipboard) setLine({ text: t("The text is too long to go along. It is on the clipboard: paste it into the mail."), isError: false })
    } catch (err) {
      setLine({ text: (err as Error).message, isError: true })
    }
  }

  const host = localOnly ? settings?.privateModel?.destination : undefined
  const from = host && <p className={cn(LINE, "text-white/40")}>{t("Your private model writes the draft ({host}).", { host })}</p>
  if (!mail.draft) {
    return (
      <Box news={String(mail.error)}>
        {mail.writing && <p role="status" className="animate-pulse text-[12px] text-white/45">{t("Writing the mail… A local model can take a few minutes.")}</p>}
        {from}
        {mail.error && <p role="alert" className={cn(LINE, "text-rose-300")}>{mail.error}</p>}
        {!mail.writing && <Button variant="primary" size="sm" className={SMALL} onClick={() => void mails.write(id)}>{t("Try again")}</Button>}
      </Box>
    )
  }
  const names = unconfirmed(mail, people)
  return (
    <Box news={[mail.waiting ? "waiting" : "", mail.error, line?.text].join("\n")}>
      {names.length > 0 && <p className={cn(LINE, "text-amber-200")}>{t("Nobody has confirmed these names yet: {names}. Check them before you send the mail.", { names: names.join(", ") })}</p>}
      {mail.draft.to.length > 0 && <p className={cn(LINE, "text-white/55")}>{t("To: {names}", { names: mail.draft.to.join(", ") })}</p>}
      <input type="text" value={mail.subject} onChange={(e) => edit({ subject: e.target.value })} aria-label={t("Subject")} placeholder={t("Subject")} className={cn(FIELD, "h-7")} />
      <textarea value={mail.body} onChange={(e) => edit({ body: e.target.value })} aria-label={t("Text of the mail")} rows={9} className={cn(FIELD, "scroll block resize-y py-1.5 leading-relaxed")} />
      <div className="flex flex-wrap gap-1">
        <Button variant="primary" size="sm" className={SMALL} onClick={() => void hand()}>
          <MailIcon className="h-3 w-3" />
          {t("Open in mail")}
        </Button>
        <Button variant="outline" size="sm" className={SMALL} disabled={!mail.body} onClick={() => void copy()}>
          {copied ? <Check className="h-3 w-3 text-emerald-300" /> : <Copy className="h-3 w-3" />}
          {t("Copy")}
        </Button>
        <Button variant="ghost" size="sm" className={SMALL} disabled={mail.writing} onClick={() => void mails.write(id)}>
          {mail.writing && <LoaderCircle className="h-3 w-3 animate-spin" />}
          {t("Write again")}
        </Button>
      </div>
      {mail.waiting && (
        <div role="alertdialog" aria-label={t("A new draft is here. It would replace what you have typed.")} className="flex flex-wrap items-center gap-1 rounded-md border border-amber-400/25 bg-amber-500/10 p-1.5">
          <p className={cn(LINE, "w-full text-amber-100")}>{t("A new draft is here. It would replace what you have typed.")}</p>
          <Button variant="secondary" size="sm" className={SMALL} onClick={() => mails.change(id, (mail) => answerDraft(mail, false))}>{t("Keep my text")}</Button>
          <Button variant="ghost" size="sm" className={SMALL} onClick={() => mails.change(id, (mail) => answerDraft(mail, true))}>{t("Use the new draft")}</Button>
        </div>
      )}
      {mail.error && <p role="alert" className={cn(LINE, "text-rose-300")}>{mail.error}</p>}
      {line && <p role={line.isError ? "alert" : "status"} className={cn(LINE, line.isError ? "text-rose-300" : "text-amber-200")}>{line.text}</p>}
      {from}
    </Box>
  )
}

/** The tasks of the report. Those that are ticked go into the Reminders app, each of them once. */
function ReminderBox({ meeting }: { meeting: MeetingView }) {
  // What the user has ticked or not, by report and task. The others are as `tasksOf` says.
  const [ticks, setTicks] = useState<Record<string, boolean>>({})
  const [adding, setAdding] = useState(false)
  const [line, setLine] = useState<{ text: string; isError: boolean } | null>(null)
  const key = (i: number) => `${meeting.summary?.generatedAt}-${i}`
  const tasks = tasksOf(meeting).map((task, i) => ({ ...task, ticked: !task.added && (ticks[key(i)] ?? task.ticked) }))
  const chosen = tasks.flatMap((task, i) => (task.ticked ? [i] : []))

  const add = async () => {
    setAdding(true)
    setLine(null)
    try {
      await api.invoke("after:reminders", meeting.id, chosen)
      setLine({ text: t("The tasks are in the list “Meetingly” of the Reminders app."), isError: false })
    } catch (err) {
      setLine({ text: (err as Error).message, isError: true })
    } finally {
      setAdding(false)
    }
  }
  return (
    <Box news={String(line?.text)}>
      {meeting.localOnly && <p className={cn(LINE, "text-amber-200")}>{t("This meeting is private. The Reminders app can sync with iCloud, and then the tasks that you add leave this computer.")}</p>}
      <ul className="space-y-1">
        {tasks.map((task, i) => (
          <li key={key(i)}>
            <label className={cn("flex items-start gap-1.5 text-[12px] leading-snug", task.added ? "text-white/45" : "text-white/90")}>
              {task.added ? (
                <Check className="mt-0.5 h-3 w-3 shrink-0 text-emerald-300" />
              ) : (
                <input type="checkbox" checked={task.ticked} disabled={adding} onChange={(e) => setTicks({ ...ticks, [key(i)]: e.target.checked })} className="mt-0.5 h-3 w-3 shrink-0 accent-sky-500" />
              )}
              <span className="min-w-0 break-words">
                {task.text}
                {task.unsourced && <span className="text-[10.5px] text-amber-200/80"> {t("No source found in the transcript")}</span>}
                {task.added && <span className="text-[10.5px]"> · {t("added")}</span>}
              </span>
            </label>
          </li>
        ))}
      </ul>
      <Button variant="primary" size="sm" className={SMALL} disabled={adding || chosen.length === 0} onClick={() => void add()}>
        {adding ? <LoaderCircle className="h-3 w-3 animate-spin" /> : <ListTodo className="h-3 w-3" />}
        {t("Add to Reminders")}
      </Button>
      {line && <p role={line.isError ? "alert" : "status"} className={cn(LINE, line.isError ? "text-rose-300" : "text-white/55")}>{line.text}</p>}
    </Box>
  )
}
