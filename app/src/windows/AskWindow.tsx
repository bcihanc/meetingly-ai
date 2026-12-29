import { useEffect, useLayoutEffect, useRef, useState } from "react"
import { CalendarClock, Phone, PhoneOff } from "lucide-react"
import type { Ask, AskAnswer } from "@shared/types"
import { t } from "@shared/i18n"
import { api } from "@/lib/api"
import { programName } from "@/lib/calls"
import { useEvent, useFitWindow, useSettings } from "@/lib/hooks"
import { tooSoon } from "@/lib/toolbar"
import { Button } from "@/components/ui/button"
import { CopyNotice } from "@/components/CopyNotice"

/** The one question that is on the screen (asks.rs). Its window never gets the keyboard, so there is only the mouse. */
export function AskWindow() {
  const ref = useFitWindow<HTMLDivElement>()
  const [settings] = useSettings()
  const [ask, setAsk] = useState<Ask | null>(null)
  // The answer to the first look can come after the news of the next question.
  const told = useRef(false)
  useEffect(() => {
    void api.invoke("ask:state").then((first) => told.current || setAsk(first))
  }, [])
  useEvent("ask:changed", (next) => {
    told.current = true
    setAsk(next)
  })

  // It appears without being called, perhaps under a pointer that is just clicking. Such a press is no answer.
  const appeared = useRef(0)
  const appears = () => {
    appeared.current = performance.now()
  }
  useLayoutEffect(appears, [ask?.id])
  useEffect(() => {
    document.addEventListener("visibilitychange", appears)
    return () => document.removeEventListener("visibilitychange", appears)
  }, [])
  const ignoreEarlyPress = (e: React.MouseEvent) => {
    if (tooSoon(appeared.current, "listen", performance.now())) e.stopPropagation()
  }

  return (
    <div ref={ref} className="w-[380px] p-1">
      {ask && settings && (
        <section className="glass space-y-2 px-3 py-2.5" onClickCapture={ignoreEarlyPress}>
          <Question ask={ask} say={(say) => void api.invoke("ask:answer", { id: ask.id, say })} />
          {ask.kind === "call" && (
            <div className="-mx-1.5 -mb-1 flex flex-wrap items-center justify-between">
              <Button variant="ghost" size="sm" className="h-6 px-1.5 text-[11px] text-white/50" onClick={() => void api.invoke("ask:answer", { id: ask.id, say: "never" })}>
                {t("Never for {program}", { program: programName(ask.program) })}
              </Button>
              <CopyNotice language={settings.audioLanguage} />
            </div>
          )}
        </section>
      )}
    </div>
  )
}

function Question({ ask, say }: { ask: Ask; say: (say: AskAnswer["say"]) => void }) {
  const words = () => {
    switch (ask.kind) {
      case "call":
        return { icon: <Phone />, heading: t("{program} call", { program: programName(ask.program) }), title: ask.title, yes: t("Record"), no: t("Not now") }
      case "over":
        return { icon: <PhoneOff />, heading: t("The call has ended."), title: "", yes: t("Finish and save"), no: t("Go on") }
      case "event":
        return { icon: <CalendarClock />, heading: t("A meeting begins in a minute"), title: ask.title, yes: t("Join and record"), no: t("Not now") }
    }
  }
  const { icon, heading, title, yes, no } = words()
  return (
    <>
      <div className="flex items-start gap-2">
        <span className="mt-0.5 text-sky-300 [&>svg]:h-4 [&>svg]:w-4">{icon}</span>
        <div className="min-w-0 flex-1">
          <h1 className="text-[13px] font-medium leading-snug text-white">{heading}</h1>
          {title && <p className="line-clamp-2 break-words text-[12px] leading-snug text-white/60" title={title}>{title}</p>}
        </div>
      </div>
      <div className="flex gap-1.5">
        <Button variant="primary" size="sm" className="flex-1" onClick={() => say("yes")}>{yes}</Button>
        <Button variant="secondary" size="sm" className="flex-1" onClick={() => say("no")}>{no}</Button>
      </div>
    </>
  )
}
