import { DeltaGlass } from "@/components/delta-glass"
import { DownloadButtons } from "@/components/download-buttons"
import { HeroVideo } from "@/components/hero-video"
import { TextGenerateEffect } from "@/components/ui/text-generate-effect"

export function Hero() {
  return (
    <section className="relative isolate -mt-16 overflow-x-clip pt-16">
      <DeltaGlass
        look={{ apex: [0.735, 84], spread: 34, rib: 42, reach: 0.96, band: 158 }}
        narrow={{ apex: [0.72, 330], spread: 38, rib: 26, reach: 0.72, band: 96 }}
        className="[mask-image:linear-gradient(#000_72%,transparent)]"
      />
      <div className="page pt-20 pb-24 sm:pt-28 lg:pt-32">
        <h1 className="text-[clamp(2.75rem,1.7rem+4.4vw,5.75rem)] leading-[1] font-normal tracking-[-0.042em]">
          <TextGenerateEffect words="Just a code editor." />
        </h1>
        <p
          className="mt-6 max-w-[33rem] animate-sharpen text-[clamp(1.25rem,1.1rem+0.6vw,1.625rem)] leading-[1.35] tracking-[-0.015em]"
          style={{ animationDelay: "320ms" }}
        >
          Lightning fast, built in Rust, and open before you can blink.
        </p>
        <div className="mt-9 animate-sharpen" style={{ animationDelay: "440ms" }}>
          <DownloadButtons />
        </div>
        <HeroVideo />
      </div>
    </section>
  )
}
