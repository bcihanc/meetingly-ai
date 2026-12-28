import { t } from "@shared/i18n"
import { SHORTCUT_LABELS, type ShortcutAction, type Shortcuts } from "@shared/types"

/** The actions that the settings offer keys for: all but the web dashboard, which this fork does not have. */
export const SHORTCUT_ACTIONS = (Object.keys(SHORTCUT_LABELS) as ShortcutAction[]).filter((action) => action !== "dashboard")

/** The keys as people know them: "⌘⇧C" on a Mac, "Ctrl+Shift+C" elsewhere. */
export function keysLabel(keys: string, mac: boolean): string {
  if (!keys) return t("no shortcut")
  const names: Record<string, string> = {
    CommandOrControl: mac ? "⌘" : "Ctrl",
    Control: mac ? "⌃" : "Ctrl",
    Super: "Win",
    Alt: mac ? "⌥" : "Alt",
    Shift: mac ? "⇧" : "Shift",
    Space: t("Space"),
    Enter: "↵",
    Left: "←",
    Right: "→",
    Up: "↑",
    Down: "↓"
  }
  return keys.split("+").map((key) => names[key] ?? key).join(mac ? "" : "+")
}

/** What a key press says about the keys of a shortcut: they are complete, they cannot be used, or more is to come. */
export type Pressed = { keys: string } | { refused: string } | null

/** What it needs of a KeyboardEvent. */
interface KeyPress {
  code: string
  metaKey: boolean
  ctrlKey: boolean
  altKey: boolean
  shiftKey: boolean
}

/**
 * Reads a key press by the place of the key on the keyboard, as the system does for global shortcuts. Keys whose sign
 * differs between keyboards, such as ş or ;, are left out: they could not be shown by their right name.
 */
export function readKeys(press: KeyPress, mac: boolean): Pressed {
  if (/^(Meta|Control|Alt|Shift|OS|Fn|CapsLock)/.test(press.code)) return null
  const named = /^(?:Key([A-Z])|Digit(\d)|Arrow(Up|Down|Left|Right)|(F\d+|Space|Enter|Home|End|PageUp|PageDown))$/.exec(press.code)
  const key = named?.slice(1).find(Boolean)
  if (!key) return { refused: t("Use a plain letter from A to Z, a digit, an arrow, Space, Enter or a function key.") }
  const main = mac ? press.metaKey : press.ctrlKey
  const other = mac ? press.ctrlKey : press.metaKey
  // On a Mac ⌥ with a letter or a digit types a character: ⌥Q is @ on the Turkish keyboard.
  const typed = mac && /^[A-Z\d]$/.test(key)
  if (!main && !other && (typed || !press.altKey) && !/^F\d/.test(key)) {
    return { refused: t("Hold one of these keys as well: {keys}.", { keys: mac ? (typed ? "⌘ ⌃" : "⌘ ⌃ ⌥") : "Ctrl, Alt, Win" }) }
  }
  const held = [main && "CommandOrControl", other && (mac ? "Control" : "Super"), press.altKey && "Alt", press.shiftKey && "Shift"]
  const keys = [...held, key].filter(Boolean).join("+")
  if (NEEDED_EVERYWHERE.test(keys)) return { refused: t("Every app needs {keys}. Choose other keys.", { keys: keysLabel(keys, mac) }) }
  return { keys }
}

/** Copy, paste, cut, undo, select all, save, quit, close, and what the system does with Space. Tab cannot be chosen at all. */
const NEEDED_EVERYWHERE = /^CommandOrControl\+([CVXZASQW]|Space)$/

/**
 * Whether these keys do something in many apps, which then no longer get them: ⌘ or Ctrl and one more key (⌃C stops a
 * program in the Terminal), and ⌥ or Alt with an arrow (from word to word on a Mac, back and forward in browsers).
 */
export const takenFromApps = (keys: string): boolean => /^(CommandOrControl|Control)\+[^+]+$|^Alt\+(Shift\+)?(Left|Right|Up|Down)$/.test(keys)

/** The other action that has the same keys, whatever their order. */
export function sameKeysAs(action: ShortcutAction, shortcuts: Shortcuts): ShortcutAction | undefined {
  const sorted = (keys: string) => keys.split("+").sort().join("+")
  return SHORTCUT_ACTIONS.find((other) => other !== action && shortcuts[action] !== "" && sorted(shortcuts[other]) === sorted(shortcuts[action]))
}
