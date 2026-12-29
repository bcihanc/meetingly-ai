import { useEffect, useLayoutEffect, useRef, type HTMLAttributes, type RefObject } from "react"
import { createPortal } from "react-dom"
import { cn } from "@/lib/utils"
import { guard } from "./meant"

/** Between the box and the edge of the window, and the height that it has at most. */
const MARGIN = 8
const HEIGHT = 260

/**
 * A box beside `anchor`, over everything else, so that no scrolling list cuts it off: below it, or above it where there is
 * more room. A press or a scroll of the user elsewhere closes it. It moves nothing on the page, and lies over things that the
 * user can be about to press.
 */
export function Popover({ anchor, onClose, className, children, ...more }: { anchor: RefObject<HTMLElement | null>; onClose: () => void } & HTMLAttributes<HTMLDivElement>) {
  const box = useRef<HTMLDivElement>(null)
  const close = useRef(onClose)
  close.current = onClose

  const place = useRef(() => {
    const [el, at] = [box.current, anchor.current?.getBoundingClientRect()]
    if (!el || !at) return
    const [below, above] = [innerHeight - at.bottom - MARGIN, at.top - MARGIN]
    const up = el.scrollHeight > below && above > below
    el.style.maxHeight = `${Math.min(up ? above : below, HEIGHT)}px`
    el.style.top = up ? "" : `${at.bottom + 2}px`
    el.style.bottom = up ? `${innerHeight - at.top + 2}px` : ""
    el.style.minWidth = `${at.width}px`
    el.style.left = `${Math.max(MARGIN, Math.min(at.left, innerWidth - el.offsetWidth - MARGIN))}px`
  }).current
  // At every render: what is in it changes while the user types, and so does the page under it.
  useLayoutEffect(place)
  useLayoutEffect(() => guard(box.current!), [])
  useEffect(() => {
    const elsewhere = (e: Event) => {
      const target = e.target as Node
      if (!box.current?.contains(target) && !anchor.current?.contains(target)) close.current()
    }
    window.addEventListener("pointerdown", elsewhere, true)
    window.addEventListener("wheel", elsewhere, { capture: true, passive: true })
    window.addEventListener("scroll", place, true)
    window.addEventListener("resize", place)
    return () => {
      window.removeEventListener("pointerdown", elsewhere, true)
      window.removeEventListener("wheel", elsewhere, true)
      window.removeEventListener("scroll", place, true)
      window.removeEventListener("resize", place)
    }
  }, [])

  return createPortal(
    <div
      ref={box}
      {...more}
      // React hands a press on to the parts of the page around it, such as a line that plays.
      onClick={(e) => e.stopPropagation()}
      className={cn("scroll fixed z-50 max-w-[calc(100vw-16px)] rounded-md border border-white/15 bg-[#141416] py-1 text-[11.5px] text-white/90 shadow-2xl", className)}
    >
      {children}
    </div>,
    document.body
  )
}
