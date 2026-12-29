import type { MailDraft, MeetingPerson, MeetingView } from "@shared/types"
import { reportPoints } from "./meetings"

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

/** The names in the draft that nobody has confirmed. One that the user has called wrong since is still in it. */
export function unconfirmed({ draft }: Mail, people: MeetingPerson[]): string[] {
  return (draft?.guesses ?? []).filter((name) => !people.some((person) => person.name === name && person.confirmed))
}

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
export function tasksOf({ summary, reminded }: Pick<MeetingView, "summary" | "reminded">): Task[] {
  if (!summary) return []
  return reportPoints(summary, "actionItems").map(({ text, unsourced }, i) => {
    const added = reminded.includes(i)
    const owner = summary.owners?.[i]
    const isTheirs = owner === null || Boolean(owner?.split(", ").includes("You"))
    return { text, unsourced, added, ticked: !added && isTheirs }
  })
}
