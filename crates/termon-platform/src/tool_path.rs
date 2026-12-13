//! The `PATH` for tools Termon starts, such as the AI agent's adapter.
//!
//! An app opened from Finder gets launchd's `PATH` (`/usr/bin:/bin:…`),
//! which misses Homebrew, nvm, Volta and the like, so `npx` and `node`
//! aren't found. The user's login shell knows the real `PATH`; it's asked
//! once per run.

use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long the login shell may take to print its `PATH`.
const SHELL_TIMEOUT: Duration = Duration::from_secs(3);

const PATH_START: &str = "__TERMON_PATH_START__";
const PATH_END: &str = "__TERMON_PATH_END__";

/// The `PATH` to give tools Termon starts: the login shell's, then this
/// process's, then common install folders, without duplicates.
///
/// The login shell runs at most once per run (the first call blocks for up
/// to 3 s), so call this off the UI thread. On non-Unix platforms this is
/// the current `PATH`.
pub fn tool_path() -> String {
    #[cfg(unix)]
    {
        static TOOL_PATH: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        TOOL_PATH
            .get_or_init(|| {
                let shell = shell_path(&login_shell(), SHELL_TIMEOUT);
                let current = std::env::var("PATH").ok();
                let home = std::env::var_os("HOME").map(PathBuf::from);
                let fallbacks = fallback_dirs(home.as_deref());
                let fallbacks: Vec<&str> = fallbacks.iter().map(String::as_str).collect();
                merge_paths(shell.as_deref(), current.as_deref(), &fallbacks)
            })
            .clone()
    }
    #[cfg(not(unix))]
    {
        std::env::var("PATH").unwrap_or_default()
    }
}

/// The first executable file named `name` in `path`; `name` itself if it
/// contains a `/`.
pub fn find_program(name: &str, path: &str) -> Option<PathBuf> {
    if name.is_empty() {
        return None;
    }
    if name.contains('/') {
        return Some(PathBuf::from(name));
    }
    std::env::split_paths(path)
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(|dir| dir.join(name))
        .find(|candidate| is_executable(candidate))
}

fn is_executable(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        metadata.is_file()
    }
}

/// `$SHELL`, else the platform's default shell.
#[cfg(unix)]
fn login_shell() -> PathBuf {
    std::env::var_os("SHELL")
        .filter(|shell| !shell.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(if cfg!(target_os = "macos") {
                "/bin/zsh"
            } else {
                "/bin/sh"
            })
        })
}

/// Asks `shell`, as an interactive login shell, for its `PATH`. `None` if
/// it fails, prints no markers, or takes longer than `timeout` (it's
/// killed then).
#[cfg(unix)]
fn shell_path(shell: &Path, timeout: Duration) -> Option<String> {
    use std::io::Read as _;
    use std::process::{Command, Stdio};

    let script = format!("printf '{PATH_START}%s{PATH_END}' \"$PATH\"");
    let mut child = Command::new(shell)
        .args(["-l", "-i", "-c", &script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    // Read on a thread of its own: something the rc files started may keep
    // the pipe open after the shell is gone, so the read can't be joined.
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut output = Vec::new();
        let _ = stdout.read_to_end(&mut output);
        let _ = sender.send(output);
    });
    let output = receiver.recv_timeout(timeout).ok();
    // Done or out of time: the shell isn't needed any more.
    let _ = child.kill();
    let _ = child.wait();
    let output = String::from_utf8(output?).ok()?;
    parse_shell_path(&output).map(str::to_owned)
}

/// The text between the markers, which rc files may surround with noise.
#[cfg_attr(not(unix), allow(dead_code))]
fn parse_shell_path(output: &str) -> Option<&str> {
    let (_, rest) = output.split_once(PATH_START)?;
    let (path, _) = rest.split_once(PATH_END)?;
    Some(path).filter(|path| !path.is_empty())
}

