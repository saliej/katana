//! Repository file watching: refresh a tab when its files or repository
//! state change, instead of polling (SourceTree-style).
//!
//! Each tab watches its repository recursively. Events are classified here
//! (pure, unit tested): working-tree files, repository state that matters
//! (HEAD, the index, refs, merge/rebase state, jj operation heads), and
//! everything else, which is ignored (object stores, logs, lock files). The
//! repository view batches the events, drops working-tree paths that git
//! ignores, and refreshes once per batch.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use notify::event::{ModifyKind, RenameMode};
use notify::{EventKind, RecursiveMode, Watcher};

use crate::vcs::{Repo, VcsKind};

/// What a changed path means for the repository view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// A working-tree file (relative to the repository root, `/`-separated).
    Worktree(String),
    /// Repository state outside the working tree (refs, index, HEAD, ...).
    Metadata,
}

/// Classify a changed `path` in the repository at `root`; None to ignore it.
/// `git_dirs` are a linked worktree's or submodule's real git directories
/// (outside `root`), whose state counts like `.git`'s.
pub fn classify(root: &Path, git_dirs: &[PathBuf], path: &Path, kind: VcsKind) -> Option<Change> {
    for dir in git_dirs {
        if let Ok(rel) = path.strip_prefix(dir) {
            let parts: Vec<String> = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().to_string())
                .collect();
            return git_metadata(&parts).then_some(Change::Metadata);
        }
    }
    let rel = path.strip_prefix(root).ok()?;
    let parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_string())
        .collect();
    let first = parts.first()?;
    match first.as_str() {
        // A submodule's git directory (`.git/modules/<name>/...`, nested
        // ones under `modules/` again): its HEAD, index and refs count.
        ".git" if parts.get(1).is_some_and(|p| p == "modules") => {
            let at = parts[2..]
                .iter()
                .position(|p| GIT_STATE.contains(&p.as_str()))?;
            git_metadata(&parts[2 + at..]).then_some(Change::Metadata)
        }
        ".git" => git_metadata(&parts[1..]).then_some(Change::Metadata),
        ".jj" => {
            // Only new operations (jj commands run elsewhere) matter; the
            // working-copy state jj rewrites on every command does not.
            let ops = parts.len() > 3
                && parts[1] == "repo"
                && parts[2] == "op_heads"
                && kind == VcsKind::Jj;
            ops.then_some(Change::Metadata)
        }
        _ => Some(Change::Worktree(parts.join("/"))),
    }
}

/// The entries of a git directory whose changes affect what the view shows.
const GIT_STATE: [&str; 12] = [
    "HEAD",
    "index",
    "refs",
    "packed-refs",
    "FETCH_HEAD",
    "ORIG_HEAD",
    "MERGE_HEAD",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    "rebase-merge",
    "rebase-apply",
    "sequencer",
];

/// Whether a path inside `.git` (given as its components) affects what the
/// view shows.
fn git_metadata(parts: &[String]) -> bool {
    let Some(first) = parts.first() else {
        return false;
    };
    let name = parts.last().map(String::as_str).unwrap_or("");
    if name.ends_with(".lock") {
        return false;
    }
    GIT_STATE.contains(&first.as_str())
}

/// The git directories of submodules (and their nested submodules) under
/// `<common>/modules`: each directory there holding a `HEAD`.
pub fn submodule_git_dirs(common: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![(common.join("modules"), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !entry.file_type().is_ok_and(|t| t.is_dir()) || depth > 12 {
                continue;
            }
            if path.join("HEAD").is_file() {
                // A git directory; its nested submodules live in `modules`.
                stack.push((path.join("modules"), depth + 1));
                found.push(path);
            } else {
                // A name with `/` in it: keep looking below.
                stack.push((path, depth + 1));
            }
        }
    }
    found
}

/// A running watcher; dropping it stops watching.
pub struct RepoWatcher {
    _watcher: Arc<Mutex<notify::RecommendedWatcher>>,
}

