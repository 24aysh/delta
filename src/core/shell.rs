//! Shells: which one to start, and how to write command lines for it.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use super::platform;

/// The shell of a new installation.
pub const DEFAULT: &str = if cfg!(windows) { "powershell" } else { "zsh" };

/// Shells to choose from, with the names that VS Code gives them.
const KNOWN: &[(&str, &str)] = if cfg!(windows) {
    &[
        ("PowerShell", "pwsh"),
        ("Windows PowerShell", "powershell"),
        ("Command Prompt", "cmd"),
        ("Git Bash", "bash"),
        ("Nushell", "nu"),
    ]
} else {
    &[
        ("zsh", "zsh"),
        ("bash", "bash"),
        ("fish", "fish"),
        ("nu", "nu"),
        ("pwsh", "pwsh"),
        ("ksh", "ksh"),
        ("dash", "dash"),
        ("sh", "sh"),
    ]
};

/// A shell to choose from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    pub name: String,
    /// What the setting has to be for it.
    pub setting: String,
}

/// How to start a shell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shell {
    pub program: PathBuf,
    pub args: Vec<String>,
    /// The configured one is not installed, so this is another.
    pub is_substitute: bool,
}

/// Finds the shell of the setting, which can have arguments. One that is not installed is replaced
/// by the login shell, so the terminal always opens.
pub fn find(setting: &str) -> Shell {
    let (program, args) = split(setting);
    let is_bash = matches!(program, "bash" | "bash.exe");
    let found = if cfg!(windows) && is_bash {
        git_bash()
    } else {
        platform::programs(program, Vec::new()).next()
    };
    let is_substitute = found.is_none() && !program.is_empty();
    let (program, mut args) = match found {
        Some(program) => (program, args),
        None => (login_shell(), Vec::new()),
    };
    if args.is_empty() {
        args.extend(usual_args(&program).iter().map(|&arg| arg.to_owned()));
    }
    Shell {
        program,
        args,
        is_substitute,
    }
}

impl Shell {
    /// What its terminals are called.
    pub fn name(&self) -> String {
        let program = self.program.file_stem().unwrap_or(self.program.as_os_str());
        let program = program.to_string_lossy();
        let mut args = self.args.iter();
        let distribution = args
            .find(|arg| matches!(arg.as_str(), "-d" | "--distribution"))
            .and_then(|_| args.next());
        match distribution {
            Some(distribution) if self.dialect() == Dialect::Wsl => format!("{distribution} (WSL)"),
            _ => program.into_owned(),
        }
    }

    pub fn dialect(&self) -> Dialect {
        Dialect::of(&self.program.to_string_lossy())
    }
}

/// Shells installed on this computer. This asks for the distributions of the Windows Subsystem for
/// Linux, so it can take a moment.
pub fn installed() -> Vec<Profile> {
    let known = KNOWN
        .iter()
        .filter(|(_, setting)| !find(setting).is_substitute)
        .map(|&(name, setting)| (name.to_owned(), setting.to_owned()));
    let linux = distributions()
        .into_iter()
        .map(|name| (format!("{name} (WSL)"), format!("wsl -d {name}")));
    known
        .chain(linux)
        .map(|(name, setting)| Profile { name, setting })
        .collect()
}

fn distributions() -> Vec<String> {
    // Windows starts the subsystem for that if necessary.
    const PATIENCE: Duration = Duration::from_secs(5);
    if !cfg!(windows) {
        return Vec::new();
    }
    let list = platform::programs("wsl", Vec::new())
        .next()
        .and_then(|wsl| {
            let mut command = Command::new(wsl);
            platform::output(command.args(["--list", "--quiet"]), PATIENCE)
        });
    list.map(|list| read_distributions(&list))
        .unwrap_or_default()
}

/// Reads the names, which come as UTF-16 unless the user has changed that.
fn read_distributions(list: &[u8]) -> Vec<String> {
    let text = if list.contains(&0) {
        let (pairs, _) = list.as_chunks::<2>();
        let units = pairs.iter().map(|pair| u16::from_le_bytes(*pair));
        String::from_utf16_lossy(&units.collect::<Vec<_>>())
    } else {
        String::from_utf8_lossy(list).into_owned()
    };
    // Those of Docker and Rancher are not made for people.
    let is_internal =
        |name: &str| name.starts_with("docker-desktop") || name.starts_with("rancher-desktop");
    // Anything else is a message, as Windows allows only these in names.
    let is_name = |name: &str| {
        !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_alphanumeric() || "._-".contains(c))
    };
    text.trim_start_matches('\u{FEFF}')
        .lines()
        .map(str::trim)
        .filter(|name| is_name(name) && !is_internal(name))
        .map(str::to_owned)
        .collect()
}

