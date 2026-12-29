"use client"

import { Toaster as Sonner, type ToasterProps } from "sonner"

export function Toaster(props: ToasterProps) {
  return (
    <Sonner
      theme="light"
      position="bottom-center"
      style={
        {
          "--normal-bg": "#fff",
          "--normal-text": "var(--ink)",
          "--normal-border": "var(--line)",
          "--border-radius": "14px",
          fontFamily: "inherit",
        } as React.CSSProperties
      }
      {...props}
    />
  )
}
