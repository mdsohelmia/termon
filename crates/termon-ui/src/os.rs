//! Operating system logos for host tiles.

use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _};
use gpui_kit::{App, Hsla, IntoElement, ParentElement as _, Styled as _, div, rgb};
use termon_hosts::HostOs;

/// The bundled logo and brand color for `os`, or `None` for an unset OS.
fn logo(os: HostOs) -> Option<(&'static str, Option<u32>)> {
    // Brand colors from Simple Icons. `None` follows the text color (monochrome marks).
    Some(match os {
        HostOs::Unknown => return None,
        HostOs::Linux => ("icons/os/linux.svg", Some(0xFCC624)),
        HostOs::Ubuntu => ("icons/os/ubuntu.svg", Some(0xE95420)),
        HostOs::Debian => ("icons/os/debian.svg", Some(0xD70A53)),
        HostOs::Fedora => ("icons/os/fedora.svg", Some(0x51A2DA)),
        HostOs::CentOs => ("icons/os/centos.svg", Some(0x9C59B6)),
        HostOs::RedHat => ("icons/os/redhat.svg", Some(0xEE0000)),
        HostOs::Rocky => ("icons/os/rockylinux.svg", Some(0x10B981)),
        HostOs::Alpine => ("icons/os/alpinelinux.svg", Some(0x0D597F)),
        HostOs::Arch => ("icons/os/archlinux.svg", Some(0x1793D1)),
        HostOs::OpenSuse => ("icons/os/opensuse.svg", Some(0x73BA25)),
        HostOs::Kali => ("icons/os/kalilinux.svg", Some(0x557C94)),
        HostOs::RaspberryPi => ("icons/os/raspberrypi.svg", Some(0xC51A4A)),
        HostOs::FreeBsd => ("icons/os/freebsd.svg", Some(0xAB2B28)),
        HostOs::MacOs => ("icons/os/apple.svg", None),
        HostOs::Windows => ("icons/os/windows.svg", Some(0x0078D4)),
    })
}

/// A brand color nudged to stay legible on the current theme's background.
fn legible(hex: u32, cx: &App) -> Hsla {
    let mut color: Hsla = rgb(hex).into();
    if cx.theme().mode.is_dark() {
        color.l = color.l.max(0.58);
    } else {
        color.l = color.l.min(0.48);
    }
    color
}

/// The square tile that identifies a host: its OS logo in brand color on a
/// faint wash of that color, or a neutral server glyph when no OS is set.
pub(crate) fn host_tile(os: HostOs, emphasized: bool, large: bool, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let (icon, fg, bg) = match logo(os) {
        Some((path, brand)) => {
            let fg = brand
                .map(|hex| legible(hex, cx))
                .unwrap_or(theme.foreground);
            (Icon::empty().path(path), fg, fg.opacity(0.14))
        }
        None => (
            Icon::new(gpui_kit::assets::IconName::Server),
            if emphasized {
                theme.foreground
            } else {
                theme.muted_foreground
            },
            theme.accent,
        ),
    };
    let tile = div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(crate::theme::tokens::RADIUS_IMG)
        .bg(bg)
        .text_color(fg);
    if large {
        tile.size_10().child(icon.size_5())
    } else {
        tile.size_7().child(icon.small())
    }
}

/// Just the OS logo in its color, for tight spots like tabs.
pub(crate) fn os_icon(os: HostOs, cx: &App) -> impl IntoElement {
    let (icon, color) = match logo(os) {
        Some((path, brand)) => (
            Icon::empty().path(path),
            brand
                .map(|hex| legible(hex, cx))
                .unwrap_or(cx.theme().foreground),
        ),
        None => (
            Icon::new(gpui_kit::assets::IconName::SquareTerminal),
            cx.theme().muted_foreground,
        ),
    };
    div().flex_none().text_color(color).child(icon.small())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_os_but_unknown_has_a_bundled_logo() {
        for os in HostOs::ALL {
            match logo(os) {
                None => assert_eq!(os, HostOs::Unknown),
                Some((path, _)) => assert!(
                    crate::assets::os_icon_bytes(path).is_some(),
                    "{path} is not bundled"
                ),
            }
        }
    }
}
