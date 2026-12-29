//! Find and replace inside one buffer.

use std::ops::Range;

use regex::{Regex, RegexBuilder};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Query {
    pub text: String,
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub regex: bool,
}

/// More matches than this are not collected, as in VS Code.
pub const MAX_MATCHES: usize = 20_000;

impl Query {
    /// Compiles the query, or returns `None` for an empty one.
    pub fn compile(&self) -> Option<Result<Regex, String>> {
        if self.text.is_empty() {
            return None;
        }
        let mut pattern = if self.regex {
            self.text.clone()
        } else {
            regex::escape(&self.text)
        };
        if self.whole_word {
            pattern = format!(r"\b(?:{pattern})\b");
        }
        Some(
            RegexBuilder::new(&pattern)
                .case_insensitive(!self.case_sensitive)
                .multi_line(true)
                .build()
                .map_err(|e| match e {
                    regex::Error::Syntax(message) => {
                        let last = message
                            .lines()
                            .last()
                            .unwrap_or("invalid regular expression");
                        last.trim_start_matches("error: ").to_owned()
                    }
                    other => other.to_string(),
                }),
        )
    }

    /// Expands `template` for a match, honouring `$1` only in regex mode.
    pub fn expand(&self, regex: &Regex, matched: &str, template: &str) -> String {
        if !self.regex {
            return template.to_owned();
        }
        let template = template.replace("\\n", "\n").replace("\\t", "\t");
        regex.replace(matched, template.as_str()).into_owned()
    }
}

/// All non-empty matches in `text` as char ranges.
pub fn find_all(regex: &Regex, text: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let (mut byte, mut chars) = (0, 0);
    for m in regex
        .find_iter(text)
        .filter(|m| !m.is_empty())
        .take(MAX_MATCHES)
    {
        chars += text[byte..m.start()].chars().count();
        let len = m.as_str().chars().count();
        out.push(chars..chars + len);
        chars += len;
        byte = m.end();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(query: Query, text: &str) -> Vec<Range<usize>> {
        find_all(&query.compile().unwrap().unwrap(), text)
    }

    #[test]
    fn literal_is_case_insensitive_by_default() {
        let query = Query {
            text: "a.b".into(),
            ..Default::default()
        };
        assert_eq!(run(query, "A.B axb a.b"), vec![0..3, 8..11]);
    }

    #[test]
    fn offsets_are_chars_not_bytes() {
        let query = Query {
            text: "x".into(),
            ..Default::default()
        };
        assert_eq!(run(query, "éx→x"), vec![1..2, 3..4]);
    }

    #[test]
    fn whole_word_and_regex_expansion() {
        let query = Query {
            text: "cat".into(),
            whole_word: true,
            ..Default::default()
        };
        assert_eq!(run(query, "concat cat"), vec![7..10]);
        let query = Query {
            text: r"(\w+)=(\w+)".into(),
            regex: true,
            ..Default::default()
        };
        let regex = query.compile().unwrap().unwrap();
        assert_eq!(query.expand(&regex, "a=b", "$2=$1"), "b=a");
    }

    #[test]
    fn bad_regex_reports_an_error() {
        let query = Query {
            text: "(".into(),
            regex: true,
            ..Default::default()
        };
        assert!(query.compile().unwrap().is_err());
    }
}
