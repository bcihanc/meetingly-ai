import { getLocale, t } from "@shared/i18n"
import { LANGUAGES, type LanguageCode } from "@shared/types"

/**
 * The languages to choose from, as the interface language names and sorts them, the user's own first: "Türkçe",
 * "Almanca", "Arapça". A name that the system does not know stays as it is in LANGUAGES.
 */
export function languageNames(locale: LanguageCode): { code: LanguageCode; name: string }[] {
  // Missing in old web views.
  const known = Intl.DisplayNames && new Intl.DisplayNames([locale], { type: "language", fallback: "none" })
  const named = LANGUAGES.map(({ code, name }) => {
    const own = known?.of(code) ?? name
    return { code, name: own.charAt(0).toLocaleUpperCase(locale) + own.slice(1) }
  })
  const { compare } = new Intl.Collator(locale)
  return named.sort((a, b) => Number(b.code === locale) - Number(a.code === locale) || compare(a.name, b.name))
}

/** "15%", "%15" */
export function percent(share: number): string {
  return share.toLocaleString(getLocale(), { style: "percent" })
}

/** "21.6 MB", "1,2 GB", as the Finder counts them. What is there is never 0. */
export function formatSize(bytes: number): string {
  const [size, unit] = bytes >= 1e9 ? [bytes / 1e9, "gigabyte"] : [Math.max(bytes / 1e6, bytes && 0.1), "megabyte"]
  return size.toLocaleString(getLocale(), { style: "unit", unit, maximumFractionDigits: 1 })
}

/** 1:05, 12:30, 1:02:03 */
export function formatDuration(ms: number): string {
  const totalSeconds = Math.max(0, Math.floor(ms / 1000))
  const h = Math.floor(totalSeconds / 3600)
  const m = Math.floor((totalSeconds % 3600) / 60)
  const s = totalSeconds % 60
  if (h > 0) return `${h}:${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`
  if (m > 0) return `${m}:${String(s).padStart(2, "0")}`
  return t("{s}s", { s })
}

/** "14:05" today, "Tue, Sep 16" this week, "Sep 2" otherwise. */
export function formatWhen(timestamp: number, now = Date.now()): string {
  const date = new Date(timestamp)
  const ageHours = (now - timestamp) / 3_600_000
  if (ageHours < 24 && date.getDate() === new Date(now).getDate()) {
    return date.toLocaleTimeString(getLocale(), { hour: "2-digit", minute: "2-digit" })
  }
  if (ageHours < 24 * 7) return date.toLocaleDateString(getLocale(), { weekday: "short", month: "short", day: "numeric" })
  return date.toLocaleDateString(getLocale(), { month: "short", day: "numeric" })
}

export function formatDate(timestamp: number): string {
  return new Date(timestamp).toLocaleString(getLocale(), {
    weekday: "long",
    year: "numeric",
    month: "long",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit"
  })
}

export function truncate(text: string, max: number): string {
  const clean = text.trim()
  return clean.length > max ? `${clean.slice(0, max - 1).trimEnd()}…` : clean
}
