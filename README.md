# Delta

A code editor that looks and works like VS Code, written in Rust. It is one native program without
a browser inside, so it starts quickly and needs little memory.

## Build and run

You need Rust 1.92 or newer, a C compiler and `make`.

### Linux

```sh
make                      # builds dist/delta
./dist/delta ~/project    # opens a folder; files work too: delta main.py:12
make install              # copies it to ~/.local/bin and adds a menu entry
make update               # later: gets the newest version from GitHub and installs it
```

### Windows

Install the tools once, in PowerShell, and open a new terminal afterwards:

```powershell
winget install Rustlang.Rustup
winget install Microsoft.VisualStudio.2022.BuildTools --override "--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
winget install ezwinports.make
```

Then, in the folder of Delta:

```powershell
make              # builds dist\delta.exe
make install      # also installs it, with a Start menu entry and a desktop icon
make update       # later: gets the newest version from GitHub and installs it
make uninstall    # removes it again; settings stay
```

It is installed for the current user, to `%LOCALAPPDATA%\Programs\Delta`, and needs no administrator.
New terminals then know the command `delta`. Without `make`, this does the same:

```powershell
powershell -ExecutionPolicy Bypass -File scripts\windows.ps1 install
```

Computers with an ARM processor also need the component "C++ Clang tools for Windows" of the Visual
Studio Installer.

`make help` lists the other targets, such as `test`, `lint` and `bench`.

## What it does

- **Editing:** several cursors, undo, find and replace with regular expressions, bracket matching,
  split editors, tabs with preview, auto save, and a minimap that shows where changes, warnings and
  errors are. Files that were open come back, and so does unsaved text if Delta or the computer
  stopped unexpectedly.
- **Word wrap:** `Alt+Z` or View > Word Wrap. Long lines then continue on the next row, below their
  indentation. It is the setting `editor.wordWrap`, so it stays on until you turn it off.
- **Markdown preview:** `Ctrl+Shift+V`, or `Ctrl+K V` to have it beside the text, where it follows
  what you type. Pictures are not shown, only their description.
- **Scrolling** with a touchpad (Wayland) glides on after a flick, keeps its direction, and gives way
  a little at the sides of the text. `"editor.inertialScroll": false` turns that off.
- **Languages:** syntax colors for all common languages. With a language server also completions,
  errors, hover, parameter hints, go to definition, references, rename, quick fixes and formatting.
