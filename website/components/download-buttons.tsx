"use client"

import { toast } from "sonner"

import { LinuxMark, WindowsMark } from "@/components/marks"
import { Button } from "@/components/ui/button"
import { cn } from "@/lib/utils"
import { site, type Platform } from "@/lib/site"

const PLATFORMS = {
  linux: { name: "Linux", Mark: LinuxMark },
  windows: { name: "Windows", Mark: WindowsMark },
} satisfies Record<Platform, unknown>

function notThereYet(name: string) {
  toast(`The download for ${name} is not there yet`, {
    id: "download",
    description: "Watch the project on GitHub to be told when it is.",
    action: {
      label: "Open GitHub",
      onClick: () => window.open(site.github, "_blank", "noopener"),
    },
  })
}

function Download({ platform, className }: { platform: Platform; className?: string }) {
  const { name, Mark } = PLATFORMS[platform]
  const href = site.downloads[platform]
  const label = (
    <>
      <Mark />
      Download for {name}
    </>
  )
  // Both looks are in the page, and the mark that the layout puts on <html> selects one of them.
  const look = (variant: "default" | "paper", shown: string) =>
    href ? (
      <Button
        size="xl"
        variant={variant}
        nativeButton={false}
        render={<a href={href} />}
        className={cn(shown, className)}
      >
        {label}
      </Button>
    ) : (
      <Button
        size="xl"
        variant={variant}
        onClick={() => notThereYet(name)}
        className={cn(shown, className)}
      >
        {label}
      </Button>
    )
  return platform === "linux" ? (
    <>
      {look("default", "in-data-[os=windows]:hidden")}
      {look("paper", "hidden in-data-[os=windows]:inline-flex in-data-[os=windows]:order-2")}
    </>
  ) : (
    <>
      {look("paper", "in-data-[os=windows]:hidden")}
      {look("default", "hidden in-data-[os=windows]:inline-flex in-data-[os=windows]:order-1")}
    </>
  )
}

export function DownloadButtons({ className }: { className?: string }) {
  return (
    <div className={cn("flex flex-wrap gap-3", className)}>
      <Download platform="linux" className="max-sm:w-full" />
      <Download platform="windows" className="max-sm:w-full" />
    </div>
  )
}
