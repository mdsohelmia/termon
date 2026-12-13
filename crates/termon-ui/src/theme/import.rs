//! Themes from files: Warp themes the user imported, kept in the data
//! folder and loaded at every launch.

use std::path::{Path, PathBuf};

use gpui_kit::App;
use gpui_kit::component::ThemeRegistry;

use super::{remember_palette, warp};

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
        match read_and_convert(&path) {
            Ok(converted) => {
                match ThemeRegistry::global_mut(cx).load_themes_from_str(&converted.json) {
                    Ok(_) => remember_palette(&converted, cx),
                    Err(error) => {
                        tracing::warn!(path = %path.display(), %error, "imported theme didn’t load");
                    }
                }
            }
            Err(error) => tracing::warn!(path = %path.display(), %error, "skipping imported theme"),
        }
    }
}

/// Warp's own theme folder, if it exists on this machine.
pub(crate) fn warp_themes_dir() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    let mut candidates = vec![home.join(".warp/themes")];
    if let Some(data) = std::env::var_os("XDG_DATA_HOME") {
        candidates.push(PathBuf::from(data).join("warp-terminal/themes"));
    }
    candidates.push(home.join(".local/share/warp-terminal/themes"));
    candidates.into_iter().find(|dir| dir.is_dir())
}

/// `.yaml`/`.yml` files under `dir`, at most `depth` folders deep.
pub(crate) fn theme_files(dir: &Path, depth: usize) -> std::io::Result<Vec<PathBuf>> {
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
                    .is_some_and(|ext| {
                        ext.eq_ignore_ascii_case("yaml") || ext.eq_ignore_ascii_case("yml")
                    })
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

fn read_and_convert(path: &Path) -> Result<warp::Converted, String> {
    let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if size > warp::MAX_THEME_BYTES as u64 {
        return Err("The file is too large to be a theme.".into());
    }
    let yaml =
        std::fs::read_to_string(path).map_err(|_| "Couldn’t read the file as text.".to_string())?;
    warp::convert(&yaml, &stem(path))
}

/// The outcome of importing theme files.
#[derive(Debug, Default)]
pub(crate) struct ImportReport {
    /// Name and whether it is a dark theme.
    pub(crate) imported: Vec<(String, bool)>,
    pub(crate) failed: Vec<(String, String)>,
}

/// Validates each file, copies the good ones into the themes folder (so they
/// load on every launch) and returns them converted. Runs off the UI thread.
pub(crate) fn import_files(
    paths: Vec<PathBuf>,
    themes_dir: PathBuf,
) -> (Vec<warp::Converted>, Vec<(String, String)>) {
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
        let result = read_and_convert(&path).and_then(|theme| {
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
            std::fs::copy(&path, themes_dir.join(format!("{slug}.yaml")))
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

/// Registers converted themes; returns their names.
pub(crate) fn register(themes: Vec<warp::Converted>, cx: &mut App) -> ImportReport {
    let mut report = ImportReport::default();
    for theme in themes {
        match ThemeRegistry::global_mut(cx).load_themes_from_str(&theme.json) {
            Ok(_) => {
                remember_palette(&theme, cx);
                report.imported.push((theme.name, theme.dark));
            }
            Err(error) => report.failed.push((theme.name, error.to_string())),
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::BUNDLED_WARP_THEMES;

    #[test]
    fn importing_copies_valid_themes_and_reports_bad_ones() {
        let root = std::env::temp_dir().join(format!("termon-theme-import-{}", std::process::id()));
        let source = root.join("source");
        let target = root.join("themes");
        std::fs::create_dir_all(&source).unwrap();
        let good = source.join("My Theme.yaml");
        std::fs::write(&good, BUNDLED_WARP_THEMES[0].1).unwrap();
        let bad = source.join("broken.yml");
        std::fs::write(&bad, "background: [").unwrap();

        let files = theme_files(&source, 1).unwrap();
        assert_eq!(files.len(), 2);
        let (converted, failed) = import_files(files, target.clone());
        assert_eq!(converted.len(), 1);
        assert_eq!(converted[0].name, "My Theme");
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].0, "broken");
        // Saved under a plain file name so it loads on the next launch.
        assert!(target.join("my_theme.yaml").is_file());

        std::fs::remove_dir_all(&root).ok();
    }
}
