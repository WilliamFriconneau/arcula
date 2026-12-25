// SPDX-License-Identifier: AGPL-3.0-only
//! Reading of a hosted repository, on the server. Read only: fetch, never push.
//!
//! One place for everything that reads a repository (the code map today). The key, when
//! a private repository needs one, stays in a file of the data folder and is handed to
//! git by its environment: never on a command line, in an address or in an answer.

use std::path::{Path, PathBuf};
use std::process::Command;

const HOST: &str = "https://github.com/";

/// `owner/name`, as the host writes it.
pub fn name_of(repository: &str) -> Option<&str> {
    let (owner, name) = repository.split_once('/')?;
    let valid = |part: &str| {
        !part.is_empty()
            && part.len() <= 100
            && !part.starts_with(['.', '-'])
            && part.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    (valid(owner) && valid(name)).then_some(name)
}

/// The read key of the instance, when its owner has placed one.
pub fn key(data: &Path) -> Option<String> {
    let text = std::fs::read_to_string(data.join("code").join("github.token")).ok()?;
    let text = text.trim();
    (!text.is_empty() && text.bytes().all(|b| b.is_ascii_graphic())).then(|| text.to_string())
}

/// A bare, shallow copy of one revision, removed when dropped.
pub struct Fetched(PathBuf);

impl Fetched {
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Fetched {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Fetch one revision (a branch, a tag, a commit or `HEAD`) of `owner/name`.
pub fn fetch(data: &Path, repository: &str, revision: &str) -> Result<Fetched, String> {
    name_of(repository).ok_or("repository: owner/name expected")?;
    if revision.is_empty() || revision.starts_with('-') || revision.contains(':') {
        return Err("invalid revision".into());
    }
    fetch_from(data, &format!("{HOST}{repository}.git"), revision, key(data).as_deref())
}

fn fetch_from(data: &Path, address: &str, revision: &str, key: Option<&str>) -> Result<Fetched, String> {
    let folder = data.join("code").join(format!(".fetch-{}", uuid::Uuid::new_v4().simple()));
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(&folder).map_err(|e| e.to_string())?;
    let fetched = Fetched(folder);
    run(fetched.path(), &["init", "--quiet", "--bare"], None)?;
    run(fetched.path(), &["fetch", "--quiet", "--depth", "1", "--no-tags", address, revision], key)?;
    Ok(fetched)
}

fn run(folder: &Path, args: &[&str], key: Option<&str>) -> Result<(), String> {
    let mut git = Command::new("git");
    git.arg("-C").arg(folder).args(args);
    // No prompt and no settings of the machine: a refusal is an error, not a question.
    git.env("GIT_TERMINAL_PROMPT", "0").env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_SYSTEM", "/dev/null");
    if let Some(key) = key {
        use base64::Engine;
        let basic = base64::engine::general_purpose::STANDARD.encode(format!("x-access-token:{key}"));
        git.env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", format!("http.{HOST}.extraheader"))
            .env("GIT_CONFIG_VALUE_0", format!("Authorization: Basic {basic}"));
    }
    let done = git.output().map_err(|e| format!("git: {e}"))?;
    if !done.status.success() {
        return Err(format!("git: {}", String::from_utf8_lossy(&done.stderr).trim()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fetched_revision_is_read_then_removed() {
        let root = std::env::temp_dir().join(format!("repo-{}", uuid::Uuid::new_v4().simple()));
        let origin = root.join("origin");
        std::fs::create_dir_all(&origin).unwrap();
        std::fs::write(origin.join("a.py"), "def a():\n    pass\n").unwrap();
        // A throwaway repository: the hooks of the machine have no say in it.
        for args in [
            &["init", "--quiet"][..],
            &["add", "a.py"],
            &["-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "core.hooksPath=/dev/null", "commit", "--quiet", "-m", "a"],
        ] {
            run(&origin, args, None).unwrap();
        }
        let fetched = fetch_from(&root.join("data"), origin.to_str().unwrap(), "HEAD", None).unwrap();
        let copy = crate::codemap::pack(fetched.path(), "FETCH_HEAD", "origin").unwrap();
        assert_eq!(copy.files.keys().collect::<Vec<_>>(), ["a.py"]);
        let folder = fetched.path().to_path_buf();
        drop(fetched);
        assert!(!folder.exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn only_owner_and_name_reach_the_host() {
        assert_eq!(name_of("someone/a-project"), Some("a-project"));
        for bad in ["a-project", "a/b/c", "a/..", "-a/b", "a/b?x", "https://x/y", "a/b c", "/b"] {
            assert_eq!(name_of(bad), None, "{bad}");
        }
        let data = std::env::temp_dir();
        assert!(fetch(&data, "someone/a-project", "--upload-pack=x").is_err());
        assert!(fetch(&data, "someone/a-project", "main:other").is_err());
    }
}
