//! Collects the words of a text, for suggestions in languages without a language server.

use std::collections::HashSet;
use std::ops::Range;

use ropey::Rope;

use super::editing::is_word;

/// Chars that are searched on either side of the cursor.
const RADIUS: usize = 100_000;
/// Longer ones are data, not names.
const MAX_LEN: usize = 60;

/// Different words near `skip` that start with `first` in either case. The text in `skip`, which
/// is the word being typed, does not count.
pub fn nearby(rope: &Rope, skip: Range<usize>, first: Option<char>) -> Vec<String> {
    let mut found = Found {
        first: first.map(|c| c.to_ascii_lowercase()),
        seen: HashSet::new(),
        all: Vec::new(),
    };
    let from = skip.start.saturating_sub(RADIUS);
    let to = (skip.end + RADIUS).min(rope.len_chars());
    found.scan(rope, from..skip.start);
    found.scan(rope, skip.end..to);
    found.all
}

struct Found {
    first: Option<char>,
    seen: HashSet<String>,
    all: Vec<String>,
}

impl Found {
    fn scan(&mut self, rope: &Rope, range: Range<usize>) {
        // A word that continues in the next chunk of the rope.
        let mut cut = String::new();
        for chunk in rope.slice(range).chunks() {
            let mut rest = chunk;
            while !rest.is_empty() {
                let end = rest.find(|c| !is_word(c)).unwrap_or(rest.len());
                let (word, tail) = rest.split_at(end);
                if tail.is_empty() {
                    cut.push_str(word);
                    break;
                }
                if cut.is_empty() {
                    self.offer(word);
                } else {
                    cut.push_str(word);
                    self.offer(&cut);
                    cut.clear();
                }
                rest = tail.trim_start_matches(|c| !is_word(c));
            }
        }
        self.offer(&cut);
    }

    fn offer(&mut self, word: &str) {
        let Some(c) = word.chars().next() else { return };
        let wanted = self
            .first
            .is_none_or(|first| c.to_ascii_lowercase() == first);
        if !wanted || c.is_ascii_digit() || word.len() > MAX_LEN || word.len() == c.len_utf8() {
            return;
        }
        if !self.seen.contains(word) {
            self.seen.insert(word.to_owned());
            self.all.push(word.to_owned());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_are_found_once_and_the_typed_one_is_skipped() {
        let rope = Rope::from_str("let value = Vec::new(); value v2 vé 2v v val");
        let end = rope.len_chars();
        let words = nearby(&rope, end - 3..end, Some('v'));
        assert_eq!(words, ["value", "Vec", "v2", "vé"]);
        assert_eq!(
            nearby(&rope, end..end, None),
            ["let", "value", "Vec", "new", "v2", "vé", "val"]
        );
        assert!(nearby(&Rope::new(), 0..0, None).is_empty());
    }

    #[test]
    fn words_across_chunks_stay_whole() {
        // Far longer than one chunk of the rope, with words at every possible border.
        let text: String = (0..3_000).map(|n| format!("name_{n:04} ")).collect();
        let rope = Rope::from_str(&text);
        assert!(rope.chunks().count() > 5);
        let words = nearby(&rope, 0..0, Some('n'));
        assert_eq!(words.len(), 3_000);
        assert!(words.iter().all(|w| w.len() == 9));
    }
}
