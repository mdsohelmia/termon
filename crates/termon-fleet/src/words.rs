//! Just enough shell reading to apply the checks: one tokenizer that knows
//! single quotes, double quotes, backslashes and `$'…'`, plus the helpers both
//! checks share (command names, paths). Nothing is expanded or run.

/// Unquoted characters that end a word and stand on their own.
const OPS: &str = "|&;<>()\n\r";

/// Redirections that write nothing, allowed as whole words.
const QUIET: [&str; 2] = ["2>/dev/null", "2>&1"];

/// One word as the command would receive it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Word {
    /// Quotes removed, backslash escapes applied, `$'…'` decoded.
    pub text: String,
    /// The shell would expand part of it: an unquoted `$`, `{` or `}`, a `$`
    /// inside double quotes, or `$'…'` / `$"…"`.
    pub expands: bool,
    /// Has an unquoted `*`, `?` or `[`.
    pub glob: bool,
    /// Written so that its text hides: `$'…'`, `$"…"`, a backslash escape
    /// outside single quotes, or an unquoted `{` together with a `,`.
    pub obfuscated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Token {
    Word(Word),
    /// An unquoted `| & ; < > ( )`, a newline, or a `#` starting a comment.
    Op(char),
    /// `2>/dev/null` or `2>&1` as a whole word.
    Quiet,
}

/// The tokens of `text`, or `None` if a quote is left open.
pub(crate) fn tokenize(text: &str) -> Option<Vec<Token>> {
    let chars: Vec<char> = text.chars().collect();
    let mut tokens = Vec::new();
    let mut word: Option<Builder> = None;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if word.is_none() {
            if let Some(len) = quiet_at(&chars[i..]) {
                tokens.push(Token::Quiet);
                i += len;
                continue;
            }
            if c == '#' {
                tokens.push(Token::Op('#'));
                i += 1;
                continue;
            }
        }
        match c {
            '\n' | '\r' => {
                flush(&mut word, &mut tokens);
                tokens.push(Token::Op('\n'));
                i += 1;
            }
            // Bash splits words at spaces and tabs only.
            ' ' | '\t' => {
                flush(&mut word, &mut tokens);
                i += 1;
            }
            c if OPS.contains(c) => {
                flush(&mut word, &mut tokens);
                tokens.push(Token::Op(c));
                i += 1;
            }
            // A line continuation joins words: `re\<newline>boot` is `reboot`.
            '\\' if next == Some('\n') => i += 2,
            '\\' => {
                let w = word.get_or_insert_with(Builder::default);
                w.word.obfuscated = true;
                if let Some(n) = next {
                    w.word.text.push(n);
                }
                i += 2;
            }
            '\'' => {
                let end = find(&chars, i + 1, '\'')?;
                let w = word.get_or_insert_with(Builder::default);
                w.word.text.extend(&chars[i + 1..end]);
                i = end + 1;
            }
            '"' => {
                let w = word.get_or_insert_with(Builder::default);
                i = double_quoted(&chars, i + 1, &mut w.word)?;
            }
            '$' if next == Some('\'') => {
                let w = word.get_or_insert_with(Builder::default);
                w.word.expands = true;
                w.word.obfuscated = true;
                i = ansi_c(&chars, i + 2, &mut w.word.text)?;
            }
            '$' if next == Some('"') => {
                let w = word.get_or_insert_with(Builder::default);
                w.word.expands = true;
                w.word.obfuscated = true;
                i = double_quoted(&chars, i + 2, &mut w.word)?;
            }
            _ => {
                let w = word.get_or_insert_with(Builder::default);
                match c {
                    '$' | '}' | '`' => w.word.expands = true,
                    '{' => {
                        w.word.expands = true;
                        w.brace = true;
                    }
                    ',' => w.comma = true,
                    '*' | '?' | '[' => w.word.glob = true,
                    _ => {}
                }
                w.word.text.push(c);
                i += 1;
            }
        }
    }
    flush(&mut word, &mut tokens);
    Some(tokens)
}

#[derive(Default)]
struct Builder {
    word: Word,
    brace: bool,
    comma: bool,
}

