import { memo, useEffect, useState } from "react"
import { Lock, Search, X } from "lucide-react"
import type { MarkedText, MeetingHit, MeetingItem, TranscriptPlace } from "@shared/types"
import { getLocale, t } from "@shared/i18n"
import { api } from "@/lib/api"
import { useEvent, useSettings } from "@/lib/hooks"
import { groupByDay, meetingDuration, meetingStatus } from "@/lib/meetings"
import { cn } from "@/lib/utils"
import { Button } from "@/components/ui/button"
import { Toggle } from "@/components/ui/fields"
import { useAfterMeetings } from "./AfterMeeting"
import { AskBox, Answers, useAsking } from "./AskMeetings"
import { MeetingView, type Place } from "./MeetingView"
import { PracticeView, usePractice } from "./Practice"

/**
 * Stored meetings by day, with search and questions; an opened meeting takes the tab's place until Back, and a practice
 * takes the list's place while it runs. Memoized: the panel renders many times a second while recording, for the audio levels.
 */
export const MeetingsTab = memo(function MeetingsTab() {
  const [items, setItems] = useState<MeetingItem[] | null>(null)
  const [query, setQuery] = useState("")
  const [found, setFound] = useState<MeetingHit[] | null>(null)
  const [listError, setListError] = useState<string | null>(null)
  const [searchError, setSearchError] = useState<string | null>(null)
  // `times` remounts the view on every open, so the same search result scrolls to its place again.
  const [open, setOpen] = useState<{ id: string; place: Place; times: number; notice?: string | null } | null>(null)
  // What has stayed of a deleted meeting.
  const [stays, setStays] = useState<string | null>(null)
  const [changes, setChanges] = useState(0)
  useEvent("meetings:changed", () => setChanges((n) => n + 1))

  const asking = useAsking()
  // Here, and not in the meeting, so that what is typed and what has happened is still there when it is opened again.
  const after = useAfterMeetings()
  const [settings] = useSettings()
  const privateModel = settings?.privateModel ?? null
  const [include, setInclude] = useState(false)
  const includePrivate = include && privateModel !== null
  // What the switch was pressed to, while it waits for a yes: another setting starts a new conversation.
  const [switching, setSwitching] = useState<boolean | null>(null)
  const toggleInclude = (on: boolean) => {
    setInclude(on)
    setSwitching(null)
    // The questions about one meeting have nothing to do with the switch, and stay.
    if (asking.chat.scope === "") asking.clear()
  }
  const hasAnswers = asking.chat.scope === "" && asking.chat.exchanges.length > 0
  const pressInclude = (on: boolean) => (hasAnswers ? setSwitching(on) : toggleInclude(on))
  const asksFirst = switching !== null && hasAnswers
  // Without a private model the switch goes off, and that starts a new conversation as turning it off does.
  useEffect(() => {
    if (include && settings && !settings.privateModel) toggleInclude(false)
  })

  const show = (id: string, at: TranscriptPlace | null, notice?: string | null) => {
    setStays(null)
    setOpen((last) => ({ id, place: { at }, notice, times: (last?.times ?? 0) + 1 }))
  }
  const practice = usePractice((id, notice) => show(id, null, notice))
  const deleted = (id: string, stays: string | null) => {
    // Their answers can repeat what the deleted meeting said.
    if (asking.shows(id) || asking.shows("")) asking.clear()
    after.forget(id)
    setStays(stays)
    setOpen(null)
  }
  // Opened from outside (Finish); the pending id covers a panel that wasn't loaded yet when it was asked.
  useEffect(() => {
    void api.invoke("meetings:pending").then((id) => id && show(id, null))
  }, [])
  useEvent("meetings:open", (id) => {
    show(id, null)
    void api.invoke("meetings:pending")
  })

  // Each effect drops the answer of the request before it, so a slow old one never replaces a newer one.
  useEffect(() => {
    let stale = false
    api.invoke("meetings:list").then(
      (list) => {
        if (stale) return
        setItems(list)
        setListError(null)
      },
      (err: Error) => !stale && setListError(err.message)
    )
    return () => {
      stale = true
    }
  }, [changes])
  useEffect(() => {
    if (!query.trim()) {
      setFound(null)
      setSearchError(null)
      return
    }
    let stale = false
    const timer = setTimeout(() => {
      api.invoke("meetings:search", query).then(
        (hits) => {
          if (stale) return
          setFound(hits)
          setSearchError(null)
        },
        (err: Error) => !stale && setSearchError(err.message)
      )
    }, 200)
    return () => {
      stale = true
      clearTimeout(timer)
    }
  }, [query, changes])

  const byId = new Map(items?.map((item) => [item.id, item]))
  const searching = query.trim() !== ""
  // Search results come first; the conversation is back when the search is cleared.
  const answering = !searching && asking.shows("")

  return (
    <>
      {open && <MeetingView key={open.times} id={open.id} place={open.place} notice={open.notice} asking={asking} after={after} onBack={() => setOpen(null)} onDeleted={(stays) => deleted(open.id, stays)} />}
      {/* Stays mounted under an opened meeting, so Back returns to the same place, the same search and the same answer. */}
      {!open && practice.shown && <PracticeView practice={practice} settings={settings} />}
      <div className={cn("min-h-0 flex-1 flex-col", open || practice.shown ? "hidden" : "flex")}>
        <div className="flex shrink-0 items-center gap-1.5 border-b border-white/10 p-1.5">
          <div className="relative min-w-0 flex-1">
            <Search className="pointer-events-none absolute left-2 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-white/35" />
            <input
              type="search"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder={t("Search meetings…")}
              aria-label={t("Search meetings…")}
              className="h-7 w-full rounded-md border border-white/[0.12] bg-white/5 pl-7 pr-2 text-[13px] text-white placeholder:text-white/35 focus:border-white/35 focus:outline-none"
            />
          </div>
          <Button variant="outline" size="sm" onClick={practice.open}>{t("Practice")}</Button>
        </div>
        {stays && (
          <div className="flex items-start gap-1 px-2.5 py-1">
            <p role="status" className="selectable min-w-0 flex-1 whitespace-pre-line break-words text-[11px] text-amber-200">{stays}</p>
            <button type="button" title={t("Close")} onClick={() => setStays(null)} className="rounded p-0.5 text-white/60 hover:bg-white/10 hover:text-white">
              <X className="h-3 w-3" />
            </button>
          </div>
        )}
        {[listError, searchError].map((error, i) => error && <p key={i} className="px-2.5 py-1 text-[11px] text-rose-300">{error}</p>)}
        <Answers asking={asking} hidden={!answering} onSource={(source) => show(source.meetingId, source.place)} />
        <div className={cn("scroll min-h-0 flex-1 px-1 pb-1", answering && "hidden")}>
          {searching ? (
            found?.length === 0 ? (
              <Empty text={t("No meetings match your search.")} />
            ) : (
              found?.map((hit) => {
                const item = byId.get(hit.id)
                if (!item) return null
                return (
                  <button key={hit.id} type="button" onClick={() => show(hit.id, hit.place)} className={cn(ROW, "mt-0.5 block")}>
                    <span className="flex items-baseline gap-2">
                      <span className="min-w-0 flex-1 truncate text-[12.5px] text-white/90">{title(item)}</span>
                      {item.localOnly && <PrivateMark />}
                      <span className="shrink-0 text-[11px] text-white/40">{new Date(item.startTime).toLocaleDateString(getLocale(), { month: "short", day: "numeric" })}</span>
                    </span>
                    <span className="line-clamp-2 break-words text-[11.5px] leading-snug text-white/50">
                      {hit.who.length > 0 && <span className="text-white/70">{t("Speaker")}: <Marked text={hit.who} /></span>}
                      {hit.who.length > 0 && hit.snippet.length > 0 && " · "}
                      <Marked text={hit.snippet} />
                    </span>
                  </button>
                )
              })
            )
          ) : items?.length === 0 ? (
            <Empty text={t("No meetings yet. Press Listen, then Finish to save one.")} />
          ) : (
            groupByDay(items ?? [], Date.now()).map((group) => (
              <section key={group.label}>
                <h3 className="px-1.5 pb-0.5 pt-2 text-[10.5px] font-medium uppercase tracking-wide text-white/35">{group.label}</h3>
                {group.items.map((item) => {
                  const status = meetingStatus(item)
                  return (
                    <button key={item.id} type="button" onClick={() => show(item.id, null)} className={cn(ROW, "flex items-baseline gap-2")}>
                      <span className="min-w-0 flex-1 truncate text-[12.5px] text-white/90" title={title(item)}>{title(item)}</span>
                      {item.localOnly && <PrivateMark />}
                      <span className="shrink-0 text-[11px] tabular-nums text-white/40">{meetingDuration(item.duration)}</span>
                      <span className={cn("w-[34%] max-w-[150px] shrink-0 truncate text-right text-[11px]", item.status === "failed" && !item.hasReport ? "text-rose-300/80" : "text-white/40")} title={status}>
                        {status}
                      </span>
                    </button>
                  )
                })}
              </section>
            ))
          )}
        </div>
        {(Boolean(items?.length) || asking.shows("")) && (
          <AskBox asking={asking} scope="" label={t("Ask about your meetings")} includePrivate={includePrivate} onScreen={answering} onAsk={() => setQuery("")}>
            <div className="mt-1 flex items-start gap-1.5 px-1 text-[10.5px] leading-snug">
              <Toggle size="sm" checked={includePrivate} disabled={!privateModel || asking.chat.pending !== null || asksFirst} onChange={pressInclude} label={t("Include private meetings")} />
              <p className="min-w-0 break-words text-white/40">
                <span className="text-white/70">{t("Include private meetings")}.</span>{" "}
                {privateModel ? t("The whole question then goes to {host}.", { host: privateModel.destination }) : settings && t("Set a private model first.")}
              </p>
            </div>
            {asksFirst && (
              <div role="alertdialog" aria-label={t("The earlier answers will be deleted.")} className="mt-1 flex items-center gap-1 rounded-md border border-amber-400/25 bg-amber-500/10 p-1">
                <p className="min-w-0 flex-1 pl-1 text-[11px] text-amber-100">{t("The earlier answers will be deleted.")}</p>
                <Button variant="danger" size="sm" className="h-6 px-2 text-[11px]" onClick={() => toggleInclude(switching)}>{t("Discard")}</Button>
                <Button variant="ghost" size="sm" className="h-6 px-2 text-[11px]" onClick={() => setSwitching(null)}>{t("Cancel")}</Button>
              </div>
            )}
          </AskBox>
        )}
      </div>
    </>
  )
})

const ROW = "w-full rounded-md px-1.5 py-1 text-left transition-colors hover:bg-white/[0.07]"

const title = (item: MeetingItem) => item.title || t("Untitled meeting")

/** Also on a private meeting whose status says something else, such as that its report is ready. */
function PrivateMark() {
  return (
    <span role="img" aria-label={t("Private")} title={t("Private")} className="shrink-0 self-center text-white/40">
      <Lock className="h-3 w-3" />
    </span>
  )
}

function Marked({ text }: { text: MarkedText }) {
  return text.map((part, i) => (part.mark ? <mark key={i} className="rounded-sm bg-amber-300/25 text-amber-100">{part.text}</mark> : part.text))
}

function Empty({ text }: { text: string }) {
  return <p className="px-4 py-6 text-center text-[11.5px] leading-relaxed text-white/45">{text}</p>
}
