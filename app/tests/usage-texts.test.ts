// What macOS says when it asks for a permission: English in Info.plist, Turkish in tr.lproj of the bundle.
import { readFileSync } from "node:fs"
import path from "node:path"
import { describe, expect, it } from "vitest"

const read = (file: string) => readFileSync(path.resolve(__dirname, "../src-tauri", file), "utf8")
const TURKISH = "infoplist/tr.lproj/InfoPlist.strings"

describe("the texts of macOS's questions", () => {
  it("are all there in Turkish, or a Turkish user is asked in English", () => {
    const asked = [...read("Info.plist").matchAll(/<key>(NS\w+UsageDescription)<\/key>/g)].map((m) => m[1])
    // macOS can read none of them when one has a quotation mark in it without a backslash.
    const turkish = [...read(TURKISH).matchAll(/^(\w+) = "(?:[^"\\]|\\.)+";$/gm)].map((m) => m[1])
    expect(asked.length).toBeGreaterThan(3)
    expect(turkish).toEqual(asked)
  })
  it("are in the folder of the bundle where macOS looks for them", () => {
    expect(JSON.parse(read("tauri.macos.conf.json")).bundle.resources[TURKISH]).toBe("tr.lproj/InfoPlist.strings")
  })
})
