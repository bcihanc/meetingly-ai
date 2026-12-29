import type { Channel, MeetingLine, MeetingPerson, RecognisedLine } from "@shared/types"
import { t } from "@shared/i18n"
import { isYou, speakerText } from "./meetings"

/** Lowercase, with one i for both Turkish ones, as speakers.rs compares names. */
const lower = (name: string) => name.normalize("NFC").replaceAll("İ", "i").toLowerCase().replaceAll("ı", "i")

/** Also without the marks of letters: "ayse" is typed for "Ayşe". */
const plain = (name: string) => lower(name).normalize("NFD").replace(/\p{M}/gu, "")

/** What nobody sees in a pasted name, without the two joiners that some scripts need inside a word. */
const UNSEEN = /(?![\u200c\u200d])[\p{Default_Ignorable_Code_Point}\p{Cf}]/gu

/** What the app makes of a typed name (clean_name in speakers.rs), so that the page says what will happen with it. */
export function cleanName(typed: string): string {
  const plain = typed.replace(UNSEEN, "").normalize("NFC").replace(/[\s\p{Cc}:：]+/gu, " ").trim()
  return [...plain].slice(0, 60).join("").replace(/^[\s\u200c\u200d]+|[\s\u200c\u200d]+$/gu, "")
}

/** Whether two names are the same but for capital letters. By this rule the app makes two people of a meeting one. */
export function isSameName(a: string, b: string): boolean {
  return lower(cleanName(a)) === lower(cleanName(b))
}

/** Whether the user has said who it is. */
export function isNamed({ name, confirmed }: Pick<MeetingPerson, "name" | "confirmed">): boolean {
  return name !== null && confirmed
}

/** Somebody on the other side as the transcript has them, a guess with its question mark. */
export function personLabel({ speaker, name, confirmed }: MeetingPerson, people: MeetingPerson[]): string {
  if (name !== null) return confirmed ? name : `${name}?`
  return speakerText(people.length > 1 ? `Speaker ${speaker + 1}` : "Them")
}

/** "3 people on the other side" */
export function howMany(people: MeetingPerson[]): string {
  return people.length === 1 ? t("1 person on the other side") : t("{n} people on the other side", { n: people.length })
}

/** With whom somebody becomes one person when they get this name. A guess joins nobody. */
export function becomesOneWith(people: MeetingPerson[], speaker: number, name: string): MeetingPerson | null {
  if (!cleanName(name)) return null
  return people.find((other) => other.speaker !== speaker && isNamed(other) && isSameName(other.name!, name)) ?? null
}

/** `same`: somebody in this meeting has the name, so taking it makes the two one person. */
export type OfferGroup = "guests" | "saved" | "earlier" | "same"

export interface NameOffers {
  group: OfferGroup
  names: string[]
  /** How many more there are, which only typing brings. */
  more: number
}

/** So many saved and earlier names are shown before anything is typed. */
const AT_FIRST = 5

/**
 * Names for the person `speaker`, without the one they have. Each name is there once, compared without capitals and marks.
 * With something typed only those in which a word begins with it. `guests` are those of the calendar event. `refused` is a name
 * that the user has just said is not theirs.
 */
export function nameOffers(view: { people: MeetingPerson[]; guests?: string[] }, saved: string[], earlier: string[], speaker: number, typed = "", refused = ""): NameOffers[] {
  const words = (name: string) => plain(name).split(/[^\p{L}\p{N}]+/u).filter(Boolean).join(" ")
  const wanted = words(typed)
  const others = view.people.filter((other) => other.speaker !== speaker && isNamed(other)).map((other) => other.name!)
  const known = new Set([view.people.find((p) => p.speaker === speaker)?.name ?? "", wanted ? "" : refused, ...others].map(plain))
  const fresh = (names: string[]) => names.filter((name) => !known.has(plain(name)) && known.add(plain(name)))
  const groups: [OfferGroup, string[]][] = [["guests", fresh(view.guests ?? [])], ["saved", fresh(saved)], ["earlier", fresh(earlier)], ["same", others]]
  return groups
    .map(([group, all]) => {
      const names = all.filter((name) => ` ${words(name)}`.includes(` ${wanted}`))
      const shown = wanted || group === "guests" || group === "same" ? names : names.slice(0, AT_FIRST)
      return { group, names: shown, more: names.length - shown.length }
    })
    .filter(({ names }) => names.length)
}

/** Where a name is among those of `nameOffers`, or -1. They can have come in another order or spelling since it was chosen. */
export function whereIs(names: string[], name: string): number {
  // Two people of the meeting can have names that differ only in a mark.
  const exact = names.indexOf(name)
  return exact >= 0 ? exact : names.findIndex((other) => plain(other) === plain(name))
}

/**
 * Whether the user can say who said this line: one of the other side, in a meeting with segments. The speakers that the cloud
 * told apart have no side, and such a meeting has no people.
 */
export function canBeGiven(line: MeetingLine, people: MeetingPerson[]): boolean {
  if (line.seg === null || isYou(line)) return false
  return line.isName || line.label === "Them" || (people.length > 0 && line.label.startsWith("Speaker "))
}

/** A recognised name, or none any more, goes to the sentence of the other side that began at that place. */
export function withName<Line extends { channel: Channel | null; from: number | null; name: string | null }>(lines: Line[], { from, name }: RecognisedLine): Line[] {
  return lines.map((line) => (line.channel === "them" && line.from === from ? { ...line, name } : line))
}
