"use client"

import { CheckIcon, CopyIcon } from "lucide-react"
import { useEffect, useRef, useState } from "react"

import { cn } from "@/lib/utils"

/** One or more lines for a terminal, with a button that copies them. */
export function Command({ children, className }: { children: string; className?: string }) {
  const line = useRef<HTMLElement>(null)
  const [copied, setCopied] = useState(false)

  useEffect(() => {
    if (!copied) return
    const timer = setTimeout(() => setCopied(false), 2000)
    return () => clearTimeout(timer)
  }, [copied])

  const copy = async () => {
    try {
      await navigator.clipboard.writeText(children)
      setCopied(true)
    } catch {
      // Some browsers do not allow it. Then the line is selected, ready for Ctrl+C.
      if (line.current) getSelection()?.selectAllChildren(line.current)
    }
  }

  return (
    <div
      className={cn(
        "flex items-start gap-3 rounded-xl bg-night py-1.5 pr-1.5 pl-4 text-left text-white",
        className
      )}
    >
      <code
        ref={line}
        translate="no"
        className="min-w-0 flex-1 py-2 font-mono text-[13.5px] leading-[1.55] whitespace-pre-wrap [overflow-wrap:anywhere]"
      >
        {/* Whole words, because a line that ends after a hyphen looks like a space in the command. */}
        {children.split(/(\s+)/).map((word, i) =>
          i % 2 ? (
            word
          ) : (
            <span key={i} className="inline-block max-w-full">
              {word}
            </span>
          )
        )}
      </code>
      <button
        type="button"
        onClick={() => void copy()}
        aria-label="Copy the command"
        className="grid size-9 shrink-0 place-items-center rounded-lg text-white/70 transition-colors outline-none hover:bg-white/10 hover:text-white focus-visible:ring-2 focus-visible:ring-amber"
      >
        {copied ? <CheckIcon className="size-4 text-amber" /> : <CopyIcon className="size-4" />}
      </button>
      <span role="status" className="sr-only">
        {copied ? "Copied" : ""}
      </span>
    </div>
  )
}