/// Separates the program from its arguments. Its path may contain spaces, with quotes or without.
fn split(setting: &str) -> (&str, Vec<String>) {
    let setting = setting.trim();
    let quoted = setting.strip_prefix('"').and_then(|s| s.split_once('"'));
    let (program, rest) = quoted.unwrap_or_else(|| {
        let spaces = setting.match_indices(char::is_whitespace).map(|(i, _)| i);
        let ends: Vec<usize> = spaces.chain([setting.len()]).collect();
        let longest = ends.iter().rev();
        let end = longest
            .copied()
            .find(|&end| Path::new(&setting[..end]).is_file())
            .unwrap_or(ends[0]);
        setting.split_at(end)
    });
    (
        program,
        rest.split_whitespace().map(str::to_owned).collect(),
    )
}

/// Git for Windows comes with a bash that is not in the `PATH`. The one of Windows itself is an old
/// way to start the Linux subsystem.
fn git_bash() -> Option<PathBuf> {
    let usual = [
        ("ProgramFiles", r"Git\bin\bash.exe"),
        ("LOCALAPPDATA", r"Programs\Git\bin\bash.exe"),
    ]
    .into_iter()
    .filter_map(|(variable, path)| Some(PathBuf::from(std::env::var_os(variable)?).join(path)));
    // git.exe is in a folder next to that of bash.
    let beside_git = platform::programs("git", Vec::new())
        .filter_map(|git| Some(git.parent()?.parent()?.join("bin").join("bash.exe")));
    let others = platform::programs("bash", Vec::new()).filter(|bash| !is_part_of_windows(bash));
    usual
        .chain(beside_git)
        .filter(|path| path.is_file())
        .chain(others)
        .next()
}

fn is_part_of_windows(program: &Path) -> bool {
    let path = program.to_string_lossy().to_ascii_lowercase();
    ["\\system32\\", "\\sysnative\\", "\\windowsapps\\"]
        .iter()
        .any(|folder| path.contains(folder))
}

fn login_shell() -> PathBuf {
    let variable = |name| std::env::var_os(name).filter(|value| !value.is_empty());
    if cfg!(windows) {
        ["pwsh", "powershell"]
            .into_iter()
            .find_map(|name| platform::programs(name, Vec::new()).next())
            .or_else(|| variable("COMSPEC").map(PathBuf::from))
            .unwrap_or_else(|| "cmd.exe".into())
    } else {
        variable("SHELL").map_or_else(|| "/bin/sh".into(), PathBuf::from)
    }
}

/// Arguments for a shell that has none in the setting.
fn usual_args(program: &Path) -> &'static [&'static str] {
    let name = program.file_stem().unwrap_or_default().to_string_lossy();
    match name.to_ascii_lowercase().as_str() {
        // Otherwise it starts with an advertisement.
        "powershell" | "pwsh" if cfg!(windows) => &["-NoLogo"],
        "bash" if cfg!(windows) => &["--login", "-i"],
        _ => &[],
    }
}

// ----- command lines ----------------------------------------------------------------------------

/// The language of a shell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    Posix,
    /// Nushell, which has `;` for `&&` and escapes only in double quotes.
    Nu,
    /// A POSIX shell in the Windows Subsystem for Linux, where files have other paths.
    Wsl,
    PowerShell,
    /// The old command prompt of Windows.
    Cmd,
}

/// A piece of an unquoted word in a template.
enum Piece {
    /// The template's own text, in which the shell may replace its variables.
    Text(char),
    /// Something that has to arrive as it is.
    Value(String),
}

impl Dialect {
    /// The language of a shell with this name or path.
    pub fn of(shell: &str) -> Self {
        let name = shell.rsplit(['/', '\\']).next().unwrap_or(shell);
        let name = name.to_ascii_lowercase();
        match name.strip_suffix(".exe").unwrap_or(&name) {
            "pwsh" | "powershell" => Self::PowerShell,
            "cmd" => Self::Cmd,
            "wsl" => Self::Wsl,
            "nu" => Self::Nu,
            _ => Self::Posix,
        }
    }

