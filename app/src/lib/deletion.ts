import { t } from "@shared/i18n"
import type { MeetingView, TextFate } from "@shared/types"
import { formatSize } from "./format"

export interface Deletion {
  what: "picture" | "all" | "meeting"
  label: string
  /** The one question before it. It names what goes and what stays. */
  question: string
}

/**
 * What can be deleted of an opened meeting. `answers`: questions about it, or about all meetings, are on screen.
 * `textFile` is what the app says of the text file, which only the question about the whole meeting needs.
 */
export function deletions(meeting: MeetingView, answers: boolean, textFile: TextFate | null): Deletion[] {
  const { recording, kind, hasReport } = meeting
  const size = recording ? formatSize(recording.bytes) : ""
  const question = (sentences: (string | false)[], stays: string | null = null) => {
    const goes = sentences.filter(Boolean).join(" ")
    // What stays has a line of its own, because it can end with the name of a file.
    return stays ? [goes, stays, t("This cannot be undone.")].join("\n") : `${goes} ${t("This cannot be undone.")}`
  }
  const out: Deletion[] = []
  const picture = Boolean(recording?.video || recording?.parts)
  if (picture) {
    out.push({
      what: "picture",
      label: t("Picture only"),
      question: question([t("The picture of this meeting will be deleted."), t("Everything else stays.")])
    })
  }
  if (recording?.sound) {
    out.push({
      what: "all",
      label: picture ? t("Sound and picture") : t("Sound only"),
      question: question([
        picture
          ? t("The sound and the picture of this meeting will be deleted ({size}).", { size })
          : t("The sound of this meeting will be deleted ({size}).", { size }),
        t("Everything else stays.")
      ])
    })
  }
  out.push({
    what: "meeting",
    label: t("Whole meeting"),
    question: question(
      [
        kind === "practice"
          ? hasReport ? t("This practice will be deleted, with its transcript and its feedback.") : t("This practice will be deleted, with its transcript.")
          : hasReport ? t("This meeting will be deleted, with its transcript and its report.") : t("This meeting will be deleted, with its transcript."),
        recording !== null && t("Its recording goes too ({size}).", { size }),
        Boolean(textFile?.goes) && (recording ? t("So does its text file.") : t("Its text file goes too.")),
        answers && t("The earlier answers will be deleted.")
      ],
      textFile?.stays
    )
  })
  return out
}
