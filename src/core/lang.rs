//! Static table of languages: how to detect them and how their comments and quotes work.

use std::path::Path;

#[derive(Debug, PartialEq, Eq)]
pub struct Language {
    /// VS Code language identifier.
    pub id: &'static str,
    pub name: &'static str,
    /// File extensions; the first one is also the token used to look up a grammar.
    pub extensions: &'static [&'static str],
    pub file_names: &'static [&'static str],
    pub line_comment: Option<&'static str>,
    pub block_comment: Option<(&'static str, &'static str)>,
    /// Quote characters besides `"` that auto-close.
    pub quotes: &'static str,
    pub indent_after_colon: bool,
}

const C_BLOCK: Option<(&str, &str)> = Some(("/*", "*/"));
const XML_BLOCK: Option<(&str, &str)> = Some(("<!--", "-->"));

macro_rules! languages {
    ($($id:literal $name:literal [$($ext:literal)*] [$($file:literal)*] $line:expr, $block:expr, $quotes:literal $(, $colon:literal)?;)*) => {
        &[$(Language {
            id: $id,
            name: $name,
            extensions: &[$($ext),*],
            file_names: &[$($file),*],
            line_comment: $line,
            block_comment: $block,
            quotes: $quotes,
            indent_after_colon: false $(|| $colon)?,
        }),*]
    };
}