- **Terminal:** `` Ctrl+` ``, with tabs and splits. It starts zsh (PowerShell on Windows)
  and uses JetBrains Mono. The arrow next to `+` lists the other shells of the computer, on Windows
  also Git Bash and the distributions of WSL.
- **Running code:** `Ctrl+Alt+N`, `F5` or the ▷ button runs the file in the terminal.
- **Python environments:** the status bar shows the interpreter of a Python file. Click it to select
  another.
- **Search** in all files, with replace, and a **source control** view for git, with
  the old and new text next to each other.
- **Snippets** in VS Code's format, bundled ones and your own.
- **Extensions** from Open VSX: color themes, file icons, snippets and language servers.
- **Themes:** 47 are included, most of them dark: Dark Modern, Dracula, Tokyo Night,
  Catppuccin, One Dark Pro, Gruvbox, Nord, Rosé Pine and more. `Ctrl+K Ctrl+T` previews them.

## Keyboard shortcuts

They are those of VS Code on Linux. On Windows, those that differ there are different here too, such
as `Shift+Alt+F` to format. `Ctrl+K Ctrl+S` shows and changes them all.

| Keys | Action |
|---|---|
| `Ctrl+Shift+P`, `Ctrl+P` | All commands, go to a file |
| `Ctrl+K Ctrl+O` | Open a folder |
| `Ctrl+K Ctrl+F` | Close the folder |
| `Ctrl+B`, `Ctrl+J`, `` Ctrl+` `` | Side bar, panel, terminal |
| `Ctrl+D`, `Ctrl+Shift+L` | Select the next, all occurrences |
| `Alt+↑/↓`, `Ctrl+/` | Move lines, comment |
| `Ctrl+Space`, `Ctrl+Shift+Space` | Suggestions, parameters |
| `F12`, `Shift+F12`, `F2` | Definition, references, rename |
| `Ctrl+.`, `Ctrl+Shift+I` | Quick fix, format |
| `F8`, `Ctrl+Shift+M` | Next problem, all problems |
| `Ctrl+Shift+O`, `Ctrl+T` | Symbols of the file, of the project |
| `Ctrl+Alt+N`, `Ctrl+Alt+M` | Run the file, stop it |
| `Ctrl+\`, `Ctrl+K Z` | Split the editor, Zen mode |
| `Alt+Z` | Word wrap |
| `Ctrl+Shift+V`, `Ctrl+K V` | Preview Markdown, beside the text |

`Ctrl+K Ctrl+F` is different: VS Code formats the selection with it. To change shortcuts by hand,
run "Preferences: Open Keyboard Shortcuts (JSON)". The file has VS Code's format:

```json
[
    { "key": "ctrl+k ctrl+f", "command": "editor.action.formatSelection" },
    { "key": "ctrl+j", "command": "-workbench.action.togglePanel" }
]
```

## Settings

`Ctrl+,` opens `settings.json`, which is in `~/.config/delta` or, on Windows, in `%APPDATA%\delta`. The
names are those of VS Code, and changes apply at once. Commands such as "Change Editor Font" or
"Select Default Shell" change them from a list.

```json
{
    "workbench.colorTheme": "Tokyo Night",
    "editor.fontFamily": "Lilex",
    "terminal.integrated.fontFamily": "JetBrains Mono",
    "terminal.integrated.shell": "zsh",
    "code-runner.executorMap": {
        "cpp": "cd $dir && g++ -std=c++23 $fileName -o $exe && $exe"
    }
}
```

The shell can be a name or a path, with arguments if necessary. On Windows, choose from `powershell`,
`pwsh`, `cmd`, `bash` (that of Git for Windows), `wsl` (your default distribution) and, for example,
`wsl -d Ubuntu`. Commands of the code runner are written with `&&` in any case; Delta translates them
for PowerShell and cmd.

The run button uses the default shell. If that is WSL, programs are compiled and run in the
distribution, and `C:\code\a.py` becomes `/mnt/c/code/a.py`. Python files run with its `python3`, unless
the folder has or you have selected an environment of Windows. Language servers stay those of Windows.

In zsh, bash and sh, the prompt is the name of the folder and an arrow: `delta →`. That is only for
shells without a prompt of their own: a theme, Starship or a `PS1` in your files stays as it is. A shell
with arguments in the setting, such as `bash -i`, also keeps its usual prompt.

The cursor of the terminal is a line. `"terminal.integrated.cursorStyle"` can also be `"block"` or
`"underline"`. It blinks in the terminal that gets the keys; the others show none. To change that, set
`"terminal.integrated.cursorBlinking"` to `false`, or `"terminal.integrated.cursorStyleInactive"` to
`"outline"`.

## Python environments

An environment in a folder called `.venv`, `venv` or `env` is used without further ado. To select
another interpreter for the open folder, click the version in the status bar or run "Python: Select
Interpreter". The list has the environments of the folder, those of Conda, Poetry, Pipenv, pyenv, uv
and virtualenvwrapper, and the interpreters of the system; "Enter interpreter path..." takes any other.
"Python: Clear Workspace Interpreter Setting" goes back to the automatic choice.

The run button, BasedPyright, Pyright and ty use the interpreter. New terminals activate an environment
that you have selected, but not one that was only found, since that runs a script from the folder. In
PowerShell and cmd, Delta sets the variables instead, because PowerShell refuses to run scripts by
default.

```json
{
    "python.defaultInterpreterPath": "~/envs/main/bin/python",
    "python.terminal.activateEnvironment": false
}
```

The first is for all folders where you have not selected one. It can also be the folder of an environment.

## Snippets

"Snippets: Configure Snippets" creates or opens a file: for one language, for all of them, or for
the project (`.vscode/*.code-snippets`). Type a prefix and press `Tab` or `Enter`; `Tab` then jumps
from place to place. Variables, choices and transformations work as in VS Code.

## Language servers

Install one from the Extensions view (`Ctrl+Shift+X`). Delta knows these:

| Language | Extension |
|---|---|
| C, C++ | clangd (needs the program `clangd`) |
| Rust | rust-analyzer |
| Python | BasedPyright, Pyright, Ruff, ty |
| JavaScript, TypeScript | TypeScript |
| Go, Zig | Go, Zig (need the programs `gopls`, `zls`) |
| Lua, Bash, TOML, YAML, JSON, HTML, CSS | one each |

Some of them need Node.js. Servers are programs of others, which run with your rights, so install
what you trust. Some also run code of the folder that you open: rust-analyzer runs the build scripts
of a Rust project, for example. To use one that is already on your computer, or to turn one off:

```json
"delta.languageServers": {
    "clangd": true,
    "ruff": false,
    "pyright": ["pyright-langserver", "--stdio"]
}
```

## Limits

- Delta does not run the JavaScript of extensions. Themes, icons, snippets and the servers above
  work; extensions such as GitLens, Prettier or debuggers do not, and the Extensions view says so.
- There is no debugger, no folding and no settings page yet.
- Word wrap leaves out comparisons, and files of more than 20 MB or 300,000 lines.
- It is developed on Linux. The Windows version is new and has been used little so far. It needs a
  graphics driver with OpenGL 2 or newer, which remote desktops and virtual machines may not have.

## Licenses

Delta is free software under the MIT License, see `LICENSE`.

`NOTICE` lists the fonts, icons and themes that are included.
