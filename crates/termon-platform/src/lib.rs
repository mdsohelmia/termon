//! Operating system integration: where Termon keeps its data, how that
//! data is protected on disk, and the `PATH` for tools Termon starts.

mod tool_path;

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use thiserror::Error;

pub use tool_path::{find_program, tool_path};

/// Environment variable that overrides the data directory (development, tests,
/// portable installs).
pub const DATA_DIR_ENV: &str = "TERMON_DATA_DIR";

/// The database's file name before the rename from Terminus to Termon.
const LEGACY_DATABASE: &str = "terminus.db";

#[derive(Debug, Error)]
pub enum PlatformError {
    #[error("couldn’t determine a home directory for application data")]
    NoHomeDirectory,
    #[error("couldn’t prepare {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
}

/// Locations of Termon files on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    data_dir: PathBuf,
    /// Where the app kept its data when it was called Terminus.
    legacy_dir: Option<PathBuf>,
}

impl AppPaths {
    /// Resolves the platform data directory, honoring [`DATA_DIR_ENV`].
    ///
    /// - macOS: `~/Library/Application Support/dev.termon.Termon`
    /// - Linux: `$XDG_DATA_HOME/termon` (usually `~/.local/share/termon`)
    pub fn resolve() -> Result<Self, PlatformError> {
        if let Some(dir) = std::env::var_os(DATA_DIR_ENV).filter(|dir| !dir.is_empty()) {
            return Ok(Self::at(PathBuf::from(dir)));
        }
        let dirs = directories::ProjectDirs::from("dev", "termon", "Termon")
            .ok_or(PlatformError::NoHomeDirectory)?;
        let legacy = directories::ProjectDirs::from("dev", "terminus", "Terminus")
            .map(|dirs| dirs.data_dir().to_path_buf());
        Ok(Self {
            data_dir: dirs.data_dir().to_path_buf(),
            legacy_dir: legacy,
        })
    }

    /// Uses an explicit data directory.
    pub fn at(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            legacy_dir: None,
        }
    }

    /// Uses explicit current and pre-rename data directories (tests).
    pub fn with_legacy(data_dir: PathBuf, legacy_dir: PathBuf) -> Self {
        Self {
            data_dir,
            legacy_dir: Some(legacy_dir),
        }
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// The SQLite database holding hosts, settings and layouts.
    pub fn database_file(&self) -> PathBuf {
        self.data_dir.join("termon.db")
    }

    /// Creates the data directory if needed and restricts it to the current
    /// user. Data from before the rename (Terminus) is moved in first: the
    /// old folder when there's no new one yet, and the old database name.
    /// Returns `true` when anything was moved.
    pub fn ensure_data_dir(&self) -> Result<bool, PlatformError> {
        let mut moved = false;
        if let Some(legacy) = &self.legacy_dir
            && legacy.is_dir()
            && !self.data_dir.exists()
        {
            if let Some(parent) = self.data_dir.parent() {
                fs::create_dir_all(parent).map_err(|source| PlatformError::Io {
                    path: parent.to_path_buf(),
                    source,
                })?;
            }
            fs::rename(legacy, &self.data_dir).map_err(|source| PlatformError::Io {
                path: legacy.clone(),
                source,
            })?;
            moved = true;
        }
        let database = self.database_file();
        let old = self.data_dir.join(LEGACY_DATABASE);
        if old.is_file() && !database.exists() {
            // SQLite's companions move with it, or the WAL's pages are lost.
            for (from, to) in sqlite_companions(&old)
                .into_iter()
                .zip(sqlite_companions(&database))
            {
                if from.exists() {
                    fs::rename(&from, &to).map_err(|source| PlatformError::Io {
                        path: from.clone(),
                        source,
                    })?;
                }
            }
            moved = true;
        }
        self.create_private_dir()?;
        Ok(moved)
    }

    fn create_private_dir(&self) -> Result<(), PlatformError> {
        fs::create_dir_all(&self.data_dir).map_err(|source| PlatformError::Io {
            path: self.data_dir.clone(),
            source,
        })?;
        restrict_to_owner(&self.data_dir, true)
    }
}

