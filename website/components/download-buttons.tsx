"use client"

import { useState } from "react"

import { DownloadCard } from "@/components/download-card"
import { LinuxMark, WindowsMark } from "@/components/marks"
import { Button } from "@/components/ui/button"
import { cn } from "@/lib/utils"
import { downloads, type Platform } from "@/lib/site"

const MARKS = { linux: LinuxMark, windows: WindowsMark }

// Both looks are in the page, and the mark that the layout puts on <html> selects one of them: the
// button for the system of the visitor is the dark one and comes first.
const LOOKS = {
  linux: [
    ["default", "in-data-[os=windows]:hidden"],
    ["paper", "hidden in-data-[os=windows]:inline-flex in-data-[os=windows]:order-2"],
  ],
  windows: [
    ["paper", "in-data-[os=windows]:hidden"],
    ["default", "hidden in-data-[os=windows]:inline-flex in-data-[os=windows]:order-1"],
  ],
} as const

export function DownloadButtons({ className }: { className?: string }) {
  // The platform stays when the card closes, because it is still visible for a moment.
  const [card, setCard] = useState<{ platform: Platform; open: boolean }>({
    platform: "linux",
    open: false,
  })
  return (
    <div className={cn("flex flex-wrap gap-3", className)}>
      {(["linux", "windows"] as const).map((platform) => {
        const Mark = MARKS[platform]
        return LOOKS[platform].map(([variant, shown]) => (
          <Button
            key={platform + variant}
            size="xl"
            variant={variant}
            aria-haspopup="dialog"
            onClick={() => setCard({ platform, open: true })}
            className={cn("max-sm:w-full", shown)}
          >
            <Mark />
            Download for {downloads[platform].name}
          </Button>
        ))
      })}
      <DownloadCard
        platform={card.platform}
        open={card.open}
        onOpenChange={(open) => setCard((was) => ({ ...was, open }))}
      />
    </div>
  )
}
