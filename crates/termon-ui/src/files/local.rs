//! The "This Mac" pane of a full-width Files tab: a plain browser of local
//! folders to drag files to and from.

use std::path::{Path, PathBuf};

use gpui_kit::assets::IconName;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, h_flex};
use gpui_kit::{
    App, Context, IntoElement, ParentElement as _, Render, ScrollHandle, SharedString, Styled as _,
    Window, div, px,
};

use super::listing::{Item, Listing};

/// What a local pane shows.
pub(crate) struct LocalPane {
    pub(crate) dir: PathBuf,
    pub(crate) listing: Listing,
    pub(crate) error: Option<String>,
    pub(crate) scroll: ScrollHandle,
}

impl LocalPane {
    pub(crate) fn new(dir: PathBuf, show_hidden: bool) -> Self {
        let mut pane = Self {
            dir: dir.clone(),
            listing: Listing::new(show_hidden),
            error: None,
            scroll: ScrollHandle::new(),
        };
        pane.open(dir);
        pane
    }

    /// Lists `dir` (on failure, keeps the previous folder and says why).
    pub(crate) fn open(&mut self, dir: PathBuf) -> bool {
        match read_folder(&dir) {
            Ok(items) => {
                if dir != self.dir {
                    self.listing.clear();
                    self.scroll.set_offset(gpui_kit::point(px(0.), px(0.)));
                }
                self.dir = dir;
                self.listing.set_items(items);
                self.error = None;
                true
            }
            Err(error) => {
                self.error = Some(format!("Couldn’t open {}: {error}", dir.display()));
                false
            }
        }
    }

    pub(crate) fn refresh(&mut self) {
        self.open(self.dir.clone());
    }

    pub(crate) fn up(&mut self) {
        if let Some(parent) = self.dir.parent() {
            let from = self
                .dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned());
            if self.open(parent.to_path_buf())
                && let Some(from) = from
            {
                self.listing.reveal(&from);
            }
        }
    }

    /// Opens a typed path: `~` is the home folder, relative paths start
    /// from the folder shown.
    pub(crate) fn go_to(&mut self, typed: &str, home: Option<&Path>) -> bool {
        let typed = typed.trim();
        if typed.is_empty() {
            return false;
        }
        let path = match (typed.strip_prefix('~'), home) {
            (Some(rest), Some(home)) if rest.is_empty() || rest.starts_with('/') => {
                home.join(rest.trim_start_matches('/'))
            }
            _ => self.dir.join(typed),
        };
        self.open(path)
    }

    pub(crate) fn path_of(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
}

/// Everything in a folder, dot files included (the listing hides them).
/// Links are followed, so a link to a folder opens like one.
pub(crate) fn read_folder(dir: &Path) -> std::io::Result<Vec<Item>> {
    let mut items = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let Ok(entry) = entry else { continue };
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let link = entry.file_type().is_ok_and(|t| t.is_symlink());
        let Ok(meta) = std::fs::metadata(entry.path()) else {
            continue;
        };
        items.push(Item {
            name,
            folder: meta.is_dir(),
            file: meta.is_file(),
            link,
            size: if meta.is_file() { meta.len() } else { 0 },
            modified: meta.modified().ok(),
        });
    }
    Ok(items)
}

/// What rows from one pane carry while dragged to the other.
#[derive(Debug, Clone)]
pub(crate) enum DraggedFile {
    /// Files on this computer, to upload.
    Local(Vec<PathBuf>),
    /// Files in the server folder shown, to download.
    Remote(Vec<String>),
}

impl DraggedFile {
    /// "notes.txt", or "3 files".
    pub(crate) fn label(&self) -> SharedString {
        let names: Vec<String> = match self {
            Self::Local(paths) => paths
                .iter()
                .map(|p| {
                    p.file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default()
                })
                .collect(),
            Self::Remote(names) => names.clone(),
        };
        match names.as_slice() {
            [one] => one.clone().into(),
            many => format!("{} files", many.len()).into(),
        }
    }
}

/// The chip under the pointer while dragging a row.
pub(crate) struct DragChip(pub(crate) SharedString);

impl Render for DragChip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        chip(self.0.clone(), cx)
    }
}

fn chip(name: SharedString, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    h_flex()
        .gap_1p5()
        .px_2()
        .py_1()
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.border)
        .bg(theme.popover)
        .shadow_md()
        .text_xs()
        .child(Icon::new(IconName::File).xsmall())
        .child(div().max_w(px(240.)).truncate().child(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_folders_list_everything_and_open_typed_paths() {
        let dir = std::env::temp_dir().join(format!("termon-local-pane-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src/deep")).unwrap();
        std::fs::write(dir.join("b.txt"), b"12").unwrap();
        std::fs::write(dir.join(".env"), b"secret").unwrap();
        let items = read_folder(&dir).unwrap();
        assert_eq!(items.len(), 3, "dot files are read; the listing hides them");
        let b = items.iter().find(|i| i.name == "b.txt").unwrap();
        assert!(b.file && !b.folder && b.size == 2 && b.modified.is_some());

        let mut pane = LocalPane::new(dir.join("src"), false);
        pane.up();
        assert_eq!(pane.dir, dir);
        assert!(
            pane.listing.is_selected("src"),
            "coming up selects the folder left"
        );
        assert_eq!(
            pane.listing
                .visible()
                .map(|i| i.name.as_str())
                .collect::<Vec<_>>(),
            ["src", "b.txt"]
        );
        assert!(!pane.go_to("missing", None));
        assert_eq!(
            pane.dir, dir,
            "a folder that can't be read keeps the old one"
        );
        assert!(pane.error.is_some());
        assert!(pane.go_to("src/deep", None), "relative to the folder shown");
        assert_eq!(pane.dir, dir.join("src/deep"));
        assert!(pane.go_to("~/src", Some(&dir)));
        assert_eq!(pane.dir, dir.join("src"));
        assert!(pane.go_to(dir.to_str().unwrap(), None));
        assert_eq!(pane.dir, dir);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
