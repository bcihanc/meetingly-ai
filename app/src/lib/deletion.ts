import { t } from "@shared/i18n"
import type { MeetingView } from "@shared/types"
import { formatSize } from "./format"

export interface Deletion {
  what: "picture" | "all" | "meeting"
  label: string
  /** The one question before it. It names what goes and what stays. */
  question: string
}

/** What can be deleted of an opened meeting. `answers`: questions about it, or about all meetings, are on screen. */
export function deletions(meeting: MeetingView, answers: boolean): Deletion[] {
  const { recording, kind, hasReport, textFile } = meeting
  const size = recording ? formatSize(recording.bytes) : ""
  const question = (...sentences: (string | false)[]) => [...sentences, t("This cannot be undone.")].filter(Boolean).join(" ")
  const out: Deletion[] = []
  if (recording?.video) {
    out.push({
      what: "picture",
      label: t("Picture only"),
      question: question(t("The picture of this meeting will be deleted."), t("Everything else stays."))
    })
  }
  if (recording?.sound) {
    out.push({
      what: "all",
      label: recording.video ? t("Sound and picture") : t("Sound only"),
      question: question(
        recording.video
          ? t("The sound and the picture of this meeting will be deleted ({size}).", { size })
          : t("The sound of this meeting will be deleted ({size}).", { size }),
        t("Everything else stays.")
      )
    })
  }
  out.push({
    what: "meeting",
    label: t("Whole meeting"),
    question: question(
      kind === "practice"
        ? hasReport ? t("This practice will be deleted, with its transcript and its feedback.") : t("This practice will be deleted, with its transcript.")
        : hasReport ? t("This meeting will be deleted, with its transcript and its report.") : t("This meeting will be deleted, with its transcript."),
      recording !== null && t("Its recording goes too ({size}).", { size }),
      textFile === "goes" && (recording ? t("So does its text file, unless you have changed it.") : t("Its text file goes too, unless you have changed it.")),
      textFile === "stays" && t("If it has a text file in Documents/Meetingly, that stays: Meetingly does not know which one it is."),
      answers && t("The earlier answers will be deleted.")
    )
  })
  return out
}
