import type { ChatMessage } from "@shared/types"

/** Whether a divider goes above this message: it is the first on screen of a later recording session. */
export function startsNewSession(history: ChatMessage[], index: number): boolean {
  const session = history[index].session ?? 0
  return index > 0 && history.slice(0, index).every((m) => (m.session ?? 0) < session)
}