/// The first entry is the fallback.
pub static LANGUAGES: &[Language] = languages! {
    "plaintext" "Plain Text" ["txt" "log" "text"] ["license" "copying"] None, None, "";
    "bat" "Batch" ["bat" "cmd"] [] Some("REM"), None, "";
    "c" "C" ["c" "h"] [] Some("//"), C_BLOCK, "'";
    "clojure" "Clojure" ["clj" "cljs" "cljc" "edn"] [] Some(";;"), None, "";
    "cpp" "C++" ["cpp" "cc" "cxx" "hpp" "hh" "hxx" "ino"] [] Some("//"), C_BLOCK, "'";
    "csharp" "C#" ["cs" "csx"] [] Some("//"), C_BLOCK, "'";
    "css" "CSS" ["css"] [] None, C_BLOCK, "'";
    "csv" "CSV" ["csv" "tsv"] [] None, None, "";
    "dart" "Dart" ["dart"] [] Some("//"), C_BLOCK, "'";
    "diff" "Diff" ["diff" "patch"] [] None, None, "";
    "dockerfile" "Dockerfile" ["dockerfile"] ["dockerfile" "containerfile"] Some("#"), None, "'";
    "dotenv" "Environment Variables" ["env"] [".env" ".env.local" ".env.example"] Some("#"), None, "'";
    "elixir" "Elixir" ["ex" "exs"] [] Some("#"), None, "'";
    "erlang" "Erlang" ["erl" "hrl"] [] Some("%"), None, "'";
    "fish" "Fish" ["fish"] [] Some("#"), None, "'";
    "fsharp" "F#" ["fs" "fsx" "fsi"] [] Some("//"), Some(("(*", "*)")), "";
    "go" "Go" ["go"] [] Some("//"), C_BLOCK, "'`";
    "graphql" "GraphQL" ["graphql" "gql"] [] Some("#"), None, "";
    "groovy" "Groovy" ["groovy" "gradle"] ["jenkinsfile"] Some("//"), C_BLOCK, "'";
    "haskell" "Haskell" ["hs" "lhs"] [] Some("--"), Some(("{-", "-}")), "";
    "html" "HTML" ["html" "htm" "xhtml"] [] None, XML_BLOCK, "'";
    "ignore" "Ignore" ["gitignore"] [".gitignore" ".dockerignore" ".ignore" ".npmignore"] Some("#"), None, "";
    "ini" "Ini" ["ini" "cfg" "conf" "desktop" "service"] [".gitconfig" ".editorconfig"] Some("#"), None, "'";
    "java" "Java" ["java" "jav"] [] Some("//"), C_BLOCK, "'";
    "javascript" "JavaScript" ["js" "mjs" "cjs"] [] Some("//"), C_BLOCK, "'`";
    "javascriptreact" "JavaScript JSX" ["jsx"] [] Some("//"), C_BLOCK, "'`";
    "json" "JSON" ["json" "webmanifest" "ipynb"] ["composer.lock"] None, None, "";
    "jsonc" "JSON with Comments" ["jsonc" "code-workspace"] ["settings.json" "tsconfig.json" "jsconfig.json" ".eslintrc.json"] Some("//"), C_BLOCK, "";
    "julia" "Julia" ["jl"] [] Some("#"), None, "'";
    "kotlin" "Kotlin" ["kt" "kts"] [] Some("//"), C_BLOCK, "'";
    "latex" "LaTeX" ["tex" "ltx" "sty"] [] Some("%"), None, "";
    "less" "Less" ["less"] [] Some("//"), C_BLOCK, "'";
    "lua" "Lua" ["lua"] [] Some("--"), Some(("--[[", "]]")), "'";
    "makefile" "Makefile" ["mk" "mak" "makefile"] ["makefile" "gnumakefile"] Some("#"), None, "'";
    "markdown" "Markdown" ["md" "markdown" "mdx"] [] None, XML_BLOCK, "`";
    "nix" "Nix" ["nix"] [] Some("#"), C_BLOCK, "";
    "objective-c" "Objective-C" ["m"] [] Some("//"), C_BLOCK, "'";
    "ocaml" "OCaml" ["ml" "mli"] [] None, Some(("(*", "*)")), "";
    "perl" "Perl" ["pl" "pm"] [] Some("#"), None, "'";
    "php" "PHP" ["php"] [] Some("//"), C_BLOCK, "'";
    "powershell" "PowerShell" ["ps1" "psm1"] [] Some("#"), Some(("<#", "#>")), "'";
    "properties" "Properties" ["properties"] [] Some("#"), None, "";
    "proto" "Protocol Buffers" ["proto"] [] Some("//"), C_BLOCK, "'";
    "python" "Python" ["py" "pyi" "pyw"] ["sconstruct"] Some("#"), None, "'", true;
    "r" "R" ["r"] [] Some("#"), None, "'";
    "ruby" "Ruby" ["rb" "rake" "gemspec"] ["gemfile" "rakefile"] Some("#"), None, "'`";
    "rust" "Rust" ["rs"] [] Some("//"), C_BLOCK, "";
    "scala" "Scala" ["scala" "sbt"] [] Some("//"), C_BLOCK, "'";
    "scss" "SCSS" ["scss" "sass"] [] Some("//"), C_BLOCK, "'";
    "shellscript" "Shell Script" ["sh" "bash" "zsh" "ksh"] [".bashrc" ".zshrc" ".profile" ".bash_profile" "pkgbuild"] Some("#"), None, "'`";
    "sql" "SQL" ["sql"] [] Some("--"), C_BLOCK, "'";
    "svelte" "Svelte" ["svelte"] [] None, XML_BLOCK, "'`";
    "swift" "Swift" ["swift"] [] Some("//"), C_BLOCK, "";
    "terraform" "Terraform" ["tf" "tfvars" "hcl"] [] Some("#"), C_BLOCK, "";
    "toml" "TOML" ["toml"] ["cargo.lock" "poetry.lock"] Some("#"), None, "'";
    "typescript" "TypeScript" ["ts" "mts" "cts"] [] Some("//"), C_BLOCK, "'`";
    "typescriptreact" "TypeScript JSX" ["tsx"] [] Some("//"), C_BLOCK, "'`";
    "vim" "Vim Script" ["vim"] [".vimrc"] Some("\""), None, "";
    "vue" "Vue" ["vue"] [] None, XML_BLOCK, "'`";
    "xml" "XML" ["xml" "svg" "xsd" "xsl" "plist" "csproj" "ui"] [] None, XML_BLOCK, "'";
    "yaml" "YAML" ["yml" "yaml"] [".clang-format"] Some("#"), None, "'";
    "zig" "Zig" ["zig"] [] Some("//"), None, "'";
};

