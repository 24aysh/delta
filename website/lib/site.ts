export const site = {
  description:
    "The lightning-fast code editor, built in Rust and open before you can blink.",
  github: "https://github.com/24aysh/delta",
  x: "https://x.com/24aysh",
  /**
   * Put the links to the installers here. As long as one is empty, its button says that the
   * download is not there yet and points to GitHub.
   */
  downloads: { windows: "", linux: "" },
}

export type Platform = keyof typeof site.downloads

/**
 * Medians of 8 starts of Delta 0.1 and 6 of VS Code 1.151.1, taken on 29 December 2026. How they
 * were taken is said below the numbers on the page; change both together.
 */
export const measured = {
  seconds: { delta: 0.08, code: 1.4 },
  memory: { delta: 102, code: 1180 },
  disk: { delta: 31, code: 953 },
}
