"use client"

import { Tabs } from "@base-ui/react/tabs"
import { DownloadIcon } from "lucide-react"

import { Command } from "@/components/command"
import { LinuxMark, WindowsMark } from "@/components/marks"
import { Button } from "@/components/ui/button"
import { chooseSteps, usePlatform, useWay, type Way } from "@/lib/install-choice"
import { commands, downloads, making, type Platform, removing } from "@/lib/site"

const SYSTEMS = [
  { platform: "linux", Mark: LinuxMark },
  { platform: "windows", Mark: WindowsMark },
] as const

const WAYS = [
  { way: "download", name: "Ready to run" },
  { way: "make", name: "With make" },
  { way: "remove", name: "Remove" },
] as const

const TEXTS: Record<Platform, { install: string; open: string }> = {
  linux: {
    install:
      "Paste this into a terminal. It adds the command delta and an entry in your menu, only for you and without root.",
    open: "Take any folder you like, or start Delta from the menu. If the command is not found, log out and in again, or add ~/.local/bin to your PATH.",
  },
  windows: {
    install:
      "Open PowerShell from the Start menu and paste this. It adds Delta to the Start menu and puts its icon on the desktop, only for you and without an administrator.",
    open: "Double-click Delta on the desktop, or search for it in the Start menu. This command does the same. Delta is not signed yet, so Windows may warn you the first time: choose “More info”, then “Run anyway”.",
  },
}

const TOOLS: Record<Platform, string> = {
  linux:
    "Use the command for your system, and open a new terminal afterwards. If you have rustup on Arch, leave out rust. Other systems need git, make, a C compiler and Rust 1.92 or newer.",
  windows:
    "Use both commands in PowerShell, one after the other. Open a new terminal afterwards.",
}

const INSTALLED: Record<Platform, string> = {
  linux:
    "This builds Delta, which takes a few minutes the first time, and adds the command delta and an entry in your menu. If the command is not found, add ~/.local/bin to your PATH.",
  windows:
    "This builds Delta, which takes a few minutes the first time, and adds it to the Start menu and the desktop. New terminals know the command delta.",
}

const REMOVAL: Record<Platform, { program: string; data: string }> = {
  linux: {
    program:
      "Close Delta and paste this into a terminal. If you have built Delta with make, delete the folder with its code too.",
    data: "This deletes your settings, shortcuts, snippets and extensions, and the list of your last folders. Your own files are not touched.",
  },
  windows: {
    program:
      "Close Delta and paste this into a new PowerShell window. It also removes the icon on the desktop and the entry in the Start menu. If you have built Delta with make, delete the folder with its code too.",
    data: "This deletes your settings, shortcuts, snippets and extensions, and the list of your last folders. Your own files are not touched.",
  },
}

const HEADS: Record<Way, { title: string; note: string }> = {
  download: {
    title: "Install it in three steps.",
    note: "No account, no setup wizard. To get a newer version later, download it and do the same again.",
  },
  make: {
    title: "Install it in three steps.",
    note: "No account, no setup wizard. To get a newer version later, run make update in the folder.",
  },
  remove: {
    title: "Remove it in two steps.",
    note: "The second step is up to you. Without it, your settings are back when you install Delta again.",
  },
}

