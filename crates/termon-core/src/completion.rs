//! Completion specs: Termon's own, and the user's from the data folder.

use std::path::{Path, PathBuf};

use termon_suggest::{Specs, spec::MAX_FILE};

/// The folder for the user's completion specs, inside the data folder.
pub const COMPLETIONS_DIR: &str = "completions";
/// Most spec files read.
const MAX_FILES: usize = 200;

/// A spec file that couldn't be used, and why.
#[derive(Debug, Clone)]
pub struct SpecProblem {
    pub file: PathBuf,
    pub reason: String,
}

/// The built-in specs with the user's `*.json` files in `dir` laid over
/// them, in name order (a later file wins). Files that can't be read or
/// parsed are skipped and reported. Specs are only data: nothing in them
/// runs.
pub fn load_specs(dir: &Path) -> (Specs, Vec<SpecProblem>) {
    let mut specs = Specs::built_in();
    let mut problems = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return (specs, problems);
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "json") && p.is_file())
        .collect();
    files.sort();
    if files.len() > MAX_FILES {
        problems.push(SpecProblem {
            file: dir.to_owned(),
            reason: format!("only the first {MAX_FILES} spec files are read"),
        });
        files.truncate(MAX_FILES);
    }
    for file in files {
        let text = match std::fs::metadata(&file) {
            Ok(meta) if meta.len() > MAX_FILE as u64 => Err("larger than 1 MiB".to_owned()),
            _ => std::fs::read_to_string(&file).map_err(|e| e.to_string()),
        };
        let result = text.and_then(|text| specs.add_json(&text).map_err(|e| e.to_string()));
        if let Err(reason) = result {
            problems.push(SpecProblem { file, reason });
        }
    }
    (specs, problems)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_specs_extend_and_override_and_bad_files_are_reported() {
        let dir = std::env::temp_dir().join(format!(
            "termon-specs-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("deploy.json"),
            r#"{"name": "deploy", "args": {"suggestions": ["prod"]}}"#,
        )
        .unwrap();
        std::fs::write(dir.join("broken.json"), "{ not json").unwrap();
        std::fs::write(dir.join("notes.txt"), "ignored").unwrap();
        let (specs, problems) = load_specs(&dir);
        assert!(specs.get("deploy").is_some());
        assert!(specs.get("git").is_some(), "built-ins stay");
        assert_eq!(problems.len(), 1);
        assert!(problems[0].file.ends_with("broken.json"));
        // No folder: just the built-ins.
        let (specs, problems) = load_specs(&dir.join("missing"));
        assert!(specs.get("git").is_some() && problems.is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
