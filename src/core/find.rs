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

    /// Turns a replacement that is written like in VS Code into one for [`Captures::expand`]. Only
    /// regex mode knows `$1`, `$&`, `\\n` and the like.
    pub fn template(&self, regex: &Regex, replacement: &str) -> String {
        if !self.regex {
            return replacement.replace('$', "$$");
        }
        let is_group = |name: &str| match name.parse::<usize>() {
            Ok(number) => number < regex.captures_len(),
            Err(_) => regex.capture_names().flatten().any(|n| n == name),
        };
        let mut out = String::with_capacity(replacement.len() + 8);
        let mut rest = replacement;
        while let Some(at) = rest.find(['$', '\\']) {
            out.push_str(&rest[..at]);
            let special = &rest[at..];
            // A group name ends where its number does: "$1Id" is group 1 and then "Id". The crate
            // would look for a group called "1Id", find none and leave the place empty.
            let digits = special[1..].bytes().take(2).take_while(u8::is_ascii_digit);
            let number = (1..=digits.count())
                .rev()
                .map(|n| &special[1..=n])
                .find(|n| is_group(n));
            let name = special
                .strip_prefix("${")
                .and_then(|s| Some(s.split_once('}')?.0))
                .filter(|name| is_group(name));
            let length = if let Some(number) = number.filter(|_| special.starts_with('$')) {
                out.extend(["${", number, "}"]);
                1 + number.len()
            } else if let Some(name) = name {
                out.extend(["${", name, "}"]);
                3 + name.len()
            } else {
                let (text, length) = match special.as_bytes() {
                    [b'$', b'&', ..] => ("${0}", 2),
                    [b'$', b'$', ..] => ("$$", 2),
                    [b'$', ..] => ("$$", 1),
                    [_, b'n', ..] => ("\n", 2),
                    [_, b't', ..] => ("\t", 2),
                    [_, b'\\', ..] => ("\\", 2),
                    _ => ("\\", 1),
                };
                out.push_str(text);
                length
            };
            rest = &special[length..];
        }
        out + rest
    }
}

/// What takes the place of some of the matches in `text`, counted like those of [`find_all`].
pub fn replacements(regex: &Regex, text: &str, which: Range<usize>, template: &str) -> Vec<String> {
    let found = regex.captures_iter(text);
    found
        .filter(|c| !c.get_match().is_empty())
        .skip(which.start)
        .take(which.len())
        .map(|c| {
            let mut out = String::new();
            c.expand(template, &mut out);
            out
        })
        .collect()
}

/// The non-empty matches in `text` as char ranges, up to [`MAX_MATCHES`].
pub fn find_all(regex: &Regex, text: &str) -> Vec<Range<usize>> {
    find_up_to(regex, text, MAX_MATCHES)
}

pub fn find_up_to(regex: &Regex, text: &str, most: usize) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let (mut byte, mut chars) = (0, 0);
    for m in regex.find_iter(text).filter(|m| !m.is_empty()).take(most) {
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
        assert_eq!(replaced(&query, "a=b", "$2=$1"), ["b=a"]);
    }

    fn replaced(query: &Query, text: &str, replacement: &str) -> Vec<String> {
        let regex = query.compile().unwrap().unwrap();
        let template = query.template(&regex, replacement);
        replacements(&regex, text, 0..MAX_MATCHES, &template)
    }

    #[test]
    fn replacements_are_written_like_in_vs_code() {
        let mut query = Query {
            text: r"(\w+)_(?<what>id)".into(),
            regex: true,
            ..Default::default()
        };
        for (replacement, result) in [
            ("$1Id", "userId"),
            ("$1_$2x", "user_idx"),
            ("${1}Id", "userId"),
            ("${what}", "id"),
            ("[$&] [$0]", "[user_id] [user_id]"),
            ("$12", "user2"),
            ("$7 $x ${no} $", "$7 $x ${no} $"),
            ("$$1", "$1"),
            (r"$1\n\t\\n\w\", "user\n\t\\n\\w\\"),
            ("é$1é", "éuseré"),
        ] {
            assert_eq!(
                replaced(&query, "user_id", replacement),
                [result],
                "{replacement}"
            );
        }
        query.regex = false;
        query.text = "a".into();
        assert_eq!(replaced(&query, "a", r"$1$&\n"), [r"$1$&\n"]);
    }

    #[test]
    fn replacing_sees_the_text_around_a_match() {
        let query = Query {
            text: r"\B(c)at".into(),
            regex: true,
            ..Default::default()
        };
        assert_eq!(
            replaced(&query, "cat concat bobcat", "$1ut"),
            ["cut", "cut"]
        );
        let regex = query.compile().unwrap().unwrap();
        assert_eq!(replacements(&regex, "xcat ycat", 1..2, "${1}"), ["c"]);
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

    #[test]
    fn replacing_is_not_limited_to_what_is_shown() {
        let regex = Regex::new("a").unwrap();
        let text = "a".repeat(MAX_MATCHES + 5);
        assert_eq!(find_all(&regex, &text).len(), MAX_MATCHES);
        assert_eq!(find_up_to(&regex, &text, usize::MAX).len(), MAX_MATCHES + 5);
        let all = replacements(&regex, &text, 0..usize::MAX, "b");
        assert_eq!(all.len(), MAX_MATCHES + 5);
    }
}