    /// Fills in the variables of a command line that is written like for a POSIX shell, and
    /// translates `&&`, `cd` and the call of a program with spaces in its path if necessary.
    pub fn fill(self, template: &str, variables: &[(&str, String)]) -> String {
        if self == Self::Wsl {
            let there = |value: &String| linux_path(value).unwrap_or_else(|| value.clone());
            let variables: Vec<_> = variables.iter().map(|(n, v)| (*n, there(v))).collect();
            return Self::Posix.fill(template, &variables);
        }
        let mut line = Line {
            dialect: self,
            out: String::new(),
            word: Vec::new(),
            begins: true,
            cd: None,
            blocks: 0,
        };
        let is_name = |c: char| c.is_ascii_alphanumeric() || c == '_';
        let mut rest = template;
        let mut quote = None;
        while let Some(c) = rest.chars().next() {
            let variable = variables.iter().find(|(name, _)| {
                rest.strip_prefix(name)
                    .is_some_and(|tail| !tail.starts_with(is_name))
            });
            if let Some((name, value)) = variable {
                match quote {
                    Some(quote) => line.out.push_str(&self.inside_quotes(value, quote)),
                    None => line.word.push(Piece::Value(value.clone())),
                }
                rest = &rest[name.len()..];
                continue;
            }
            if quote.is_none() && rest.starts_with("&&") {
                line.and_then();
                rest = rest[2..].trim_start();
                continue;
            }
            match quote {
                Some(end) => {
                    if c == end {
                        quote = None;
                    }
                    line.out.push(c);
                }
                None if c == '"' || c == '\'' => {
                    quote = Some(c);
                    line.open_quote(c);
                }
                None if c.is_whitespace() || ";|&(){}<>".contains(c) => line.separate(c),
                None => line.word.push(Piece::Text(c)),
            }
            rest = &rest[c.len_utf8()..];
        }
        line.finish()
    }

    /// Whether a value means itself without quotes.
    fn is_plain(self, value: &str) -> bool {
        let safe = match self {
            Self::Posix | Self::Wsl => "/._-+,@%",
            Self::Nu => "/\\._-",
            Self::PowerShell => "/\\._-+:",
            Self::Cmd => "/\\._-+:~",
        };
        !value.is_empty()
            && value
                .chars()
                .all(|c| c.is_alphanumeric() || safe.contains(c))
    }

    fn inside_quotes(self, value: &str, quote: char) -> String {
        let escaped = |escape: char, special: &str| {
            let mut out = String::with_capacity(value.len());
            for c in value.chars() {
                if special.contains(c) {
                    out.push(escape);
                }
                out.push(c);
            }
            out
        };
        match (self, quote) {
            (Self::Posix | Self::Wsl, '"') => escaped('\\', "\"\\$`"),
            // The backslash goes out of the quotes too: fish takes `\'` in them for a quote.
            (Self::Posix | Self::Wsl, _) => {
                let mut out = String::with_capacity(value.len());
                for c in value.chars() {
                    match c {
                        '\\' => out.push_str(r"'\\'"),
                        '\'' => out.push_str(r"'\''"),
                        c => out.push(c),
                    }
                }
                out
            }
            (Self::Nu, '"') => escaped('\\', "\"\\"),
            // There is no way to write one here. The file will not be found, but nothing else runs.
            (Self::Nu, _) => value.replace('\'', ""),
            // It takes typographic quotes for real ones.
            (Self::PowerShell, '"') => escaped('`', "\"`$\u{201C}\u{201D}\u{201E}"),
            (Self::PowerShell, _) => ['\'', '\u{2018}', '\u{2019}', '\u{201A}', '\u{201B}']
                .iter()
                .fold(value.to_owned(), |v, &q| v.replace(q, &format!("{q}{q}"))),
            // File names cannot contain quotes there.
            (Self::Cmd, _) => value.to_owned(),
        }
    }
}

/// Where the Linux subsystem has a file of Windows. `None` if the text is not such a path.
fn linux_path(path: &str) -> Option<String> {
    let slashed = |path: &str| path.replace('\\', "/");
    if let Some(rest) = path.strip_prefix(r"\\") {
        // Its own files, as Windows sees them: \\wsl.localhost\Ubuntu\home
        let (server, rest) = rest.split_once('\\')?;
        let is_own = ["wsl$", "wsl.localhost"].contains(&server.to_ascii_lowercase().as_str());
        let inside = rest.split_once('\\').map_or("", |(_, inside)| inside);
        return is_own.then(|| format!("/{}", slashed(inside)));
    }
    let (drive, rest) = path.split_once(':')?;
    let is_drive = drive.len() == 1 && drive.starts_with(|c: char| c.is_ascii_alphabetic());
    (is_drive && rest.starts_with(['\\', '/']))
        .then(|| format!("/mnt/{}{}", drive.to_ascii_lowercase(), slashed(rest)))
}

