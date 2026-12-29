"use client"

import { FolderIcon, SquareTerminalIcon } from "lucide-react"
import { useInView, useReducedMotion } from "motion/react"
import Image, { type StaticImageData } from "next/image"
import { useEffect, useRef, useState } from "react"

import deltaShot from "@/assets/shots/theme-dark-modern.webp"
import codeIcon from "@/assets/shots/vscode-icon.webp"
import codeShot from "@/assets/shots/vscode.webp"
import { DeltaLogo } from "@/components/marks"
import { cn } from "@/lib/utils"
import { measured } from "@/lib/site"

const { delta: DELTA, code: CODE } = measured.seconds
/** When the pointers leave, and when they click. In milliseconds. */
const LEAVE = 350
const CLICK = 1350

const seconds = (value: number) => `${value.toFixed(2)} s`

type Moment = "rest" | "aim" | "click" | "delta" | "code"
const ORDER: Moment[] = ["rest", "aim", "click", "delta", "code"]

/**
 * Two desktops. On both, the pointer goes to the icon of an editor and clicks at the same moment,
 * and each window opens after the time that was measured.
 */
export function Race() {
  const box = useRef<HTMLDivElement>(null)
  const deltaClock = useRef<HTMLSpanElement>(null)
  const codeClock = useRef<HTMLSpanElement>(null)
  const calm = useReducedMotion()
  // The second desktop is the lower one on phones, so both can be seen by then.
  const second = useRef<HTMLElement>(null)
  const seen = useInView(second, { amount: 0.65 })
  const gone = !useInView(box)
  const [moment, setMoment] = useState<Moment>("rest")
  const running = useRef(false)

  useEffect(() => {
    // It starts over for those who come back, once nobody can see that.
    if (!gone || !running.current) return
    running.current = false
    const frame = requestAnimationFrame(() => setMoment("rest"))
    for (const clock of [deltaClock, codeClock]) {
      if (clock.current) clock.current.textContent = seconds(0)
    }
    return () => cancelAnimationFrame(frame)
  }, [gone])

  useEffect(() => {
    if (!seen || calm || running.current) return
    running.current = true
    const start = performance.now()
    const tick = (now: number) => {
      const time = (now - start - CLICK) / 1000
      setMoment(
        time >= CODE
          ? "code"
          : time >= DELTA
            ? "delta"
            : time >= 0
              ? "click"
              : now - start >= LEAVE
                ? "aim"
                : "rest"
      )
      const passed = Math.max(0, time)
      if (deltaClock.current) deltaClock.current.textContent = seconds(Math.min(passed, DELTA))
      if (codeClock.current) codeClock.current.textContent = seconds(Math.min(passed, CODE))
      if (time < CODE && running.current) requestAnimationFrame(tick)
    }
    requestAnimationFrame(tick)
  }, [seen, calm])

  const at = ORDER.indexOf(moment)
  const pointer = at === 0 ? "away" : at === 1 ? "aiming" : "clicked"

  return (
    <div ref={box} className="mt-12">
      <p className="sr-only">
        Delta shows your code {DELTA} seconds after the click, VS Code after {CODE} seconds.
      </p>
      <div aria-hidden className="grid gap-x-6 gap-y-10 md:grid-cols-2">
        <Desktop
          name="Delta"
          icon={<DeltaLogo className="size-full" />}
          shot={deltaShot}
          pointer={pointer}
          open={at >= 3}
          time={DELTA}
          clock={deltaClock}
        />
        <Desktop
          name="VS Code"
          icon={<Image src={codeIcon} alt="" sizes="64px" className="size-full" />}
          shot={codeShot}
          pointer={pointer}
          open={at >= 4}
          time={CODE}
          ref={second}
          clock={codeClock}
        />
      </div>
    </div>
  )
}

