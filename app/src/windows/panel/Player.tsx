import { useEffect, useLayoutEffect, useRef, useState } from "react"
import { Pause, Play } from "lucide-react"
import { getLocale, t } from "@shared/i18n"
import { useEvent, useSessionState } from "@/lib/hooks"
import { SPEEDS, clock } from "@/lib/player"
import { cn } from "@/lib/utils"
import { Button } from "@/components/ui/button"
import { Select } from "@/components/ui/fields"

/** How far an arrow key goes, in seconds. */
const STEP = 5

/**
 * The recording of an opened meeting at `src`, or null without one. It stops when the user goes to another tab or closes the
 * panel, and by itself when its page goes. While the app listens nothing plays, because the app would record it.
 * `onBroken` is called when it cannot be played and there is another file to take its place.
 */
export function usePlayer(src: string | null, onBroken: (() => void) | null = null) {
  const element = useRef<HTMLVideoElement>(null)
  // Where to go as soon as the sound is there.
  const wanted = useRef<number | null>(null)
  const [playing, setPlaying] = useState(false)
  const [time, setTime] = useState(0)
  // In seconds; null until the sound has told.
  const [length, setLength] = useState<number | null>(null)
  const [speed, setSpeed] = useState(1)
  const [failed, setFailed] = useState(false)
  // Where a clip ends by itself, and where the one that plays now begins. In seconds.
  const until = useRef<number | null>(null)
  const ending = useRef(0)
  const [clip, setClip] = useState<number | null>(null)
  const listening = useSessionState().status !== "idle"

  const pause = () => element.current?.pause()
  const noClip = () => {
    clearTimeout(ending.current)
    until.current = null
    setClip(null)
  }
  const start = () => {
    const sound = element.current
    if (!sound || listening) return
    if (sound.error) {
      wanted.current ??= time
      sound.load()
    }
    setFailed(false)
    // Why it does not play is told by the sound's own error. A pause that comes first is no error.
    sound.play().catch(() => {})
  }
  const jump = (seconds: number) => {
    const sound = element.current
    noClip()
    if (!sound) return
    setTime(seconds)
    const there = sound.readyState > 0 && !sound.error
    wanted.current = there ? null : seconds
    if (there) sound.currentTime = seconds
  }

  // Another file has taken the place of this one, such as the packed sound after a meeting: it goes on where it was.
  const last = useRef(src)
  useLayoutEffect(() => {
    if (last.current === src) return
    last.current = src
    setFailed(false)
    setLength(null)
    if (src) {
      wanted.current = time || null
      if (playing) start()
    } else {
      setPlaying(false)
      setTime(0)
    }
  }, [src])

  useEffect(() => {
    if (listening) pause()
  }, [listening])
  useEffect(() => () => clearTimeout(ending.current), [])
  useEvent("windows:state", ({ chat, panelTab }) => {
    if (!chat || panelTab !== "meetings") pause()
  })
  useEffect(() => {
    if (element.current) element.current.defaultPlaybackRate = element.current.playbackRate = speed
  }, [speed, length])

  const media = {
    ref: element,
    src: src ?? undefined,
    preload: "metadata",
    onLoadedMetadata: (e: React.SyntheticEvent<HTMLVideoElement>) => {
      setLength(e.currentTarget.duration)
      if (wanted.current !== null) e.currentTarget.currentTime = wanted.current
      wanted.current = null
    },
    onTimeUpdate: (e: React.SyntheticEvent<HTMLVideoElement>) => {
      if (wanted.current !== null) return
      const { currentTime, playbackRate } = e.currentTarget
      setTime(currentTime)
      if (until.current === null) return
      // It comes about four times a second, which would let the next person's first word through.
      const left = (until.current - currentTime) / playbackRate
      clearTimeout(ending.current)
      if (left < 0.4) ending.current = window.setTimeout(pause, Math.max(left, 0) * 1000)
    },
    onPlay: () => setPlaying(true),
    onPause: (e: React.SyntheticEvent<HTMLVideoElement>) => {
      setPlaying(false)
      noClip()
      if (wanted.current === null) setTime(e.currentTarget.currentTime)
    },
    onError: () => {
      // The other one goes on where this one was, so it matters whether this one was playing.
      if (onBroken) return onBroken()
      setFailed(true)
      setPlaying(false)
    }
  }
  return {
    media,
    playing,
    time,
    length,
    speed,
    setSpeed,
    failed,
    listening,
    jump,
    toggle: () => (playing ? pause() : start()),
    playFrom: (seconds: number) => {
      if (listening) return
      jump(seconds)
      start()
    },
    clip,
    /** Plays a stretch and stops at its end, or stops it when it is the one that plays. */
    playClip: (from: number, to: number) => {
      if (listening) return
      if (clip === from) return pause()
      jump(from)
      until.current = to
      setClip(from)
      start()
    }
  }
}

