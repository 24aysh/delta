import type { Metadata, Viewport } from "next"
import { Host_Grotesk } from "next/font/google"

import { Toaster } from "@/components/ui/sonner"
import { site } from "@/lib/site"
import "./globals.css"

// The font becomes part of the site when it is built, so visitors get it from the same server as the
// page. With "block", text waits the moment that takes instead of showing another font first.
const host = Host_Grotesk({ variable: "--font-host", subsets: ["latin"], display: "block" })

export const metadata: Metadata = {
  metadataBase: new URL(process.env.NEXT_PUBLIC_SITE_URL ?? "http://localhost:3000"),
  title: "Delta",
  description: site.description,
  openGraph: { title: "Delta", description: site.description, type: "website" },
  twitter: { card: "summary_large_image", creator: "@24aysh" },
}

export const viewport: Viewport = { themeColor: "#f1f1ef" }

// Before the first paint, so that the button for the visitor's system is the dark one at once.
const markPlatform = `document.documentElement.dataset.os = /Windows/.test(navigator.userAgent) ? "windows" : "linux"`

export default function RootLayout({ children }: LayoutProps<"/">) {
  return (
    <html
      lang="en"
      data-os="linux"
      suppressHydrationWarning
      className={host.variable}
    >
      <head>
        <script dangerouslySetInnerHTML={{ __html: markPlatform }} />
      </head>
      <body>
        {children}
        <Toaster />
      </body>
    </html>
  )
}
