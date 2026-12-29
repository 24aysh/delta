"use client"

import { Dialog } from "@base-ui/react/dialog"
import { DownloadIcon, XIcon } from "lucide-react"
import { useRef, useState } from "react"

import { Command } from "@/components/command"
import { DeltaLogo } from "@/components/marks"
import { Button } from "@/components/ui/button"
import { chooseSteps } from "@/lib/install-choice"
import { commands, downloads, type Platform, version } from "@/lib/site"

/** What a download is, the button that starts it, and then the next step. */
export function DownloadCard({
  platform,
  open,
  onOpenChange,
}: {
  platform: Platform
  open: boolean
  onOpenChange: (open: boolean) => void
}) {
  const toSteps = useRef(false)
  return (
    <Dialog.Root open={open} onOpenChange={onOpenChange}>
      <Dialog.Portal>
        <Dialog.Backdrop className="fixed inset-0 z-50 bg-ink/35 backdrop-blur-[6px] transition-opacity duration-200 data-ending-style:opacity-0 data-starting-style:opacity-0" />
        <Dialog.Viewport className="fixed inset-0 z-50 grid place-items-center overflow-y-auto p-4">
          <Dialog.Popup
            // To the button that was used, or to the steps if those were asked for.
            finalFocus={() => {
              const steps = toSteps.current ? document.getElementById("install") : null
              toSteps.current = false
              return steps ?? true
            }}
            className="relative w-full max-w-[27rem] overflow-hidden rounded-3xl bg-paper text-ink shadow-[0_0_0_1px_rgb(0_0_0/0.08),0_48px_90px_-32px_rgb(60_24_12/0.6)] transition-[opacity,scale,translate] duration-250 ease-out-soft outline-none data-ending-style:scale-[0.97] data-ending-style:opacity-0 data-starting-style:translate-y-3 data-starting-style:scale-[0.97] data-starting-style:opacity-0"
          >
            <Card
              platform={platform}
              onSteps={() => {
                toSteps.current = true
                chooseSteps({ platform, way: "download" })
                onOpenChange(false)
              }}
            />
            <Dialog.Close
              aria-label="Close"
              className="absolute top-3.5 right-3.5 grid size-9 place-items-center rounded-full bg-white/60 transition-colors outline-none hover:bg-white focus-visible:ring-2 focus-visible:ring-iris"
            >
              <XIcon className="size-4" />
            </Dialog.Close>
          </Dialog.Popup>
        </Dialog.Viewport>
      </Dialog.Portal>
    </Dialog.Root>
  )
}

function Card({ platform, onSteps }: { platform: Platform; onSteps: () => void }) {
  const [started, setStarted] = useState(false)
  const { name, file, megabytes, disk, system } = downloads[platform]
  const facts = [
    ["System", system],
    ["Processor", "64-bit Intel or AMD"],
    ["On the disk", `${disk} MB`],
  ]
  return (
    <>
      <div aria-hidden className="glow grid h-40 place-items-center">
        <DeltaLogo className="size-20 drop-shadow-[0_16px_20px_rgb(60_24_12/0.35)]" />
      </div>
      <div className="p-6 sm:p-7">
        <Dialog.Title className="text-[26px] leading-tight tracking-[-0.025em]">
          Delta for {name}
        </Dialog.Title>
        <Dialog.Description className="mt-1.5 text-ash" role="status">
          {started
            ? "The download has started. When it is done, install it with this:"
            : `Version ${version}, free and open source.`}
        </Dialog.Description>
        {started ? (
          <Command className="mt-5">{commands[platform].install}</Command>
        ) : (
          <dl className="mt-5 divide-y divide-line border-y border-line text-[15px]">
            {facts.map(([what, value]) => (
              <div key={what} className="flex justify-between gap-6 py-2.5">
                <dt className="text-ash">{what}</dt>
                <dd className="text-right">{value}</dd>
              </div>
            ))}
          </dl>
        )}
        <div className="mt-6 grid gap-2">
          <Button
            size="xl"
            variant={started ? "paper" : "default"}
            nativeButton={false}
            render={<a href={file} download />}
            onClick={() => setStarted(true)}
          >
            <DownloadIcon />
            {started ? "Download again" : `Download (${megabytes} MB)`}
          </Button>
          <Button
            size="xl"
            variant={started ? "default" : "ghost"}
            nativeButton={false}
            render={<a href="#install" />}
            onClick={onSteps}
            className={started ? "-order-1" : "font-normal hover:bg-ink/6"}
          >
            See the steps to install it
          </Button>
        </div>
      </div>
    </>
  )
}
