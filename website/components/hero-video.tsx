"use client"

import Image from "next/image"
import { useEffect, useRef } from "react"

import hero from "@/assets/shots/hero.webp"

/** A recording of Delta: a line is typed with the help of a language server, then the file is run. */
export function HeroVideo() {
  const video = useRef<HTMLVideoElement>(null)

  useEffect(() => {
    const player = video.current
    if (!player) return
    // Those who do not want movement see the picture.
    if (window.matchMedia("(prefers-reduced-motion: reduce)").matches) return
    const seen = new IntersectionObserver(
      ([entry]) => {
        if (!entry.isIntersecting) player.pause()
        // Browsers may refuse, for example to save power. The picture below stays then.
        else player.play().catch(() => {})
      },
      { threshold: 0.2 }
    )
    seen.observe(player)
    return () => seen.disconnect()
  }, [])

  return (
    <div className="mt-16 animate-rise sm:mt-20" style={{ animationDelay: "420ms" }}>
      <div className="bezel relative max-sm:-mr-[42vw]">
        <div className="relative aspect-[1.6] overflow-hidden rounded-2xl bg-night">
          <Image
            src={hero}
            alt="Delta with a Python file open. Below the code, its terminal shows what the program has drawn: the logo of Delta, from orange to blue."
            preload
            fetchPriority="high"
            sizes="(min-width: 1408px) 1264px, (min-width: 640px) 92vw, 134vw"
            className="absolute inset-0 size-full"
          />
          <video
            ref={video}
            muted
            loop
            playsInline
            preload="auto"
            aria-hidden
            className="absolute inset-0 size-full"
          >
            <source src="/media/hero-av1.mp4" type='video/mp4; codecs="av01.0.12M.08"' />
            <source src="/media/hero.mp4" type="video/mp4" />
          </video>
        </div>
      </div>
    </div>
  )
}