/// A SQLite database file and its `-wal` and `-shm` companions, which may
/// not exist.
pub fn sqlite_companions(database: &Path) -> [PathBuf; 3] {
    ["", "-wal", "-shm"].map(|suffix| {
        let mut file = database.as_os_str().to_owned();
        file.push(suffix);
        PathBuf::from(file)
    })
}

/// Restricts `path` to the current user: `0700` for directories, `0600` for
/// files. A missing file is not an error, so callers can apply this to SQLite's
/// optional `-wal`/`-shm` companions.
///
/// On non-Unix platforms this is a no-op; per-user profile ACLs apply.
pub fn restrict_to_owner(path: &Path, is_dir: bool) -> Result<(), PlatformError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = if is_dir { 0o700 } else { 0o600 };
        match fs::set_permissions(path, fs::Permissions::from_mode(mode)) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(source) => Err(PlatformError::Io {
                path: path.to_path_buf(),
                source,
            }),
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (path, is_dir);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("termon-platform-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn data_from_before_the_rename_is_moved_in_once() {
        let root = temp_dir("legacy");
        let legacy = root.join("dev.terminus.Terminus");
        let current = root.join("dev.termon.Termon");
        fs::create_dir_all(legacy.join("themes")).unwrap();
        fs::write(legacy.join("terminus.db"), b"db").unwrap();
        fs::write(legacy.join("terminus.db-wal"), b"wal").unwrap();
        fs::write(legacy.join("themes/a.yaml"), b"t").unwrap();

        let paths = AppPaths::with_legacy(current.clone(), legacy.clone());
        assert!(paths.ensure_data_dir().unwrap());
        assert!(!legacy.exists());
        assert_eq!(fs::read(current.join("termon.db")).unwrap(), b"db");
        assert_eq!(fs::read(current.join("termon.db-wal")).unwrap(), b"wal");
        assert!(current.join("themes/a.yaml").exists());
        assert!(!current.join("terminus.db").exists());

        // A second start changes nothing; a reappearing old folder is left alone.
        fs::create_dir_all(&legacy).unwrap();
        assert!(!paths.ensure_data_dir().unwrap());
        assert!(legacy.exists());
        assert_eq!(fs::read(current.join("termon.db")).unwrap(), b"db");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_dev_folder_with_the_old_database_name_is_renamed() {
        let dir = temp_dir("old-db");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("terminus.db"), b"db").unwrap();
        let paths = AppPaths::at(dir.clone());
        assert!(paths.ensure_data_dir().unwrap());
        assert_eq!(fs::read(dir.join("termon.db")).unwrap(), b"db");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sqlite_companions_sit_beside_the_database() {
        assert_eq!(
            sqlite_companions(Path::new("/tmp/x/termon.db")),
            [
                PathBuf::from("/tmp/x/termon.db"),
                PathBuf::from("/tmp/x/termon.db-wal"),
                PathBuf::from("/tmp/x/termon.db-shm"),
            ]
        );
    }

    #[test]
    fn database_lives_in_data_dir() {
        let paths = AppPaths::at(PathBuf::from("/tmp/x"));
        assert_eq!(paths.database_file(), PathBuf::from("/tmp/x/termon.db"));
    }

    #[cfg(unix)]
    #[test]
    fn data_dir_is_private() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = temp_dir("private").join("nested");
        let paths = AppPaths::at(dir.clone());
        paths.ensure_data_dir().unwrap();
        let mode = fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);

        let file = dir.join("f");
        fs::write(&file, b"x").unwrap();
        restrict_to_owner(&file, false).unwrap();
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );

        // Missing companions are fine.
        restrict_to_owner(&dir.join("missing"), false).unwrap();
        fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }
}
