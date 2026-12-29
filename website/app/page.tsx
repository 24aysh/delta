import { Closing } from "@/components/closing"
import { Hero } from "@/components/hero"
import { Install } from "@/components/install"
import { NoAgents } from "@/components/no-agents"
import { Questions } from "@/components/questions"
import { SiteHeader } from "@/components/site-header"
import { Speed } from "@/components/speed"
import { Themes } from "@/components/themes"
import { Tools } from "@/components/tools"

export default function Home() {
  return (
    <>
      <a
        href="#content"
        className="fixed top-3 left-3 z-50 -translate-y-20 rounded-lg bg-ink px-4 py-2 text-white focus-visible:translate-y-0"
      >
        Skip to content
      </a>
      <SiteHeader />
      <main id="content">
        <Hero />
        <Speed />
        <NoAgents />
        <Tools />
        <Themes />
        <Install />
        <Questions />
      </main>
      <Closing />
    </>
  )
}
