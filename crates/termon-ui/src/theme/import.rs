//! Themes from files: Termon theme files the user imported, kept in the
//! data folder and loaded at every launch.

use std::path::{Path, PathBuf};

use gpui_kit::App;

use super::file::{self, ThemeFile};

/// Most theme files read from one folder during an import.
const MAX_IMPORT_FILES: usize = 500;

/// Where imported themes are kept: `<data folder>/themes`.
pub(crate) fn user_themes_dir(cx: &App) -> PathBuf {
    crate::core(cx).paths().data_dir().join("themes")
}

/// Loads themes imported earlier. A broken file is logged and skipped; it
/// never stops the app from starting.
pub(crate) fn load_user_themes(cx: &mut App) {
    let dir = user_themes_dir(cx);
    let Ok(files) = theme_files(&dir, 1) else {
        return;
    };
    for path in files {
        match read(&path) {
            Ok(theme) => {
                if let Err(error) = super::load(&theme, cx) {
                    tracing::warn!(path = %path.display(), %error, "imported theme didn’t load");
                }
            }
            Err(error) => tracing::warn!(path = %path.display(), %error, "skipping imported theme"),
        }
    }
}

/// `.json` files under `dir`, at most `depth` folders deep.
fn theme_files(dir: &Path, depth: usize) -> std::io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    let mut pending = vec![(dir.to_path_buf(), depth)];
    while let Some((dir, depth)) = pending.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let path = entry.path();
            if kind.is_dir() && depth > 1 {
                pending.push((path, depth - 1));
            } else if kind.is_file()
                && path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
            {
                files.push(path);
                if files.len() >= MAX_IMPORT_FILES {
                    return Ok(files);
                }
            }
        }
    }
    files.sort();
    Ok(files)
}

fn stem(path: &Path) -> String {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("theme")
        .to_string()
}

fn read(path: &Path) -> Result<ThemeFile, String> {
    let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if size > file::MAX_THEME_BYTES as u64 {
        return Err("The file is too large to be a theme.".into());
    }
    let json =
        std::fs::read_to_string(path).map_err(|_| "Couldn’t read the file as text.".to_string())?;
    file::parse(&json)
}

/// The outcome of importing theme files.
#[derive(Debug, Default)]
pub(crate) struct ImportReport {
    /// Name and whether it is a dark theme.
    pub(crate) imported: Vec<(String, bool)>,
    pub(crate) failed: Vec<(String, String)>,
}

/// Validates each file, copies the good ones into the themes folder (so they
/// load on every launch) and returns them checked. Runs off the UI thread.
pub(crate) fn import_files(
    paths: Vec<PathBuf>,
    themes_dir: PathBuf,
) -> (Vec<ThemeFile>, Vec<(String, String)>) {
    let mut converted = Vec::new();
    let mut failed = Vec::new();
    if let Err(error) = std::fs::create_dir_all(&themes_dir) {
        let message = format!("Couldn’t create the themes folder: {error}");
        return (
            converted,
            paths.iter().map(|p| (stem(p), message.clone())).collect(),
        );
    }
    for path in paths {
        let result = read(&path).and_then(|theme| {
            // A plain file name: letters, digits, `-` and `_` only.
            let slug: String = stem(&path)
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || c == '-' {
                        c.to_ascii_lowercase()
                    } else {
                        '_'
                    }
                })
                .collect();
            std::fs::copy(&path, themes_dir.join(format!("{slug}.json")))
                .map_err(|error| format!("Couldn’t save a copy: {error}"))?;
            Ok(theme)
        });
        match result {
            Ok(theme) => converted.push(theme),
            Err(error) => failed.push((stem(&path), error)),
        }
    }
    (converted, failed)
}

/// Registers checked theme files; returns their themes' names.
pub(crate) fn register(files: Vec<ThemeFile>, cx: &mut App) -> ImportReport {
    let mut report = ImportReport::default();
    for theme in files {
        match super::load(&theme, cx) {
            Ok(()) => report
                .imported
                .extend(theme.themes.iter().map(|t| (t.name.clone(), t.dark))),
            Err(error) => {
                let names: Vec<_> = theme.themes.iter().map(|t| t.name.as_str()).collect();
                report.failed.push((names.join(", "), error.to_string()));
            }
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::BUNDLED_THEMES;

    #[test]
    fn importing_copies_valid_themes_and_reports_bad_ones() {
        let root = std::env::temp_dir().join(format!("termon-theme-import-{}", std::process::id()));
        let source = root.join("source");
        let target = root.join("themes");
        std::fs::create_dir_all(&source).unwrap();
        let good = source.join("My Theme.json");
        std::fs::write(&good, BUNDLED_THEMES[0].1).unwrap();
        let bad = source.join("broken.json");
        std::fs::write(&bad, "{\"themes\": [").unwrap();
        // Other formats aren't picked up at all.
        std::fs::write(source.join("warp.yaml"), "background: \"#000000\"").unwrap();

        let files = theme_files(&source, 1).unwrap();
        assert_eq!(files.len(), 2);
        let (converted, failed) = import_files(files, target.clone());
        assert_eq!(converted.len(), 1);
        assert_eq!(converted[0].themes[0].name, "Termon Dark");
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].0, "broken");
        // Saved under a plain file name so it loads on the next launch.
        assert!(target.join("my_theme.json").is_file());

        std::fs::remove_dir_all(&root).ok();
    }
}
