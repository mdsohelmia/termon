//! How well a candidate matches what's typed: a prefix first (what a shell
//! would complete), then a fuzzy subsequence (`gco` → `git-checkout`).
//! Smart case: lowercase typing ignores case; any capital makes it exact.

/// A match of typed text against a candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Match {
    /// The candidate starts with the typed text (with the same case when
    /// that matters), so accepting only adds characters.
    pub(crate) prefix: bool,
    /// Higher is better; only comparable between matches of one pattern.
    pub(crate) score: i32,
    /// Which characters of the candidate matched (char indices), to
    /// highlight.
    pub(crate) positions: Vec<usize>,
}

/// Longest candidate scored fuzzily; longer ones match by prefix only.
const MAX_FUZZY: usize = 256;

/// Matches `typed` against `candidate`; `None` if it doesn't match at all.
pub(crate) fn matches(typed: &str, candidate: &str) -> Option<Match> {
    if typed.is_empty() {
        return Some(Match {
            prefix: true,
            score: 0,
            positions: Vec::new(),
        });
    }
    let exact_case = typed.chars().any(char::is_uppercase);
    let same = |a: char, b: char| {
        if exact_case {
            a == b
        } else {
            a.to_lowercase().eq(b.to_lowercase())
        }
    };

    let mut typed_chars = typed.chars();
    let mut candidate_chars = candidate.chars();
    let is_prefix = loop {
        match (typed_chars.next(), candidate_chars.next()) {
            (None, _) => break true,
            (Some(_), None) => break false,
            (Some(a), Some(b)) if same(a, b) => {}
            _ => break false,
        }
    };
    if is_prefix {
        // Exact case first; otherwise ties, sorted by name like shells do.
        return Some(Match {
            prefix: true,
            score: 1000 + i32::from(candidate.starts_with(typed)),
            positions: (0..typed.chars().count()).collect(),
        });
    }
    // One letter matches almost anything fuzzily.
    if candidate.len() > MAX_FUZZY || typed.chars().nth(1).is_none() {
        return None;
    }
    fuzzy(typed, candidate, same).map(|(score, positions)| Match {
        prefix: false,
        score,
        positions,
    })
}

/// A subsequence match starting at a word start: consecutive characters
/// and word starts score more.
fn fuzzy(
    typed: &str,
    candidate: &str,
    same: impl Fn(char, char) -> bool,
) -> Option<(i32, Vec<usize>)> {
    let mut score = 0;
    let mut positions = Vec::new();
    let mut wanted = typed.chars().peekable();
    let mut previous: Option<char> = None;
    let mut run = 0;
    for (i, c) in candidate.chars().enumerate() {
        let Some(&want) = wanted.peek() else { break };
        let word_start =
            previous.is_none_or(|p| matches!(p, '-' | '_' | '.' | '/' | ' ' | ':' | '@'));
        // The first letter typed must start a word: `ro` isn't `production`.
        if same(want, c) && (word_start || score > 0) {
            wanted.next();
            positions.push(i);
            run += 1;
            score += 10 + run * 4 + if word_start { 12 } else { 0 } - (i as i32).min(30) / 3;
        } else {
            run = 0;
        }
        previous = Some(c);
    }
    wanted.peek().is_none().then_some((score, positions))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixes_come_before_fuzzy_matches() {
        let prefix = matches("che", "checkout").unwrap();
        assert!(prefix.prefix);
        let fuzzy = matches("cko", "checkout").unwrap();
        assert!(!fuzzy.prefix);
        assert!(prefix.score > fuzzy.score);
        assert!(matches("xyz", "checkout").is_none());
        assert_eq!(prefix.positions, [0, 1, 2]);
        assert_eq!(
            matches("chpk", "cherry-pick").unwrap().positions,
            [0, 1, 7, 10]
        );
    }

    #[test]
    fn smart_case() {
        assert!(matches("doc", "Documents").unwrap().prefix);
        assert!(matches("Doc", "documents").is_none());
        // The exact-case prefix ranks first.
        assert!(matches("d", "docs").unwrap().score > matches("d", "Docs").unwrap().score);
        // Prefixes of the same case tie (sorted by name later).
        assert_eq!(matches("st", "status"), matches("st", "stash-list"));
    }

    #[test]
    fn word_starts_and_runs_score_higher() {
        let starts = matches("chp", "cherry-pick").unwrap();
        let run = matches("chp", "chapter").unwrap();
        assert!(starts.score > run.score);
        assert!(matches("cp", "accept").is_none());
        // Fuzzy matches start at a word start, and need two letters.
        assert!(matches("ro", "production").is_none());
        assert!(matches("rd", "run-dev").is_some());
        assert!(matches("e", "alert").is_none());
    }
}
