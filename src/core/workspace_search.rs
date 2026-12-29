//! Search and replace across all files of a folder.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use anyhow::{Context as _, Result};
use ignore::overrides::OverrideBuilder;
use ignore::{WalkBuilder, WalkState};
use regex::Regex;

use super::files::{self, Contents};
use super::find::Query;
use super::platform;

pub const MAX_RESULTS: usize = 20_000;
const MAX_FILE: u64 = 10 * 1024 * 1024;
const PREVIEW_CHARS: usize = 250;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub line: usize,
    /// Char range of the match within the line.
    pub columns: Range<usize>,
    /// The line, shortened around the match.
    pub preview: String,
    /// Char range of the match within `preview`.
    pub highlight: Range<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileHits {
    pub path: PathBuf,
    pub hits: Vec<Hit>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Request {
    pub query: Query,
    /// Comma separated globs, as in VS Code's "files to include" and "files to exclude".
    pub include: String,
    pub exclude: String,
}

/// Searches one text line by line.
pub fn search_text(regex: &Regex, text: &str) -> Vec<Hit> {
    let mut hits = Vec::new();
    for (line, content) in text.lines().enumerate() {
        // Counted on from match to match: a file can be a single line with thousands of them.
        let (mut byte, mut chars) = (0, 0);
        let mut indent = None;
        for m in regex.find_iter(content).filter(|m| !m.is_empty()) {
            let start = chars + content[byte..m.start()].chars().count();
            let len = m.as_str().chars().count();
            (byte, chars) = (m.end(), start + len);
            let trimmed = *indent
                .get_or_insert_with(|| content.chars().take_while(|c| c.is_whitespace()).count());
            // Start at the text, but keep the match visible in long lines.
            let from = if start > trimmed + 60 {
                start - 30
            } else {
                trimmed.min(start)
            };
            let before = content[..m.start()].char_indices().rev();
            let first = before
                .take(start - from)
                .last()
                .map_or(m.start(), |(i, _)| i);
            let mut preview: String = content[first..].chars().take(PREVIEW_CHARS).collect();
            let mut offset = start - from;
            if from > trimmed {
                preview.insert(0, '…');
                offset += 1;
            }
            let shown = preview.chars().count();
            hits.push(Hit {
                line,
                columns: start..start + len,
                highlight: offset.min(shown)..(offset + len).min(shown),
                preview,
            });
            if hits.len() > MAX_RESULTS {
                break;
            }
        }
        if hits.len() > MAX_RESULTS {
            break;
        }
    }
    hits
}

/// Runs a search, calling `found` from worker threads. Returns whether the limit was hit.
pub fn search(
    root: &Path,
    request: &Request,
    cancel: &Arc<AtomicBool>,
    found: impl Fn(FileHits) + Sync,
) -> Result<bool> {
    let Some(regex) = request.query.compile() else {
        return Ok(false);
    };
    let regex = regex.map_err(|e| anyhow::anyhow!("invalid regular expression: {e}"))?;
    let mut overrides = OverrideBuilder::new(root);
    let globs = |list: &str| -> Vec<String> {
        list.split(',')
            .map(str::trim)
            .filter(|g| !g.is_empty())
            .map(platform::slashed)
            .map(|g| g.trim_start_matches("./").trim_end_matches('/').to_owned())
            .collect()
    };
    for (list, prefix) in [(&request.include, ""), (&request.exclude, "!")] {
        for glob in globs(list) {
            for pattern in [format!("{prefix}{glob}"), format!("{prefix}{glob}/**")] {
                overrides
                    .add(&pattern)
                    .with_context(|| format!("invalid pattern {glob}"))?;
            }
        }
    }
    let count = AtomicUsize::new(0);
    WalkBuilder::new(root)
        .hidden(false)
        .overrides(overrides.build().context("invalid pattern")?)
        .filter_entry(|e| e.file_name() != ".git")
        .max_filesize(Some(MAX_FILE))
        .build_parallel()
        .run(|| {
            Box::new(|entry| {
                if cancel.load(Ordering::Relaxed) || count.load(Ordering::Relaxed) >= MAX_RESULTS {
                    return WalkState::Quit;
                }
                let Ok(entry) = entry else {
                    return WalkState::Continue;
                };
                if !entry.file_type().is_some_and(|t| t.is_file()) {
                    return WalkState::Continue;
                }
                if let Ok((Contents::Text(text), _)) = files::read(entry.path()) {
                    let hits = search_text(&regex, &text);
                    if !hits.is_empty() && !cancel.load(Ordering::Relaxed) {
                        count.fetch_add(hits.len(), Ordering::Relaxed);
                        let path = entry.into_path();
                        found(FileHits { path, hits });
                    }
                }
                WalkState::Continue
            })
        });
    Ok(count.load(Ordering::Relaxed) >= MAX_RESULTS)
}

/// Replaces every match in `text`, line by line like [`search_text`]. Returns the number replaced.
pub fn replace_text(
    query: &Query,
    regex: &Regex,
    text: &str,
    replacement: &str,
) -> (String, usize) {
    let mut out = String::with_capacity(text.len());
    let mut count = 0;
    let template = query.template(regex, replacement);
    for line in text.split_inclusive('\n') {
        let body = line.trim_end_matches(['\n', '\r']);
        let mut last = 0;
        for captures in regex.captures_iter(body) {
            let m = captures.get_match();
            if m.is_empty() {
                continue;
            }
            out.push_str(&body[last..m.start()]);
            captures.expand(&template, &mut out);
            last = m.end();
            count += 1;
        }
        out.push_str(&line[last..]);
    }
    (out, count)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Mutex;

    use super::*;

    fn request(text: &str) -> Request {
        Request {
            query: Query {
                text: text.into(),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn run(root: &Path, request: &Request) -> Vec<String> {
        let out = Mutex::new(Vec::new());
        search(root, request, &Arc::default(), |f| {
            let name = f.path.strip_prefix(root).unwrap().to_string_lossy();
            let name = platform::slashed(&name);
            out.lock().unwrap().push(format!("{name}:{}", f.hits.len()));
        })
        .unwrap();
        let mut out = out.into_inner().unwrap();
        out.sort();
        out
    }

    #[test]
    fn respects_globs_and_gitignore() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        fs::create_dir_all(root.join("src"))?;
        fs::create_dir_all(root.join(".git"))?;
        fs::write(root.join(".gitignore"), "ignored.txt\n")?;
        fs::write(root.join("ignored.txt"), "needle")?;
        fs::write(root.join("a.txt"), "Needle needle\nx")?;
        fs::write(root.join("src/b.rs"), "needle")?;
        assert_eq!(run(root, &request("needle")), ["a.txt:2", "src/b.rs:1"]);
        let include = Request {
            include: "*.rs".into(),
            ..request("needle")
        };
        assert_eq!(run(root, &include), ["src/b.rs:1"]);
        let exclude = Request {
            exclude: "src".into(),
            ..request("needle")
        };
        assert_eq!(run(root, &exclude), ["a.txt:2"]);
        Ok(())
    }

    #[test]
    fn previews_keep_far_matches_visible() {
        let regex = Regex::new("needle").unwrap();
        let line = format!("    {}needle tail", "x".repeat(500));
        let hit = &search_text(&regex, &line)[0];
        let shown: String = hit
            .preview
            .chars()
            .skip(hit.highlight.start)
            .take(hit.highlight.len())
            .collect();
        assert_eq!(shown, "needle");
        assert_eq!(hit.columns, 504..510);
    }

    #[test]
    fn replace_keeps_line_endings() {
        let query = Query {
            text: "a".into(),
            ..Default::default()
        };
        let regex = query.compile().unwrap().unwrap();
        let (text, n) = replace_text(&query, &regex, "a b\r\na\n", "$1");
        assert_eq!((text.as_str(), n), ("$1 b\r\n$1\n", 2));

        let query = Query {
            text: r"(\w+)_id".into(),
            regex: true,
            ..Default::default()
        };
        let regex = query.compile().unwrap().unwrap();
        let (text, n) = replace_text(&query, &regex, "let user_id = order_id;\n", "$1Id");
        assert_eq!((text.as_str(), n), ("let userId = orderId;\n", 2));
    }

    #[test]
    fn matches_in_one_long_line_are_counted_on() {
        let regex = Regex::new("é+x").unwrap();
        let text = "  ääx éx ".to_owned() + &"ä".repeat(100) + "ééx" + &"ä".repeat(400);
        let hits = search_text(&regex, &text);
        let columns: Vec<_> = hits.iter().map(|h| h.columns.clone()).collect();
        assert_eq!(columns, [6..8, 109..112]);
        for hit in &hits {
            let shown = hit.preview.chars().skip(hit.highlight.start);
            let shown: String = shown.take(hit.highlight.len()).collect();
            assert!(regex.is_match(&shown), "{shown}");
        }
        assert!(hits[0].preview.starts_with("ääx") && hits[1].preview.starts_with('…'));
        let many = search_text(&Regex::new("a").unwrap(), &"a".repeat(400_000));
        assert_eq!(many.len(), MAX_RESULTS + 1);
    }
}
