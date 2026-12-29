import {
  Accordion,
  AccordionContent,
  AccordionItem,
  AccordionTrigger,
} from "@/components/ui/accordion"
import { site } from "@/lib/site"

const QUESTIONS = [
  {
    question: "Do my VS Code extensions work?",
    answer:
      "Themes, file icons, snippets and language servers do. Extensions that run JavaScript do not, because Delta has nothing that could run it. GitLens and Prettier are two of them. The Extensions view tells you before you install one.",
  },
  {
    question: "What is missing?",
    answer:
      "A debugger, word wrap, folding, and a page for the settings. You change those in settings.json, with the names that you know from VS Code.",
  },
  {
    question: "Which systems does it run on?",
    answer:
      "Linux and Windows. Delta is made on Linux. The version for Windows is newer and has been used less, so please report what does not work there.",
  },
  {
    question: "What does it cost?",
    answer:
      "Nothing. Delta is open source under the MIT License, so you can read it, change it and build it yourself.",
  },
]

export function Questions() {
  return (
    <section
      id="questions"
      className="page grid gap-x-12 gap-y-8 py-20 md:grid-cols-[5fr_7fr] lg:py-28"
    >
      <div>
        <h2 className="headline">Before you switch</h2>
        <p className="mt-5 max-w-[22rem] text-ash">
          Something else?{" "}
          <a
            href={`${site.github}/issues`}
            target="_blank"
            rel="noopener"
            className="text-ink underline decoration-ink/30 underline-offset-4 hover:decoration-ink"
          >
            Ask on GitHub
          </a>
        </p>
      </div>
      <Accordion defaultValue={[QUESTIONS[0].question]}>
        {QUESTIONS.map(({ question, answer }) => (
          <AccordionItem key={question} value={question} className="border-line">
            <AccordionTrigger className="items-center py-5 text-[19px] font-normal tracking-[-0.01em] hover:no-underline **:data-[slot=accordion-trigger-icon]:size-5">
              {question}
            </AccordionTrigger>
            <AccordionContent className="max-w-[40rem] pb-6 text-[17px] leading-[1.55] text-ash">
              {answer}
            </AccordionContent>
          </AccordionItem>
        ))}
      </Accordion>
    </section>
  )
}
