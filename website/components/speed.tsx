import { Race } from "@/components/race"
import { measured } from "@/lib/site"

const number = new Intl.NumberFormat("en-US")

const ROWS = [
  { what: "Until you can read your code", unit: "s", ...measured.seconds },
  { what: "Memory with a folder open", unit: "MB", ...measured.memory },
  { what: "Space on the disk", unit: "MB", ...measured.disk },
]

export function Speed() {
  return (
    <section id="speed" className="page py-20 lg:py-28">
      <div className="max-w-[44rem]">
        <h2 className="headline">Ready in {measured.seconds.delta} seconds.</h2>
        <p className="mt-5 max-w-[36rem] text-ash">
          VS&nbsp;Code brings a whole browser and has to start it first. Delta is a single program,
          compiled from Rust and drawn by your graphics card, so there is nothing to wait for.
        </p>
      </div>

      <Race />

      <dl className="mt-10 grid gap-x-12 gap-y-10 md:grid-cols-3">
        {ROWS.map(({ what, unit, delta, code }) => (
          <div key={what}>
            <dt className="text-[15px] text-ash">{what}</dt>
            <dd className="mt-3 text-[2.5rem] leading-none tracking-[-0.035em] tabular-nums">
              {number.format(delta)}
              <span className="ml-1.5 text-[1.25rem] tracking-normal">{unit}</span>
            </dd>
            <dd className="mt-5">
              <span aria-hidden className="block h-1.5 rounded-full bg-ink/8">
                <span
                  className="block h-full min-w-1.5 rounded-full bg-ember"
                  style={{ width: `${(100 * delta) / code}%` }}
                />
              </span>
              <span className="mt-2.5 flex justify-between text-[15px] text-ash tabular-nums">
                <span>VS&nbsp;Code</span>
                <span>
                  {number.format(code)}&nbsp;{unit}
                </span>
              </span>
            </dd>
          </div>
        ))}
      </dl>
      <p className="mt-10 max-w-[46rem] text-[14px] leading-[1.55] text-ash">
        Medians of 8 starts of Delta 0.1 and 6 of VS&nbsp;Code 1.151, one after the other on the same
        laptop (Core i3-1215U, Arch Linux), in a virtual display without graphics acceleration. Both had a new profile and no added
        extensions, and opened the same small folder. Memory counts all processes of a program, and
        what they share only once. The clicks above are shown in real time.
      </p>
    </section>
  )
}