/// Start watching the repository. Changes arrive on the returned receiver,
/// already classified. Registering watches walks the tree, so call this off
/// the UI thread.
///
/// On Linux (inotify watches one directory at a time) directories git
/// ignores as a whole (`target/`, `node_modules/`) and git/jj object stores
/// are not watched at all, which keeps setup fast and build output quiet;
/// directories created later are added as they appear. Elsewhere a single
/// recursive watch is cheap and the classification filters events.
pub fn watch(repo: Repo) -> notify::Result<(RepoWatcher, UnboundedReceiver<Change>)> {
    let root = repo.path.clone();
    let kind = repo.kind;
    // A linked worktree's `.git` is a file; its state lives elsewhere.
    let git_dirs: Vec<PathBuf> = external_git_dirs(&root);
    let event_git_dirs = git_dirs.clone();
    let (tx, rx): (UnboundedSender<Change>, UnboundedReceiver<Change>) = unbounded();
    let skip: Arc<Vec<PathBuf>> = Arc::new(skipped_dirs(&repo));
    let (dir_tx, dir_rx) = std::sync::mpsc::channel::<PathBuf>();
    let event_root = root.clone();
    let event_skip = skip.clone();
    let watcher = notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
        let Ok(event) = result else {
            return;
        };
        // Reads and metadata-only changes (atime) do not alter content.
        if matches!(event.kind, EventKind::Access(_)) {
            return;
        }
        for path in &event.paths {
            if is_skipped(&event_skip, path) {
                continue;
            }
            if let Some(change) = classify(&event_root, &event_git_dirs, path, kind) {
                let _ = tx.unbounded_send(change);
            }
            // New directories, and directories moved in, need their own
            // watches (inotify).
            let arrived = matches!(
                event.kind,
                EventKind::Create(_)
                    | EventKind::Modify(ModifyKind::Name(RenameMode::To | RenameMode::Both))
            );
            if cfg!(target_os = "linux") && arrived && path.is_dir() {
                let _ = dir_tx.send(path.clone());
            }
        }
    })?;
    let watcher = Arc::new(Mutex::new(watcher));

    // The external git directories: HEAD, the index and refs (the object
    // store and logs stay unwatched).
    for dir in &git_dirs {
        let mut guard = watcher
            .lock()
            .map_err(|_| notify::Error::generic("watcher lock poisoned"))?;
        let _ = guard.watch(dir, RecursiveMode::NonRecursive);
        for sub in ["refs", "rebase-merge", "rebase-apply"] {
            let sub = dir.join(sub);
            if sub.is_dir() {
                let _ = guard.watch(&sub, RecursiveMode::Recursive);
            }
        }
    }
    if cfg!(target_os = "linux") {
        add_tree(&watcher, &root, &skip, true)?;
        let weak = Arc::downgrade(&watcher);
        let thread_skip = skip.clone();
        std::thread::Builder::new()
            .name("katana-watch-dirs".to_string())
            .spawn(move || {
                // Ends when the watcher (and with it the sender) is dropped.
                while let Ok(dir) = dir_rx.recv() {
                    let Some(watcher) = weak.upgrade() else {
                        break;
                    };
                    let _ = add_tree(&watcher, &dir, &thread_skip, false);
                }
            })
            .map_err(|e| notify::Error::generic(&e.to_string()))?;
    } else {
        drop(dir_rx);
        watcher
            .lock()
            .map_err(|_| notify::Error::generic("watcher lock poisoned"))?
            .watch(&root, RecursiveMode::Recursive)?;
    }
    Ok((RepoWatcher { _watcher: watcher }, rx))
}

/// Absolute paths never watched: ignored directories and object stores.
fn skipped_dirs(repo: &Repo) -> Vec<PathBuf> {
    let root = &repo.path;
    let mut dirs: Vec<PathBuf> = crate::vcs::ignored_directories(repo)
        .into_iter()
        .map(|dir| root.join(dir.trim_end_matches('/')))
        .collect();
    // Submodules' git directories are watched for HEAD, index and refs
    // only, not their object stores.
    for dir in submodule_git_dirs(&root.join(".git")) {
        for heavy in ["objects", "logs", "lfs"] {
            dirs.push(dir.join(heavy));
        }
    }
    for internal in [
        ".git/objects",
        ".git/logs",
        ".git/lfs",
        ".jj/repo/store",
        ".jj/repo/op_store",
        ".jj/repo/index",
    ] {
        dirs.push(root.join(internal));
    }
    dirs
}

