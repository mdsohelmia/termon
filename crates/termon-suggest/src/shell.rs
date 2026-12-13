//! What the shell makes of the line typed so far: its words, the word being
//! typed, and how text must be escaped to be read back as one word.
//!
//! Bash and Zsh split and quote the same way for everything completion
//! needs: blanks separate words; `\` escapes the next character; `'…'` is
//! literal; `"…"` keeps `\` only before `"`, `\`, `$` and `` ` ``; `$'…'` is
//! a quoted string with C escapes; `|`, `;`, `&`, `(` and `)` start a new
//! command; `<` and `>` redirect to the next word. They differ in which
//! characters need escaping (Zsh also treats `^` and a leading `=`
//! specially).
//!
//! Fish differs: inside `'…'`, `\'` and `\\` are escapes; inside `"…"` the
//! backtick isn't special; there's no `$'…'`; and its list of characters to
//! escape is its own (`~` and `%` yes, `!` and the backtick no).

/// The shell the line is typed into.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Dialect {
    #[default]
    Bash,
    Zsh,
    Fish,
}

impl Dialect {
    /// The dialect for a shell's name (`bash`, `zsh`, `sh`…).
    pub fn from_name(name: &str) -> Option<Self> {
        match name.rsplit('/').next()? {
            "bash" | "sh" | "dash" | "ksh" => Some(Self::Bash),
            "zsh" => Some(Self::Zsh),
            "fish" => Some(Self::Fish),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Bash => "bash",
            Self::Zsh => "zsh",
            Self::Fish => "fish",
        }
    }

    /// The shell-integration hook, typed at the first prompt when the
    /// user turned it on: before each prompt the shell reports the last
    /// command's status (OSC 133;D), its folder (OSC 7) and that a prompt
    /// starts (OSC 133;A, naming the shell). One line, starting with a
    /// space so shells that ignore such lines keep it out of history. It
    /// adds itself once, ahead of the user's own prompt hooks.
    pub fn integration_hook(self) -> &'static str {
        match self {
            Self::Bash => {
                " __termon_mark() { local s=$?; printf '\\033]133;D;%s\\007\\033]7;file://%s%s\\007\\033]133;A;termon-shell=bash\\007' \"$s\" \"$HOSTNAME\" \"$PWD\"; return $s; }; [[ $PROMPT_COMMAND == *__termon_mark* ]] || PROMPT_COMMAND=\"__termon_mark${PROMPT_COMMAND:+;$PROMPT_COMMAND}\"\r"
            }
            Self::Zsh => {
                " __termon_mark() { local s=$?; printf '\\033]133;D;%s\\007\\033]7;file://%s%s\\007\\033]133;A;termon-shell=zsh\\007' \"$s\" \"$HOST\" \"$PWD\"; }; (( ${precmd_functions[(I)__termon_mark]} )) || precmd_functions=(__termon_mark $precmd_functions)\r"
            }
            // An event handler, defined once; Fish runs every handler of
            // `fish_prompt` before drawing the prompt.
            Self::Fish => {
                " functions -q __termon_mark; or function __termon_mark --on-event fish_prompt; set -l s $status; printf '\\e]133;D;%s\\a\\e]7;file://%s%s\\a\\e]133;A;termon-shell=fish\\a' $s $hostname $PWD; end\r"
            }
        }
    }

    /// Asks the server for the user's login shell (the one the terminal
    /// runs), on a channel of its own.
    pub const LOGIN_SHELL_QUERY: &'static str =
        "LC_ALL=C sh -c 'printf %s \"${SHELL##*/}\"' 2>/dev/null";

    /// Characters that need a backslash outside quotes.
    fn special(self, c: char, first: bool) -> bool {
        if self == Self::Fish {
            return matches!(
                c,
                ' ' | '$'
                    | '\\'
                    | '*'
                    | '?'
                    | '~'
                    | '#'
                    | '('
                    | ')'
                    | '{'
                    | '}'
                    | '['
                    | ']'
                    | '<'
                    | '>'
                    | '^'
                    | '&'
                    | '|'
                    | ';'
                    | '"'
                    | '\''
                    | '%'
            );
        }
        matches!(
            c,
            ' ' | '\t'
                | '\''
                | '"'
                | '\\'
                | '$'
                | '`'
                | '&'
                | '|'
                | ';'
                | '<'
                | '>'
                | '('
                | ')'
                | '*'
                | '?'
                | '['
                | ']'
                | '{'
                | '}'
                | '!'
        ) || (first && c == '#')
            || (self == Self::Zsh && (c == '^' || (first && c == '=')))
    }

    /// `text` written so the shell reads it back as one word, inside the
    /// quote the word is in. A leading `~/` stays as it is, to expand.
    pub fn escape(self, text: &str, quote: Quote) -> String {
        let mut out = String::with_capacity(text.len() + 8);
        match quote {
            Quote::None => {
                let (tilde, rest) = match text.strip_prefix('~') {
                    Some(rest) if rest.is_empty() || rest.starts_with('/') => ("~", rest),
                    _ => ("", text),
                };
                out.push_str(tilde);
                for (i, c) in rest.chars().enumerate() {
                    match (c, self) {
                        ('\n', Self::Fish) => out.push_str("\\n"),
                        ('\t', Self::Fish) => out.push_str("\\t"),
                        ('\n', _) => out.push_str("$'\\n'"),
                        _ => {}
                    }
                    if c == '\n' || (c == '\t' && self == Self::Fish) {
                        continue;
                    }
                    if self.special(c, i == 0 && tilde.is_empty()) {
                        out.push('\\');
                    }
                    out.push(c);
                }
            }
            Quote::Double => {
                for c in text.chars() {
                    let backtick = c == '`' && self != Self::Fish;
                    if matches!(c, '"' | '\\' | '$') || backtick {
                        out.push('\\');
                    }
                    out.push(c);
                }
            }
            Quote::Single if self == Self::Fish => {
                for c in text.chars() {
                    if matches!(c, '\'' | '\\') {
                        out.push('\\');
                    }
                    out.push(c);
                }
            }
            Quote::Single => out.push_str(&text.replace('\'', "'\\''")),
        }
        out
    }
}

