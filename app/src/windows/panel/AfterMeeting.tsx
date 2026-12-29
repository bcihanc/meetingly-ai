import { useEffect, useRef, useState, type ReactNode } from "react"
import { Check, Copy, FileDown, ListTodo, LoaderCircle, Mail as MailIcon } from "lucide-react"
import type { MeetingView } from "@shared/types"
import { t } from "@shared/i18n"
import { answerDraft, arrived, asked, failed, NOTHING_DONE, restOfMail, tasksOf, typed, unconfirmed, type After, type Line, type Mail } from "@/lib/after-meeting"
import { api } from "@/lib/api"
import { useFeatures, useSettings } from "@/lib/hooks"
import { cn, copyText } from "@/lib/utils"
import { Button } from "@/components/ui/button"

const refused = (err: unknown): Line => ({ text: (err as Error).message, isError: true })

/**
 * What is done with the reports, by meeting: the mails, and how each press has ended. It lives here and nowhere else, so
 * whoever keeps this must stay on the page while a meeting is closed and another tab is shown.
 */
export function useAfterMeetings() {
  const [all, setAll] = useState<Record<string, After>>({})
  // The meeting whose PDF is being saved. The system shows one dialog at a time.
  const [saving, setSaving] = useState<string | null>(null)
  const begin = (id: string, next: (after: After) => After) => setAll((all) => ({ ...all, [id]: next(all[id] ?? NOTHING_DONE) }))
  /** Does nothing for a meeting that was forgotten meanwhile. */
  const change = (id: string, next: (after: After) => After) => setAll((all) => (all[id] ? { ...all, [id]: next(all[id]) } : all))
  const withLine = (what: keyof After["lines"], line: Line | null) => (after: After): After => ({ ...after, lines: { ...after.lines, [what]: line } })
  const changeMail = (id: string, next: (mail: Mail) => Mail) => change(id, (after) => ({ ...after, mail: next(after.mail) }))

  const savePdf = async (id: string) => {
    setSaving(id)
    begin(id, withLine("pdf", null))
    try {
      if (await api.invoke("after:pdf", id)) change(id, withLine("pdf", { text: t("The PDF is saved."), isError: false }))
    } catch (err) {
      change(id, withLine("pdf", refused(err)))
    } finally {
      setSaving(null)
    }
  }
  const writeMail = async (id: string) => {
    begin(id, (after) => ({ ...after, mail: asked(after.mail) }))
    try {
      const draft = await api.invoke("after:mail", id)
      changeMail(id, (mail) => arrived(mail, draft))
    } catch (err) {
      changeMail(id, (mail) => failed(mail, (err as Error).message))
    }
  }
  /** What has happened to a mail is about its old text. */
  const editMail = (id: string, next: (mail: Mail) => Mail) => change(id, (after) => withLine("mail", null)({ ...after, mail: next(after.mail) }))
  const openMail = async (id: string, { subject, body }: Mail) => {
    begin(id, withLine("mail", null))
    try {
      const rest = restOfMail(await api.invoke("after:open-mail", id, { subject, body }))
      change(id, withLine("mail", rest ? { text: rest, isError: false } : null))
    } catch (err) {
      change(id, withLine("mail", refused(err)))
    }
  }
  const addTasks = async (id: string, tasks: string[]) => {
    begin(id, (after) => withLine("reminders", null)({ ...after, adding: true }))
    let line: Line
    try {
      await api.invoke("after:reminders", id, tasks)
      line = { text: t("The tasks are in the list “Meetingly” of the Reminders app."), isError: false }
    } catch (err) {
      line = refused(err)
    }
    change(id, (after) => withLine("reminders", line)({ ...after, adding: false }))
  }
  const forget = (id: string) => setAll(({ [id]: _, ...others }) => others)
  return { of: (id: string) => all[id] ?? NOTHING_DONE, saving, savePdf, writeMail, editMail, openMail, addTasks, forget }
}

export type AfterMeetings = ReturnType<typeof useAfterMeetings>

const SMALL = "h-6 px-2 text-[11px]"
const LINE = "break-words text-[11px] leading-snug"