fn is_skipped(skip: &[PathBuf], path: &Path) -> bool {
    skip.iter().any(|dir| path.starts_with(dir))
}

/// Watch `dir` and every directory below it (not following symlinks),
/// except skipped ones. Running out of inotify watches is an error; a
/// directory that vanished or cannot be read is just left out.
fn add_tree(
    watcher: &Mutex<notify::RecommendedWatcher>,
    dir: &Path,
    skip: &[PathBuf],
    strict_root: bool,
) -> notify::Result<()> {
    let mut stack = vec![dir.to_path_buf()];
    let mut first = true;
    while let Some(dir) = stack.pop() {
        if is_skipped(skip, &dir) {
            continue;
        }
        let result = watcher
            .lock()
            .map_err(|_| notify::Error::generic("watcher lock poisoned"))?
            .watch(&dir, RecursiveMode::NonRecursive);
        match result {
            Ok(()) => {}
            Err(err) if matches!(err.kind, notify::ErrorKind::MaxFilesWatch) => return Err(err),
            Err(err) if first && strict_root => return Err(err),
            Err(_) => continue,
        }
        first = false;
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                stack.push(entry.path());
            }
        }
    }
    Ok(())
}

/// The git directory and common directory of the repository at `root`
/// (the same `.git` for an ordinary repository; elsewhere for a linked
/// worktree or a submodule, whose `.git` is a `gitdir:` file).
pub fn git_dirs(root: &Path) -> Option<(PathBuf, PathBuf)> {
    let dot_git = root.join(".git");
    let git_dir = if dot_git.is_dir() {
        dot_git
    } else {
        let text = std::fs::read_to_string(&dot_git).ok()?;
        let target = PathBuf::from(text.trim().strip_prefix("gitdir:")?.trim());
        if target.is_absolute() {
            target
        } else {
            root.join(target)
        }
    };
    let common = std::fs::read_to_string(git_dir.join("commondir"))
        .ok()
        .map(|text| {
            let common = PathBuf::from(text.trim());
            if common.is_absolute() {
                common
            } else {
                git_dir.join(common)
            }
        })
        .unwrap_or_else(|| git_dir.clone());
    Some((git_dir, common))
}

/// Git directories outside the working tree that hold its state.
fn external_git_dirs(root: &Path) -> Vec<PathBuf> {
    let Some((git_dir, common)) = git_dirs(root) else {
        return Vec::new();
    };
    let mut dirs = Vec::new();
    for dir in [git_dir, common] {
        let dir = dir.canonicalize().unwrap_or(dir);
        if !dir.starts_with(root) && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

/// A cheap summary of the repository state Katana shows (HEAD, the index,
/// refs, merge/rebase state, jj operation heads): equal values mean nothing
/// relevant changed. Used to tell outside changes from Katana's own.
pub fn state_fingerprint(repo: &Repo) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    let stamp = |path: &Path, hasher: &mut std::collections::hash_map::DefaultHasher| {
        path.hash(hasher);
        if let Ok(meta) = std::fs::metadata(path) {
            meta.len().hash(hasher);
            meta.modified().ok().hash(hasher);
        }
    };
    if let Some((git_dir, common)) = git_dirs(&repo.path) {
        std::fs::read(git_dir.join("HEAD")).ok().hash(&mut hasher);
        for name in [
            "index",
            "MERGE_HEAD",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "ORIG_HEAD",
            "FETCH_HEAD",
            "rebase-merge",
            "rebase-apply",
            "sequencer",
        ] {
            stamp(&git_dir.join(name), &mut hasher);
        }
        stamp(&common.join("packed-refs"), &mut hasher);
        // A commit or checkout inside a submodule changes what the parent
        // reports for it.
        for dir in submodule_git_dirs(&common) {
            std::fs::read(dir.join("HEAD")).ok().hash(&mut hasher);
            stamp(&dir.join("index"), &mut hasher);
            stamp(&dir.join("packed-refs"), &mut hasher);
        }
        let mut stack = vec![common.join("refs")];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            let mut entries: Vec<_> = entries.flatten().collect();
            entries.sort_by_key(|e| e.file_name());
            for entry in entries {
                if entry.file_type().is_ok_and(|t| t.is_dir()) {
                    stack.push(entry.path());
                } else {
                    stamp(&entry.path(), &mut hasher);
                }
            }
        }
    }
    if repo.kind == VcsKind::Jj {
        let heads = repo.path.join(".jj/repo/op_heads/heads");
        if let Ok(entries) = std::fs::read_dir(heads) {
            let mut names: Vec<_> = entries.flatten().map(|e| e.file_name()).collect();
            names.sort();
            names.hash(&mut hasher);
        }
    }
    hasher.finish()
}

