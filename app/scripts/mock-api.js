// A fake window.api for the browser preview (vite.mock.config.mts). Drive it from the console:
//   window.mock.set("chat:history", [...])   what a channel answers: a value, or a function of the arguments
//   window.mock.emit("session:state", {...}) call the listeners the interface registered
//   window.mock.calls                        every invoke so far, as [channel, ...args]
import { DEFAULT_SETTINGS } from "../shared/types"
import { version } from "../package.json"

const listeners = {}
const calls = []
const emit = (channel, payload) => listeners[channel]?.forEach((listener) => listener(payload))

let settings = {
  ...DEFAULT_SETTINGS,
  ownKey: { baseUrl: "http://localhost:11434/v1", model: "demo", hasKey: false },
  version,
  platform: "darwin",
  uiLocale: "en",
  shortcutConflicts: []
}

const answers = {
  "settings:get": () => settings,
  "settings:update": (patch) => {
    settings = { ...settings, ...patch }
    emit("settings:changed", settings)
    return settings
  },
  "windows:state": { chat: true, panelTab: "answers" },
  "session:state": { status: "idle", startedAt: null, notice: null, connected: false, audioSource: "both", audioDeviceId: "" },
  "session:last-utterance": null,
  "session:transcript": "",
  "chat:history": [],
  "suggestions:state": { topic: "", items: [], updating: false },
  "plan:state": { status: "own-key" },
  "cloud:state": { status: "off" },
  "ownkey:pending": false,
  "audio:devices": [],
  "audio:start": { warnings: [] },
  "windows:fit": null,
  "app:log": null
}

// The page then asks the "app" to capture audio, as in Tauri, and never opens the browser's microphone.
window.__TAURI_INTERNALS__ = {}

window.api = {
  platform: "darwin",
  invoke: async (channel, ...args) => {
    calls.push([channel, ...args])
    const answer = answers[channel] ?? null
    return typeof answer === "function" ? answer(...args) : answer
  },
  on: (channel, listener) => {
    const set = (listeners[channel] ??= new Set())
    set.add(listener)
    return () => set.delete(listener)
  }
}

window.mock = {
  calls,
  emit,
  set: (channel, valueOrFunction) => {
    answers[channel] = valueOrFunction
  }
}
