import { useMemo, type MouseEvent } from "react"
import { renderMarkdown } from "@/lib/markdown"
import { cn } from "@/lib/utils"

/** Citation buttons with the punctuation after them. A line may break after a button, and would start with the mark. */
const CITED_END = /(<button type="button" class="cite" data-cite="\d+">\d+<\/button>)+[.,;:!?)]+/g

/** `citations` is the highest number that becomes a button in the text; `onCite` gets the number of a clicked one. */
export function Markdown({ text, className, citations, onCite }: { text: string; className?: string; citations?: number; onCite?: (n: number) => void }) {
  const html = useMemo(() => renderMarkdown(text, citations).replace(CITED_END, '<span class="whitespace-nowrap">$&</span>'), [text, citations])
  const click = (e: MouseEvent) => {
    const button = (e.target as Element).closest<HTMLElement>("button.cite")
    if (button) onCite?.(Number(button.dataset.cite))
  }
  return <div onClick={onCite && click} className={cn("md selectable text-[13px] leading-relaxed text-white/90", className)} dangerouslySetInnerHTML={{ __html: html }} />
}
