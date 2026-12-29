import { DeltaGlass } from "@/components/delta-glass"
import { DownloadButtons } from "@/components/download-buttons"
import { GitHubMark, XMark } from "@/components/marks"
import { site } from "@/lib/site"

const LINKS = [
  { name: "GitHub", href: site.github, Mark: GitHubMark },
  { name: "@24aysh", href: site.x, Mark: XMark },
]

export function Closing() {
  return (
    <footer className="relative isolate overflow-hidden">
      <DeltaGlass
        look={{ apex: [0.5, 330], spread: 58, rib: 42, reach: 0.72, band: 180 }}
        narrow={{ apex: [0.5, 330], spread: 50, rib: 26, reach: 0.72, band: 90 }}
      />
      <div className="page flex flex-col items-center pt-24 text-center lg:pt-32">
        <h2 className="text-[clamp(2.5rem,1.7rem+3.2vw,4.5rem)] leading-[1.02] tracking-[-0.04em]">
          Open your next folder in Delta.
        </h2>
        <DownloadButtons className="mt-10 justify-center max-sm:w-full" />
        <svg
          viewBox="0 0 300 92"
          aria-hidden
          className="pointer-events-none mt-28 w-full max-w-[1100px] select-none sm:mt-36"
        >
          <text
            x="50%"
            y="54%"
            textAnchor="middle"
            dominantBaseline="middle"
            className="fill-white text-[104px] font-medium tracking-[-0.035em]"
          >
            Delta
          </text>
        </svg>
      </div>
      <div className="bg-paper">
        <div className="page flex flex-wrap items-center gap-x-8 gap-y-3 py-8 text-[15px]">
          <p className="text-ash">Open source under the MIT License</p>
          <ul className="flex gap-6 sm:ml-auto">
            {LINKS.map(({ name, href, Mark }) => (
              <li key={name}>
                <a
                  href={href}
                  target="_blank"
                  rel="noopener"
                  className="flex items-center gap-2 rounded-md underline-offset-4 hover:underline"
                >
                  <Mark className="size-4" />
                  {name}
                </a>
              </li>
            ))}
          </ul>
        </div>
      </div>
    </footer>
  )
}
