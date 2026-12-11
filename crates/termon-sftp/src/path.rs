//! Remote paths and file names.

use std::fmt;

use crate::SftpError;

/// Checks that `name` is a single, plain file name: not empty, not `.` or
/// `..`, and without `/`, NUL or control characters. Every name that comes
/// from the server or the user passes through here before it's used, so a
/// server can't steer a download outside the chosen folder.
pub fn check_name(name: &str) -> Result<(), SftpError> {
    let bad = name.is_empty()
        || name == "."
        || name == ".."
        || name.len() > 255
        || name.chars().any(|c| c == '/' || c.is_control());
    if bad {
        Err(SftpError::BadName(name.escape_debug().to_string()))
    } else {
        Ok(())
    }
}

/// An absolute POSIX path on the server, kept normalized: no empty, `.` or
/// `..` parts and no trailing `/` (except the root itself).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RemotePath(String);

impl RemotePath {
    pub fn root() -> Self {
        Self("/".into())
    }

    /// Normalizes an absolute path; `..` above the root stays at the root.
    /// `None` for a relative path.
    pub fn parse(path: &str) -> Option<Self> {
        if !path.starts_with('/') {
            return None;
        }
        let mut parts: Vec<&str> = Vec::new();
        for part in path.split('/') {
            match part {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                part => parts.push(part),
            }
        }
        Some(Self(format!("/{}", parts.join("/"))))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_root(&self) -> bool {
        self.0 == "/"
    }

    /// The last component; `None` for the root.
    pub fn name(&self) -> Option<&str> {
        (!self.is_root()).then(|| self.0.rsplit('/').next().unwrap_or_default())
    }

    /// The containing folder; the root is its own parent.
    pub fn parent(&self) -> Self {
        match self.0.rfind('/') {
            Some(0) | None => Self::root(),
            Some(at) => Self(self.0[..at].to_owned()),
        }
    }

    /// The child `name`, which must be a plain name ([`check_name`]).
    pub fn join(&self, name: &str) -> Result<Self, SftpError> {
        check_name(name)?;
        Ok(if self.is_root() {
            Self(format!("/{name}"))
        } else {
            Self(format!("{}/{name}", self.0))
        })
    }

    /// The root and each folder down to this one, for a breadcrumb.
    pub fn ancestors(&self) -> Vec<Self> {
        let mut all = vec![Self::root()];
        let mut current = String::new();
        for part in self.0.split('/').filter(|p| !p.is_empty()) {
            current.push('/');
            current.push_str(part);
            all.push(Self(current.clone()));
        }
        all
    }
}

impl fmt::Display for RemotePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_that_could_escape_a_folder_are_refused() {
        for bad in [
            "", ".", "..", "a/b", "../x", "/etc", "a\0b", "a\nb", "\u{7f}",
        ] {
            assert!(check_name(bad).is_err(), "{bad:?} must be refused");
        }
        for good in ["notes.txt", ".bashrc", "with space", "über", "a..b", "-rf"] {
            assert!(check_name(good).is_ok(), "{good:?} is a plain name");
        }
        assert!(check_name(&"x".repeat(256)).is_err());
    }

    #[test]
    fn paths_are_normalized_and_joined_safely() {
        let path = RemotePath::parse("/home//alice/./docs/../src/").unwrap();
        assert_eq!(path.as_str(), "/home/alice/src");
        assert_eq!(RemotePath::parse("/../..").unwrap(), RemotePath::root());
        assert!(RemotePath::parse("relative").is_none());

        assert_eq!(path.name(), Some("src"));
        assert_eq!(path.parent().as_str(), "/home/alice");
        assert_eq!(RemotePath::root().parent(), RemotePath::root());
        assert_eq!(RemotePath::root().name(), None);
        assert_eq!(RemotePath::root().join("etc").unwrap().as_str(), "/etc");
        assert_eq!(
            path.join("main.rs").unwrap().as_str(),
            "/home/alice/src/main.rs"
        );
        assert!(path.join("..").is_err());

        let crumbs: Vec<String> = path.ancestors().iter().map(ToString::to_string).collect();
        assert_eq!(crumbs, ["/", "/home", "/home/alice", "/home/alice/src"]);
    }
}
