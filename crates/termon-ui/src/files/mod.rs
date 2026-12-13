//! The Files panel beside a terminal: the server's files over SFTP, on the
//! tab's own connection, with uploads and downloads.

mod listing;

/// Scrolls a file list back to its first row.
fn scroll_to_top(scroll: &gpui_kit::UniformListScrollHandle) {
    scroll
        .0
        .borrow()
        .base_handle
        .set_offset(gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(0.)));
}
mod local;
mod page;
mod panel;
mod transfers;

use std::path::{Path, PathBuf};

use gpui_kit::{App, Global};

pub(crate) use local::DragChip;
pub(crate) use page::FilesPage;
pub(crate) use panel::{FilesPanel, FilesPanelEvent};

/// Where downloads go when no folder is chosen. Tests point it at a
/// scratch folder; otherwise it's the user's Downloads folder.
pub(crate) struct DownloadFolder(pub(crate) PathBuf);

impl Global for DownloadFolder {}

pub(crate) fn download_folder(cx: &App) -> PathBuf {
    if let Some(folder) = cx.try_global::<DownloadFolder>() {
        return folder.0.clone();
    }
    directories::UserDirs::new()
        .and_then(|dirs| {
            dirs.download_dir()
                .map(Path::to_path_buf)
                .or_else(|| Some(dirs.home_dir().to_path_buf()))
        })
        .unwrap_or_else(std::env::temp_dir)
}

/// Where the "This Mac" pane starts. Tests point it at a scratch folder;
/// otherwise it's the home folder.
pub(crate) struct LocalFolder(pub(crate) PathBuf);

impl Global for LocalFolder {}

pub(crate) fn local_start(cx: &App) -> Option<PathBuf> {
    cx.try_global::<LocalFolder>()
        .map(|folder| folder.0.clone())
}

/// Whether file panes show dot files. Shared by every pane, so a new tab
/// opens the way the last one was left (for this run of the app).
#[derive(Default)]
pub(crate) struct ShowHidden(pub(crate) bool);

impl Global for ShowHidden {}

pub(crate) fn show_hidden(cx: &App) -> bool {
    cx.try_global::<ShowHidden>().is_some_and(|s| s.0)
}

/// A path typed into the server's path bar: `~` is `home`, a relative path
/// starts from `current`, and `.`/`..` are resolved.
pub(crate) fn resolve_remote(
    typed: &str,
    current: &termon_core::RemotePath,
    home: Option<&termon_core::RemotePath>,
) -> Option<termon_core::RemotePath> {
    let typed = typed.trim();
    if typed.is_empty() {
        return None;
    }
    let joined = if typed.starts_with('/') {
        typed.to_owned()
    } else if let Some(rest) = typed
        .strip_prefix('~')
        .filter(|rest| rest.is_empty() || rest.starts_with('/'))
    {
        format!("{}/{rest}", home?.as_str())
    } else {
        format!("{}/{typed}", current.as_str())
    };
    termon_core::RemotePath::parse(&joined)
}

/// A modification time the way the Finder lists it, in local time:
/// `Today 14:30`, `Yesterday 09:05`, `3 Dec 18:20`, or `3 Dec 2025` for
/// other years.
pub(crate) fn short_date(time: std::time::SystemTime) -> String {
    let zone = jiff::tz::TimeZone::system();
    let now = jiff::Timestamp::now().to_zoned(zone.clone());
    date_from(time, &now).unwrap_or_default()
}

fn date_from(time: std::time::SystemTime, now: &jiff::Zoned) -> Option<String> {
    let when = jiff::Timestamp::try_from(time)
        .ok()?
        .to_zoned(now.time_zone().clone());
    let today = now.date();
    let day = when.date();
    Some(if day == today {
        when.strftime("Today %H:%M").to_string()
    } else if today.yesterday().ok() == Some(day) {
        when.strftime("Yesterday %H:%M").to_string()
    } else if day.year() == today.year() {
        when.strftime("%-d %b %H:%M").to_string()
    } else {
        when.strftime("%-d %b %Y").to_string()
    })
}

/// `1.4 MB`, `820 KB`, `12 B`, in powers of 1000 like Finder.
pub(crate) fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["KB", "MB", "GB", "TB", "PB"];
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1000.;
    let mut unit = 0;
    while value >= 999.95 && unit < UNITS.len() - 1 {
        value /= 1000.;
        unit += 1;
    }
    if value < 10. {
        format!("{value:.1} {}", UNITS[unit])
    } else {
        format!("{value:.0} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::{date_from, human_size, resolve_remote};
    use termon_core::RemotePath;

    #[test]
    fn typed_server_paths_resolve_from_here_or_home() {
        let here = RemotePath::parse("/srv/app").unwrap();
        let home = RemotePath::parse("/root").unwrap();
        let go = |typed| resolve_remote(typed, &here, Some(&home)).map(|p| p.to_string());
        assert_eq!(go("/etc/nginx/"), Some("/etc/nginx".into()));
        assert_eq!(go("logs"), Some("/srv/app/logs".into()));
        assert_eq!(go("../www/./html"), Some("/srv/www/html".into()));
        assert_eq!(go("~"), Some("/root".into()));
        assert_eq!(go("~/.ssh"), Some("/root/.ssh".into()));
        assert_eq!(
            go("~backup"),
            Some("/srv/app/~backup".into()),
            "a name, not a home"
        );
        assert_eq!(go("  "), None);
        assert_eq!(resolve_remote("~", &here, None), None);
    }

    #[test]
    fn dates_read_like_the_finder() {
        let zone = jiff::tz::TimeZone::UTC;
        let now = jiff::civil::date(2026, 12, 11)
            .at(15, 0, 0, 0)
            .to_zoned(zone)
            .unwrap();
        let at = |y, m, d, h, min| {
            std::time::SystemTime::from(
                jiff::civil::date(y, m, d)
                    .at(h, min, 0, 0)
                    .to_zoned(jiff::tz::TimeZone::UTC)
                    .unwrap()
                    .timestamp(),
            )
        };
        assert_eq!(
            date_from(at(2026, 12, 11, 9, 5), &now).unwrap(),
            "Today 09:05"
        );
        assert_eq!(
            date_from(at(2026, 12, 10, 23, 59), &now).unwrap(),
            "Yesterday 23:59"
        );
        assert_eq!(
            date_from(at(2026, 3, 4, 18, 20), &now).unwrap(),
            "4 Mar 18:20"
        );
        assert_eq!(
            date_from(at(2025, 3, 4, 18, 20), &now).unwrap(),
            "4 Mar 2025"
        );
    }

    #[test]
    fn sizes_read_like_finder() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(999), "999 B");
        assert_eq!(human_size(1_000), "1.0 KB");
        assert_eq!(human_size(1_440_000), "1.4 MB");
        assert_eq!(human_size(820_000), "820 KB");
        assert_eq!(human_size(999_999), "1.0 MB");
        assert_eq!(human_size(3_200_000_000), "3.2 GB");
    }
}
