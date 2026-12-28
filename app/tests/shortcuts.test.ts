import { describe, expect, it } from "vitest"
import { keysLabel, readKeys, sameKeysAs, SHORTCUT_ACTIONS, takenFromApps } from "../src/lib/shortcuts"
import { DEFAULT_SHORTCUTS, type Shortcuts } from "../shared/types"

const press = (code: string, held = "") => ({
  code,
  metaKey: held.includes("⌘"),
  ctrlKey: held.includes("⌃"),
  altKey: held.includes("⌥"),
  shiftKey: held.includes("⇧")
})

describe("readKeys", () => {
  it("writes the keys the way the defaults are written, on a Mac and elsewhere", () => {
    expect(readKeys(press("KeyC", "⌘⇧"), true)).toEqual({ keys: "CommandOrControl+Shift+C" })
    expect(readKeys(press("KeyC", "⌃⇧"), false)).toEqual({ keys: "CommandOrControl+Shift+C" })
    expect(readKeys(press("ArrowLeft", "⌃⌥"), true)).toEqual({ keys: "Control+Alt+Left" })
    expect(readKeys(press("Digit4", "⌘"), false)).toEqual({ keys: "Super+4" })
    expect(readKeys(press("Space", "⌥"), true)).toEqual({ keys: "Alt+Space" })
  })

  it("records every default as it is written, so that one set by hand counts as unchanged", () => {
    const code = (key: string) => (/^[A-Z]$/.test(key) ? `Key${key}` : /^(Left|Right|Up|Down)$/.test(key) ? `Arrow${key}` : key)
    for (const [mac, defaults, held] of [[true, DEFAULT_SHORTCUTS.mac, "⌃⌥"], [false, DEFAULT_SHORTCUTS.other, "⌥⇧"]] as const) {
      for (const keys of Object.values(defaults).filter(Boolean)) expect(readKeys(press(code(keys.split("+").at(-1)!), held), mac)).toEqual({ keys })
    }
  })

  it("leaves the arrows and C to window managers and editors", () => {
    for (const defaults of Object.values(DEFAULT_SHORTCUTS)) {
      expect(SHORTCUT_ACTIONS.filter((action) => !defaults[action])).toEqual(["moveLeft", "moveRight", "moveUp", "moveDown"])
      expect(Object.values(defaults).filter((keys) => /\+(C|Left|Right|Up|Down)$/.test(keys))).toEqual([])
      // Four that are off are no four with the same keys.
      expect(SHORTCUT_ACTIONS.filter((action) => sameKeysAs(action, defaults))).toEqual([])
    }
  })

  it("waits while only ⌘, ⌃, ⌥ or ⇧ is held", () => {
    for (const code of ["MetaLeft", "ControlRight", "AltLeft", "ShiftRight", "CapsLock"]) expect(readKeys(press(code, "⌘"), true)).toBeNull()
  })

  it("refuses keys that would stop normal typing, except a function key", () => {
    expect(readKeys(press("ArrowUp"), true)).toEqual({ refused: "Hold one of these keys as well: ⌘ ⌃ ⌥." })
    expect(readKeys(press("KeyL", "⇧"), false)).toEqual({ refused: "Hold one of these keys as well: Ctrl, Alt, Win." })
    expect(readKeys(press("F9"), true)).toEqual({ keys: "F9" })
  })

  it("refuses ⌥ and ⇧ alone with a letter or a digit on a Mac: ⌥Q types @ on the Turkish keyboard", () => {
    for (const held of ["", "⇧", "⌥", "⌥⇧"]) {
      for (const code of ["KeyQ", "Digit3"]) expect(readKeys(press(code, held), true), held + code).toEqual({ refused: "Hold one of these keys as well: ⌘ ⌃." })
    }
    // These type nothing.
    expect(readKeys(press("ArrowUp", "⌥"), true)).toEqual({ keys: "Alt+Up" })
    expect(readKeys(press("KeyQ", "⌃⌥"), true)).toEqual({ keys: "Control+Alt+Q" })
    expect(readKeys(press("KeyQ", "⌥⇧"), false)).toEqual({ keys: "Alt+Shift+Q" })
  })

  it("refuses the keys that every app needs, and only them", () => {
    for (const code of ["KeyC", "KeyV", "KeyX", "KeyZ", "KeyA", "KeyS", "KeyQ", "KeyW", "Space"]) {
      const key = code === "Space" ? code : code.slice(3)
      expect(readKeys(press(code, "⌘"), true)).toEqual({ refused: `Every app needs ⌘${key}. Choose other keys.` })
      expect(readKeys(press(code, "⌃"), false)).toEqual({ refused: `Every app needs Ctrl+${key}. Choose other keys.` })
      expect(readKeys(press(code, "⌃⌥"), true)).toEqual({ keys: `Control+Alt+${key}` })
    }
    expect(readKeys(press("Tab", "⌘"), true)).toHaveProperty("refused")
    expect(readKeys(press("KeyL", "⌘"), true)).toEqual({ keys: "CommandOrControl+L" })
  })

  it("refuses keys whose sign depends on the keyboard: this one is ş in Turkish", () => {
    expect(readKeys(press("Semicolon", "⌘"), true)).toEqual({ refused: "Use a plain letter from A to Z, a digit, an arrow, Space, Enter or a function key." })
  })
})

