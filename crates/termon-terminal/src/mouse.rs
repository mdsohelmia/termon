//! xterm mouse reporting: which events a program asked for and how to
//! encode them (normal, UTF-8 and SGR encodings).

use crate::Mods;

/// How much the program wants to hear about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MouseReport {
    /// Presses and releases (mode 1000).
    Click,
    /// Also motion while a button is held (mode 1002).
    Drag,
    /// All motion (mode 1003).
    Motion,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseEncoding {
    /// `CSI M` with one byte per value; coordinates past 223 can't be sent.
    Normal,
    /// `CSI M` with coordinates as UTF-8 (mode 1005).
    Utf8,
    /// `CSI < b ; x ; y M/m` (mode 1006).
    Sgr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MouseTracking {
    pub report: MouseReport,
    pub encoding: MouseEncoding,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
    WheelUp,
    WheelDown,
    /// Motion with no button held.
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseEvent {
    Press(MouseButton),
    Release(MouseButton),
    /// Motion; the button is the one held, or `None`.
    Move(MouseButton),
}

impl MouseTracking {
    /// Whether this event should be reported at all.
    pub fn wants(&self, event: MouseEvent) -> bool {
        match event {
            MouseEvent::Press(_) | MouseEvent::Release(_) => true,
            MouseEvent::Move(MouseButton::None) => self.report == MouseReport::Motion,
            MouseEvent::Move(_) => self.report >= MouseReport::Drag,
        }
    }
}

/// Encodes a pointer event at a zero-based cell. `None` when the event isn't
/// wanted or can't be expressed (a far coordinate in the normal encoding).
pub fn encode(
    tracking: MouseTracking,
    event: MouseEvent,
    col: u16,
    row: u16,
    mods: Mods,
) -> Option<Vec<u8>> {
    if !tracking.wants(event) {
        return None;
    }
    let button = match event {
        MouseEvent::Press(b) | MouseEvent::Release(b) | MouseEvent::Move(b) => b,
    };
    // Wheel "releases" don't exist.
    if matches!(
        event,
        MouseEvent::Release(MouseButton::WheelUp | MouseButton::WheelDown)
    ) {
        return None;
    }
    let mut code: u32 = match button {
        MouseButton::Left => 0,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
        MouseButton::None => 3,
        MouseButton::WheelUp => 64,
        MouseButton::WheelDown => 65,
    };
    let sgr = tracking.encoding == MouseEncoding::Sgr;
    if matches!(event, MouseEvent::Release(_)) && !sgr {
        code = 3;
    }
    if matches!(event, MouseEvent::Move(_)) {
        code += 32;
    }
    if mods.shift {
        code += 4;
    }
    if mods.alt {
        code += 8;
    }
    if mods.ctrl {
        code += 16;
    }
    let (x, y) = (u32::from(col) + 1, u32::from(row) + 1);
    match tracking.encoding {
        MouseEncoding::Sgr => {
            let end = if matches!(event, MouseEvent::Release(_)) {
                'm'
            } else {
                'M'
            };
            Some(format!("\x1b[<{code};{x};{y}{end}").into_bytes())
        }
        MouseEncoding::Normal => {
            if x > 223 || y > 223 {
                return None;
            }
            Some(vec![
                0x1b,
                b'[',
                b'M',
                (32 + code) as u8,
                (32 + x) as u8,
                (32 + y) as u8,
            ])
        }
        MouseEncoding::Utf8 => {
            let mut out = vec![0x1b, b'[', b'M', (32 + code) as u8];
            for v in [x, y] {
                let c = char::from_u32(32 + v)?;
                let mut buf = [0; 4];
                out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            }
            Some(out)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tracking(report: MouseReport, encoding: MouseEncoding) -> MouseTracking {
        MouseTracking { report, encoding }
    }

    #[test]
    fn sgr_encodes_presses_releases_wheel_and_modifiers() {
        let t = tracking(MouseReport::Click, MouseEncoding::Sgr);
        let none = Mods::default();
        let enc = |e, m| encode(t, e, 4, 9, m).map(|b| String::from_utf8(b).unwrap());
        assert_eq!(
            enc(MouseEvent::Press(MouseButton::Left), none).unwrap(),
            "\x1b[<0;5;10M"
        );
        assert_eq!(
            enc(MouseEvent::Release(MouseButton::Left), none).unwrap(),
            "\x1b[<0;5;10m"
        );
        assert_eq!(
            enc(MouseEvent::Press(MouseButton::Right), none).unwrap(),
            "\x1b[<2;5;10M"
        );
        assert_eq!(
            enc(MouseEvent::Press(MouseButton::WheelDown), none).unwrap(),
            "\x1b[<65;5;10M"
        );
        let ctrl = Mods {
            ctrl: true,
            ..Mods::default()
        };
        assert_eq!(
            enc(MouseEvent::Press(MouseButton::Left), ctrl).unwrap(),
            "\x1b[<16;5;10M"
        );
        assert_eq!(enc(MouseEvent::Release(MouseButton::WheelUp), none), None);
    }

    #[test]
    fn motion_is_sent_only_in_the_modes_that_ask_for_it() {
        let none = Mods::default();
        let drag = MouseEvent::Move(MouseButton::Left);
        let hover = MouseEvent::Move(MouseButton::None);
        let click = tracking(MouseReport::Click, MouseEncoding::Sgr);
        let drags = tracking(MouseReport::Drag, MouseEncoding::Sgr);
        let all = tracking(MouseReport::Motion, MouseEncoding::Sgr);
        assert_eq!(encode(click, drag, 0, 0, none), None);
        assert_eq!(encode(drags, drag, 0, 0, none).unwrap(), b"\x1b[<32;1;1M");
        assert_eq!(encode(drags, hover, 0, 0, none), None);
        assert_eq!(encode(all, hover, 0, 0, none).unwrap(), b"\x1b[<35;1;1M");
    }

    #[test]
    fn normal_encoding_uses_offset_bytes_and_drops_far_cells() {
        let t = tracking(MouseReport::Click, MouseEncoding::Normal);
        let none = Mods::default();
        assert_eq!(
            encode(t, MouseEvent::Press(MouseButton::Left), 0, 0, none).unwrap(),
            vec![0x1b, b'[', b'M', 32, 33, 33]
        );
        assert_eq!(
            encode(t, MouseEvent::Release(MouseButton::Left), 1, 2, none).unwrap(),
            vec![0x1b, b'[', b'M', 35, 34, 35]
        );
        assert_eq!(
            encode(t, MouseEvent::Press(MouseButton::Left), 300, 0, none),
            None
        );
        let utf8 = tracking(MouseReport::Click, MouseEncoding::Utf8);
        let far = encode(utf8, MouseEvent::Press(MouseButton::Left), 300, 0, none).unwrap();
        assert_eq!(&far[..4], &[0x1b, b'[', b'M', 32]);
        assert_eq!(
            std::str::from_utf8(&far[4..]).unwrap().chars().next(),
            char::from_u32(333)
        );
    }
}
