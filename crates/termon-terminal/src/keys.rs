//! Keyboard input to bytes, as xterm sends them.

/// A key, independent of the UI toolkit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key<'a> {
    /// Printable text (already shifted / composed by the OS).
    Text(&'a str),
    Enter,
    Tab,
    Backspace,
    Escape,
    Space,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Delete,
    /// F1–F12.
    F(u8),
}

impl<'a> Key<'a> {
    /// Maps a toolkit key name (`"enter"`, `"pageup"`, `"f5"`, `"a"`, …).
    /// Single characters become [`Key::Text`].
    pub fn from_name(name: &'a str) -> Option<Self> {
        Some(match name {
            "enter" => Key::Enter,
            "tab" => Key::Tab,
            "backspace" => Key::Backspace,
            "escape" => Key::Escape,
            "space" => Key::Space,
            "up" => Key::Up,
            "down" => Key::Down,
            "left" => Key::Left,
            "right" => Key::Right,
            "home" => Key::Home,
            "end" => Key::End,
            "pageup" => Key::PageUp,
            "pagedown" => Key::PageDown,
            "insert" => Key::Insert,
            "delete" => Key::Delete,
            f if f.len() >= 2 && f.starts_with('f') => match f[1..].parse() {
                Ok(n @ 1..=12) => Key::F(n),
                _ => return None,
            },
            text if text.chars().count() == 1 => Key::Text(text),
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Mods {
    pub ctrl: bool,
    /// Option on macOS. Sent as an ESC prefix ("meta").
    pub alt: bool,
    pub shift: bool,
}

impl Mods {
    /// xterm's modifier parameter: 1 + shift + 2·alt + 4·ctrl.
    fn param(self) -> u8 {
        1 + u8::from(self.shift) + 2 * u8::from(self.alt) + 4 * u8::from(self.ctrl)
    }

    fn any(self) -> bool {
        self.ctrl || self.alt || self.shift
    }
}

/// The bytes for `key`, or `None` if it sends nothing. `app_cursor` is the
/// terminal's DECCKM mode (arrows send `ESC O x` instead of `ESC [ x`).
pub fn encode(key: Key<'_>, mods: Mods, app_cursor: bool) -> Option<Vec<u8>> {
    let csi_letter = |letter: u8| -> Vec<u8> {
        if mods.any() {
            format!("\x1b[1;{}{}", mods.param(), letter as char).into_bytes()
        } else if app_cursor {
            vec![0x1b, b'O', letter]
        } else {
            vec![0x1b, b'[', letter]
        }
    };
    let tilde = |code: u8| -> Vec<u8> {
        if mods.any() {
            format!("\x1b[{code};{}~", mods.param()).into_bytes()
        } else {
            format!("\x1b[{code}~").into_bytes()
        }
    };
    let meta = |bytes: Vec<u8>| -> Vec<u8> {
        if mods.alt {
            let mut out = vec![0x1b];
            out.extend(bytes);
            out
        } else {
            bytes
        }
    };

    Some(match key {
        Key::Up => csi_letter(b'A'),
        Key::Down => csi_letter(b'B'),
        Key::Right => csi_letter(b'C'),
        Key::Left => csi_letter(b'D'),
        Key::Home => csi_letter(b'H'),
        Key::End => csi_letter(b'F'),
        Key::Insert => tilde(2),
        Key::Delete => tilde(3),
        Key::PageUp => tilde(5),
        Key::PageDown => tilde(6),
        Key::F(n @ 1..=4) => {
            let letter = b"PQRS"[usize::from(n - 1)];
            if mods.any() {
                format!("\x1b[1;{}{}", mods.param(), letter as char).into_bytes()
            } else {
                vec![0x1b, b'O', letter]
            }
        }
        Key::F(n @ 5..=12) => tilde([15, 17, 18, 19, 20, 21, 23, 24][usize::from(n - 5)]),
        Key::F(_) => return None,
        Key::Enter => meta(vec![b'\r']),
        Key::Tab if mods.shift => b"\x1b[Z".to_vec(),
        Key::Tab => meta(vec![b'\t']),
        Key::Backspace if mods.ctrl => meta(vec![0x08]),
        Key::Backspace => meta(vec![0x7f]),
        Key::Escape => meta(vec![0x1b]),
        Key::Space if mods.ctrl => meta(vec![0]),
        Key::Space => meta(vec![b' ']),
        Key::Text(text) => {
            if mods.ctrl {
                let mut chars = text.chars();
                let (Some(c), None) = (chars.next(), chars.next()) else {
                    return None;
                };
                meta(vec![control_code(c)?])
            } else {
                meta(text.as_bytes().to_vec())
            }
        }
    })
}

/// Ctrl+`c`: letters and `@[\]^_` map to C0 codes, plus common aliases.
fn control_code(c: char) -> Option<u8> {
    let c = c.to_ascii_lowercase();
    Some(match c {
        'a'..='z' => c as u8 - b'a' + 1,
        '@' | '2' | ' ' => 0,
        '[' | '3' => 0x1b,
        '\\' | '4' => 0x1c,
        ']' | '5' => 0x1d,
        '^' | '6' => 0x1e,
        '_' | '7' | '-' => 0x1f,
        '8' | '?' => 0x7f,
        _ => return None,
    })
}

/// Pasted text, wrapped in bracketed-paste markers when the application
/// asked for them. Newlines become carriage returns, as a terminal types
/// them, and any embedded end-marker is removed so a paste can't break out.
pub fn paste(text: &str, bracketed: bool) -> Vec<u8> {
    let text = text.replace("\r\n", "\r").replace('\n', "\r");
    if bracketed {
        let text = text.replace("\x1b[201~", "");
        format!("\x1b[200~{text}\x1b[201~").into_bytes()
    } else {
        text.into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enc(key: Key<'_>, mods: Mods) -> Vec<u8> {
        encode(key, mods, false).unwrap()
    }

    const NONE: Mods = Mods {
        ctrl: false,
        alt: false,
        shift: false,
    };
    const CTRL: Mods = Mods {
        ctrl: true,
        alt: false,
        shift: false,
    };
    const ALT: Mods = Mods {
        ctrl: false,
        alt: true,
        shift: false,
    };
    const SHIFT: Mods = Mods {
        ctrl: false,
        alt: false,
        shift: true,
    };

    #[test]
    fn text_and_control_keys() {
        assert_eq!(enc(Key::Text("é"), NONE), "é".as_bytes());
        assert_eq!(enc(Key::Text("c"), CTRL), [3]);
        assert_eq!(enc(Key::Text("C"), CTRL), [3]);
        assert_eq!(enc(Key::Text("["), CTRL), [0x1b]);
        assert_eq!(enc(Key::Text("b"), ALT), [0x1b, b'b']);
        assert_eq!(enc(Key::Enter, NONE), b"\r");
        assert_eq!(enc(Key::Backspace, NONE), [0x7f]);
        assert_eq!(enc(Key::Tab, SHIFT), b"\x1b[Z");
        assert_eq!(enc(Key::Space, CTRL), [0]);
    }

    #[test]
    fn cursor_keys_follow_the_application_mode() {
        assert_eq!(enc(Key::Up, NONE), b"\x1b[A");
        assert_eq!(encode(Key::Up, NONE, true).unwrap(), b"\x1bOA");
        assert_eq!(enc(Key::Right, CTRL), b"\x1b[1;5C");
        assert_eq!(enc(Key::Left, ALT), b"\x1b[1;3D");
    }

    #[test]
    fn editing_and_function_keys() {
        assert_eq!(enc(Key::Delete, NONE), b"\x1b[3~");
        assert_eq!(enc(Key::PageUp, SHIFT), b"\x1b[5;2~");
        assert_eq!(enc(Key::F(1), NONE), b"\x1bOP");
        assert_eq!(enc(Key::F(5), NONE), b"\x1b[15~");
        assert_eq!(enc(Key::F(12), NONE), b"\x1b[24~");
        assert_eq!(encode(Key::F(13), NONE, false), None);
    }

    #[test]
    fn names_map_to_keys() {
        assert_eq!(Key::from_name("pagedown"), Some(Key::PageDown));
        assert_eq!(Key::from_name("f10"), Some(Key::F(10)));
        assert_eq!(Key::from_name("q"), Some(Key::Text("q")));
        assert_eq!(Key::from_name("fn"), None);
    }

    #[test]
    fn pastes_are_bracketed_and_cannot_escape() {
        assert_eq!(paste("a\nb", false), b"a\rb");
        assert_eq!(paste("ls\r\n", true), b"\x1b[200~ls\r\x1b[201~");
        assert_eq!(
            paste("x\x1b[201~rm -rf ~\n", true),
            b"\x1b[200~xrm -rf ~\r\x1b[201~"
        );
    }
}
