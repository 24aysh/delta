import { cn } from "@/lib/utils"

/**
 * Text that gets sharp word by word. After "Text Generate Effect" of Aceternity UI, but with an
 * animation in CSS: the words are then there before the scripts are, and without them.
 */
export function TextGenerateEffect({
  words,
  className,
  delay = 0,
  step = 70,
}: {
  words: string
  className?: string
  /** Milliseconds until the first word, and between two words. */
  delay?: number
  step?: number
}) {
  return (
    <span className={cn("block", className)}>
      {words.split(" ").map((word, i) => (
        <span key={i}>
          <span
            className="inline-block animate-sharpen"
            style={{ animationDelay: `${delay + i * step}ms` }}
          >
            {word}
          </span>{" "}
        </span>
      ))}
    </span>
  )
}