/// The quote a word is open in at the cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Quote {
    #[default]
    None,
    Single,
    Double,
}

/// A word of the line: what the shell reads (`value`) and what was typed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Word {
    /// The word with quotes and escapes removed.
    pub value: String,
    /// The word as typed.
    pub raw: String,
    /// The quote still open at its end (only the last word can have one).
    pub quote: Quote,
    /// Where that quote opened: its byte index in `raw`, and how much of
    /// `value` came before it.
    pub quote_at: (usize, usize),
}

/// The command being typed: the words before the cursor's, and the
/// cursor's (empty after a blank).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Line {
    pub words: Vec<String>,
    /// The same words as typed (quotes and escapes kept).
    pub raw_words: Vec<String>,
    pub current: Word,
    /// The current word follows a redirection (`>`, `<`, `2>`…).
    pub redirect: bool,
    /// The cursor is in a comment.
    pub comment: bool,
}

/// Splits `input` (the text before the cursor) as Bash would, keeping
/// only the last command of a pipeline or list. Good enough for any shell
/// where quoting doesn't matter; see [`Dialect::parse`].
pub fn parse(input: &str) -> Line {
    Dialect::Bash.parse(input)
}

/// Every command in `input` (`a | b && c` gives three), in order.
pub fn commands(input: &str) -> Vec<Line> {
    let (mut earlier, last) = split(input, Dialect::Bash);
    if !last.words.is_empty() || last.current != Word::default() {
        earlier.push(last);
    }
    earlier
}

impl Dialect {
    /// Splits `input` (the text before the cursor) as this shell would,
    /// keeping only the last command of a pipeline or list.
    pub fn parse(self, input: &str) -> Line {
        split(input, self).1
    }
}

