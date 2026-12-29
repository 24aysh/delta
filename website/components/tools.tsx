import Image, { type StaticImageData } from "next/image"

import git from "@/assets/shots/git.webp"
import run from "@/assets/shots/run.webp"
import suggest from "@/assets/shots/suggest.webp"
import { Shortcuts } from "@/components/shortcuts"
import { cn } from "@/lib/utils"

export function Tools() {
  return (
    <section id="features" className="page py-20 lg:py-28">
      <h2 className="headline max-w-[44rem]">Everything else is where you left it.</h2>
      <p className="mt-5 max-w-[36rem] text-ash">
        The layout, the shortcuts and the names of the settings are those of VS&nbsp;Code. If you know
        one, you know the other.
      </p>
      <div className="mt-14 grid gap-x-6 gap-y-14 md:grid-cols-12">
        <Tool
          title="Suggestions that know your types"
          text="Install clangd, rust-analyzer, BasedPyright, TypeScript and other language servers from the Extensions view. They bring completions, errors, rename and go to definition."
          shot={suggest}
          alt="C++ code. After “planet.” Delta suggests name, moons and radius, with their types."
          className="md:col-span-7"
          glow="glow"
        />
        <Tool
          title="Run the file you are in"
          text="Press F5. Delta compiles it if it has to, and runs it in the terminal below: in zsh, PowerShell, WSL or Git Bash."
          shot={run}
          alt="A C++ file and, below it, the terminal with the output of the program: planets and how many moons they have."
          className="md:col-span-5"
          glow="glow-left"
        />
        <Tool
          title="Git in the side bar"
          text="See which files and lines have changed, stage them, write a message and commit."
          shot={git}
          alt="The source control view with a message field, a Commit button and four changed files."
          className="md:col-span-5"
          glow="glow"
          inset="right"
        />
        <article className="flex flex-col md:col-span-7">
          <Shortcuts />
          <Text
            title="Shortcuts you already have in your fingers"
            text="Several cursors, the command palette, multi-key shortcuts: they all work, and you can change each of them in a file that has VS Code’s format."
          />
        </article>
      </div>
    </section>
  )
}

function Tool({
  title,
  text,
  shot,
  alt,
  className,
  glow,
  inset = "left",
}: {
  title: string
  text: string
  shot: StaticImageData
  alt: string
  className: string
  glow: string
  /** The side where the window starts. It runs out of the picture on the other one. */
  inset?: "left" | "right"
}) {
  return (
    <article className={cn("flex flex-col", className)}>
      <div className={cn("relative h-[300px] overflow-hidden rounded-2xl sm:h-[400px]", glow)}>
        <div
          className={cn(
            "absolute top-8 bottom-0 overflow-hidden bg-night shadow-[0_0_0_1px_rgb(0_0_0/0.4),0_24px_60px_-20px_rgb(60_24_12/0.55)] sm:top-10",
            inset === "left"
              ? "right-0 left-6 rounded-tl-xl sm:left-10"
              : "right-6 left-0 rounded-tr-xl sm:right-10"
          )}
        >
          <Image
            src={shot}
            alt={alt}
            sizes="(min-width: 1408px) 700px, (min-width: 768px) 55vw, 92vw"
            className="size-full object-cover object-top-left"
          />
        </div>
      </div>
      <Text title={title} text={text} />
    </article>
  )
}

function Text({ title, text }: { title: string; text: string }) {
  return (
    <>
      <h3 className="mt-6 text-[21px] leading-[1.3] tracking-[-0.015em]">{title}</h3>
      <p className="mt-2 max-w-[34rem] text-[16px] text-ash">{text}</p>
    </>
  )
}