/// Looks up a language by id, falling back to plain text.
pub fn by_id(id: &str) -> &'static Language {
    LANGUAGES
        .iter()
        .find(|l| l.id == id)
        .unwrap_or(&LANGUAGES[0])
}

/// Picks a language from the file name, then from a `#!` line.
pub fn detect(path: Option<&Path>, first_line: &str) -> &'static Language {
    let name = path
        .and_then(Path::file_name)
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if let Some(lang) = LANGUAGES
        .iter()
        .find(|l| l.file_names.contains(&name.as_str()))
    {
        return lang;
    }
    if let Some((stem, ext)) = name.rsplit_once('.') {
        if let Some(lang) = LANGUAGES.iter().find(|l| l.extensions.contains(&ext)) {
            return lang;
        }
        if stem == "dockerfile" || name.starts_with(".env.") {
            return by_id(if stem == "dockerfile" {
                "dockerfile"
            } else {
                "dotenv"
            });
        }
    }
    if let Some(shebang) = first_line.strip_prefix("#!") {
        let id = [
            ("python", "python"),
            ("node", "javascript"),
            ("ruby", "ruby"),
            ("perl", "perl"),
            ("fish", "fish"),
            ("lua", "lua"),
            ("sh", "shellscript"),
        ]
        .into_iter()
        .find(|(needle, _)| shebang.contains(needle));
        if let Some((_, id)) = id {
            return by_id(id);
        }
    }
    &LANGUAGES[0]
}

/// Words to suggest where no language server knows better.
pub fn keywords(lang: &str) -> impl Iterator<Item = &'static str> {
    let list = match lang {
        "rust" => {
            "as async await break const continue crate dyn else enum extern false fn for if impl in \
             let loop match mod move mut pub ref return self static struct super trait true type \
             unsafe use where while String Vec Option Result Some None println format Default Debug \
             Clone derive"
        }
        "python" => {
            "and as assert async await break class continue def del elif else except False finally \
             for from global if import in is lambda None nonlocal not or pass raise return True try \
             while with yield print range len self"
        }
        "javascript" | "javascriptreact" | "typescript" | "typescriptreact" | "vue" | "svelte" => {
            "async await break case catch class const continue debugger default delete do else enum \
             export extends false finally for from function if implements import in instanceof \
             interface let new null of return static super switch this throw true try type typeof \
             undefined var void while yield console document window Promise string number boolean"
        }
        "go" => {
            "break case chan const continue default defer else fallthrough for func go goto if \
             import interface map package range return select struct switch type var nil true false \
             string int error make append len"
        }
        "c" | "cpp" | "objective-c" => {
            "auto bool break case char class const constexpr continue default delete do double else \
             enum extern false float for goto if include inline int long namespace new nullptr \
             private protected public return short signed sizeof static struct switch template this \
             true typedef typename union unsigned using virtual void volatile while"
        }
        "java" | "kotlin" | "csharp" | "scala" | "dart" | "swift" | "php" => {
            "abstract boolean break case catch class continue default do else enum extends false \
             final finally for if implements import int interface new null package private protected \
             public return static string super switch this throw throws true try void while"
        }
        "shellscript" | "fish" => {
            "case do done elif else esac exit export fi for function if in local read return set \
             shift source then unset until while echo"
        }
        _ => "",
    };
    list.split_whitespace()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_by_name_extension_and_shebang() {
        let id = |p: &str, l: &str| detect(Some(Path::new(p)), l).id;
        assert_eq!(id("src/main.rs", ""), "rust");
        assert_eq!(id("Makefile", ""), "makefile");
        assert_eq!(id("Cargo.lock", ""), "toml");
        assert_eq!(id("run", "#!/usr/bin/env python3"), "python");
        assert_eq!(id("run", "#!/bin/bash"), "shellscript");
        assert_eq!(id("notes", ""), "plaintext");
        assert_eq!(id(".env.production", ""), "dotenv");
    }

    #[test]
    fn ids_are_unique() {
        let mut ids: Vec<_> = LANGUAGES.iter().map(|l| l.id).collect();
        ids.sort_unstable();
        let before = ids.len();
        ids.dedup();
        assert_eq!(ids.len(), before);
    }
}