function LineOf({ line, className = "text-white/55" }: { line: Line | null | undefined; className?: string }) {
  return line ? <p role={line.isError ? "alert" : "status"} className={cn(LINE, line.isError ? "text-rose-300" : className)}>{line.text}</p> : null
}

/** What can be done with a report: keep it as a PDF, send it by mail, put its tasks into the Reminders app. */
export function AfterMeeting({ meeting, after }: { meeting: MeetingView; after: AfterMeetings }) {
  const features = useFeatures()
  const [open, setOpen] = useState<"mail" | "reminders" | null>(null)

  const { id } = meeting
  const { mail, adding, lines } = after.of(id)
  const hasTasks = Boolean(meeting.summary?.actionItems.length)
  const can = { pdf: features.includes("pdf"), mail: features.includes("mail"), reminders: features.includes("reminders") && hasTasks }
  if (!meeting.summary || !(can.pdf || can.mail || can.reminders)) return null

  const toggle = (what: "mail" | "reminders") => {
    setOpen(open === what ? null : what)
    // One that has failed says why first.
    if (what === "mail" && open !== "mail" && !mail.draft && !mail.writing && !mail.error) void after.writeMail(id)
  }
  const icon = (runs: boolean, Icon: typeof MailIcon) => (runs ? <LoaderCircle className="h-3 w-3 animate-spin" /> : <Icon className="h-3 w-3" />)

  return (
    <div className="space-y-1.5">
      <div className="flex flex-wrap gap-1">
        {can.pdf && (
          <Button variant="outline" size="sm" className={SMALL} disabled={after.saving !== null} onClick={() => void after.savePdf(id)} title={t("Save the report as a PDF")}>
            {icon(after.saving === id, FileDown)}
            PDF
          </Button>
        )}
        {can.mail && (
          <Button variant="outline" size="sm" className={cn(SMALL, open === "mail" && "bg-white/15")} aria-expanded={open === "mail"} onClick={() => toggle("mail")}>
            {icon(mail.writing, MailIcon)}
            {t("Mail draft")}
          </Button>
        )}
        {can.reminders && (
          <Button variant="outline" size="sm" className={cn(SMALL, open === "reminders" && "bg-white/15")} aria-expanded={open === "reminders"} onClick={() => toggle("reminders")}>
            {icon(adding, ListTodo)}
            {t("Reminders")}
          </Button>
        )}
      </div>
      <LineOf line={lines.pdf} />
      {/* The boxes show their own, close to the button that was pressed. */}
      {open !== "mail" && <LineOf line={mail.error ? { text: mail.error, isError: true } : lines.mail} className="text-amber-200" />}
      {open !== "reminders" && <LineOf line={lines.reminders} />}
      {open === "mail" && <MailBox meeting={meeting} after={after} />}
      {open === "reminders" && <ReminderBox meeting={meeting} after={after} />}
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
function MailBox({ meeting, after }: { meeting: MeetingView; after: AfterMeetings }) {
  const { id, localOnly, people } = meeting
  const { mail, lines } = after.of(id)
  const [settings] = useSettings()
  const [copied, setCopied] = useState(false)
  const copy = async () => {
    if (!(await copyText(mail.body))) return
    setCopied(true)
    setTimeout(() => setCopied(false), 1200)
  }

  const host = localOnly ? settings?.privateModel?.destination : undefined
  const from = host && <p className={cn(LINE, "text-white/40")}>{t("Your private model writes the draft ({host}).", { host })}</p>
  if (!mail.draft) {
    return (
      <Box news={String(mail.error)}>
        {mail.writing && <p role="status" className="animate-pulse text-[12px] text-white/45">{t("Writing the mail… A local model can take a few minutes.")}</p>}
        {from}
        {mail.error && <p role="alert" className={cn(LINE, "text-rose-300")}>{mail.error}</p>}
        {!mail.writing && <Button variant="primary" size="sm" className={SMALL} onClick={() => void after.writeMail(id)}>{t("Try again")}</Button>}
      </Box>
    )
  }
  const names = unconfirmed(mail, people)
  return (
    <Box news={[mail.waiting ? "waiting" : "", mail.error, lines.mail?.text].join("\n")}>
      {names.length > 0 && (
        <p className={cn(LINE, "text-amber-200")}>
          {t("This report uses names that nobody has confirmed: {names}", { names: names.join(", ") })}
          <br />
          {t("When the names are right, the report can be written again.")}
        </p>
      )}
      {mail.draft.to.length > 0 && <p className={cn(LINE, "selectable text-white/55")}>{t("To: {names}", { names: mail.draft.to.join(", ") })}</p>}
      <input type="text" value={mail.subject} onChange={(e) => after.editMail(id, (mail) => typed(mail, { subject: e.target.value }))} aria-label={t("Subject")} placeholder={t("Subject")} className={cn(FIELD, "h-7")} />
      <textarea value={mail.body} onChange={(e) => after.editMail(id, (mail) => typed(mail, { body: e.target.value }))} aria-label={t("Text of the mail")} rows={9} className={cn(FIELD, "scroll block resize-y py-1.5 leading-relaxed")} />
      <div className="flex flex-wrap gap-1">
        <Button variant="primary" size="sm" className={SMALL} onClick={() => void after.openMail(id, mail)}>
          <MailIcon className="h-3 w-3" />
          {t("Open in mail")}
        </Button>
        <Button variant="outline" size="sm" className={SMALL} disabled={!mail.body} onClick={() => void copy()}>
          {copied ? <Check className="h-3 w-3 text-emerald-300" /> : <Copy className="h-3 w-3" />}
          {t("Copy")}
        </Button>
        <Button variant="ghost" size="sm" className={SMALL} disabled={mail.writing} onClick={() => void after.writeMail(id)}>
          {mail.writing && <LoaderCircle className="h-3 w-3 animate-spin" />}
          {t("Write again")}
        </Button>
      </div>
      {mail.waiting && (
        <div role="alertdialog" aria-label={t("A new draft is here. It would replace what you have typed.")} className="flex flex-wrap items-center gap-1 rounded-md border border-amber-400/25 bg-amber-500/10 p-1.5">
          <p className={cn(LINE, "w-full text-amber-100")}>{t("A new draft is here. It would replace what you have typed.")}</p>
          <Button variant="secondary" size="sm" className={SMALL} onClick={() => after.editMail(id, (mail) => answerDraft(mail, false))}>{t("Keep my text")}</Button>
          <Button variant="ghost" size="sm" className={SMALL} onClick={() => after.editMail(id, (mail) => answerDraft(mail, true))}>{t("Use the new draft")}</Button>
        </div>
      )}
      {mail.error && <p role="alert" className={cn(LINE, "text-rose-300")}>{mail.error}</p>}
      <LineOf line={lines.mail} className="text-amber-200" />
      {from}
    </Box>
  )
}

/** The tasks of the report. Those that are ticked go into the Reminders app, each of them once. */
function ReminderBox({ meeting, after }: { meeting: MeetingView; after: AfterMeetings }) {
  const { adding, lines } = after.of(meeting.id)
  // What the user has ticked or not, by report and task. The others are as `tasksOf` says.
  const [ticks, setTicks] = useState<Record<string, boolean>>({})
  const key = (i: number) => `${meeting.summary?.generatedAt}-${i}`
  const tasks = tasksOf(meeting).map((task, i) => ({ ...task, ticked: !task.added && (ticks[key(i)] ?? task.ticked) }))
  const chosen = (meeting.summary?.actionItems ?? []).filter((_, i) => tasks[i]?.ticked)
  return (
    <Box news={String(lines.reminders?.text)}>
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
      <Button variant="primary" size="sm" className={SMALL} disabled={adding || chosen.length === 0} onClick={() => void after.addTasks(meeting.id, chosen)}>
        {adding ? <LoaderCircle className="h-3 w-3 animate-spin" /> : <ListTodo className="h-3 w-3" />}
        {t("Add to Reminders")}
      </Button>
      <LineOf line={lines.reminders} />
    </Box>
  )
}
