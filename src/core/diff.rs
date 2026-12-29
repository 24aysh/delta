//! Line diffs, for the gutter change bars and the side-by-side diff editor.

use std::time::{Duration, Instant};

use similar::{Algorithm, DiffOp, capture_diff_slices_deadline};

/// After this, the rest of two very different texts is taken as one change.
const PATIENCE: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeKind {
    Added,
    Modified,
    /// Lines were removed just above `start`.
    Deleted,
}

/// A changed region of the new text, as a half-open line range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Change {
    pub kind: ChangeKind,
    pub start: usize,
    pub end: usize,
}

fn lines(text: &str) -> Vec<&str> {
    text.split('\n').map(|l| l.trim_end_matches('\r')).collect()
}

/// Compares line by line. This can take long, so it belongs on a worker thread.
fn compare(old: &str, new: &str) -> Vec<DiffOp> {
    let deadline = Instant::now().checked_add(PATIENCE);
    capture_diff_slices_deadline(Algorithm::Myers, &lines(old), &lines(new), deadline)
}

pub fn changes(old: &str, new: &str) -> Vec<Change> {
    compare(old, new)
        .into_iter()
        .filter_map(|op| {
            let new = op.new_range();
            let kind = match op {
                DiffOp::Equal { .. } => return None,
                DiffOp::Insert { .. } => ChangeKind::Added,
                DiffOp::Delete { .. } => ChangeKind::Deleted,
                DiffOp::Replace { .. } => ChangeKind::Modified,
            };
            Some(Change {
                kind,
                start: new.start,
                end: new.end,
            })
        })
        .collect()
}

/// One row of a side-by-side view: line numbers into the old and new text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    pub old: Option<usize>,
    pub new: Option<usize>,
    pub changed: bool,
}

pub fn side_by_side(old: &str, new: &str) -> Vec<Row> {
    let mut rows = Vec::new();
    for op in compare(old, new) {
        let (o, n) = (op.old_range(), op.new_range());
        let changed = !matches!(op, DiffOp::Equal { .. });
        for i in 0..o.len().max(n.len()) {
            rows.push(Row {
                old: (i < o.len()).then(|| o.start + i),
                new: (i < n.len()).then(|| n.start + i),
                changed,
            });
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_changes() {
        let change = |kind, start, end| Change { kind, start, end };
        assert_eq!(changes("a\nb\nc", "a\nb\nc"), vec![]);
        assert_eq!(
            changes("a\nc", "a\nb\nc"),
            vec![change(ChangeKind::Added, 1, 2)]
        );
        assert_eq!(
            changes("a\nb\nc", "a\nX\nc"),
            vec![change(ChangeKind::Modified, 1, 2)]
        );
        assert_eq!(
            changes("a\nb\nc", "a\nc"),
            vec![change(ChangeKind::Deleted, 1, 1)]
        );
    }

    #[test]
    fn side_by_side_aligns_lines() {
        let rows = side_by_side("a\nb\nc", "a\nB\nB2\nc");
        assert_eq!(rows.len(), 4);
        assert_eq!(
            (rows[1].old, rows[1].new, rows[1].changed),
            (Some(1), Some(1), true)
        );
        assert_eq!((rows[2].old, rows[2].new), (None, Some(2)));
        assert_eq!(
            (rows[3].old, rows[3].new, rows[3].changed),
            (Some(2), Some(3), false)
        );
    }
}
