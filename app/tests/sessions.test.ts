import { describe, expect, it } from "vitest"
import type { SessionState } from "@shared/types"
import { captureFor, startsOver } from "../src/lib/sessions"

const at = (status: SessionState["status"], startedAt: number | null, more: Partial<SessionState> = {}): SessionState => ({
  status,
  startedAt,
  notice: null,
  connected: status === "recording",
  audioSource: "both",
  audioDeviceId: "",
  ...more
})

/** What the page does with the devices on each state that it is told, as useAudioCapture does it. */
function devices(states: SessionState[]): string[] {
  let open: string | null = null
  return states.map((state) => {
    const wanted = captureFor(state)
    if (wanted === open) return "-"
    const did = [open !== null && "close", wanted !== null && "open"].filter(Boolean).join(", ")
    open = wanted
    return did
  })
}

describe("which meeting has its sound captured", () => {
  it("opens the devices for the next meeting when nobody tells of the end of the one before", () => {
    // Finish, and Listen right after it: the page is told of the state as it is then, and "idle" is over already.
    expect(devices([at("connecting", 1), at("recording", 1), at("recording", 1, { finishing: true }), at("connecting", 2), at("recording", 2)])).toEqual(["open", "-", "-", "close, open", "-"])
    expect(devices([at("recording", 1), at("recording", 2)])).toEqual(["open", "close, open"])
  })

  it("opens them once for each meeting, and again after a pause and for another source", () => {
    expect(devices([at("idle", null), at("connecting", 1), at("recording", 1), at("idle", null), at("connecting", 2), at("recording", 2)])).toEqual(["-", "open", "-", "close", "open", "-"])
    expect(devices([at("recording", 1), at("paused", 1), at("connecting", 1), at("recording", 1), at("recording", 1, { audioSource: "microphone" })])).toEqual(["open", "close", "open", "-", "close, open"])
    // An engine that is lost and comes back needs no other sound.
    expect(devices([at("recording", 1), at("connecting", 1, { notice: "Connection lost" }), at("recording", 1)])).toEqual(["open", "-", "-"])
  })
})

describe("the live transcript on the page", () => {
  it("begins empty with every meeting", () => {
    expect(startsOver(1, at("idle", null))).toBe(true)
    expect(startsOver(1, at("connecting", 2))).toBe(true)
  })

  it("stays through a pause, and when the page has just been loaded in the middle of a meeting", () => {
    expect(startsOver(1, at("paused", 1))).toBe(false)
    expect(startsOver(null, at("recording", 1))).toBe(false)
  })
})
