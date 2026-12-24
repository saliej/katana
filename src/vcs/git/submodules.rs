//! Submodules, read without helper processes: names, paths and URLs from
//! `.gitmodules`, the recorded commits from the index (gitlink entries), and
//! the checked-out commits from each submodule's own HEAD. Whether one has
//! uncommitted changes comes from the repository's status.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use super::SubmoduleFlags;
use crate::vcs::Submodule;

/// The repository's submodules, ordered by path. `flags` is what status
/// reported for submodule entries (empty when status reported none).
pub(super) fn load(root: &Path, flags: &HashMap<String, SubmoduleFlags>) -> Vec<Submodule> {
    let declared = declared(root);
    let recorded = recorded(root);
    if declared.is_empty() && recorded.is_empty() {
        return Vec::new();
    }
    // Every declared submodule, and gitlinks `.gitmodules` does not name.
    let mut by_path: BTreeMap<String, (String, String)> = BTreeMap::new();
    for (name, path, url) in declared {
        by_path.insert(path, (name, url));
    }
    for path in recorded.keys() {
        by_path
            .entry(path.clone())
            .or_insert_with(|| (path.clone(), String::new()));
    }
    by_path
        .into_iter()
        .map(|(path, (name, url))| {
            let status = flags.get(&path).copied().unwrap_or_default();
            Submodule {
                checked_out: checked_out(&root.join(&path)),
                recorded: recorded.get(&path).cloned(),
                name,
                path,
                url,
                modified: status.modified,
                untracked: status.untracked,
            }
        })
        .collect()
}

/// `(name, path, url)` for each `[submodule "<name>"]` in `.gitmodules`.
fn declared(root: &Path) -> Vec<(String, String, String)> {
    let file = root.join(".gitmodules");
    if !file.is_file() {
        return Vec::new();
    }
    let Ok(config) = gix::config::File::from_path_no_includes(file, gix::config::Source::Worktree)
    else {
        return Vec::new();
    };
    let Some(sections) = config.sections_by_name("submodule") else {
        return Vec::new();
    };
    sections
        .filter_map(|section| {
            let name = section.header().subsection_name()?.to_string();
            let path = section.value("path")?.to_string();
            let path = path.trim_end_matches('/').to_string();
            let url = section
                .value("url")
                .map(|u| u.to_string())
                .unwrap_or_default();
            (!path.is_empty()).then_some((name, path, url))
        })
        .collect()
}

/// The commit recorded for each gitlink in the index, by path.
fn recorded(root: &Path) -> HashMap<String, String> {
    let Ok(repo) = super::open_native(root) else {
        return HashMap::new();
    };
    let Ok(index) = repo.index_or_empty() else {
        return HashMap::new();
    };
    index
        .entries()
        .iter()
        .filter(|entry| entry.mode == gix::index::entry::Mode::COMMIT)
        .map(|entry| (entry.path(&index).to_string(), entry.id.to_string()))
        .collect()
}

/// The commit checked out in a submodule's working tree, if it has one.
fn checked_out(dir: &Path) -> Option<String> {
    if !dir.join(".git").exists() {
        return None;
    }
    let repo = gix::open(dir).ok()?;
    Some(repo.head_id().ok()?.to_string())
}

#[cfg(test)]
mod tests {
    use super::super::submodule_flags;
    use super::SubmoduleFlags;

    #[test]
    fn reads_porcelain_submodule_fields() {
        assert_eq!(submodule_flags("N..."), None);
        assert_eq!(
            submodule_flags("SC.U"),
            Some(SubmoduleFlags {
                moved: true,
                modified: false,
                untracked: true,
            })
        );
        assert_eq!(
            submodule_flags("S.M."),
            Some(SubmoduleFlags {
                moved: false,
                modified: true,
                untracked: false,
            })
        );
    }
}
