import type { MailDraft, MailHandover, MeetingView } from "@shared/types"
import { t } from "@shared/i18n"
import { againstCut, reportPoints } from "./meetings"

/** The mail about one meeting. The app stores none, so what is typed here is nowhere else. */
export interface Mail {
  /** As the model wrote it. Null until it has written one. */
  draft: MailDraft | null
  /** What is in the box. */
  subject: string
  body: string
  /** A newer draft that waits, because the box has text of the user in it. */
  waiting: MailDraft | null
  writing: boolean
  error: string | null
}

export const NO_MAIL: Mail = { draft: null, subject: "", body: "", waiting: null, writing: false, error: null }

const inBox = (draft: MailDraft): Mail => ({ ...NO_MAIL, draft, subject: draft.subject, body: draft.body })

/** Whether the box has something in it that no model has written. */
export function isTyped({ draft, subject, body }: Mail): boolean {
  return subject !== (draft?.subject ?? "") || body !== (draft?.body ?? "")
}

export function asked(mail: Mail): Mail {
  return { ...mail, waiting: null, writing: true, error: null }
}

export function arrived(mail: Mail, draft: MailDraft): Mail {
  const isTheSame = mail.subject === draft.subject && mail.body === draft.body
  return isTyped(mail) && !isTheSame ? { ...mail, waiting: draft, writing: false } : inBox(draft)
}

export function failed(mail: Mail, error: string): Mail {
  return { ...mail, writing: false, error }
}

export function typed(mail: Mail, change: { subject?: string; body?: string }): Mail {
  return { ...mail, ...change }
}

/** Whether the draft that waits takes the place of what the user has typed. */
export function answerDraft(mail: Mail, take: boolean): Mail {
  return take && mail.waiting ? inBox(mail.waiting) : { ...mail, waiting: null }
}

/** Why the draft may be wrong or not whole. `summary` and `openNames` are those of the report that the meeting has now. */
export function doubts({ draft }: Mail, { summary, openNames, localOnly }: Pick<MeetingView, "summary" | "openNames" | "localOnly">): string[] {
  if (!draft) return []
  const cut = draft.cut ? [`${t("This mail is not complete: the model's answer was cut off.")} ${againstCut(localOnly)}`] : []
  if (draft.report !== summary?.generatedAt) return [...cut, t("The report has been written again since this draft.")]
  if (summary.cut) cut.push(t("This report is not complete: the model's answer was cut off."))
  if (!openNames.length) return cut
  return [...cut, t("This report uses names that nobody has confirmed: {names}", { names: openNames.join(", ") }), t("When the names are right, the report can be written again.")]
}

/** What the user has to do in the mail program themselves. Null when everything has gone along. */
export function restOfMail({ whole, mayBeCut, copied, withoutGuests }: MailHandover): string | null {
  const lines = [
    !whole && t("The text is too long to go along. It is on the clipboard: paste it into the mail."),
    mayBeCut && copied && t("The text is also on the clipboard. If your mail program has cut it off, paste it."),
    mayBeCut && !copied && t("The text could not be copied onto the clipboard. Look whether the mail is complete."),
    withoutGuests && t("The guests are too many to go along. Add them to the mail yourself.")
  ].filter(Boolean)
  return lines.join(" ") || null
}

/** What has become of something that the user has pressed. */
export interface Line {
  text: string
  isError: boolean
}

/** What is done with the report of one meeting. */
export interface After {
  mail: Mail
  adding: boolean
  /** Each until its button is pressed again. */
  lines: Partial<Record<"pdf" | "mail" | "reminders", Line | null>>
}

export const NOTHING_DONE: After = { mail: NO_MAIL, adding: false, lines: {} }

/** A task of the report, for the Reminders app. */
export interface Task {
  text: string
  /** Nothing in the transcript stands behind it. */
  unsourced: boolean
  /** It is in the reminders already. */
  added: boolean
  /** Whether it goes there unless the user says something else: when it is their own, or nobody's. */
  ticked: boolean
}

/** The tasks of the report, in its order. A report from before it knew who does them does not say which are the user's. */
export function tasksOf({ summary, reminded, ...spoken }: Pick<MeetingView, "summary" | "reminded" | "lines" | "people">): Task[] {
  if (!summary) return []
  return reportPoints(summary, "actionItems", spoken).map(({ text, unsourced }, i) => {
    const added = reminded.includes(i)
    const owner = summary.owners?.[i]
    const isTheirs = owner === null || Boolean(owner?.split(", ").includes("You"))
    return { text, unsourced, added, ticked: !added && isTheirs }
  })
}