fn flush(word: &mut Option<Builder>, tokens: &mut Vec<Token>) {
    if let Some(mut b) = word.take() {
        b.word.obfuscated |= b.brace && b.comma;
        tokens.push(Token::Word(b.word));
    }
}

/// The length of a harmless redirection at the start of `chars`, if it ends
/// there (`2>/dev/nullx` names a file, so it is not one).
fn quiet_at(chars: &[char]) -> Option<usize> {
    QUIET.iter().find_map(|q| {
        let len = q.chars().count();
        let matches = chars.len() >= len && chars[..len].iter().copied().eq(q.chars());
        let ends = chars
            .get(len)
            .is_none_or(|c| *c == ' ' || *c == '\t' || OPS.contains(*c));
        (matches && ends).then_some(len)
    })
}

fn find(chars: &[char], from: usize, c: char) -> Option<usize> {
    (from..chars.len()).find(|&j| chars[j] == c)
}

/// Read a double-quoted string starting after the opening quote; returns the
/// index after the closing quote.
fn double_quoted(chars: &[char], mut i: usize, word: &mut Word) -> Option<usize> {
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        match c {
            '"' => return Some(i + 1),
            '\\' => match next {
                Some('\n') => i += 2,
                Some(n @ ('$' | '`' | '"' | '\\')) => {
                    word.obfuscated = true;
                    word.text.push(n);
                    i += 2;
                }
                _ => {
                    word.text.push('\\');
                    i += 1;
                }
            },
            '$' => {
                // `"error$"` is a literal dollar; `"$X"`, `"${…}"` expand.
                if next.is_some_and(|n| n != '"' && n != ' ' && n != '\t') {
                    word.expands = true;
                }
                word.text.push(c);
                i += 1;
            }
            '`' => {
                word.expands = true;
                word.text.push(c);
                i += 1;
            }
            _ => {
                word.text.push(c);
                i += 1;
            }
        }
    }
    None
}

