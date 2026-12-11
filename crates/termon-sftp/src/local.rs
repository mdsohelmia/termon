//! Writing downloads into a local folder without replacing anything.

use std::{
    io,
    path::{Path, PathBuf},
};

/// Most `name (n).ext` variants tried before giving up.
const MAX_VARIANTS: u32 = 1000;

/// `name`, then `name (1).ext`, `name (2).ext` … The extension starts at the
/// first dot after the first character, so `a.tar.gz` becomes
/// `a (1).tar.gz` and `.bashrc` becomes `.bashrc (1)`.
pub(crate) fn variant(name: &str, n: u32) -> String {
    if n == 0 {
        return name.to_owned();
    }
    match name.char_indices().skip(1).find(|&(_, c)| c == '.') {
        Some((dot, _)) => format!("{} ({n}){}", &name[..dot], &name[dot..]),
        None => format!("{name} ({n})"),
    }
}

/// Creates a new hidden partial file for `name` in `dir`, never opening an
/// existing one.
pub(crate) async fn create_partial(
    dir: &Path,
    name: &str,
) -> io::Result<(PathBuf, tokio::fs::File)> {
    for n in 0..MAX_VARIANTS {
        let path = dir.join(format!(".{}.termon-part", variant(name, n)));
        match tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .await
        {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "no free file name",
    ))
}

/// Gives the finished `partial` its real name in `dir`: `name`, or the
/// first free variant. Never replaces a file. Hard links make the "is it
/// free" check and the naming one step; file systems without hard links
/// fall back to a check then a rename.
pub(crate) fn publish(partial: &Path, dir: &Path, name: &str) -> io::Result<PathBuf> {
    for n in 0..MAX_VARIANTS {
        let target = dir.join(variant(name, n));
        match std::fs::hard_link(partial, &target) {
            Ok(()) => {
                std::fs::remove_file(partial)?;
                return Ok(target);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(_) => {
                if std::fs::symlink_metadata(&target).is_ok() {
                    continue;
                }
                std::fs::rename(partial, &target)?;
                return Ok(target);
            }
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "no free file name",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variants_keep_the_extension() {
        assert_eq!(variant("notes.txt", 0), "notes.txt");
        assert_eq!(variant("notes.txt", 1), "notes (1).txt");
        assert_eq!(variant("a.tar.gz", 2), "a (2).tar.gz");
        assert_eq!(variant(".bashrc", 1), ".bashrc (1)");
        assert_eq!(variant("Makefile", 3), "Makefile (3)");
    }

    #[tokio::test]
    async fn publishing_never_replaces_a_file() {
        let dir = std::env::temp_dir().join(format!("termon-sftp-local-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("report.pdf"), b"mine").unwrap();

        let (partial, _) = create_partial(&dir, "report.pdf").await.unwrap();
        std::fs::write(&partial, b"theirs").unwrap();
        let saved = publish(&partial, &dir, "report.pdf").unwrap();

        assert_eq!(saved, dir.join("report (1).pdf"));
        assert_eq!(std::fs::read(dir.join("report.pdf")).unwrap(), b"mine");
        assert_eq!(std::fs::read(&saved).unwrap(), b"theirs");
        assert!(!partial.exists(), "the partial file is gone");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
