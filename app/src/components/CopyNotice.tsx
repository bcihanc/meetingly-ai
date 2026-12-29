import { useState } from "react"
import { Check, Copy } from "lucide-react"
import { recordingNotice, type LanguageCode } from "@shared/types"
import { t } from "@shared/i18n"
import { Button } from "@/components/ui/button"
import { cn, copyText } from "@/lib/utils"

/** For the chat of the call: the sentence that tells the others that the user records. Its tooltip shows the sentence. */
export function CopyNotice({ language, className }: { language: LanguageCode; className?: string }) {
  const [copied, setCopied] = useState(false)
  const notice = recordingNotice(language)
  const copy = async () => {
    if (await copyText(notice)) {
      setCopied(true)
      setTimeout(() => setCopied(false), 1200)
    }
  }
  return (
    <Button variant="ghost" size="sm" className={cn("h-6 px-1.5 text-[11px] text-white/50", className)} onClick={copy} title={notice}>
      {copied ? <Check className="h-3 w-3 text-emerald-300" /> : <Copy className="h-3 w-3" />}
      {t("Copy a notice")}
    </Button>
  )
}