/// Decode `$'…'` starting after `$'`; returns the index after the closing
/// quote.
fn ansi_c(chars: &[char], mut i: usize, out: &mut String) -> Option<usize> {
    while i < chars.len() {
        match chars[i] {
            '\'' => return Some(i + 1),
            '\\' => {
                let (decoded, used) = ansi_escape(&chars[i + 1..]);
                out.extend(decoded);
                i += 1 + used;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    None
}

/// One escape after a backslash in `$'…'`: the character and how many input
/// characters it used.
fn ansi_escape(rest: &[char]) -> (Option<char>, usize) {
    let Some(&c) = rest.first() else {
        return (Some('\\'), 0);
    };
    let digits = |radix: u32, max: usize, skip: usize| {
        let s: String = rest[skip..]
            .iter()
            .take(max)
            .take_while(|d| d.is_digit(radix))
            .collect();
        let n = s.len();
        let ch = u32::from_str_radix(&s, radix).ok().and_then(char::from_u32);
        (ch, skip + n)
    };
    match c {
        'a' => (Some('\u{7}'), 1),
        'b' => (Some('\u{8}'), 1),
        'e' | 'E' => (Some('\u{1b}'), 1),
        'f' => (Some('\u{c}'), 1),
        'n' => (Some('\n'), 1),
        'r' => (Some('\r'), 1),
        't' => (Some('\t'), 1),
        'v' => (Some('\u{b}'), 1),
        '0'..='7' => digits(8, 3, 0),
        'x' => digits(16, 2, 1),
        'u' => digits(16, 4, 1),
        'U' => digits(16, 8, 1),
        'c' => {
            let ch = rest
                .get(1)
                .and_then(|x| char::from_u32(u32::from(*x) & 0x1f));
            (ch, 2.min(rest.len()))
        }
        other => (Some(other), 1),
    }
}

/// Segments split at every separator and quote, ignoring quoting. It
/// over-splits, which is what [`forbidden`](crate::forbidden) wants: nothing
/// hides inside quotes, braces or `$'…'`.
pub(crate) fn naive_segments(command: &str) -> Vec<Vec<String>> {
    command
        .split(|c: char| "|&;<>(){}\n\r`".contains(c))
        .map(|seg| {
            seg.replace(['\'', '"', '\\', '$'], "")
                .split(|c: char| c.is_whitespace() || c == ',')
                .filter(|w| !w.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .filter(|seg| !seg.is_empty())
        .collect()
}

/// `NAME=value`, the way a shell reads a leading environment assignment.
pub(crate) fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty()
            && !name.starts_with(|c: char| c.is_ascii_digit())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// The command a word names, for comparing with a list: its basename,
/// lower-cased (`/sbin/Reboot` → `reboot`).
pub(crate) fn command_name(word: &str) -> String {
    word.rsplit('/').next().unwrap_or(word).to_lowercase()
}

/// A path in one spelling: `//` collapsed, `.` and `..` resolved, trailing
/// `/` and `/*` dropped, `/proc/PID/root/` removed, and `~`, `~/…`, `$HOME`,
/// `${HOME}` as `~`, `~user` as `/home/user` (`~root` as `/root`). Relative
/// paths stay relative.
pub(crate) fn normalize_path(path: &str) -> String {
    let path = path.trim();
    let mut home = None;
    for prefix in ["${HOME}", "$HOME", "~"] {
        if let Some(rest) = path.strip_prefix(prefix) {
            if rest.is_empty() || rest.starts_with('/') {
                home = Some(("~".to_owned(), rest));
            } else if prefix == "~" {
                let (user, rest) = rest.split_once('/').unwrap_or((rest, ""));
                let dir = if user == "root" {
                    "/root".to_owned()
                } else {
                    format!("/home/{user}")
                };
                home = Some((dir, rest));
            }
            break;
        }
    }
    let (root, rest) = match home {
        Some((dir, rest)) => (dir, rest.to_owned()),
        None if path.starts_with('/') => ("/".to_owned(), path.to_owned()),
        None => (String::new(), path.to_owned()),
    };
    let mut parts: Vec<String> = root
        .split('/')
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
        .collect();
    let anchored = !root.is_empty();
    let tilde = root == "~";
    if tilde {
        parts.clear();
    }
    for part in rest.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() && !anchored {
                    parts.push("..".into());
                }
            }
            p => parts.push(p.to_owned()),
        }
    }
    // `/etc/*` and `/*` name their folder.
    // `/etc/*` and `/*` name their folder; `/et*` stays a pattern.
    while parts
        .last()
        .is_some_and(|last| last.chars().all(|c| c == '*'))
    {
        parts.pop();
    }
    // `/proc/PID/root/…` is the same file system seen from that process.
    while anchored && !tilde && parts.len() >= 3 && parts[0] == "proc" && parts[2] == "root" {
        parts.drain(..3);
    }
    let joined = parts.join("/");
    match (tilde, anchored) {
        (true, _) if joined.is_empty() => "~".into(),
        (true, _) => format!("~/{joined}"),
        (false, true) => format!("/{joined}"),
        (false, false) => joined,
    }
}

/// Does `text` have a glob character (`*`, `?`, `[`)?
pub(crate) fn has_glob(text: &str) -> bool {
    text.contains(['*', '?', '['])
}

/// A small glob: `*`, `?`, and `[…]` read as any one character (wider than
/// the shell, which is the safe direction for a deny-list).
pub(crate) fn glob_matches(pattern: &str, name: &str) -> bool {
    fn go(p: &[u8], n: &[u8]) -> bool {
        match p.first() {
            None => n.is_empty(),
            Some(b'*') => (0..=n.len()).any(|k| go(&p[1..], &n[k..])),
            Some(b'[') => {
                let close = p.iter().position(|&c| c == b']').unwrap_or(0);
                !n.is_empty() && go(&p[close + 1..], &n[1..])
            }
            Some(b'?') => !n.is_empty() && go(&p[1..], &n[1..]),
            Some(&c) => n.first() == Some(&c) && go(&p[1..], &n[1..]),
        }
    }
    go(pattern.as_bytes(), name.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(command: &str) -> Vec<String> {
        tokenize(command)
            .unwrap()
            .into_iter()
            .map(|t| match t {
                Token::Word(w) => w.text,
                Token::Op(c) => format!("<{c}>"),
                Token::Quiet => "<quiet>".into(),
            })
            .collect()
    }

    #[test]
    fn tokens_follow_shell_quoting() {
        assert_eq!(
            texts("grep -E 'a|b;c' \"d&e\" | wc 2>/dev/null"),
            ["grep", "-E", "a|b;c", "d&e", "<|>", "wc", "<quiet>"]
        );
        assert_eq!(texts("echo \\'; reboot"), ["echo", "'", "<;>", "reboot"]);
        assert_eq!(texts("re\\\nboot"), ["reboot"]);
        assert_eq!(
            texts("uptime 2>/dev/nullx"),
            ["uptime", "2", "<>>", "/dev/nullx"]
        );
        assert_eq!(texts("a \"b\\\"c\" 'd\\'"), ["a", "b\"c", "d\\"]);
        assert_eq!(tokenize("echo 'x; y"), None);
        assert_eq!(tokenize("echo \"x"), None);
    }

    #[test]
    fn ansi_c_quoting_is_decoded() {
        assert_eq!(texts("$'reboot'"), ["reboot"]);
        assert_eq!(texts("$'\\x72eboot'"), ["reboot"]);
        assert_eq!(texts("$'\\162eboot'"), ["reboot"]);
        // The `\'` inside `$'…'` is a quote, not the end.
        assert_eq!(
            texts("uptime $'\\'' ; reboot ; \\'"),
            ["uptime", "'", "<;>", "reboot", "<;>", "'"]
        );
        let Some(Token::Word(w)) = tokenize("$'x'").unwrap().pop() else {
            panic!()
        };
        assert!(w.obfuscated && w.expands);
    }

    #[test]
    fn word_flags() {
        let word = |s: &str| match tokenize(s).unwrap().remove(0) {
            Token::Word(w) => w,
            t => panic!("{t:?}"),
        };
        assert!(word("$HOME").expands);
        assert!(word("\"$HOME\"").expands);
        assert!(!word("\"error$\"").expands);
        assert!(!word("'$HOME'").expands);
        assert!(word("{reboot,}").obfuscated);
        assert!(!word("'{a,b}'").obfuscated);
        assert!(word("*.log").glob);
        assert!(!word("'*.log'").glob);
        assert!(word("r\\eboot").obfuscated);
    }

    #[test]
    fn naive_split_ignores_quotes() {
        assert_eq!(naive_segments("grep 'a|b'").len(), 2);
        assert_eq!(naive_segments("{reboot,}"), vec![vec!["reboot"]]);
        assert_eq!(naive_segments("$'reboot'"), vec![vec!["reboot"]]);
    }

    #[test]
    fn paths_normalize() {
        for (path, want) in [
            ("/", "/"),
            ("//", "/"),
            ("/etc/.", "/etc"),
            ("/./", "/"),
            ("/etc/", "/etc"),
            ("/etc/*", "/etc"),
            ("/*", "/"),
            ("//etc//ssh/", "/etc/ssh"),
            ("/tmp/../etc", "/etc"),
            ("/..", "/"),
            ("~", "~"),
            ("~/", "~"),
            ("~/.ssh/", "~/.ssh"),
            ("$HOME/.ssh", "~/.ssh"),
            ("${HOME}", "~"),
            ("~root/.ssh", "/root/.ssh"),
            ("~bob/.ssh", "/home/bob/.ssh"),
            ("build/", "build"),
            ("../x", "../x"),
            ("/et*", "/et*"),
            ("/proc/self/root/dev/sda", "/dev/sda"),
            ("/proc/1/root/proc/2/root/etc", "/etc"),
            ("/proc/*/root/dev/zero", "/dev/zero"),
            ("/proc/1/status", "/proc/1/status"),
        ] {
            assert_eq!(normalize_path(path), want, "{path}");
        }
    }

    #[test]
    fn globs_match() {
        assert!(glob_matches("reb*t", "reboot"));
        assert!(glob_matches("mk?s.ext4", "mkfs.ext4"));
        assert!(glob_matches("/e*", "/etc"));
        assert!(glob_matches("~/.ss[h]", "~/.ssh"));
        assert!(!glob_matches("*.log", "reboot"));
    }

    #[test]
    fn command_names() {
        assert_eq!(command_name("/sbin/Reboot"), "reboot");
        assert_eq!(command_name("ls"), "ls");
    }
}
