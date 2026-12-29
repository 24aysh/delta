"use client"

import { XIcon } from "lucide-react"
import { motion, useScroll, useSpring, useTransform } from "motion/react"
import Image from "next/image"
import { useRef } from "react"

import shot from "@/assets/shots/theme-dark-modern.webp"

const POINTS = [
  ["No chat", "Nothing sits next to your code and waits for a question. The whole window is yours."],
  ["No account", "Open a folder and start. There is nothing to sign in to, and nothing to subscribe to."],
  ["No telemetry", "Delta only goes online for extensions, and it reports nothing about you."],
] as const

export function NoAgents() {
  return (
    <section id="no-agents" className="page py-8">
      <div className="relative isolate overflow-hidden rounded-3xl bg-night px-6 pt-14 text-white sm:px-12 lg:px-16 lg:pt-20">
        <Chevrons />
        <h2 className="headline">No agents window.</h2>
        <p className="mt-5 max-w-[34rem] text-white/70">
          Other editors keep making room for a panel that writes the code for you. Delta gives the
          room back to the person who is typing.
        </p>
        <dl className="mt-12 grid gap-x-12 gap-y-8 md:grid-cols-3">
          {POINTS.map(([title, text]) => (
            <div key={title}>
              <dt className="text-[19px] font-medium tracking-[-0.01em]">{title}</dt>
              <dd className="mt-2 text-[16px] text-white/65">{text}</dd>
            </div>
          ))}
        </dl>
        <Farewell />
      </div>
    </section>
  )
}

/** While the page scrolls, the panel leaves the window, and the code below it appears. */
function Farewell() {
  const box = useRef<HTMLDivElement>(null)
  const { scrollYProgress } = useScroll({ target: box, offset: ["start 0.6", "start 0.24"] })
  const smooth = useSpring(scrollYProgress, { stiffness: 140, damping: 28, restDelta: 0.001 })
  const x = useTransform(smooth, [0, 1], ["0%", "106%"])
  const rotate = useTransform(smooth, [0, 0.5, 1], [0, 1.2, 3.5])

  return (
    <div
      ref={box}
      className="relative mt-14 aspect-[1.75] overflow-hidden rounded-t-2xl shadow-[0_0_0_1px_rgb(255_255_255/0.1)] max-sm:-mr-6 max-sm:aspect-[1.2] max-sm:rounded-tr-none"
    >
      <Image
        src={shot}
        alt="Delta with a Rust program. Its code and the terminal take up the whole window."
        sizes="(min-width: 1408px) 1152px, 92vw"
        className="size-full object-cover object-top-left"
      />
      <motion.div
          aria-hidden
          style={{ x, rotate }}
          className="absolute inset-y-0 right-0 flex w-[38%] motion-reduce:hidden origin-bottom-right flex-col gap-3 border-l border-white/12 bg-[#212123] p-4 text-[13px] text-white/80 shadow-[-24px_0_60px_rgb(0_0_0/0.45)] max-sm:w-[58%] sm:p-5 lg:text-[15px]"
        >
          <div className="flex items-center justify-between text-white">
            Agents
            <XIcon className="size-4 text-white/60" />
          </div>
          <Task title="Renaming a variable" state="Thinking for 4 minutes" done={62} />
          <Task title="Reading the project" state="214 of 3,071 files" done={7} />
          <Task title="Planning the plan" state="Step 1 of 48" done={2} />
          <div className="mt-auto rounded-xl border border-white/14 p-3.5 text-white/45">
            Ask anything…
          </div>
        </motion.div>
    </div>
  )
}

function Task({ title, state, done }: { title: string; state: string; done: number }) {
  return (
    <div className="rounded-xl bg-white/6 p-3.5">
      <div>{title}</div>
      <div className="mt-0.5 text-white/50">{state}</div>
      <div className="mt-3 h-1 rounded-full bg-white/10">
        <div className="h-full rounded-full bg-white/35" style={{ width: `${done}%` }} />
      </div>
    </div>
  )
}

/** The ribs of the glass once more, as lines. */
function Chevrons() {
  return (
    <svg
      viewBox="0 0 600 420"
      fill="none"
      aria-hidden
      className="absolute top-0 right-0 -z-10 h-[420px] [mask-image:linear-gradient(#000_35%,transparent_62%)] max-lg:hidden"
    >
      <defs>
        <linearGradient id="chevrons" x1="0" y1="1" x2="0.9" y2="0">
          <stop stopColor="#4338f0" stopOpacity="0" />
          <stop offset="0.35" stopColor="#5b51ff" />
          <stop offset="0.7" stopColor="#ff7d33" />
          <stop offset="1" stopColor="#fbb45c" stopOpacity="0" />
        </linearGradient>
      </defs>
      {[0, 1, 2, 3, 4, 5, 6].map((i) => (
        <path
          key={i}
          d={`M${20 + i * 46} 420 L${330 + i * 10} ${-40 + i * 62} L${640 - i * 26} 420`}
          stroke={i === 2 ? "url(#chevrons)" : "#fff"}
          strokeOpacity={i === 2 ? 1 : 0.07}
          strokeWidth={i === 2 ? 1.5 : 1}
        />
      ))}
    </svg>
  )
}