/// Whether the file watcher is enabled (`KATANA_FILE_WATCHER=0` disables).
pub fn enabled() -> bool {
    std::env::var("KATANA_FILE_WATCHER").map_or(true, |v| v != "0")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn class(path: &str, kind: VcsKind) -> Option<Change> {
        classify(
            Path::new("/repo"),
            &[],
            &Path::new("/repo").join(path),
            kind,
        )
    }

    #[test]
    fn classifies_worktree_and_git_state() {
        let git = VcsKind::Git;
        assert_eq!(
            class("src/main.rs", git),
            Some(Change::Worktree("src/main.rs".to_string()))
        );
        for path in [
            ".git/HEAD",
            ".git/index",
            ".git/refs/heads/feature/x",
            ".git/packed-refs",
            ".git/FETCH_HEAD",
            ".git/MERGE_HEAD",
            ".git/rebase-merge/done",
        ] {
            assert_eq!(class(path, git), Some(Change::Metadata), "{path}");
        }
        assert_eq!(class(".git/modules/lib/HEAD", git), Some(Change::Metadata));
        assert_eq!(
            class(".git/modules/vendor/lib/modules/inner/refs/heads/main", git),
            Some(Change::Metadata)
        );
        assert_eq!(class(".git/modules/lib/objects/ab/cd", git), None);
        assert_eq!(class(".git/modules/lib/index.lock", git), None);
        for path in [
            ".git/objects/ab/cdef",
            ".git/logs/HEAD",
            ".git/index.lock",
            ".git/refs/heads/main.lock",
            ".git/config",
            ".git",
        ] {
            assert_eq!(class(path, git), None, "{path}");
        }
        // Outside the repository (e.g. a symlinked target): ignored.
        assert_eq!(
            classify(Path::new("/repo"), &[], Path::new("/elsewhere/x"), git),
            None
        );
        // A linked worktree's git directory counts like `.git`.
        let dirs = [PathBuf::from("/main/.git/worktrees/wt")];
        assert_eq!(
            classify(
                Path::new("/wt"),
                &dirs,
                Path::new("/main/.git/worktrees/wt/HEAD"),
                git
            ),
            Some(Change::Metadata)
        );
        assert_eq!(
            classify(
                Path::new("/wt"),
                &dirs,
                Path::new("/main/.git/worktrees/wt/index.lock"),
                git
            ),
            None
        );
    }

    #[test]
    fn only_jj_operation_heads_count() {
        let jj = VcsKind::Jj;
        assert_eq!(
            class(".jj/repo/op_heads/heads/abc123", jj),
            Some(Change::Metadata)
        );
        assert_eq!(class(".jj/working_copy/tree_state", jj), None);
        assert_eq!(class(".jj/repo/store/extra/xyz", jj), None);
        assert_eq!(
            class("notes.txt", jj),
            Some(Change::Worktree("notes.txt".to_string()))
        );
    }
}
