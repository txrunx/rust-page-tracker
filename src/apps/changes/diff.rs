//! Compares two versions of a page line by line.

use similar::{ChangeTag, TextDiff};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Same,
    Added,
    Removed,
}

pub struct Diff {
    /// Changed lines with a few unchanged ones around them, one group per place.
    pub groups: Vec<Vec<(Kind, String)>>,
    pub added: u32,
    pub removed: u32,
}

impl Diff {
    pub fn added_lines(&self) -> impl Iterator<Item = &str> {
        self.groups.iter().flatten().filter(|(kind, _)| *kind == Kind::Added).map(|(_, text)| text.as_str())
    }
}

pub fn compare(old: &str, new: &str) -> Diff {
    // Past the time limit the result is still correct, just less tidy.
    let diff = TextDiff::configure().timeout(Duration::from_secs(1)).diff_lines(old, new);
    let (mut added, mut removed) = (0, 0);
    let groups = diff
        .grouped_ops(2)
        .iter()
        .map(|ops| {
            let lines = ops.iter().flat_map(|op| diff.iter_changes(op));
            lines
                .map(|change| {
                    let kind = match change.tag() {
                        ChangeTag::Equal => Kind::Same,
                        ChangeTag::Insert => Kind::Added,
                        ChangeTag::Delete => Kind::Removed,
                    };
                    added += u32::from(kind == Kind::Added);
                    removed += u32::from(kind == Kind::Removed);
                    (kind, change.value().trim_end().to_owned())
                })
                .collect()
        })
        .collect();
    Diff { groups, added, removed }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changed_lines_are_counted_and_shown_in_context() {
        let diff = compare("a\nb\nc\nd\ne\nprice 10\n", "a\nb\nc\nd\ne\nprice 12\nsold out\n");
        assert_eq!((diff.added, diff.removed, diff.groups.len()), (2, 1, 1));
        assert_eq!(diff.groups[0][0], (Kind::Same, "d".into()));
        assert_eq!(diff.added_lines().collect::<Vec<_>>(), ["price 12", "sold out"]);
    }
}