describe("takenFromApps", () => {
  it("is for ⌘ or Ctrl with one more key and for ⌥ with an arrow, and for no default", () => {
    const taken = ["CommandOrControl+L", "CommandOrControl+Enter", "Control+C", "Alt+Left", "Alt+Shift+Right"]
    const free = ["CommandOrControl+Shift+L", "Control+Alt+L", "Control+Alt+Left", "Alt+Shift+S", "Alt+Space", "F9", ""]
    expect(taken.filter((keys) => !takenFromApps(keys))).toEqual([])
    expect(free.filter(takenFromApps)).toEqual([])
    expect(Object.values(DEFAULT_SHORTCUTS).flatMap((defaults) => Object.values(defaults)).filter(takenFromApps)).toEqual([])
  })
})

describe("keysLabel", () => {
  it("shows the keys as they are printed, and says when there are none", () => {
    expect(["CommandOrControl+Shift+C", "Control+Alt+Left", "CommandOrControl+Space", "CommandOrControl+Enter", "Alt+PageUp"].map((k) => keysLabel(k, true))).toEqual(["⌘⇧C", "⌃⌥←", "⌘Space", "⌘↵", "⌥PageUp"])
    expect([keysLabel(DEFAULT_SHORTCUTS.mac.listen, true), keysLabel(DEFAULT_SHORTCUTS.other.listen, false)]).toEqual(["⌃⌥L", "Alt+Shift+L"])
    expect(["CommandOrControl+Shift+C", "Super+Down", ""].map((k) => keysLabel(k, false))).toEqual(["Ctrl+Shift+C", "Win+↓", "no shortcut"])
  })
})

describe("sameKeysAs", () => {
  const given = (changes: Partial<Shortcuts>): Shortcuts => ({ ...DEFAULT_SHORTCUTS.mac, ...changes })
  it("finds the other action whatever the order of the keys, and never two that are off", () => {
    const shortcuts = given({ listen: "CommandOrControl+Alt+J", chat: "Alt+CommandOrControl+J", moveUp: "", moveDown: "" })
    expect([sameKeysAs("listen", shortcuts), sameKeysAs("chat", shortcuts), sameKeysAs("moveUp", shortcuts), sameKeysAs("screenshot", shortcuts)]).toEqual(["chat", "listen", undefined, undefined])
  })
  it("the web dashboard is no action here, so its keys are free", () => {
    expect(SHORTCUT_ACTIONS).not.toContain("dashboard")
    expect(sameKeysAs("listen", given({ listen: DEFAULT_SHORTCUTS.mac.dashboard }))).toBeUndefined()
  })
})