/** From the download to the first folder, for the system of the visitor, and back. */
export function Install() {
  const platform = usePlatform()
  const way = useWay()

  return (
    <section id="install" tabIndex={-1} className="page py-20 outline-none lg:py-28">
      <Tabs.Root
        value={platform}
        onValueChange={(value: Platform) => chooseSteps({ platform: value })}
        className="glow-left grid gap-x-12 gap-y-9 rounded-3xl p-4 pt-9 sm:p-10 lg:grid-cols-[4fr_7fr] lg:p-14"
      >
        <div className="max-sm:px-3">
          <h2 className="headline">{HEADS[way].title}</h2>
          <p className="mt-5 max-w-[24rem] text-ash">{HEADS[way].note}</p>
          <Tabs.List
            aria-label="System"
            className="relative mt-8 inline-flex rounded-xl bg-ink/7 p-1"
          >
            {SYSTEMS.map(({ platform: value, Mark }) => (
              <Tabs.Tab
                key={value}
                value={value}
                className="z-10 flex h-10 items-center gap-2 rounded-lg px-4 text-[15px] text-ash transition-colors outline-none hover:text-ink focus-visible:ring-2 focus-visible:ring-iris data-active:text-ink"
              >
                <Mark className="size-4" />
                {downloads[value].name}
              </Tabs.Tab>
            ))}
            <Tabs.Indicator className="absolute top-1 left-(--active-tab-left) h-10 w-(--active-tab-width) rounded-lg bg-white shadow-[inset_0_0_0_1px_rgb(26_26_26/0.08),0_4px_12px_-6px_rgb(0_0_0/0.25)] transition-[left,width] duration-250 ease-out-soft" />
          </Tabs.List>
        </div>
        {SYSTEMS.map(({ platform: value }) => (
          <Tabs.Panel
            key={value}
            value={value}
            tabIndex={-1}
            className="min-w-0 rounded-2xl bg-white/85 px-5 shadow-[inset_0_0_0_1px_rgb(255_255_255/0.7),0_32px_64px_-36px_rgb(60_24_12/0.5)] outline-none sm:px-8"
          >
            <Tabs.Root value={way} onValueChange={(next: Way) => chooseSteps({ way: next })}>
              <Tabs.List
                aria-label="Way to install, or remove"
                className="relative flex gap-6 border-b border-line max-sm:justify-between max-sm:gap-2 max-sm:text-[15px]"
              >
                {WAYS.map(({ way: to, name }) => (
                  <Tabs.Tab
                    key={to}
                    value={to}
                    className="h-15 rounded-md whitespace-nowrap text-ash transition-colors outline-none hover:text-ink focus-visible:ring-2 focus-visible:ring-iris data-active:text-ink"
                  >
                    {name}
                  </Tabs.Tab>
                ))}
                <Tabs.Indicator className="absolute -bottom-px left-(--active-tab-left) h-0.5 w-(--active-tab-width) bg-ink transition-[left,width] duration-250 ease-out-soft" />
              </Tabs.List>
              <Tabs.Panel value="download" tabIndex={-1} className="outline-none">
                <DownloadSteps platform={value} />
              </Tabs.Panel>
              <Tabs.Panel value="make" tabIndex={-1} className="outline-none">
                <MakeSteps platform={value} />
              </Tabs.Panel>
              <Tabs.Panel value="remove" tabIndex={-1} className="outline-none">
                <RemoveSteps platform={value} />
              </Tabs.Panel>
            </Tabs.Root>
          </Tabs.Panel>
        ))}
      </Tabs.Root>
    </section>
  )
}

function DownloadSteps({ platform }: { platform: Platform }) {
  const { file, megabytes, system } = downloads[platform]
  return (
    <ol className="divide-y divide-line">
      <Step number={1} name="Download Delta" text={`For ${system}. It needs a 64‑bit Intel or AMD processor.`}>
        <Button size="xl" nativeButton={false} render={<a href={file} download />}>
          <DownloadIcon />
          Download ({megabytes} MB)
        </Button>
      </Step>
      <Step number={2} name="Install it" text={TEXTS[platform].install}>
        <Command>{commands[platform].install}</Command>
      </Step>
      <Step number={3} name="Open it" text={TEXTS[platform].open}>
        <Command>{commands[platform].open}</Command>
      </Step>
    </ol>
  )
}

function MakeSteps({ platform }: { platform: Platform }) {
  const { tools, code, install } = making[platform]
  return (
    <ol className="divide-y divide-line">
      <Step number={1} name="Install the tools" text={TOOLS[platform]}>
        <div className="grid gap-4">
          {tools.map(({ what, command }) => (
            <div key={what} className="min-w-0">
              <h4 className="mb-2 text-[15px]">{what}</h4>
              <Command>{command}</Command>
            </div>
          ))}
        </div>
      </Step>
      <Step number={2} name="Get the code" text="It goes into a new folder, delta.">
        <Command>{code}</Command>
      </Step>
      <Step number={3} name="Build and install it" text={INSTALLED[platform]}>
        <Command>{install}</Command>
      </Step>
    </ol>
  )
}

function RemoveSteps({ platform }: { platform: Platform }) {
  return (
    <ol className="divide-y divide-line">
      <Step number={1} name="Remove Delta" text={REMOVAL[platform].program}>
        <Command>{removing[platform].program}</Command>
      </Step>
      <Step number={2} name="Remove your settings" text={REMOVAL[platform].data}>
        <Command>{removing[platform].data}</Command>
      </Step>
    </ol>
  )
}

function Step({
  number,
  name,
  text,
  children,
}: {
  number: number
  name: string
  text: string
  children: React.ReactNode
}) {
  return (
    <li className="grid gap-x-6 py-7 sm:grid-cols-[2rem_1fr]">
      <span aria-hidden className="text-[22px] leading-[1.3] text-ash tabular-nums max-sm:hidden">
        {number}
      </span>
      <div className="min-w-0">
        <h3 className="text-[22px] leading-[1.3] tracking-[-0.02em]">
          <span className="sm:hidden">{number}. </span>
          {name}
        </h3>
        <p className="mt-1.5 mb-5 max-w-[36rem] text-ash">{text}</p>
        {children}
      </div>
    </li>
  )
}
