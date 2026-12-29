//! Subsequence matching used by quick open, the command palette and suggestions.

/// A successful match: higher scores are better; `positions` are char indices.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Match {
    pub score: i32,
    pub positions: Vec<usize>,
}

fn is_separator(c: char) -> bool {
    matches!(c, '/' | '\\' | '_' | '-' | '.' | ' ' | ':')
}

/// Matches `query` as a case-insensitive subsequence of `text`.
pub fn fuzzy(query: &str, text: &str) -> Option<Match> {
    let query: Vec<char> = query
        .chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect();
    if query.is_empty() {
        return Some(Match {
            score: 0,
            positions: Vec::new(),
        });
    }
    // Reject most candidates without allocating.
    let mut wanted = query.iter();
    let mut next = wanted.next();
    for c in text.chars().flat_map(char::to_lowercase) {
        if next == Some(&c) {
            next = wanted.next();
        }
    }
    if next.is_some() {
        return None;
    }
    let chars: Vec<char> = text.chars().collect();
    let lower: Vec<char> = chars
        .iter()
        .map(|c| c.to_lowercase().next().unwrap_or(*c))
        .collect();

    // A contiguous hit always beats a scattered one, so look for that first.
    let contiguous = (0..lower.len().saturating_sub(query.len() - 1))
        .filter(|&i| lower[i..i + query.len()] == query[..])
        .map(|i| {
            let mut score = 100 + 10 * query.len() as i32;
            if i == 0 {
                score += 60;
            } else if is_separator(chars[i - 1])
                || (chars[i].is_uppercase() && chars[i - 1].is_lowercase())
            {
                score += 40;
            }
            (score, i)
        })
        .max_by_key(|&(score, i)| (score, std::cmp::Reverse(i)));
    if let Some((score, i)) = contiguous {
        return Some(Match {
            score: score - (chars.len() as i32 - query.len() as i32).min(60),
            positions: (i..i + query.len()).collect(),
        });
    }

    let mut positions = Vec::with_capacity(query.len());
    let mut score = 0;
    let mut next = 0;
    for &q in &query {
        let rest = next..lower.len();
        let boundary = rest
            .clone()
            .find(|&i| lower[i] == q && (i == 0 || is_separator(chars[i - 1])));
        let first = rest.clone().find(|&i| lower[i] == q)?;
        // Prefer a word start when the remaining query can still be matched after it.
        let pick = match boundary {
            Some(b)
                if b != first && is_subsequence(&query[positions.len() + 1..], &lower[b + 1..]) =>
            {
                b
            }
            _ => first,
        };
        if positions.last().is_some_and(|&p| p + 1 == pick) {
            score += 8;
        }
        if pick == 0 || is_separator(chars[pick - 1]) {
            score += 10;
        } else if chars[pick].is_uppercase() {
            score += 6;
        }
        score -= (pick - next).min(5) as i32;
        positions.push(pick);
        next = pick + 1;
    }
    Some(Match { score, positions })
}

fn is_subsequence(needle: &[char], hay: &[char]) -> bool {
    let mut it = hay.iter();
    needle.iter().all(|n| it.any(|h| h == n))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_subsequences_only() {
        assert!(fuzzy("mrs", "src/main.rs").is_some());
        assert!(fuzzy("xyz", "src/main.rs").is_none());
        assert!(fuzzy("", "anything").is_some());
    }

    #[test]
    fn prefers_prefix_and_word_starts() {
        let prefix = fuzzy("main", "main.rs").unwrap().score;
        let middle = fuzzy("main", "domain.rs").unwrap().score;
        assert!(prefix > middle);
        assert_eq!(
            fuzzy("tt", "Terminal: Toggle").unwrap().positions,
            vec![0, 10]
        );
    }

    #[test]
    fn query_longer_than_text_does_not_panic() {
        assert!(fuzzy("abcdef", "ab").is_none());
    }
}
