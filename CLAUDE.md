# Delta

A native code editor in Rust that looks and works like VS Code, built with egui/eframe. For what it
does and how people use it, see `README.md`.

## Goals, in this order

1. Start faster and use less memory than VS Code. Check `make bench` when you touch the frame loop,
   startup, or anything that grows with the size of a file or folder.
2. IntelliSense (language servers) and syntax colors.
3. Look, wording, shortcuts and setting names as in VS Code. Do not invent others.

Delta runs no JavaScript of extensions, on purpose. An extension that cannot work is labelled as such
in the Extensions view; nothing gets slower to support it.

## Commands

| | |
|---|---|
| `make` | optimized build into `dist/` |
| `make dev ARGS=folder` | debug build, started |
| `make test` | all tests; one: `cargo test --locked name_of_test` |
| `make lint` | `cargo fmt --check` and clippy with warnings as errors |
| `make check` | both; has to pass before a change is done |
| `make bench` | frame times and memory, without a window |
| `make install`, `make update`, `make uninstall` | for the current user; `update` pulls first |
| `make package` | the downloads of the website, on Linux with Docker |

The Makefile works on Linux and Windows. On Windows it calls `scripts/windows.ps1`, which has to run
in Windows PowerShell 5.1: plain ASCII, no `&&`, no `?:`.

## Layout

- `src/main.rs`: command line, window options.
- `src/core/`: everything without a user interface. It must not depend on egui.
  - `buffer.rs`, `editing.rs`: text (a rope), cursors, edits, undo.
  - `wrap.rs`: word wrap. Views count in rows, not in lines; without word wrap both are the same.
  - `syntax.rs`, `lang.rs`: highlighting, the table of languages.
  - `settings.rs`, `extension.rs`, `registry.rs`: settings and state, installed extensions, Open VSX
    and npm.
  - `runner.rs`, `shell.rs`: the run button, the installed shells, command lines for POSIX
    shells, WSL, PowerShell and cmd.
  - `prompt.rs`: the arrow as prompt of zsh, bash and sh, only where the user has none. The files that
    these shells read for it are in `assets/shell/`.
  - `python.rs`: interpreters and virtual environments. Nothing from an opened folder is run to find
    out about it, and its environment is only activated after the user has selected it.
  - `backup.rs`: copies of unsaved text, one folder for each process, for after a crash.
  - `platform.rs`: differences between operating systems.
- `src/lsp/`: `client.rs` talks to one server, `protocol.rs` has the messages as plain data,
  `servers.rs` is the table of known servers.
- `src/ui/`: the application. `app.rs` has the state, the frame loop and the messages from worker
  threads; `run.rs` carries out commands; `commands.rs` is the table of commands with their default
  keys; `window.rs` runs the event loop and never waits for the screen on Wayland;
  `editors.rs` and `editor_view.rs` are the editor; `terminal.rs` and `terminal_view.rs` the
  terminal. The first line of each file says what it is for.
- `examples/perf.rs`: `make bench`.
- `assets/`: fonts, icons, themes, snippets and the logo, compiled into the program. `delta.svg` is
  the source of `delta-64.rgba` and `delta.ico`. What comes from others is listed in `NOTICE`.
- `website/`: the landing page (Next.js, its own `README.md`). `npm run lint` and `npm run build` have
  to pass there. It may only claim what Delta does and what was measured; links and numbers are in
  `website/lib/site.ts`.

## Rules for the code

- `unsafe` is forbidden, and so are `unwrap`, `expect`, `todo!` and `dbg!` outside of tests. Do not
  discard a `Result` with `let _ =`: handle it, or use `drop(...)` with a comment that says why.
- Never block the frame loop. Reading folders, git, downloads and fonts happen on worker threads
  (`App::spawn`), which answer with a `Message`.
- Nothing may repaint without a reason: an idle window uses no processor time.
- Colors come from `Theme`, never from literals.
- Errors reach the user as a sentence that says what failed and what to do about it.
- Everything from extensions, archives and servers is untrusted: check paths and limit sizes.
- New dependencies need a good reason. They cost startup, size and build time.
- Comments explain why, in full sentences. Tests stand at the end of the file they test.

## Linux and Windows

Both have to work, and most changes are only tried on one. So:

- Put differences into `core/platform.rs`, and use what is there: `platform::canonicalize` (not
  `fs::canonicalize`, whose `\\?\` paths other programs reject), `platform::programs` to find programs
  (`.exe`, `.cmd`), `platform::without_window` for programs in the background, `platform::rename`.
- Write rules of Windows as functions of plain text with tests that run everywhere, as in
  `platform.rs`, `shell.rs` and `lsp/protocol.rs`, instead of hiding them behind `cfg(windows)`.
- Prefer `cfg!(windows)` to `#[cfg(windows)]`: the code is then compiled on both.
- Do not write `/` into paths that are shown or compared; use `Path::join` or `MAIN_SEPARATOR`.
- A running program cannot be deleted or replaced on Windows.
- `ON_WINDOWS` in `ui/commands.rs` has the shortcuts that VS Code has only there.

## Working here

- Do not commit, push or create branches unless you are asked to.
- Liquid glass effects, animations and a full audit were postponed. Do not start them unasked.
- `.claude/skills` has skills of others, listed in `SOURCES.md` there. Where they disagree with this
  file, this file wins.
