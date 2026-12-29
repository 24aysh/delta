"use client"

import { useEffect, useRef, useState } from "react"

import { DeltaLogo, GitHubMark, XMark } from "@/components/marks"
import { Button } from "@/components/ui/button"
import { site } from "@/lib/site"

const LINKS = [
  ["Speed", "#speed"],
  ["Features", "#features"],
  ["Themes", "#themes"],
  ["Install", "#install"],
  ["Questions", "#questions"],
] as const

export function SiteHeader() {
  const top = useRef<HTMLDivElement>(null)
  const [scrolled, setScrolled] = useState(false)

  useEffect(() => {
    if (!top.current) return
    const seen = new IntersectionObserver(([entry]) => setScrolled(!entry.isIntersecting))
    seen.observe(top.current)
    return () => seen.disconnect()
  }, [])

  return (
    <>
      <div ref={top} className="absolute top-0 h-2 w-full" />
      <header
        data-scrolled={scrolled || undefined}
        className="sticky top-0 z-40 h-16 border-b border-transparent transition-[background-color,border-color] duration-300 data-scrolled:border-line data-scrolled:bg-paper/85 data-scrolled:backdrop-blur-md"
      >
        <div className="page flex h-full items-center gap-10">
          <a
            href="#"
            className="flex items-center gap-2.5 rounded-lg text-[19px] font-medium tracking-[-0.02em]"
          >
            <DeltaLogo />
            <span translate="no">Delta</span>
          </a>
          <nav aria-label="Sections" className="hidden items-center gap-1 text-[15px] lg:flex">
            {LINKS.map(([name, href]) => (
              <Button
                key={href}
                variant="ghost"
                size="lg"
                nativeButton={false}
                render={<a href={href} />}
                className="px-3 text-[15px] font-normal hover:bg-ink/6"
              >
                {name}
              </Button>
            ))}
          </nav>
          <div className="ml-auto flex items-center gap-1">
            <Button
              variant="ghost"
              size="icon-lg"
              nativeButton={false}
              render={<a href={site.x} target="_blank" rel="noopener" aria-label="Delta on X" />}
              className="hover:bg-ink/6"
            >
              <XMark className="size-4" />
            </Button>
            <Button
              size="lg"
              nativeButton={false}
              render={<a href={site.github} target="_blank" rel="noopener" />}
              className="ml-2 gap-2 px-3.5"
            >
              <GitHubMark className="size-4" />
              GitHub
            </Button>
          </div>
        </div>
      </header>
    </>
  )
}
