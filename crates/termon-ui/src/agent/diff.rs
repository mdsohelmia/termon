//! The diff shown on a write's approval card.

use similar::{ChangeTag, TextDiff};

/// Lines past this are summarized, to keep a card readable.
const MAX_LINES: usize = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Context,
    Added,
    Removed,
    /// A hunk header or a note.
    Meta,
}

#[cfg(test)]
thread_local! {
    static COMPUTED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Diffs worked out on this thread, for tests.
#[cfg(test)]
pub(crate) fn computed() -> usize {
    COMPUTED.with(std::cell::Cell::get)
}

/// The change from `before` (`None`: a new file) to `after`, with three
/// lines of context around each change.
pub(crate) fn lines(before: Option<&str>, after: &str) -> Vec<(Kind, String)> {
    #[cfg(test)]
    COMPUTED.with(|count| count.set(count.get() + 1));
    let before = before.unwrap_or("");
    let diff = TextDiff::from_lines(before, after);
    let mut out = Vec::new();
    for group in diff.grouped_ops(3) {
        let (Some(first), Some(last)) = (group.first(), group.last()) else {
            continue;
        };
        let (old, new) = (first.old_range().start, first.new_range().start);
        let (old_end, new_end) = (last.old_range().end, last.new_range().end);
        out.push((
            Kind::Meta,
            format!(
                "@@ -{},{} +{},{} @@",
                old + 1,
                old_end - old,
                new + 1,
                new_end - new
            ),
        ));
        for op in &group {
            for change in diff.iter_changes(op) {
                let kind = match change.tag() {
                    ChangeTag::Equal => Kind::Context,
                    ChangeTag::Insert => Kind::Added,
                    ChangeTag::Delete => Kind::Removed,
                };
                let text = change.value().trim_end_matches(['\n', '\r']).to_owned();
                out.push((kind, text));
            }
        }
    }
    if out.len() > MAX_LINES {
        let more = out.len() - MAX_LINES;
        out.truncate(MAX_LINES);
        out.push((Kind::Meta, format!("… {more} more lines")));
    }
    if out.is_empty() {
        out.push((Kind::Meta, "No changes.".to_owned()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_come_with_context_and_a_header() {
        let before = "a\nb\nc\nd\ne\nf\ng\nh\n";
        let after = "a\nb\nc\nd\nE\nf\ng\nh\n";
        let lines = lines(Some(before), after);
        assert_eq!(lines[0], (Kind::Meta, "@@ -2,7 +2,7 @@".into()));
        assert!(lines.contains(&(Kind::Removed, "e".into())));
        assert!(lines.contains(&(Kind::Added, "E".into())));
        assert_eq!(lines.iter().filter(|(k, _)| *k == Kind::Context).count(), 6);
    }

    #[test]
    fn a_new_file_is_all_additions_and_no_change_says_so() {
        let new = lines(None, "one\ntwo\n");
        assert_eq!(
            new[1..],
            [(Kind::Added, "one".into()), (Kind::Added, "two".into())]
        );
        assert_eq!(
            lines(Some("x\n"), "x\n"),
            [(Kind::Meta, "No changes.".into())]
        );
    }
}
