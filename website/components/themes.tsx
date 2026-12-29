"use client"

import { motion, useReducedMotion } from "motion/react"
import Image, { type StaticImageData } from "next/image"
import { useRef, useState } from "react"

import latte from "@/assets/shots/theme-catppuccin-latte.webp"
import mocha from "@/assets/shots/theme-catppuccin-mocha.webp"
import dracula from "@/assets/shots/theme-dracula.webp"
import gruvbox from "@/assets/shots/theme-gruvbox.webp"
import lightModern from "@/assets/shots/theme-light-modern.webp"
import rosePine from "@/assets/shots/theme-rose-pine.webp"
import synthwave from "@/assets/shots/theme-synthwave.webp"
import tokyoNight from "@/assets/shots/theme-tokyo-night.webp"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"

type Shown = { name: string; shot: StaticImageData; ground: string; accent: string }

const THEMES: Shown[] = [
  { name: "Tokyo Night", shot: tokyoNight, ground: "#1a1b26", accent: "#7aa2f7" },
  { name: "Catppuccin Mocha", shot: mocha, ground: "#1e1e2e", accent: "#cba6f7" },
  { name: "Dracula", shot: dracula, ground: "#282a36", accent: "#ff79c6" },
  { name: "Gruvbox", shot: gruvbox, ground: "#282828", accent: "#fabd2f" },
  { name: "Rosé Pine", shot: rosePine, ground: "#191724", accent: "#ebbcba" },
  { name: "SynthWave ’84", shot: synthwave, ground: "#262335", accent: "#f97e72" },
  { name: "Light Modern", shot: lightModern, ground: "#ffffff", accent: "#005fb8" },
  { name: "Catppuccin Latte", shot: latte, ground: "#eff1f5", accent: "#8839ef" },
]

// A small delta in the middle of the window, and one that is larger than the window.
const CLOSED = "polygon(50% 34%, 34% 62%, 66% 62%)"
const OPEN = "polygon(50% -170%, -130% 140%, 230% 140%)"

export function Themes() {
  const calm = useReducedMotion()
  const layers = useRef<(HTMLDivElement | null)[]>([])
  const [{ now, before }, setShown] = useState({ now: 0, before: 0 })

  const choose = async (name: string) => {
    const next = THEMES.findIndex((theme) => theme.name === name)
    if (next < 0 || next === now) return
    // A picture that is still being decoded would leave a hole. One that fails is shown as it is.
    await layers.current[next]?.querySelector("img")?.decode().catch(() => {})
    setShown((was) => ({ now: next, before: was.now }))
  }

  return (
    <section id="themes" className="page py-20 lg:py-28">
      <div className="flex flex-wrap items-end justify-between gap-x-12 gap-y-5">
        <h2 className="headline">47 themes are already in there.</h2>
        <p className="max-w-[27rem] text-ash">
          Try some here. More of them, and icons for your files, come from Open&nbsp;VSX with one
          click.
        </p>
      </div>
      <ToggleGroup
        aria-label="Theme"
        spacing={1.5}
        value={[THEMES[now].name]}
        onValueChange={([name]) => void choose(name)}
        className="mt-10 w-full flex-wrap"
      >
        {THEMES.map(({ name, ground, accent }) => (
          <ToggleGroupItem
            key={name}
            value={name}
            className="h-10 gap-2.5 rounded-xl px-3.5 text-[15px] font-normal hover:bg-ink/6 aria-pressed:bg-white aria-pressed:shadow-[inset_0_0_0_1px_rgb(26_26_26/0.12),0_4px_12px_-6px_rgb(0_0_0/0.25)]"
          >
            <span
              aria-hidden
              className="grid size-[18px] place-items-center rounded-[5px] shadow-[inset_0_0_0_1px_rgb(128_128_128/0.35)]"
              style={{ background: ground }}
            >
              <span className="size-2 rounded-full" style={{ background: accent }} />
            </span>
            {name}
          </ToggleGroupItem>
        ))}
      </ToggleGroup>
      <div className="relative mt-6 aspect-[1.6] overflow-hidden rounded-2xl bg-night shadow-[0_0_0_1px_rgb(0_0_0/0.16),0_48px_90px_-48px_rgb(60_24_12/0.5)]">
        {THEMES.map(({ name, shot }, i) => (
          <motion.div
            // The key changes with every choice, so that the delta opens anew.
            key={i === now ? `${name}, chosen` : name}
            ref={(layer) => {
              layers.current[i] = layer
            }}
            initial={i === now && now !== before && !calm ? { clipPath: CLOSED } : false}
            animate={{ clipPath: OPEN }}
            transition={{ duration: 0.9, ease: [0.65, 0, 0.2, 1] }}
            className="absolute inset-0"
            style={{ zIndex: i === now ? 2 : i === before ? 1 : 0 }}
            aria-hidden={i !== now}
          >
            <Image
              src={shot}
              alt={i === now ? `Delta with the theme ${name}` : ""}
              sizes="(min-width: 1408px) 1280px, 92vw"
              className="size-full"
            />
          </motion.div>
        ))}
      </div>
    </section>
  )
}