/**
 * The controls, below the picture when there is one. `lost`: there is one, and it cannot be shown. `onMove` is called with
 * the place where the user starts the recording, or goes to in it.
 */
export function Player({ player, picture, lost, onMove }: { player: ReturnType<typeof usePlayer>; picture: boolean; lost: boolean; onMove: (seconds: number) => void }) {
  const { media, playing, time, length, speed, failed, listening } = player
  const end = length ?? 0
  const go = (seconds: number) => {
    const place = Math.min(Math.max(seconds, 0), end)
    onMove(place)
    player.jump(place)
  }
  return (
    <div className="mt-1">
      {/* The same element for a sound alone: it goes on playing when the picture takes the place of the sound. */}
      <video {...media} playsInline className={cn("mb-1 max-h-[40vh] w-full rounded bg-black", !picture && "hidden")} />
      <div className="flex items-center gap-1.5">
        <Button
          variant="secondary"
          size="icon-sm"
          className="h-6 w-6 shrink-0"
          disabled={listening}
          onClick={() => {
            if (!playing) onMove(time)
            player.toggle()
          }}
          title={playing ? t("Pause") : t("Play the recording")}
          aria-label={playing ? t("Pause") : t("Play the recording")}
        >
          {playing ? <Pause className="h-3 w-3" /> : <Play className="h-3 w-3" />}
        </Button>
        <input
          type="range"
          min={0}
          max={end}
          step={0.1}
          value={Math.min(time, end)}
          disabled={!end}
          onChange={(e) => go(Number(e.target.value))}
          onKeyDown={(e) => {
            const step = { ArrowLeft: -STEP, ArrowDown: -STEP, ArrowRight: STEP, ArrowUp: STEP }[e.key]
            if (!step) return
            e.preventDefault()
            go(time + step)
          }}
          aria-label={t("Place in the recording")}
          aria-valuetext={clock(time)}
          className="h-1 min-w-0 flex-1 cursor-pointer accent-sky-400 disabled:cursor-default"
        />
        <span className="shrink-0 text-[10.5px] tabular-nums text-white/45">{clock(time)} / {length === null ? "-:--" : clock(length)}</span>
        <Select value={speed} onChange={(e) => player.setSpeed(Number(e.target.value))} className="h-6 w-[58px] shrink-0 bg-black/30 px-1 py-0 text-[11px]" title={t("Speed")} aria-label={t("Speed")}>
          {SPEEDS.map((s) => <option key={s} value={s}>{s.toLocaleString(getLocale())}x</option>)}
        </Select>
      </div>
      {listening ? (
        <p className="text-[10.5px] leading-snug text-white/40">{t("Nothing can be played while Meetingly listens, because it would be recorded too.")}</p>
      ) : (
        failed && <p role="alert" className="text-[10.5px] leading-snug text-rose-300">{t("The recording could not be played.")}</p>
      )}
      {lost && !failed && <p role="status" className="text-[10.5px] leading-snug text-amber-200">{t("The picture could not be shown. Only the sound can be played.")}</p>}
    </div>
  )
}