/// Joins `PATH`s in order, keeping the first of each folder and dropping
/// empty entries.
#[cfg_attr(not(unix), allow(dead_code))]
fn merge_paths(shell: Option<&str>, current: Option<&str>, fallbacks: &[&str]) -> String {
    let mut dirs: Vec<&str> = Vec::new();
    let all = [shell, current]
        .into_iter()
        .flatten()
        .flat_map(|path| path.split(':'))
        .chain(fallbacks.iter().copied());
    for dir in all {
        if !dir.is_empty() && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs.join(":")
}

/// Where `node`/`npx` usually live when the shell couldn't be asked.
#[cfg_attr(not(unix), allow(dead_code))]
fn fallback_dirs(home: Option<&Path>) -> Vec<String> {
    let in_home = |dir: &str| home.map(|home| home.join(dir).display().to_string());
    [
        in_home(".local/bin"),
        Some("/opt/homebrew/bin".into()),
        Some("/usr/local/bin".into()),
        in_home(".volta/bin"),
        in_home(".bun/bin"),
        Some("/usr/bin".into()),
        Some("/bin".into()),
        Some("/usr/sbin".into()),
        Some("/sbin".into()),
    ]
    .into_iter()
    .flatten()
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "termon-platform-tools-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[cfg(unix)]
    fn write_executable(path: &Path, text: &str) {
        use std::os::unix::fs::PermissionsExt as _;
        fs::write(path, text).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn the_path_is_read_between_the_markers() {
        assert_eq!(
            parse_shell_path("Welcome!\n__TERMON_PATH_START__/a/bin:/b__TERMON_PATH_END__\nbye"),
            Some("/a/bin:/b")
        );
        assert_eq!(parse_shell_path("no markers here"), None);
        assert_eq!(parse_shell_path("__TERMON_PATH_START__/a/bin"), None);
        assert_eq!(
            parse_shell_path("__TERMON_PATH_START____TERMON_PATH_END__"),
            None
        );
    }

    #[test]
    fn paths_merge_in_order_without_duplicates() {
        assert_eq!(
            merge_paths(
                Some("/opt/homebrew/bin:/usr/bin::/home/me/.nvm/bin"),
                Some("/usr/bin:/bin:/opt/homebrew/bin"),
                &["/usr/local/bin", "/bin", "/sbin"],
            ),
            "/opt/homebrew/bin:/usr/bin:/home/me/.nvm/bin:/bin:/usr/local/bin:/sbin"
        );
        assert_eq!(merge_paths(None, None, &["/usr/bin"]), "/usr/bin");
    }

    #[test]
    fn fallbacks_cover_common_install_folders() {
        assert_eq!(
            fallback_dirs(Some(Path::new("/Users/me"))),
            [
                "/Users/me/.local/bin",
                "/opt/homebrew/bin",
                "/usr/local/bin",
                "/Users/me/.volta/bin",
                "/Users/me/.bun/bin",
                "/usr/bin",
                "/bin",
                "/usr/sbin",
                "/sbin",
            ]
        );
        assert_eq!(fallback_dirs(None)[0], "/opt/homebrew/bin");
    }

    #[cfg(unix)]
    #[test]
    fn a_program_is_found_on_the_path() {
        let dir = temp_dir("find");
        let (first, second) = (dir.join("first"), dir.join("second"));
        fs::create_dir_all(&first).unwrap();
        fs::create_dir_all(&second).unwrap();
        // Not executable, or a folder: skipped.
        fs::write(first.join("npx"), "").unwrap();
        fs::create_dir_all(first.join("node")).unwrap();
        write_executable(&second.join("npx"), "#!/bin/sh\n");
        write_executable(&second.join("node"), "#!/bin/sh\n");

        let path = format!("{}:{}", first.display(), second.display());
        assert_eq!(find_program("npx", &path), Some(second.join("npx")));
        assert_eq!(find_program("node", &path), Some(second.join("node")));
        assert_eq!(find_program("missing", &path), None);
        assert_eq!(find_program("npx", ""), None);
        // A path is taken as it is.
        assert_eq!(
            find_program("/opt/x/adapter", ""),
            Some(PathBuf::from("/opt/x/adapter"))
        );
        assert_eq!(find_program("", &path), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn the_login_shell_is_asked_for_its_path() {
        let dir = temp_dir("shell");
        let noisy = dir.join("noisy-shell");
        // Runs the command it's given (`-l -i -c <command>`) between rc noise.
        write_executable(
            &noisy,
            "#!/bin/sh\necho 'rc says hi'\nPATH=/fake/bin:/usr/bin\nexport PATH\n\
             [ \"$1 $2 $3\" = '-l -i -c' ] || exit 1\neval \"$4\"\necho trailing noise\n",
        );
        assert_eq!(
            shell_path(&noisy, Duration::from_secs(5)).as_deref(),
            Some("/fake/bin:/usr/bin")
        );

        let hanging = dir.join("hanging-shell");
        write_executable(&hanging, "#!/bin/sh\nexec sleep 30\n");
        let started = std::time::Instant::now();
        assert_eq!(shell_path(&hanging, Duration::from_millis(300)), None);
        assert!(started.elapsed() < Duration::from_secs(5));

        assert_eq!(
            shell_path(&dir.join("missing-shell"), Duration::from_secs(1)),
            None
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
