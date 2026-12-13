use std::borrow::Cow;

use gpui_kit::{AssetSource, Result, SharedString};

// Lucide icons Termon uses beyond GPUI Kit's default component set. Only these
// SVGs are embedded; everything else falls back to the default `Assets`.
gpui_kit::assets::icon_assets!(
    TermonIcons,
    [
        CircleStop,
        Clock,
        Cloud,
        CornerDownRight,
        CornerLeftUp,
        Database,
        Download,
        FileSymlink,
        Flag,
        FolderPlus,
        FolderSymlink,
        Globe,
        HardDrive,
        KeyRound,
        Lightbulb,
        Maximize2,
        MessageSquarePlus,
        Minimize2,
        Monitor,
        Pencil,
        SendHorizontal,
        Server,
        ShieldCheck,
        ShieldOff,
        Sparkles,
        SquarePen,
        StickyNote,
        Tag,
        Tags,
        Terminal,
        Upload,
        User,
        X,
    ]
);

/// Operating system logos (Simple Icons, CC0), served at `icons/os/<slug>.svg`.
macro_rules! os_icons {
    ($($slug:literal),* $(,)?) => {
        const OS_ICONS: &[(&str, &[u8])] = &[
            $((concat!("icons/os/", $slug, ".svg"),
               include_bytes!(concat!("../../../assets/icons/os/", $slug, ".svg")))),*
        ];
    };
}

os_icons!(
    "alpinelinux",
    "apple",
    "archlinux",
    "centos",
    "debian",
    "fedora",
    "freebsd",
    "kalilinux",
    "linux",
    "opensuse",
    "raspberrypi",
    "redhat",
    "rockylinux",
    "ubuntu",
    "windows",
);

#[cfg(test)]
pub(crate) fn os_icon_bytes(path: &str) -> Option<&'static [u8]> {
    OS_ICONS
        .iter()
        .find(|(p, _)| *p == path)
        .map(|(_, bytes)| *bytes)
}

/// The application's asset source: Termon icons first, then GPUI Kit's.
pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some((_, bytes)) = OS_ICONS.iter().find(|(p, _)| *p == path) {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        if let Some(bytes) = TermonIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(TermonIcons.list(path)?);
        paths.extend(
            OS_ICONS
                .iter()
                .filter(|(p, _)| p.starts_with(path))
                .map(|(p, _)| SharedString::from(*p)),
        );
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

#[cfg(test)]
mod tests {
    use super::AppAssets;
    use gpui_kit::AssetSource as _;

    /// Icons outside GPUI Kit's default set render as blank space unless
    /// listed above; the Files panel's are checked here.
    #[test]
    fn the_files_icons_are_embedded() {
        for name in [
            "upload",
            "download",
            "x",
            "corner-left-up",
            "folder-symlink",
            "file-symlink",
            "pencil",
            "folder-plus",
            "folder-open",
            "square-terminal",
            "refresh-cw",
            "maximize-2",
        ] {
            let path = format!("icons/{name}.svg");
            assert!(
                AppAssets.load(&path).unwrap().is_some(),
                "{path} is not embedded"
            );
        }
    }
}
