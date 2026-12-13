//! Shell integration marks: OSC 7 (the shell's folder) and OSC 133 (where
//! prompts and commands start and end).
//!
//! The emulator ignores these, so they're picked out of the byte stream
//! here as it passes, across chunk boundaries. Only complete sequences
//! count, and a sequence longer than [`MAX_OSC`] is dropped.

/// Longest OSC body kept while waiting for its end.
const MAX_OSC: usize = 4096;

/// A mark a shell left in its output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellMark {
    /// OSC 7: the shell's current folder, as a path on the server.
    Folder(String),
    /// OSC 133;A: a prompt starts. `shell` is the shell's name when the
    /// integration says (`termon-shell=zsh`).
    PromptStart { shell: Option<String> },
    /// OSC 133;B: the prompt ends; input starts at the cursor.
    InputStart,
    /// OSC 133;C: the command line was submitted.
    CommandStart,
    /// OSC 133;D: the command finished, with its exit status if given.
    CommandDone { status: Option<i32> },
}

#[derive(Debug, Default)]
enum State {
    #[default]
    Ground,
    Escape,
    /// Inside `ESC ]`, collecting the body.
    Osc,
    /// Inside an OSC, after an `ESC` that may start `ESC \`.
    OscEscape,
    /// An over-long OSC: skipped to its end.
    Skip,
    SkipEscape,
}

/// Finds marks in output, keeping partial sequences between chunks.
#[derive(Debug, Default)]
pub(crate) struct Scanner {
    state: State,
    body: Vec<u8>,
}

impl Scanner {
    /// Scans `bytes`, returning each mark with the index just past its last
    /// byte, so the caller can feed the emulator up to there first.
    pub(crate) fn scan(&mut self, bytes: &[u8]) -> Vec<(usize, ShellMark)> {
        let mut found = Vec::new();
        for (i, &byte) in bytes.iter().enumerate() {
            self.state = match (std::mem::take(&mut self.state), byte) {
                (State::Ground, 0x1b) => State::Escape,
                (State::Ground, _) => State::Ground,
                (State::Escape, b']') => {
                    self.body.clear();
                    State::Osc
                }
                (State::Escape, 0x1b) => State::Escape,
                (State::Escape, _) => State::Ground,
                (State::Osc, 0x07) => {
                    found.extend(self.finish().map(|mark| (i + 1, mark)));
                    State::Ground
                }
                (State::Osc, 0x1b) => State::OscEscape,
                (State::Osc, byte) => {
                    if self.body.len() >= MAX_OSC {
                        self.body.clear();
                        State::Skip
                    } else {
                        self.body.push(byte);
                        State::Osc
                    }
                }
                (State::OscEscape, b'\\') => {
                    found.extend(self.finish().map(|mark| (i + 1, mark)));
                    State::Ground
                }
                // Another escape ends the OSC without a terminator.
                (State::OscEscape, b']') => {
                    self.body.clear();
                    State::Osc
                }
                (State::OscEscape, _) => State::Ground,
                (State::Skip, 0x07) => State::Ground,
                (State::Skip, 0x1b) => State::SkipEscape,
                (State::Skip, _) => State::Skip,
                (State::SkipEscape, _) => State::Ground,
            };
        }
        found
    }

    fn finish(&mut self) -> Option<ShellMark> {
        let body = std::mem::take(&mut self.body);
        parse(&String::from_utf8_lossy(&body))
    }
}

fn parse(body: &str) -> Option<ShellMark> {
    let (code, rest) = body.split_once(';').unwrap_or((body, ""));
    match code {
        "7" => folder(rest).map(ShellMark::Folder),
        "133" => {
            let mut parts = rest.split(';');
            let kind = parts.next()?;
            let params: Vec<&str> = parts.collect();
            Some(match kind {
                "A" => ShellMark::PromptStart {
                    shell: params
                        .iter()
                        .find_map(|p| p.strip_prefix("termon-shell="))
                        .filter(|name| is_name(name))
                        .map(str::to_owned),
                },
                "B" => ShellMark::InputStart,
                "C" => ShellMark::CommandStart,
                "D" => ShellMark::CommandDone {
                    status: params.first().and_then(|s| s.parse().ok()),
                },
                _ => return None,
            })
        }
        _ => None,
    }
}

fn is_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 16 && name.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// The path of an OSC 7 `file://host/path` URL, percent-decoded.
fn folder(url: &str) -> Option<String> {
    let rest = url.strip_prefix("file://")?;
    // The host part ends at the first `/`; the path keeps that slash.
    let path = &rest[rest.find('/')?..];
    let path = percent_decode(path)?;
    (path.len() <= 4096 && !path.chars().any(char::is_control)).then_some(path)
}

fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(hex) = text.get(i + 1..i + 3)
            && let Ok(byte) = u8::from_str_radix(hex, 16)
        {
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marks(chunks: &[&[u8]]) -> Vec<ShellMark> {
        let mut scanner = Scanner::default();
        chunks
            .iter()
            .flat_map(|chunk| scanner.scan(chunk))
            .map(|(_, mark)| mark)
            .collect()
    }

    #[test]
    fn reads_the_folder_from_osc_7() {
        assert_eq!(
            marks(&[b"\x1b]7;file://web-01/home/deploy/my%20app\x07$ "]),
            [ShellMark::Folder("/home/deploy/my app".into())]
        );
        // ST as the terminator, and no host.
        assert_eq!(
            marks(&[b"\x1b]7;file:///srv\x1b\\"]),
            [ShellMark::Folder("/srv".into())]
        );
    }

    #[test]
    fn reads_prompt_marks_split_across_chunks() {
        assert_eq!(
            marks(&[
                b"out\x1b]133;D;1",
                b"\x07\x1b]13",
                b"3;A;termon-shell=zsh\x07% "
            ]),
            [
                ShellMark::CommandDone { status: Some(1) },
                ShellMark::PromptStart {
                    shell: Some("zsh".into())
                },
            ]
        );
    }

    #[test]
    fn gives_where_each_mark_ends() {
        let mut scanner = Scanner::default();
        let bytes = b"ab\x1b]133;B\x07cd";
        assert_eq!(scanner.scan(bytes), [(10, ShellMark::InputStart)]);
    }

    #[test]
    fn ignores_other_and_overlong_sequences() {
        assert!(marks(&[b"\x1b]0;title\x07\x1b]8;;http://x\x07"]).is_empty());
        let long = [b"\x1b]7;file:///".as_slice(), &[b'a'; 5000], b"\x07"].concat();
        assert!(marks(&[&long]).is_empty());
        // A bad shell name is dropped, the mark kept.
        assert_eq!(
            marks(&[b"\x1b]133;A;termon-shell=z$h\x07"]),
            [ShellMark::PromptStart { shell: None }]
        );
        assert!(marks(&[b"\x1b]7;file:///a\x01b\x07"]).is_empty());
    }
}
