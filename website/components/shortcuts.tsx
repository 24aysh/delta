"use client"

import { useState } from "react"

import { Kbd } from "@/components/ui/kbd"
import { cn } from "@/lib/utils"

const COMMANDS = [
  { name: "Show all commands", keys: ["Ctrl", "Shift", "P"] },
  { name: "Go to a file", keys: ["Ctrl", "P"] },
  { name: "Select the next occurrence", keys: ["Ctrl", "D"] },
  { name: "Open the terminal", keys: ["Ctrl", "`"] },
  { name: "Go to the definition", keys: ["F12"] },
]

/** A list of commands. The keys of the chosen one come in one after the other. */
export function Shortcuts() {
  const [chosen, setChosen] = useState(0)

  return (
    <div className="glow-left grid h-auto overflow-hidden rounded-2xl sm:h-[400px] sm:grid-cols-[1fr_17rem]">
      <div aria-hidden className="flex min-h-44 items-center justify-center gap-2.5 p-6">
        {COMMANDS[chosen].keys.map((key, i) => (
          <Kbd
            // Another command gets new keys, which then come in once and stay.
            key={`${chosen}${key}`}
            style={{ animationDelay: `${i * 50}ms` }}
            className="animate-key h-[72px] min-w-[72px] rounded-2xl border-b-[5px] border-[#c9c9c4] bg-white px-5 font-sans text-[20px] font-medium text-ink shadow-[0_14px_28px_-12px_rgb(60_24_12/0.45)] max-sm:h-14 max-sm:min-w-14 max-sm:text-[17px]"
          >
            {key}
          </Kbd>
        ))}
      </div>
      <ul className="flex flex-col justify-center gap-0.5 bg-white/70 p-3 backdrop-blur-md">
        {COMMANDS.map(({ name, keys }, i) => (
          <li key={name}>
            <button
              type="button"
              aria-pressed={i === chosen}
              onClick={() => setChosen(i)}
              onPointerEnter={(event) => event.pointerType === "mouse" && setChosen(i)}
              onFocus={() => setChosen(i)}
              className={cn(
                "w-full rounded-lg px-3.5 py-2.5 text-left text-[15px] transition-colors duration-150 outline-none focus-visible:ring-2 focus-visible:ring-iris",
                i === chosen ? "bg-ink text-white" : "text-ink hover:bg-ink/6"
              )}
            >
              {name}
              <span className="sr-only">: {keys.join(" + ")}</span>
            </button>
          </li>
        ))}
      </ul>
    </div>
  )
}