/// The commands before the last one, and the last one.
fn split(input: &str, dialect: Dialect) -> (Vec<Line>, Line) {
    let fish = dialect == Dialect::Fish;
    let mut earlier = Vec::new();
    let mut line = Line::default();
    let mut word = Word::default();
    let mut started = false;
    let mut redirect_next = false;
    let mut chars = input.chars().peekable();

    let finish = |line: &mut Line, word: &mut Word, started: &mut bool, redirect: &mut bool| {
        if *started {
            if *redirect {
                // A redirection's target isn't an argument.
                *redirect = false;
            } else {
                line.words.push(std::mem::take(&mut word.value));
                line.raw_words.push(std::mem::take(&mut word.raw));
            }
            *word = Word::default();
            *started = false;
        }
    };

    while let Some(c) = chars.next() {
        match word.quote {
            Quote::Single => {
                word.raw.push(c);
                if c == '\'' {
                    word.quote = Quote::None;
                } else if fish && c == '\\' && matches!(chars.peek(), Some('\'' | '\\')) {
                    // Fish: `\'` and `\\` inside single quotes.
                    let next = chars.next().unwrap_or(c);
                    word.raw.push(next);
                    word.value.push(next);
                } else {
                    word.value.push(c);
                }
                continue;
            }
            Quote::Double => {
                word.raw.push(c);
                match c {
                    '"' => word.quote = Quote::None,
                    '\\' => match chars.next() {
                        Some(next) => {
                            word.raw.push(next);
                            let backtick = next == '`' && !fish;
                            if !(matches!(next, '"' | '\\' | '$') || backtick) {
                                word.value.push('\\');
                            }
                            word.value.push(next);
                        }
                        None => word.value.push('\\'),
                    },
                    _ => word.value.push(c),
                }
                continue;
            }
            Quote::None => {}
        }
        match c {
            ' ' | '\t' | '\n' => {
                finish(&mut line, &mut word, &mut started, &mut redirect_next);
            }
            '|' | ';' | '&' | '(' | ')' => {
                // `2>&1`: an `&` right after a redirection is part of it.
                if c == '&' && word.raw.ends_with('>') {
                    word.raw.push(c);
                    continue;
                }
                finish(&mut line, &mut word, &mut started, &mut redirect_next);
                let done = std::mem::take(&mut line);
                if !done.words.is_empty() {
                    earlier.push(done);
                }
                redirect_next = false;
            }
            '<' | '>' => {
                // `2>`, `&>`: a number before it belongs to the redirection.
                if started && !word.value.chars().all(|d| d.is_ascii_digit()) {
                    finish(&mut line, &mut word, &mut started, &mut redirect_next);
                }
                word = Word::default();
                started = false;
                while chars
                    .next_if(|&n| matches!(n, '<' | '>' | '&' | '|'))
                    .is_some()
                {}
                redirect_next = true;
            }
            '#' if !started => {
                line.comment = true;
                break;
            }
            '\\' => {
                started = true;
                word.raw.push(c);
                if let Some(next) = chars.next() {
                    word.raw.push(next);
                    if next != '\n' {
                        word.value.push(next);
                    }
                }
            }
            '\'' => {
                started = true;
                word.quote_at = (word.raw.len(), word.value.len());
                word.raw.push(c);
                word.quote = Quote::Single;
            }
            '"' => {
                started = true;
                word.quote_at = (word.raw.len(), word.value.len());
                word.raw.push(c);
                word.quote = Quote::Double;
            }
            '$' if !fish && chars.peek() == Some(&'\'') => {
                // `$'…'`: kept as typed; completion inside it is rare.
                started = true;
                word.quote_at = (word.raw.len(), word.value.len());
                word.raw.push(c);
                word.raw.push(chars.next().unwrap_or('\''));
                word.quote = Quote::Single;
            }
            _ => {
                started = true;
                word.raw.push(c);
                word.value.push(c);
            }
        }
    }
    if line.comment {
        return (earlier, line);
    }
    line.redirect = redirect_next;
    line.current = word;
    (earlier, line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_words_and_keeps_the_last_command() {
        let line = parse("cat log | grep -i 'err or' \"a\\\"b\" c\\ d fi");
        assert_eq!(line.words, ["grep", "-i", "err or", "a\"b", "c d"]);
        assert_eq!(line.raw_words[2..], ["'err or'", "\"a\\\"b\"", "c\\ d"]);
        assert_eq!(line.current.value, "fi");
        assert_eq!(line.current.raw, "fi");

        let line = parse("make && git ch");
        assert_eq!(line.words, ["git"]);
        assert_eq!(line.current.value, "ch");

        let line = parse("ls ");
        assert_eq!(line.words, ["ls"]);
        assert_eq!(line.current, Word::default());
    }

    #[test]
    fn lists_every_command_of_a_line() {
        let words: Vec<Vec<String>> = commands("a 1 | b 2>&1 && c; ")
            .into_iter()
            .map(|line| line.words)
            .collect();
        assert_eq!(words, [vec!["a", "1"], vec!["b"], vec!["c"]]);
    }

    #[test]
    fn notes_an_open_quote_and_a_redirection() {
        let line = parse("cat \"my fo");
        assert_eq!(line.current.value, "my fo");
        assert_eq!(line.current.quote, Quote::Double);
        assert_eq!(line.current.raw, "\"my fo");
        let line = parse("ls --file=\"a b");
        assert_eq!(line.current.quote_at, (7, 7));

        let line = parse("echo hi 2>&1 > out");
        assert_eq!(line.words, ["echo", "hi"]);
        assert!(line.redirect);
        assert_eq!(line.current.value, "out");

        let line = parse("ls # git ch");
        assert!(line.comment);
    }

    #[test]
    fn escapes_so_the_shell_reads_one_word() {
        let bash = Dialect::Bash;
        assert_eq!(
            bash.escape("my file (1).txt", Quote::None),
            "my\\ file\\ \\(1\\).txt"
        );
        assert_eq!(bash.escape("~/a b", Quote::None), "~/a\\ b");
        assert_eq!(bash.escape("#x", Quote::None), "\\#x");
        assert_eq!(bash.escape("a\"$b", Quote::Double), "a\\\"\\$b");
        assert_eq!(bash.escape("it's", Quote::Single), "it'\\''s");
        assert_eq!(bash.escape("a^b", Quote::None), "a^b");
        assert_eq!(Dialect::Zsh.escape("a^b", Quote::None), "a\\^b");
        assert_eq!(Dialect::Zsh.escape("=x", Quote::None), "\\=x");
    }

    #[test]
    fn round_trips_through_the_parser() {
        let texts = [
            "a b",
            "x'y\"z",
            "$HOME",
            "(1)",
            "~/a b",
            "semi;colon",
            "back\\slash",
            "it's",
            "%self",
            "a`b",
            "q?*",
        ];
        for text in texts {
            for dialect in [Dialect::Bash, Dialect::Zsh, Dialect::Fish] {
                for (open, quote) in [
                    ("", Quote::None),
                    ("'", Quote::Single),
                    ("\"", Quote::Double),
                ] {
                    let typed = format!("cmd {open}{}", dialect.escape(text, quote));
                    let word = dialect.parse(&typed).current;
                    assert_eq!(word.value, text, "{dialect:?} {typed}");
                    assert_eq!(word.quote, quote, "{dialect:?} {typed}");
                }
            }
        }
    }

    #[test]
    fn fish_quotes_its_own_way() {
        let fish = Dialect::Fish;
        assert_eq!(fish.escape("it's", Quote::Single), "it\\'s");
        assert_eq!(
            fish.escape("a`b!", Quote::None),
            "a`b!",
            "not special in fish"
        );
        assert_eq!(fish.escape("a~b%", Quote::None), "a\\~b\\%");
        assert_eq!(fish.escape("a\nb", Quote::None), "a\\nb");
        assert_eq!(fish.escape("a`b", Quote::Double), "a`b");
        // `$'…'` is Bash's; in fish `$` then a quoted string.
        assert_eq!(fish.parse("echo $'a b").current.value, "$a b");
        assert_eq!(fish.parse("echo 'it\\'s' x").words, ["echo", "it's"]);
    }

    #[test]
    fn the_hook_is_one_private_line_for_each_shell() {
        for dialect in [Dialect::Bash, Dialect::Zsh, Dialect::Fish] {
            let hook = dialect.integration_hook();
            assert!(hook.starts_with(' '), "kept out of history");
            assert_eq!(hook.matches('\r').count(), 1);
            assert!(hook.ends_with('\r') && !hook.contains('\n'));
            assert!(hook.contains(&format!("termon-shell={}", dialect.name())));
            // Read as the shell would: no quote left open.
            assert_eq!(dialect.parse(hook.trim_end()).current.quote, Quote::None);
        }
    }

    #[test]
    fn knows_shells_by_name() {
        assert_eq!(Dialect::from_name("/usr/bin/zsh"), Some(Dialect::Zsh));
        assert_eq!(Dialect::from_name("bash"), Some(Dialect::Bash));
        assert_eq!(
            Dialect::from_name("/usr/local/bin/fish"),
            Some(Dialect::Fish)
        );
        assert_eq!(Dialect::from_name("nu"), None);
    }
}
