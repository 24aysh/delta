"use client"

import { useSyncExternalStore } from "react"

import type { Platform } from "@/lib/site"

/** Unpack the program that is ready to run, build it with the Makefile, or remove it again. */
export type Way = "download" | "make" | "remove"

let platform: Platform | null = null
let way: Way = "download"
const readers = new Set<() => void>()

function subscribe(reader: () => void) {
  readers.add(reader)
  return () => {
    readers.delete(reader)
  }
}

/** Selects which steps are shown, from anywhere on the page. */
export function chooseSteps(choice: { platform?: Platform; way?: Way }) {
  platform = choice.platform ?? platform
  way = choice.way ?? way
  for (const reader of readers) reader()
}

/** The system that was chosen, or else the visitor's, which a script in the layout has found out. */
export function usePlatform(): Platform {
  return useSyncExternalStore(
    subscribe,
    () => platform ?? (document.documentElement.dataset.os === "windows" ? "windows" : "linux"),
    () => "linux"
  )
}

export function useWay(): Way {
  return useSyncExternalStore(
    subscribe,
    () => way,
    () => "download"
  )
}
