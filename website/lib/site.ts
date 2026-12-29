export const site = {
  description:
    "The lightning-fast code editor, built in Rust and open before you can blink.",
  github: "https://github.com/24aysh/delta",
  x: "https://x.com/24aysh",
}

/** The version of the files in `public/downloads`. */
export const version = "0.1.3"

/** The names that `make package` gives them. */
const packed = {
  linux: `delta-${version}-linux-x86_64.tar.gz`,
  windows: `delta-${version}-windows-x86_64.zip`,
}

/** The files in `public/downloads`. `make package` in the folder of the editor builds them. */
export const downloads = {
  linux: {
    name: "Linux",
    file: `/downloads/${packed.linux}`,
    megabytes: 14,
    disk: 32,
    system: "Ubuntu 20.04+, Debian 11+, Arch\u00a0Linux",
  },
  windows: {
    name: "Windows",
    file: `/downloads/${packed.windows}`,
    megabytes: 11,
    disk: 24,
    system: "Windows 10 or 11",
  },
}

export type Platform = keyof typeof downloads

/** What to type after the download. The commands expect the file where browsers put it. */
export const commands: Record<Platform, { install: string; open: string }> = {
  linux: {
    // The second line is for desktops that do not have ~/.local/bin in their PATH.
    install: [
      `tar -xzf ~/Downloads/${packed.linux} -C ~/.local --strip-components=1 &&`,
      'sed -i "s|^Exec=delta |Exec=$HOME/.local/bin/delta |" ~/.local/share/applications/delta.desktop',
    ].join("\n"),
    open: "delta ~/project",
  },
  windows: {
    install: [
      `Expand-Archive "$HOME\\Downloads\\${packed.windows}" "$env:TEMP\\delta" -Force`,
      'powershell -ExecutionPolicy Bypass -File "$env:TEMP\\delta\\delta-setup.ps1"',
    ].join("\n"),
    open: 'start "$env:LOCALAPPDATA\\Programs\\Delta\\delta.exe"',
  },
}

/** What to type to remove Delta again: the program, and what it has saved for the user. */
export const removing: Record<Platform, { program: string; data: string }> = {
  linux: {
    program:
      "rm -rf ~/.local/bin/delta ~/.local/share/licenses/delta ~/.local/share/applications/delta.desktop ~/.local/share/icons/hicolor/scalable/apps/delta.svg",
    data: "rm -rf ~/.config/delta ~/.local/share/delta ~/.local/state/delta ~/.cache/delta",
  },
  windows: {
    program:
      'powershell -ExecutionPolicy Bypass -File "$env:LOCALAPPDATA\\Programs\\Delta\\delta-setup.ps1" -Uninstall',
    data: 'Remove-Item -Recurse -Force "$env:APPDATA\\delta", "$env:LOCALAPPDATA\\delta" -ErrorAction SilentlyContinue',
  },
}

type Making = {
  /** `what` says what a command is for, or what it installs. */
  tools: { what: string; command: string }[]
  code: string
  install: string
}

/** What to type to build Delta with its Makefile. The tools are those in the README of the editor. */
export const making: Record<Platform, Making> = {
  linux: {
    tools: [
      {
        what: "Ubuntu and Debian",
        // One command, because apt would take a second line that is pasted for an answer.
        command: [
          "sudo apt update &&",
          "sudo apt install -y build-essential curl git &&",
          "curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y",
        ].join("\n"),
      },
      { what: "Arch Linux", command: "sudo pacman -Syu --needed base-devel git rust" },
    ],
    code: `git clone ${site.github}.git\ncd delta`,
    install: "make install",
  },
  windows: {
    tools: [
      {
        what: "Git, Rust and make",
        command: "winget install Git.Git Rustlang.Rustup ezwinports.make",
      },
      {
        what: "The C++ compiler of Visual Studio, a large download",
        command:
          'winget install Microsoft.VisualStudio.2022.BuildTools --override "--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"',
      },
    ],
    code: `git clone ${site.github}.git\ncd delta`,
    install: "make install",
  },
}

/**
 * Medians of 8 starts of Delta 0.1 and 6 of VS Code 1.151.1, taken on 29 December 2026. How they
 * were taken is said below the numbers on the page; change both together.
 */
export const measured = {
  seconds: { delta: 0.08, code: 1.4 },
  memory: { delta: 102, code: 1180 },
  disk: { delta: 32, code: 953 },
}