function Desktop({
  name,
  icon,
  shot,
  pointer,
  open,
  time,
  clock,
  ref,
}: {
  name: string
  icon: React.ReactNode
  shot: StaticImageData
  pointer: "away" | "aiming" | "clicked"
  open: boolean
  time: number
  /** The race writes the time itself, in every frame. */
  clock: React.Ref<HTMLSpanElement>
  ref?: React.Ref<HTMLElement>
}) {
  const waits = pointer === "clicked" && !open
  return (
    <figure ref={ref}>
      <div className="glow @container-size relative aspect-[1.42] overflow-hidden rounded-2xl shadow-[inset_0_0_0_1px_rgb(26_26_26/0.06)]">
        <div
          className={cn(
            "absolute inset-x-[7%] top-[5.5%] aspect-[1.6] origin-bottom overflow-hidden rounded-[2cqw] bg-night shadow-[0_0_0_1px_rgb(0_0_0/0.4),0_24px_48px_-20px_rgb(60_24_12/0.6)]",
            open
              ? "scale-100 opacity-100 transition-[opacity,scale] duration-150 ease-out"
              : "scale-95 opacity-0 still:scale-100 still:opacity-100"
          )}
        >
          <Image
            src={shot}
            alt=""
            loading="eager"
            sizes="(min-width: 1408px) 540px, (min-width: 768px) 42vw, 80vw"
            className="size-full"
          />
        </div>

        <div className="absolute bottom-[2.6%] left-1/2 flex -translate-x-1/2 items-center gap-[1.6cqw] rounded-[2.6cqw] bg-white/55 p-[1.1cqw] shadow-[inset_0_0_0_1px_rgb(255_255_255/0.6),0_8px_24px_-10px_rgb(60_24_12/0.4)] backdrop-blur-md">
          <DockItem>
            <FolderIcon className="size-[55%]" />
          </DockItem>
          <div className="relative size-[7.6cqw]">
            <div
              className={cn(
                "size-full transition-transform duration-150",
                waits && "scale-88 brightness-90"
              )}
            >
              {icon}
            </div>
            <span
              className={cn(
                "absolute -bottom-[0.75cqw] left-1/2 size-[0.55cqw] -translate-x-1/2 rounded-full bg-ink transition-opacity",
                open ? "opacity-100" : "opacity-0 still:opacity-100"
              )}
            />
            <div
              className={cn(
                "absolute top-[52%] left-[48%] still:hidden",
                pointer === "away"
                  ? "translate-x-[17cqw] -translate-y-[34cqh]"
                  : "translate-0 transition-transform duration-[850ms] ease-[cubic-bezier(0.45,0,0.15,1)]"
              )}
            >
              <Pointer busy={waits} />
            </div>
          </div>
          <DockItem>
            <SquareTerminalIcon className="size-[55%]" />
          </DockItem>
        </div>
      </div>
      <figcaption className="mt-4 flex items-baseline justify-between text-[17px]">
        <span translate="no">{name}</span>
        <span className="text-[24px] tracking-[-0.02em] tabular-nums">
          <span ref={clock} className="still:hidden">
            {seconds(0)}
          </span>
          <span className="hidden still:inline">{seconds(time)}</span>
        </span>
      </figcaption>
    </figure>
  )
}

function DockItem({ children }: { children: React.ReactNode }) {
  return (
    <div className="grid size-[7.6cqw] place-items-center rounded-[22%] bg-white/70 text-ink/55">
      {children}
    </div>
  )
}

/** The pointer of the mouse. While a program starts, it has a ring beside it, as on a computer. */
function Pointer({ busy }: { busy: boolean }) {
  return (
    <div className="relative">
      <svg
        viewBox="0 0 24 24"
        className={cn(
          "w-[clamp(18px,4.2cqw,26px)] origin-top-left drop-shadow-[0_2px_3px_rgb(0_0_0/0.35)] transition-transform duration-100",
          busy && "scale-90"
        )}
      >
        <path
          d="M3 2.2v17.2c0 .8 1 1.2 1.5.6l4.3-4.8c.2-.2.5-.3.8-.3h6.3c.8 0 1.2-1 .6-1.5L4.5 1.6C3.9 1 3 1.4 3 2.2Z"
          fill="#1a1a1a"
          stroke="#fff"
          strokeWidth="1.5"
          strokeLinejoin="round"
        />
      </svg>
      <span
        className={cn(
          "absolute top-[62%] left-[88%] size-[clamp(11px,2.6cqw,16px)] animate-spin rounded-full border-2 border-white border-t-iris shadow-[0_1px_3px_rgb(0_0_0/0.35)] transition-opacity delay-100",
          busy ? "opacity-100" : "opacity-0 delay-0"
        )}
      />
    </div>
  )
}
