//! The repository sidebar's tree (Fork-style): Branches, Remotes, Tags and
//! Stashes, with branch names grouped into folders by their `/` prefixes.
//! Pure data so the renderer, the script interface and the tests share it.
//!
//! Jujutsu has no stash and calls branches bookmarks, so the tree shows
//! Bookmarks, remote bookmarks under their remote, Tags, and the operation
//! log in place of Stashes.

use std::collections::HashSet;

use crate::file_tree::FileTree;
use crate::vcs::{Branch, RemoteInfo, Stash, Submodule, VcsKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SectionKey {
    Branches,
    Remotes,
    Tags,
    Stashes,
    Submodules,
}

impl SectionKey {
    fn key(self) -> &'static str {
        match self {
            SectionKey::Branches => "section:branches",
            SectionKey::Remotes => "section:remotes",
            SectionKey::Tags => "section:tags",
            SectionKey::Stashes => "section:stashes",
            SectionKey::Submodules => "section:submodules",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SidebarItem {
    Header(SectionKey),
    Folder,
    LocalBranch {
        name: String,
        current: bool,
        target: String,
    },
    Remote(String),
    RemoteBranch {
        name: String,
        target: String,
    },
    Tag(String),
    Stash {
        index: usize,
    },
    /// jj only: the operation log, in place of stashes.
    Operations,
    /// A Git submodule, by path.
    Submodule(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SidebarRow {
    /// Stable key, used for selection and expansion.
    pub key: String,
    pub label: String,
    pub depth: usize,
    pub item: SidebarItem,
    pub expandable: bool,
    pub expanded: bool,
    pub count: Option<usize>,
    /// A short state shown after the label (submodules).
    pub note: Option<String>,
}

pub struct SidebarInput<'a> {
    pub kind: VcsKind,
    pub branches: &'a [Branch],
    pub remotes: &'a [RemoteInfo],
    pub tags: &'a [String],
    pub stashes: &'a [Stash],
    pub submodules: &'a [Submodule],
}

/// Keys of the tree nodes open in a fresh view: the Branches, Remotes and
/// Stashes sections, and the folders leading to the current branch.
pub fn default_expanded(input: &SidebarInput) -> HashSet<String> {
    let mut expanded: HashSet<String> = [
        SectionKey::Branches.key(),
        SectionKey::Remotes.key(),
        SectionKey::Stashes.key(),
        SectionKey::Submodules.key(),
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    if let Some(current) = input.branches.iter().find(|b| b.is_current && !b.is_remote) {
        let mut prefix = String::new();
        for part in current
            .name
            .split('/')
            .collect::<Vec<_>>()
            .iter()
            .rev()
            .skip(1)
            .rev()
        {
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(part);
            expanded.insert(format!("folder:branches/{prefix}"));
        }
    }
    expanded
}

/// Split a remote branch name into (remote, branch).
fn split_remote(kind: VcsKind, name: &str) -> Option<(String, String)> {
    match kind {
        VcsKind::Git => name
            .split_once('/')
            .map(|(remote, branch)| (remote.to_string(), branch.to_string())),
        VcsKind::Jj => name
            .rsplit_once('@')
            .map(|(branch, remote)| (remote.to_string(), branch.to_string())),
    }
}

pub fn build_rows(
    input: &SidebarInput,
    expanded: &HashSet<String>,
    filter: &str,
) -> Vec<SidebarRow> {
    let filter = filter.trim().to_lowercase();
    let filtering = !filter.is_empty();
    let matches = |name: &str| !filtering || name.to_lowercase().contains(&filter);
    let is_open = |key: &str| filtering || expanded.contains(key);
    let mut rows = Vec::new();

    let header = |rows: &mut Vec<SidebarRow>, section: SectionKey, label: &str, count: usize| {
        let key = section.key().to_string();
        let open = is_open(&key);
        rows.push(SidebarRow {
            key,
            label: label.to_string(),
            depth: 0,
            item: SidebarItem::Header(section),
            expandable: true,
            expanded: open,
            count: Some(count),
            note: None,
        });
        open
    };

    // Branches / bookmarks.
    let local: Vec<&Branch> = input
        .branches
        .iter()
        .filter(|b| !b.is_remote && matches(&b.name))
        .collect();
    let local_by_name: std::collections::HashMap<&str, &Branch> =
        local.iter().map(|b| (b.name.as_str(), *b)).collect();
    let label = match input.kind {
        VcsKind::Git => "Branches",
        VcsKind::Jj => "Bookmarks",
    };
    if (!filtering || !local.is_empty())
        && header(&mut rows, SectionKey::Branches, label, local.len())
    {
        push_grouped(
            &mut rows,
            "branches",
            1,
            local.iter().map(|b| b.name.as_str()),
            &is_open,
            |path| {
                let branch = *local_by_name.get(path)?;
                Some(SidebarItem::LocalBranch {
                    name: branch.name.clone(),
                    current: branch.is_current,
                    target: branch.target.clone(),
                })
            },
            "branch",
        );
    }

    // Remotes, each with its branches.
    let mut remote_names: Vec<String> = input.remotes.iter().map(|r| r.name.clone()).collect();
    let mut known_remotes: HashSet<String> = remote_names.iter().cloned().collect();
    let remote_branches: Vec<(String, String, &Branch)> = input
        .branches
        .iter()
        .filter(|b| b.is_remote)
        .filter_map(|b| {
            let (remote, branch) = split_remote(input.kind, &b.name)?;
            Some((remote, branch, b))
        })
        .collect();
    for (remote, _, _) in &remote_branches {
        if known_remotes.insert(remote.clone()) {
            remote_names.push(remote.clone());
        }
    }
    remote_names.sort_by_key(|r| r.to_lowercase());
    let visible_remotes: Vec<&String> = remote_names
        .iter()
        .filter(|remote| {
            !filtering
                || matches(remote)
                || remote_branches
                    .iter()
                    .any(|(r, branch, _)| r == *remote && matches(branch))
        })
        .collect();
    if (!filtering || !visible_remotes.is_empty())
        && header(
            &mut rows,
            SectionKey::Remotes,
            "Remotes",
            remote_names.len(),
        )
    {
        for remote in visible_remotes {
            let key = format!("remote:{remote}");
            let open = is_open(&key);
            let branches: Vec<&(String, String, &Branch)> = remote_branches
                .iter()
                .filter(|(r, branch, _)| r == remote && (matches(branch) || matches(remote)))
                .collect();
            let by_name: std::collections::HashMap<&str, &Branch> = branches
                .iter()
                .map(|(_, name, branch)| (name.as_str(), *branch))
                .collect();
            rows.push(SidebarRow {
                key,
                label: remote.clone(),
                depth: 1,
                item: SidebarItem::Remote(remote.clone()),
                expandable: !branches.is_empty(),
                expanded: open && !branches.is_empty(),
                count: None,
                note: None,
            });
            if open {
                push_grouped(
                    &mut rows,
                    &format!("remote/{remote}"),
                    2,
                    branches.iter().map(|(_, branch, _)| branch.as_str()),
                    &is_open,
                    |path| {
                        let branch = *by_name.get(path)?;
                        Some(SidebarItem::RemoteBranch {
                            name: branch.name.clone(),
                            target: branch.target.clone(),
                        })
                    },
                    &format!("rbranch:{remote}"),
                );
            }
        }
    }

    // Tags.
    let tags: Vec<&String> = input.tags.iter().filter(|t| matches(t)).collect();
    if (!filtering || !tags.is_empty()) && header(&mut rows, SectionKey::Tags, "Tags", tags.len()) {
        push_grouped(
            &mut rows,
            "tags",
            1,
            tags.iter().map(|t| t.as_str()),
            &is_open,
            |path| Some(SidebarItem::Tag(path.to_string())),
            "tag",
        );
    }

    // Stashes (git) or the operation log (jj).
    match input.kind {
        VcsKind::Git => {
            let stashes: Vec<(usize, &Stash)> = input
                .stashes
                .iter()
                .enumerate()
                .filter(|(_, s)| matches(&s.message) || matches(&s.id))
                .collect();
            if (!filtering || !stashes.is_empty())
                && header(&mut rows, SectionKey::Stashes, "Stashes", stashes.len())
            {
                for (index, stash) in stashes {
                    rows.push(SidebarRow {
                        key: format!("stash:{index}"),
                        label: if stash.message.is_empty() {
                            stash.id.clone()
                        } else {
                            stash.message.clone()
                        },
                        depth: 1,
                        item: SidebarItem::Stash { index },
                        expandable: false,
                        expanded: false,
                        count: None,
                        note: None,
                    });
                }
            }
        }
        VcsKind::Jj => {
            if !filtering {
                rows.push(SidebarRow {
                    key: "ops".to_string(),
                    label: "Operation Log".to_string(),
                    depth: 0,
                    item: SidebarItem::Operations,
                    expandable: false,
                    expanded: false,
                    count: None,
                    note: None,
                });
            }
        }
    }

    // Submodules (jj has none), with their state.
    let submodules: Vec<&Submodule> = input
        .submodules
        .iter()
        .filter(|s| matches(&s.path) || matches(&s.name))
        .collect();
    if !submodules.is_empty()
        && header(
            &mut rows,
            SectionKey::Submodules,
            "Submodules",
            submodules.len(),
        )
    {
        for submodule in submodules {
            let state = submodule.state_label();
            rows.push(SidebarRow {
                key: format!("submodule:{}", submodule.path),
                label: submodule.path.clone(),
                depth: 1,
                item: SidebarItem::Submodule(submodule.path.clone()),
                expandable: false,
                expanded: false,
                count: None,
                note: (state != "up to date").then(|| state.to_string()),
            });
        }
    }
    rows
}

/// Push names grouped into folders by `/`, under `group` (the folder keys'
/// namespace), starting at `depth`.
#[allow(clippy::too_many_arguments)]
fn push_grouped<'a>(
    rows: &mut Vec<SidebarRow>,
    group: &str,
    depth: usize,
    names: impl Iterator<Item = &'a str>,
    is_open: &dyn Fn(&str) -> bool,
    leaf: impl Fn(&str) -> Option<SidebarItem>,
    leaf_prefix: &str,
) {
    let tree = FileTree::build(names);
    // Folder keys are namespaced by group; FileTree only needs the paths.
    let open: HashSet<String> = tree
        .folder_paths()
        .into_iter()
        .filter(|path| is_open(&format!("folder:{group}/{path}")))
        .collect();
    for row in tree.visible_rows(&open) {
        if row.is_dir {
            let key = format!("folder:{group}/{}", row.path);
            rows.push(SidebarRow {
                expanded: open.contains(&row.path),
                key,
                label: row.name,
                depth: depth + row.depth,
                item: SidebarItem::Folder,
                expandable: true,
                count: None,
                note: None,
            });
        } else if let Some(item) = leaf(&row.path) {
            rows.push(SidebarRow {
                key: format!("{leaf_prefix}:{}", row.path),
                label: row.name,
                depth: depth + row.depth,
                item,
                expandable: false,
                expanded: false,
                count: None,
                note: None,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn branch(name: &str, current: bool, remote: bool) -> Branch {
        Branch {
            name: name.to_string(),
            is_current: current,
            is_remote: remote,
            target: "abc1234".to_string(),
            summary: String::new(),
            tracked: remote,
            conflict: false,
        }
    }

    fn labels(rows: &[SidebarRow]) -> Vec<String> {
        rows.iter()
            .map(|r| format!("{}{}", "  ".repeat(r.depth), r.label))
            .collect()
    }

    fn git_input<'a>(branches: &'a [Branch], tags: &'a [String]) -> SidebarInput<'a> {
        SidebarInput {
            kind: VcsKind::Git,
            branches,
            remotes: &[],
            tags,
            stashes: &[],
            submodules: &[],
        }
    }

    #[test]
    fn groups_branches_into_folders_and_opens_the_current_one() {
        let branches = [
            branch("main", false, false),
            branch("feature/login", true, false),
            branch("feature/search", false, false),
            branch("fix/crash", false, false),
            branch("origin/main", false, true),
            branch("origin/feature/login", false, true),
        ];
        let tags = ["v1.0".to_string()];
        let input = git_input(&branches, &tags);
        let mut expanded = default_expanded(&input);
        let rows = build_rows(&input, &expanded, "");
        assert_eq!(
            labels(&rows),
            [
                "Branches",
                "  feature",
                "    login",
                "    search",
                "  fix",
                "  main",
                "Remotes",
                "  origin",
                "Tags",
                "Stashes",
            ]
        );
        assert_eq!(rows[0].count, Some(4));
        assert_eq!(
            rows[2].item,
            SidebarItem::LocalBranch {
                name: "feature/login".to_string(),
                current: true,
                target: "abc1234".to_string()
            }
        );

        expanded.insert("remote:origin".to_string());
        let rows = build_rows(&input, &expanded, "");
        let remote: Vec<String> = labels(&rows)[7..10].to_vec();
        assert_eq!(remote, ["  origin", "    feature", "    main"]);
    }

    #[test]
    fn filtering_shows_matches_with_their_folders_open() {
        let branches = [
            branch("main", false, false),
            branch("feature/login", false, false),
            branch("origin/feature/login", false, true),
        ];
        let input = git_input(&branches, &[]);
        let rows = build_rows(&input, &HashSet::new(), "LOG");
        assert_eq!(
            labels(&rows),
            [
                "Branches",
                "  feature",
                "    login",
                "Remotes",
                "  origin",
                "    feature",
                "      login"
            ]
        );
        assert_eq!(rows[6].key, "rbranch:origin:feature/login");
    }

    #[test]
    fn jj_shows_bookmarks_remote_bookmarks_and_operation_log() {
        let branches = [
            branch("trunk", false, false),
            branch("trunk@origin", false, true),
        ];
        let input = SidebarInput {
            kind: VcsKind::Jj,
            branches: &branches,
            remotes: &[],
            tags: &[],
            stashes: &[],
            submodules: &[],
        };
        let mut expanded = default_expanded(&input);
        expanded.insert("remote:origin".to_string());
        let rows = build_rows(&input, &expanded, "");
        assert_eq!(
            labels(&rows),
            [
                "Bookmarks",
                "  trunk",
                "Remotes",
                "  origin",
                "    trunk",
                "Tags",
                "Operation Log"
            ]
        );
        assert_eq!(
            rows[4].item,
            SidebarItem::RemoteBranch {
                name: "trunk@origin".to_string(),
                target: "abc1234".to_string()
            }
        );
        assert_eq!(rows.last().unwrap().item, SidebarItem::Operations);
    }
}
