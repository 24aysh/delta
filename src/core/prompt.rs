//! A short prompt with an arrow for shells that nobody has given one.
//!
//! The shell reads the user's own files first. Only if its prompt is then still one that comes with
//! the shell or the system, it is replaced, so themes and own prompts stay as they are.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::shell::Shell;

/// The files, with the names that zsh wants for two of them.
const FILES: &[(&str, &str)] = &[
    (".zshenv", include_str!("../../assets/shell/zshenv")),
    (".zshrc", include_str!("../../assets/shell/zshrc")),
    ("bashrc", include_str!("../../assets/shell/bashrc")),
    ("shrc", include_str!("../../assets/shell/shrc")),
];

/// Changes how a shell is started, so that it reads the files in `dir`. Returns the variables that
/// it needs for that. Shells of Windows and those with own arguments stay as they are.
pub fn prepare(shell: &mut Shell, dir: &Path) -> io::Result<Vec<(String, String)>> {
    let name = shell.program.file_name().unwrap_or_default();
    let name = name.to_string_lossy().into_owned();
    if cfg!(windows) || !shell.args.is_empty() || !matches!(&*name, "zsh" | "bash" | "sh" | "dash")
    {
        return Ok(Vec::new());
    }
    write(dir)?;
    let path = |path: PathBuf| path.to_string_lossy().into_owned();
    // The shell gets the variable of the user back as soon as it has read our file.
    let instead = |name: &str, value: String| {
        let own = std::env::var(name).ok().filter(|own| !own.is_empty());
        let own = own.map(|own| (format!("DELTA_{name}"), own));
        own.into_iter().chain([(name.to_owned(), value)]).collect()
    };
    Ok(match &*name {
        "zsh" => instead("ZDOTDIR", path(dir.to_path_buf())),
        "bash" => {
            shell.args = vec!["--rcfile".to_owned(), path(dir.join("bashrc"))];
            Vec::new()
        }
        _ => instead("ENV", path(dir.join("shrc"))),
    })
}

/// Writes the files that are missing or from another version of Delta.
fn write(dir: &Path) -> io::Result<()> {
    for (name, text) in FILES {
        let path = dir.join(name);
        if fs::read(&path).is_ok_and(|old| old == text.as_bytes()) {
            continue;
        }
        fs::create_dir_all(dir)?;
        // Another window may start a shell right now, which must not read half a file.
        let new = dir.join(format!("{name}.{}", std::process::id()));
        fs::write(&new, text)?;
        fs::rename(&new, &path)?;
    }
    Ok(())
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    const ZSH: &str = "%F{cyan}%1~%f → ";
    const BASH: &str = r"\[\e[36m\]\W\[\e[0m\] → ";

    /// The prompt of an interactive shell for a user with these files, or none if the shell is not
    /// installed.
    fn prompt(shell: &str, files: &[(&str, &str)], variables: &[(&str, &str)]) -> Option<String> {
        let home = tempfile::tempdir().unwrap();
        for (name, text) in files {
            fs::write(home.path().join(name), text).unwrap();
        }
        let dir = home.path().join("delta's files");
        let mut shell = Shell {
            program: super::super::platform::programs(shell, Vec::new()).next()?,
            args: Vec::new(),
            is_substitute: false,
        };
        let ours = prepare(&mut shell, &dir).unwrap();
        // Whoever runs the tests can have such variables, too.
        let ours = ours
            .into_iter()
            .filter(|(name, _)| !name.starts_with("DELTA_"));
        // Nothing that was needed for this may stay behind.
        let ask = "printf '<%s|%s|%s>' \"$PS1\" \"${ZDOTDIR-}${ENV-}\" \"$(env | grep -c DELTA_)\"\nexit\n";
        let input = home.path().join("input");
        fs::write(&input, ask).unwrap();
        let output = Command::new(&shell.program)
            .args(&shell.args)
            .arg("-i")
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", home.path())
            .env("LANG", "C.UTF-8")
            .envs(ours)
            .envs(variables.iter().copied())
            .stdin(fs::File::open(&input).unwrap())
            .stderr(Stdio::null())
            .output()
            .unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        let answer = text.rsplit_once('<').unwrap().1.split_once('>').unwrap().0;
        let answer = answer.replace(&*home.path().to_string_lossy(), "~");
        // The arrow of the prompt is no `>`, so the answer ends where it should.
        Some(answer)
    }

    #[test]
    fn plain_prompts_become_an_arrow() {
        // What Arch, Debian and Ubuntu put into the home of a new user.
        let arch = r"PS1='[\u@\h \W]\$ '";
        let debian = r"PS1='${debian_chroot:+($debian_chroot)}\[\033[01;32m\]\u@\h\[\033[00m\]:\[\033[01;34m\]\w\[\033[00m\]\$ '
            PS1='\[\e]0;\u@\h: \w\a\]'$PS1";
        for files in [&[][..], &[(".bashrc", arch)]] {
            if let Some(prompt) = prompt("bash", files, &[]) {
                assert_eq!(prompt, format!("{BASH}||0"));
            }
        }
        if let Some(prompt) = prompt("bash", &[(".bashrc", debian)], &[]) {
            assert_eq!(prompt, format!(r"\[\e]0;\u@\h: \w\a\]{BASH}||0"));
        }
        for files in [&[][..], &[(".zshrc", "alias ll='ls -l'")]] {
            if let Some(prompt) = prompt("zsh", files, &[]) {
                assert_eq!(prompt, format!("{ZSH}||0"));
            }
        }
        for shell in ["sh", "dash"] {
            if let Some(prompt) = prompt(shell, &[], &[]) {
                assert!(prompt.ends_with(" → ||0"), "{shell}: {prompt}");
            }
        }
    }

    #[test]
    fn own_prompts_stay() {
        if let Some(prompt) = prompt("bash", &[(".bashrc", "PS1='mine: '")], &[]) {
            assert_eq!(prompt, "mine: ||0");
        }
        if let Some(prompt) = prompt("zsh", &[(".zshrc", "PROMPT='mine: '")], &[]) {
            assert_eq!(prompt, "mine: ||0");
        }
        // Files of zsh can be somewhere else, which .zshenv says.
        let files = [(".zshenv", "ZDOTDIR=$HOME/."), ("..zshrc", "")];
        if let Some(prompt) = prompt("zsh", &files, &[]) {
            assert_eq!(prompt, format!("{ZSH}|~/.|0"));
        }
        let files = [("mine", "PS1='mine: '")];
        for shell in ["sh", "dash"] {
            let own = [("DELTA_ENV", "$HOME/mine")];
            if let Some(prompt) = prompt(shell, &files, &own) {
                assert_eq!(prompt, "mine: |$HOME/mine|0", "{shell}");
            }
        }
    }

    #[test]
    fn other_shells_are_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let files = dir.path().join("shell");
        let fish = ("/usr/bin/fish", vec![]);
        let with_arguments = ("/bin/bash", vec!["--norc".to_owned()]);
        for (program, args) in [fish, with_arguments] {
            let mut shell = Shell {
                program: program.into(),
                args,
                is_substitute: false,
            };
            let before = shell.clone();
            assert_eq!(prepare(&mut shell, &files).unwrap(), []);
            assert_eq!(shell, before);
        }
        assert!(!files.exists());
    }
}