/// A command line that is being written.
struct Line {
    dialect: Dialect,
    out: String,
    /// The word at the end that is not in `out` yet.
    word: Vec<Piece>,
    /// Whether the next word is the name of a command.
    begins: bool,
    /// Where the `cd` is that the next word belongs to.
    cd: Option<usize>,
    /// Blocks to close at the end.
    blocks: usize,
}

impl Line {
    fn end_word(&mut self) {
        let word = std::mem::take(&mut self.word);
        if word.is_empty() {
            return;
        }
        let (begins, cd) = (std::mem::take(&mut self.begins), self.cd.take());
        let dialect = self.dialect;
        // A leading dash would be taken for an option.
        if matches!(word.first(), Some(Piece::Value(v)) if v.starts_with('-')) {
            let here = if dialect == Dialect::Cmd { r".\" } else { "./" };
            self.out.push_str(here);
        }
        let is_plain = word.iter().all(|piece| match piece {
            Piece::Text(_) => true,
            Piece::Value(value) => dialect.is_plain(value),
        });
        let start = self.out.len();
        if dialect == Dialect::Posix || is_plain {
            for piece in &word {
                match piece {
                    Piece::Text(c) => self.out.push(*c),
                    Piece::Value(value) if dialect.is_plain(value) => self.out.push_str(value),
                    Piece::Value(value) => {
                        let value = dialect.inside_quotes(value, '\'');
                        self.out.push_str(&format!("'{value}'"));
                    }
                }
            }
        } else {
            // These shells do not join a quoted and an unquoted part to one word.
            if begins {
                self.call_text();
            }
            self.out.push('"');
            for piece in &word {
                match piece {
                    Piece::Text(c) => self.out.push(*c),
                    Piece::Value(v) => self.out.push_str(&dialect.inside_quotes(v, '"')),
                }
            }
            self.out.push('"');
        }
        if begins && &self.out[start..] == "cd" {
            self.cd = Some(start);
        }
        if let Some(cd) = cd {
            self.change_folder(cd);
        }
    }

    /// Corrects the `cd` at `at` after its folder was written.
    fn change_folder(&mut self, at: usize) {
        let folder = &self.out[at + 2..];
        let command = match self.dialect {
            // Does not go to another drive otherwise.
            Dialect::Cmd if !folder.trim_start().starts_with("/d") => "cd /d",
            // It would take the brackets for a pattern.
            Dialect::PowerShell if folder.contains(['[', ']']) => "Set-Location -LiteralPath",
            _ => return,
        };
        self.out.replace_range(at..at + 2, command);
    }

    /// Writes what makes a command of a quoted text, which is only a text to some shells.
    fn call_text(&mut self) {
        match self.dialect {
            Dialect::PowerShell => self.out.push_str("& "),
            Dialect::Nu => self.out.push('^'),
            _ => {}
        }
    }

    fn open_quote(&mut self, quote: char) {
        self.end_word();
        if self.begins {
            self.call_text();
        }
        self.begins = false;
        self.out.push(quote);
    }

    fn separate(&mut self, c: char) {
        self.end_word();
        if c == ';' {
            self.close_blocks();
        }
        match c {
            ';' | '|' | '(' | '{' => self.begins = true,
            // In PowerShell, this calls a program, so the template has done that already.
            '&' => self.begins = self.dialect != Dialect::PowerShell,
            _ => {}
        }
        if !c.is_whitespace() {
            self.cd = None;
        }
        self.out.push(c);
    }

    /// Writes `&&`, which the PowerShell of Windows does not have.
    fn and_then(&mut self) {
        self.end_word();
        if self.dialect == Dialect::PowerShell {
            self.out.truncate(self.out.trim_end().len());
            self.out.push_str("; if ($?) { ");
            self.blocks += 1;
        } else if self.dialect == Dialect::Nu {
            // It does not go on after an error.
            self.out.truncate(self.out.trim_end().len());
            self.out.push_str("; ");
        } else {
            self.out.push_str("&& ");
        }
        (self.begins, self.cd) = (true, None);
    }

    fn close_blocks(&mut self) {
        if self.blocks > 0 {
            self.out.truncate(self.out.trim_end().len());
            self.out
                .push_str(&" }".repeat(std::mem::take(&mut self.blocks)));
        }
    }

    fn finish(mut self) -> String {
        self.end_word();
        self.close_blocks();
        self.out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shells_are_found_or_replaced() {
        let usual = if cfg!(windows) { "cmd" } else { "sh" };
        let found = find(usual);
        assert_eq!(found.program.file_stem().unwrap(), usual);
        assert!(!found.is_substitute);
        assert!(find("no-such-shell -x").is_substitute);
        assert!(find("no-such-shell -x").args != ["-x"]);
        assert!(!find("").is_substitute);
        assert_eq!(find(&format!("{usual} -a  b")).args, ["-a", "b"]);
        assert!(installed().iter().any(|profile| profile.setting == usual));
    }

    #[test]
    fn paths_of_shells_can_have_spaces() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("my shell.exe");
        std::fs::write(&file, "").unwrap();
        platform::make_executable(&file).unwrap();
        let path = file.to_str().unwrap();
        for (setting, args) in [
            (path.to_owned(), 0),
            (format!("{path} -l"), 1),
            (format!("\"{path}\" -l -i"), 2),
        ] {
            let found = find(&setting);
            assert_eq!((&found.program, found.args.len()), (&file, args));
            assert!(!found.is_substitute);
        }
    }

    #[test]
    fn dialects_follow_the_name() {
        for (shell, dialect) in [
            ("zsh", Dialect::Posix),
            ("/usr/bin/pwsh", Dialect::PowerShell),
            (r"C:\Windows\System32\cmd.exe", Dialect::Cmd),
            ("PowerShell.EXE", Dialect::PowerShell),
            (r"C:\Program Files\Git\bin\bash.exe", Dialect::Posix),
            (r"C:\Windows\System32\wsl.exe", Dialect::Wsl),
        ] {
            assert_eq!(Dialect::of(shell), dialect, "{shell}");
        }
    }

    #[test]
    fn distributions_are_listed() {
        let wide =
            |text: &str| -> Vec<u8> { text.encode_utf16().flat_map(u16::to_le_bytes).collect() };
        let list = "Ubuntu\r\nDebian-12\r\ndocker-desktop\r\ndocker-desktop-data\r\n";
        assert_eq!(read_distributions(&wide(list)), ["Ubuntu", "Debian-12"]);
        assert_eq!(read_distributions(list.as_bytes()), ["Ubuntu", "Debian-12"]);
        assert_eq!(read_distributions(&wide("\u{FEFF}Arch\r\n")), ["Arch"]);
        let message = "Windows Subsystem for Linux has no installed distributions.\r\n\r\n";
        assert!(read_distributions(&wide(message)).is_empty());
        assert!(read_distributions(b"").is_empty());
    }

    #[test]
    fn terminals_have_names() {
        let name = |program: &str, args: &[&str]| {
            let args = args.iter().map(|&arg| arg.to_owned()).collect();
            let program = program.into();
            Shell {
                program,
                args,
                is_substitute: false,
            }
            .name()
        };
        assert_eq!(name("/usr/bin/zsh", &["-d"]), "zsh");
        assert_eq!(name("wsl.exe", &["-d", "Ubuntu"]), "Ubuntu (WSL)");
        assert_eq!(name("wsl.exe", &[]), "wsl");
    }

    #[test]
    fn command_lines_for_the_linux_subsystem() {
        for (path, there) in [
            (r"C:\my dir\a.py", Some("/mnt/c/my dir/a.py")),
            (r"D:\", Some("/mnt/d/")),
            (r"\\wsl$\Ubuntu\home\me\a.py", Some("/home/me/a.py")),
            (r"\\wsl.localhost\Ubuntu", Some("/")),
            (r"\\server\share\a.py", None),
            ("a.py", None),
            ("python3", None),
        ] {
            assert_eq!(linux_path(path).as_deref(), there, "{path}");
        }
        assert_eq!(
            fill(Dialect::Wsl, "cd $dir && g++ $fileName -o $exe && $exe"),
            "cd '/mnt/d/my dir/' && g++ 'a b.cpp' -o '/mnt/c/my dir/a$b.exe' && '/mnt/c/my dir/a$b.exe'"
        );
    }

    const FILE: &str = r"C:\my dir\a$b.exe";

    fn fill(dialect: Dialect, template: &str) -> String {
        let variables = [
            ("$fileName", "a b.cpp".to_owned()),
            ("$plain", r"C:\x\a.exe".to_owned()),
            ("$dash", "-x.c".to_owned()),
            ("$site", r"C:\app\[id]\".to_owned()),
            ("$exe", FILE.to_owned()),
            ("$dir", r"D:\my dir\".to_owned()),
        ];
        dialect.fill(template, &variables)
    }

    #[test]
    fn command_lines_for_powershell() {
        let line = |template| fill(Dialect::PowerShell, template);
        assert_eq!(
            line("cd $dir && g++ -std=c++20 $fileName -o $exe && $exe"),
            "cd \"D:\\my dir\\\"; if ($?) { g++ -std=c++20 \"a b.cpp\" -o \"C:\\my dir\\a`$b.exe\"; \
             if ($?) { & \"C:\\my dir\\a`$b.exe\" } }"
        );
        // Parts of one word stay together.
        assert_eq!(
            line("java -jar $exe.jar"),
            "java -jar \"C:\\my dir\\a`$b.exe.jar\""
        );
        assert_eq!(line("$dir$fileName"), "& \"D:\\my dir\\a b.cpp\"");
        assert_eq!(
            line("$plain -v; $exe"),
            "C:\\x\\a.exe -v; & \"C:\\my dir\\a`$b.exe\""
        );
        // Commands that are made for PowerShell stay as they are.
        assert_eq!(line("& \"$exe\" $HOME"), "& \"C:\\my dir\\a`$b.exe\" $HOME");
        assert_eq!(line("\"$plain\""), "& \"C:\\x\\a.exe\"");
        assert_eq!(line("a && b; c"), "a; if ($?) { b }; c");
        assert_eq!(line("cc $dash"), "cc ./-x.c");
        assert_eq!(
            line("cd $site && node x"),
            "Set-Location -LiteralPath \"C:\\app\\[id]\\\"; if ($?) { node x }"
        );
        let quotes = [("$x", "it's \u{201C}a\u{201D}".to_owned())];
        let quoted = Dialect::PowerShell.fill("echo $x '$x'", &quotes);
        assert_eq!(
            quoted,
            "echo \"it's `\u{201C}a`\u{201D}\" 'it''s \u{201C}a\u{201D}'"
        );
    }

    #[test]
    fn command_lines_for_the_command_prompt() {
        let line = |template| fill(Dialect::Cmd, template);
        assert_eq!(
            line("cd $dir && gcc $fileName -o $exe && $exe"),
            "cd /d \"D:\\my dir\\\" && gcc \"a b.cpp\" -o \"C:\\my dir\\a$b.exe\" && \
             \"C:\\my dir\\a$b.exe\""
        );
        assert_eq!(line("cd /d $plain"), r"cd /d C:\x\a.exe");
        assert_eq!(line("cc $dash"), r"cc .\-x.c");
        assert_eq!(line("\"$exe\""), format!("\"{FILE}\""));
    }

    #[test]
    fn command_lines_for_nushell() {
        let line = |template| fill(Dialect::Nu, template);
        assert_eq!(
            line("cd $dir && g++ $fileName -o $exe && $exe"),
            r#"cd "D:\\my dir\\"; g++ "a b.cpp" -o "C:\\my dir\\a$b.exe"; ^"C:\\my dir\\a$b.exe""#
        );
        assert_eq!(line("cc $dash"), "cc ./-x.c");
    }

    /// In fish, a backslash before a quote escapes it even in single quotes.
    #[cfg(unix)]
    #[test]
    fn values_arrive_unchanged_in_all_shells() {
        let nasty = [
            r"a\",
            r"a\'; echo no; '",
            r"\\'",
            "it's",
            "$(echo no)`echo no`",
            "a\nb",
            "~ * [x] {a,b} !",
        ];
        for shell in ["sh", "bash", "zsh", "fish"] {
            for value in nasty {
                let line = Dialect::of(shell).fill("printf %s x$v", &[("$v", value.to_owned())]);
                let Ok(out) = Command::new(shell).args(["-c", &line]).output() else {
                    continue;
                };
                let out = String::from_utf8_lossy(&out.stdout).into_owned();
                assert_eq!(out, format!("x{value}"), "{shell}: {line}");
            }
        }
    }
}
