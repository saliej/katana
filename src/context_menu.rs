//! The commit context menu (right-click in History), as plain data so the
//! renderer, the script interface and the tests share one definition.
//!
//! Every action maps onto an existing `RepoView` operation; destructive ones
//! go through the same confirmation dialogs as before.

use crate::sidebar_tree::{SectionKey, SidebarItem};
use crate::vcs::{Commit, RefKind, ResetMode, VcsKind};

#[derive(Clone, Debug, PartialEq)]
pub enum MenuAction {
    CheckoutBranch(String),
    MergeRev(String),
    RequestDeleteBranch(String),
    RequestDeleteTag(String),
    Copy {
        what: &'static str,
        text: String,
    },
    NewBranchAt(String),
    NewTagAt(String),
    RequestRebase {
        rev: String,
        label: String,
    },
    RequestReset {
        rev: String,
        mode: ResetMode,
        label: String,
    },
    CheckoutCommit(String),
    CherryPick(String),
    Revert(String),
    SavePatch(String),
    JjEdit(String),
    JjNewChild(String),
    JjDuplicate(String),
    JjAbandon {
        id: String,
        label: String,
    },
    // Sidebar items.
    NewBranch,
    FetchRemote(String),
    PruneRemote(String),
    RequestRemoveRemote(String),
    AddRemote,
    ShowRemotes,
    StashPush,
    StashApply(usize),
    StashPop(usize),
    RequestDropStash(usize),
    RequestClearStashes,
    ShowOperations,
    JjUndo,
    /// Compare two revisions in place of the history.
    Compare {
        base: String,
        target: String,
        branch_point: bool,
        label: String,
    },
    /// Ask for the revisions to compare, starting from this text.
    PromptCompare(String),
}

/// "Compare with ..." for a revision (`rev`), and "Compare..." to type a
/// range. `current_rev` names the current branch or HEAD, shown as
/// `current`.
fn compare_entries(
    rev: &str,
    current_rev: &str,
    current: &str,
    is_current: bool,
) -> Vec<MenuEntry> {
    let label = format!("Compare with '{current}'");
    vec![
        if is_current {
            MenuEntry::disabled(label)
        } else {
            MenuEntry::item(
                label,
                MenuAction::Compare {
                    base: rev.to_string(),
                    target: current_rev.to_string(),
                    branch_point: false,
                    label: format!("{rev}..{current}"),
                },
            )
        },
        MenuEntry::item(
            "Compare...",
            MenuAction::PromptCompare(format!("{rev}..{current}")),
        ),
    ]
}

/// "Compare with 'current'" on a ref: what `name` (`target`, its full
/// name) changed since it branched off the current branch.
fn branch_compare_entry(target: &str, name: &str, current_rev: &str, current: &str) -> MenuEntry {
    MenuEntry::item(
        format!("Compare with '{current}'"),
        MenuAction::Compare {
            base: current_rev.to_string(),
            target: target.to_string(),
            branch_point: true,
            label: format!("{current}...{name}"),
        },
    )
}

#[derive(Clone, Debug, PartialEq)]
pub struct MenuItem {
    pub label: String,
    pub action: Option<MenuAction>,
    pub enabled: bool,
    /// Entries of the sub-menu opened by this item.
    pub submenu: Vec<MenuEntry>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MenuEntry {
    Item(MenuItem),
    /// A non-interactive title, used at the top of ref sub-menus.
    Header(String),
    Separator,
}

impl MenuEntry {
    fn item(label: impl Into<String>, action: MenuAction) -> Self {
        MenuEntry::Item(MenuItem {
            label: label.into(),
            action: Some(action),
            enabled: true,
            submenu: Vec::new(),
        })
    }

    fn disabled(label: impl Into<String>) -> Self {
        MenuEntry::Item(MenuItem {
            label: label.into(),
            action: None,
            enabled: false,
            submenu: Vec::new(),
        })
    }

    fn submenu(label: impl Into<String>, entries: Vec<MenuEntry>) -> Self {
        MenuEntry::Item(MenuItem {
            label: label.into(),
            action: None,
            enabled: true,
            submenu: entries,
        })
    }

    pub fn as_item(&self) -> Option<&MenuItem> {
        match self {
            MenuEntry::Item(item) => Some(item),
            _ => None,
        }
    }
}

/// Find the action at a label path such as `["Reset 'main' to Here", "Hard..."]`.
pub fn find_action<'a>(entries: &'a [MenuEntry], path: &[&str]) -> Option<&'a MenuItem> {
    let (first, rest) = path.split_first()?;
    let item = entries
        .iter()
        .filter_map(MenuEntry::as_item)
        .find(|item| item.label == *first)?;
    if rest.is_empty() {
        Some(item)
    } else {
        find_action(&item.submenu, rest)
    }
}

/// What the menu needs to know about the repository besides the commit.
pub struct MenuContext<'a> {
    pub kind: VcsKind,
    /// The checked-out branch (git), or None when HEAD is detached.
    pub current_branch: Option<&'a str>,
    /// The commit HEAD points at (git) or the working-copy commit (jj).
    pub head_id: Option<&'a str>,
    /// How to name the commit in a comparison (see `RepoView::compare_rev`).
    pub compare_rev: &'a str,
}

pub fn commit_menu(commit: &Commit, ctx: &MenuContext) -> Vec<MenuEntry> {
    match ctx.kind {
        VcsKind::Git => git_menu(commit, ctx),
        VcsKind::Jj => jj_menu(commit, ctx),
    }
}

/// What a sidebar menu needs besides the row.
pub struct SidebarMenuContext<'a> {
    pub kind: VcsKind,
    pub current_branch: Option<&'a str>,
    pub remote_url: Option<&'a str>,
    pub has_stashes: bool,
}

/// The right-click menu of a sidebar row; empty when it has none.
pub fn sidebar_menu(item: &SidebarItem, ctx: &SidebarMenuContext) -> Vec<MenuEntry> {
    let current = ctx.current_branch.unwrap_or("HEAD");
    // The current branch by its full name, so a tag cannot shadow it.
    let current_rev = ctx
        .current_branch
        .map_or("HEAD".to_string(), |b| format!("refs/heads/{b}"));
    let copy = |label: &str, what: &'static str, text: &str| {
        MenuEntry::item(
            label,
            MenuAction::Copy {
                what,
                text: text.to_string(),
            },
        )
    };
    let merge_and_rebase = |name: &str| {
        vec![
            MenuEntry::item(
                format!("Merge '{name}' into '{current}'"),
                MenuAction::MergeRev(name.to_string()),
            ),
            MenuEntry::item(
                format!("Rebase '{current}' onto '{name}'..."),
                MenuAction::RequestRebase {
                    rev: name.to_string(),
                    label: name.to_string(),
                },
            ),
        ]
    };
    match (item, ctx.kind) {
        (SidebarItem::Header(SectionKey::Branches), VcsKind::Git) => {
            vec![MenuEntry::item("New Branch...", MenuAction::NewBranch)]
        }
        (SidebarItem::Header(SectionKey::Branches), VcsKind::Jj) => {
            vec![MenuEntry::item("New Bookmark...", MenuAction::NewBranch)]
        }
        (SidebarItem::Header(SectionKey::Remotes), _) => vec![
            MenuEntry::item("Add Remote...", MenuAction::AddRemote),
            MenuEntry::item("Manage Remotes", MenuAction::ShowRemotes),
        ],
        (SidebarItem::Header(SectionKey::Stashes), _) => {
            let mut entries = vec![MenuEntry::item("Stash Changes...", MenuAction::StashPush)];
            if ctx.has_stashes {
                entries.push(MenuEntry::Separator);
                entries.push(MenuEntry::item(
                    "Clear All Stashes...",
                    MenuAction::RequestClearStashes,
                ));
            }
            entries
        }
        (
            SidebarItem::LocalBranch {
                name,
                current: true,
                ..
            },
            VcsKind::Git,
        ) => vec![
            MenuEntry::Header(name.clone()),
            MenuEntry::item(
                format!("New Branch from '{name}'..."),
                MenuAction::NewBranchAt(name.clone()),
            ),
            MenuEntry::Separator,
            copy("Copy Branch Name", "branch name", name),
        ],
        (SidebarItem::LocalBranch { name, .. }, VcsKind::Git) => {
            let mut entries = vec![
                MenuEntry::Header(name.clone()),
                MenuEntry::item("Checkout", MenuAction::CheckoutBranch(name.clone())),
                MenuEntry::Separator,
            ];
            entries.extend(merge_and_rebase(name));
            entries.extend([
                MenuEntry::Separator,
                branch_compare_entry(&format!("refs/heads/{name}"), name, &current_rev, current),
                MenuEntry::Separator,
                MenuEntry::item(
                    format!("New Branch from '{name}'..."),
                    MenuAction::NewBranchAt(name.clone()),
                ),
                MenuEntry::item("Delete...", MenuAction::RequestDeleteBranch(name.clone())),
                MenuEntry::Separator,
                copy("Copy Branch Name", "branch name", name),
            ]);
            entries
        }
        (SidebarItem::RemoteBranch { name, .. }, VcsKind::Git) => {
            let mut entries = vec![
                MenuEntry::Header(name.clone()),
                MenuEntry::item("Checkout", MenuAction::CheckoutBranch(name.clone())),
                MenuEntry::Separator,
            ];
            entries.extend(merge_and_rebase(name));
            entries.extend([
                MenuEntry::Separator,
                branch_compare_entry(&format!("refs/remotes/{name}"), name, &current_rev, current),
                MenuEntry::Separator,
                copy("Copy Branch Name", "branch name", name),
            ]);
            entries
        }
        (SidebarItem::LocalBranch { name, .. }, VcsKind::Jj) => vec![
            MenuEntry::Header(name.clone()),
            MenuEntry::item("New Change Here", MenuAction::CheckoutBranch(name.clone())),
            MenuEntry::Separator,
            branch_compare_entry(name, name, "@", "@"),
            MenuEntry::Separator,
            MenuEntry::item("Delete...", MenuAction::RequestDeleteBranch(name.clone())),
            MenuEntry::Separator,
            copy("Copy Bookmark Name", "bookmark name", name),
        ],
        (SidebarItem::RemoteBranch { name, .. }, VcsKind::Jj) => vec![
            MenuEntry::Header(name.clone()),
            MenuEntry::item("New Change Here", MenuAction::CheckoutBranch(name.clone())),
            MenuEntry::Separator,
            branch_compare_entry(name, name, "@", "@"),
            MenuEntry::Separator,
            copy("Copy Bookmark Name", "bookmark name", name),
        ],
        (SidebarItem::Remote(name), _) => {
            let mut entries = vec![
                MenuEntry::Header(name.clone()),
                MenuEntry::item(
                    format!("Fetch '{name}'"),
                    MenuAction::FetchRemote(name.clone()),
                ),
            ];
            if ctx.kind == VcsKind::Git {
                entries.push(MenuEntry::item(
                    format!("Prune '{name}'"),
                    MenuAction::PruneRemote(name.clone()),
                ));
            }
            entries.push(MenuEntry::Separator);
            if let Some(url) = ctx.remote_url {
                entries.push(copy("Copy URL", "remote URL", url));
            }
            entries.push(MenuEntry::item("Manage Remotes", MenuAction::ShowRemotes));
            entries.push(MenuEntry::item(
                "Remove...",
                MenuAction::RequestRemoveRemote(name.clone()),
            ));
            entries
        }
        (SidebarItem::Tag(name), _) => {
            let mut entries = vec![MenuEntry::Header(name.clone())];
            if ctx.kind == VcsKind::Git {
                entries.push(MenuEntry::item(
                    "Checkout",
                    MenuAction::CheckoutCommit(name.clone()),
                ));
                entries.push(MenuEntry::Separator);
                entries.push(branch_compare_entry(
                    &format!("refs/tags/{name}"),
                    name,
                    &current_rev,
                    current,
                ));
                entries.push(MenuEntry::Separator);
            } else {
                entries.push(branch_compare_entry(name, name, "@", "@"));
                entries.push(MenuEntry::Separator);
            }
            entries.push(MenuEntry::item(
                "Delete...",
                MenuAction::RequestDeleteTag(name.clone()),
            ));
            entries.push(MenuEntry::Separator);
            entries.push(copy("Copy Tag Name", "tag name", name));
            entries
        }
        (SidebarItem::Stash { index }, _) => vec![
            MenuEntry::item("Apply", MenuAction::StashApply(*index)),
            MenuEntry::item("Pop", MenuAction::StashPop(*index)),
            MenuEntry::Separator,
            MenuEntry::item("Drop...", MenuAction::RequestDropStash(*index)),
        ],
        (SidebarItem::Operations, _) => vec![
            MenuEntry::item("Show Operation Log", MenuAction::ShowOperations),
            MenuEntry::item("Undo Last Operation", MenuAction::JjUndo),
        ],
        (SidebarItem::Header(SectionKey::Tags), _) | (SidebarItem::Folder, _) => Vec::new(),
    }
}

fn commit_info(commit: &Commit) -> String {
    format!(
        "{} {}\nAuthor: {} <{}>\nDate: {}",
        commit.short_id, commit.summary, commit.author, commit.author_email, commit.date
    )
}

fn git_menu(commit: &Commit, ctx: &MenuContext) -> Vec<MenuEntry> {
    let current = ctx.current_branch.unwrap_or("HEAD");
    let is_head = ctx.head_id == Some(commit.id.as_str());
    let mut entries = Vec::new();

    for r in &commit.refs {
        let name = r.name.clone();
        let mut sub = vec![MenuEntry::Header(name.clone())];
        match r.kind {
            RefKind::Branch => {
                let is_current = ctx.current_branch == Some(name.as_str());
                if !is_current {
                    sub.push(MenuEntry::item(
                        "Checkout",
                        MenuAction::CheckoutBranch(name.clone()),
                    ));
                    sub.push(MenuEntry::Separator);
                    sub.push(MenuEntry::item(
                        format!("Merge into '{current}'"),
                        MenuAction::MergeRev(name.clone()),
                    ));
                    sub.push(MenuEntry::Separator);
                    sub.push(MenuEntry::item(
                        "Delete...",
                        MenuAction::RequestDeleteBranch(name.clone()),
                    ));
                    sub.push(MenuEntry::Separator);
                }
                sub.push(MenuEntry::item(
                    "Copy Branch Name",
                    MenuAction::Copy {
                        what: "branch name",
                        text: name.clone(),
                    },
                ));
            }
            RefKind::RemoteBranch => {
                sub.push(MenuEntry::item(
                    "Checkout",
                    MenuAction::CheckoutBranch(name.clone()),
                ));
                sub.push(MenuEntry::Separator);
                sub.push(MenuEntry::item(
                    format!("Merge into '{current}'"),
                    MenuAction::MergeRev(name.clone()),
                ));
                sub.push(MenuEntry::Separator);
                sub.push(MenuEntry::item(
                    "Copy Branch Name",
                    MenuAction::Copy {
                        what: "branch name",
                        text: name.clone(),
                    },
                ));
            }
            RefKind::Tag => {
                sub.push(MenuEntry::item(
                    "Checkout",
                    MenuAction::CheckoutCommit(name.clone()),
                ));
                sub.push(MenuEntry::Separator);
                sub.push(MenuEntry::item(
                    "Delete...",
                    MenuAction::RequestDeleteTag(name.clone()),
                ));
                sub.push(MenuEntry::Separator);
                sub.push(MenuEntry::item(
                    "Copy Tag Name",
                    MenuAction::Copy {
                        what: "tag name",
                        text: name.clone(),
                    },
                ));
            }
            // A detached HEAD marker and unusual refs get no sub-menu.
            RefKind::Head | RefKind::Bookmark | RefKind::Other => continue,
        }
        entries.push(MenuEntry::submenu(name, sub));
    }
    if !entries.is_empty() {
        entries.push(MenuEntry::Separator);
    }

    let id = commit.id.clone();
    let short = commit.short_id.clone();
    entries.push(MenuEntry::item(
        "New Branch...",
        MenuAction::NewBranchAt(id.clone()),
    ));
    entries.push(MenuEntry::item(
        "New Tag...",
        MenuAction::NewTagAt(id.clone()),
    ));
    entries.push(MenuEntry::Separator);
    if is_head {
        entries.push(MenuEntry::disabled(format!("Merge into '{current}'")));
        entries.push(MenuEntry::disabled(format!(
            "Rebase '{current}' to Here..."
        )));
    } else {
        entries.push(MenuEntry::item(
            format!("Merge into '{current}'"),
            MenuAction::MergeRev(id.clone()),
        ));
        entries.push(MenuEntry::item(
            format!("Rebase '{current}' to Here..."),
            MenuAction::RequestRebase {
                rev: id.clone(),
                label: short.clone(),
            },
        ));
    }
    entries.push(MenuEntry::Separator);
    let reset = |label: &str, mode: ResetMode| {
        MenuEntry::item(
            label,
            MenuAction::RequestReset {
                rev: id.clone(),
                mode,
                label: short.clone(),
            },
        )
    };
    entries.push(MenuEntry::submenu(
        format!("Reset '{current}' to Here"),
        vec![
            MenuEntry::Header(format!("Reset '{current}' to {short}")),
            reset("Soft: keep changes staged...", ResetMode::Soft),
            reset("Mixed: keep changes unstaged...", ResetMode::Mixed),
            reset("Hard: discard all changes...", ResetMode::Hard),
        ],
    ));
    entries.push(MenuEntry::Separator);
    entries.push(MenuEntry::item(
        "Checkout Commit",
        MenuAction::CheckoutCommit(id.clone()),
    ));
    entries.push(MenuEntry::item(
        "Cherry-pick Commit",
        MenuAction::CherryPick(id.clone()),
    ));
    entries.push(MenuEntry::item(
        "Revert Commit",
        MenuAction::Revert(id.clone()),
    ));
    entries.push(MenuEntry::item(
        "Save as Patch...",
        MenuAction::SavePatch(id.clone()),
    ));
    entries.push(MenuEntry::Separator);
    // A branch is compared by its full name, so a tag cannot shadow it.
    let current_rev = ctx
        .current_branch
        .map_or("HEAD".to_string(), |b| format!("refs/heads/{b}"));
    entries.extend(compare_entries(
        ctx.compare_rev,
        &current_rev,
        current,
        is_head,
    ));
    entries.push(MenuEntry::Separator);
    entries.push(MenuEntry::item(
        "Copy Commit SHA",
        MenuAction::Copy {
            what: "commit hash",
            text: id,
        },
    ));
    entries.push(MenuEntry::item(
        "Copy Commit Info",
        MenuAction::Copy {
            what: "commit info",
            text: commit_info(commit),
        },
    ));
    entries
}

fn jj_menu(commit: &Commit, ctx: &MenuContext) -> Vec<MenuEntry> {
    let mut entries = Vec::new();
    for r in &commit.refs {
        let name = r.name.clone();
        let mut sub = vec![MenuEntry::Header(name.clone())];
        match r.kind {
            RefKind::Bookmark | RefKind::Branch => {
                sub.push(MenuEntry::item(
                    "New Change Here",
                    MenuAction::CheckoutBranch(name.clone()),
                ));
                sub.push(MenuEntry::Separator);
                sub.push(MenuEntry::item(
                    "Delete...",
                    MenuAction::RequestDeleteBranch(name.clone()),
                ));
                sub.push(MenuEntry::Separator);
                sub.push(MenuEntry::item(
                    "Copy Bookmark Name",
                    MenuAction::Copy {
                        what: "bookmark name",
                        text: name.clone(),
                    },
                ));
            }
            RefKind::RemoteBranch => {
                sub.push(MenuEntry::item(
                    "New Change Here",
                    MenuAction::CheckoutBranch(name.clone()),
                ));
                sub.push(MenuEntry::Separator);
                sub.push(MenuEntry::item(
                    "Copy Bookmark Name",
                    MenuAction::Copy {
                        what: "bookmark name",
                        text: name.clone(),
                    },
                ));
            }
            RefKind::Tag => {
                sub.push(MenuEntry::item(
                    "Delete...",
                    MenuAction::RequestDeleteTag(name.clone()),
                ));
                sub.push(MenuEntry::Separator);
                sub.push(MenuEntry::item(
                    "Copy Tag Name",
                    MenuAction::Copy {
                        what: "tag name",
                        text: name.clone(),
                    },
                ));
            }
            RefKind::Head | RefKind::Other => continue,
        }
        entries.push(MenuEntry::submenu(name, sub));
    }
    if !entries.is_empty() {
        entries.push(MenuEntry::Separator);
    }

    let id = commit.id.clone();
    entries.push(MenuEntry::item(
        "Edit (Check Out)",
        MenuAction::JjEdit(id.clone()),
    ));
    entries.push(MenuEntry::item(
        "New Child Change",
        MenuAction::JjNewChild(id.clone()),
    ));
    entries.push(MenuEntry::item(
        "Duplicate",
        MenuAction::JjDuplicate(id.clone()),
    ));
    entries.push(MenuEntry::Separator);
    entries.push(MenuEntry::item(
        "New Bookmark...",
        MenuAction::NewBranchAt(id.clone()),
    ));
    entries.push(MenuEntry::item(
        "New Tag...",
        MenuAction::NewTagAt(id.clone()),
    ));
    entries.push(MenuEntry::Separator);
    entries.push(MenuEntry::item(
        "Abandon...",
        MenuAction::JjAbandon {
            id: id.clone(),
            label: commit.short_id.clone(),
        },
    ));
    entries.push(MenuEntry::item(
        "Save as Patch...",
        MenuAction::SavePatch(id.clone()),
    ));
    entries.push(MenuEntry::Separator);
    entries.extend(compare_entries(
        ctx.compare_rev,
        "@",
        "@",
        commit.is_working_copy,
    ));
    entries.push(MenuEntry::Separator);
    entries.push(MenuEntry::item(
        "Copy Commit ID",
        MenuAction::Copy {
            what: "commit id",
            text: id,
        },
    ));
    if let Some(change_id) = &commit.change_id {
        entries.push(MenuEntry::item(
            "Copy Change ID",
            MenuAction::Copy {
                what: "change id",
                text: change_id.clone(),
            },
        ));
    }
    entries.push(MenuEntry::item(
        "Copy Commit Info",
        MenuAction::Copy {
            what: "commit info",
            text: commit_info(commit),
        },
    ));
    entries
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vcs::RefLabel;

    fn commit(id: &str, refs: Vec<RefLabel>) -> Commit {
        Commit {
            id: id.to_string(),
            short_id: id.chars().take(7).collect(),
            change_id: None,
            parents: Vec::new(),
            author: "A".to_string(),
            author_email: "a@x".to_string(),
            date: "2026-12-22".to_string(),
            summary: "Summary".to_string(),
            refs,
            is_working_copy: false,
            conflicted: false,
        }
    }

    fn label(name: &str, kind: RefKind) -> RefLabel {
        RefLabel {
            name: name.to_string(),
            kind,
            is_head: false,
        }
    }

    fn labels(entries: &[MenuEntry]) -> Vec<String> {
        entries
            .iter()
            .map(|e| match e {
                MenuEntry::Item(item) => item.label.clone(),
                MenuEntry::Header(h) => format!("# {h}"),
                MenuEntry::Separator => "-".to_string(),
            })
            .collect()
    }

    #[test]
    fn git_menu_has_ref_submenus_and_commit_actions() {
        let c = commit(
            "abcdef1234",
            vec![
                label("feature", RefKind::Branch),
                label("origin/feature", RefKind::RemoteBranch),
                label("v1.0", RefKind::Tag),
            ],
        );
        let ctx = MenuContext {
            kind: VcsKind::Git,
            current_branch: Some("main"),
            head_id: Some("ffff"),
            compare_rev: "abc1234",
        };
        let menu = commit_menu(&c, &ctx);
        let top = labels(&menu);
        assert_eq!(&top[..4], ["feature", "origin/feature", "v1.0", "-"]);
        assert!(top.contains(&"Merge into 'main'".to_string()));
        assert!(top.contains(&"Rebase 'main' to Here...".to_string()));
        assert!(top.contains(&"Copy Commit SHA".to_string()));

        let branch = find_action(&menu, &["feature"]).unwrap();
        assert_eq!(
            labels(&branch.submenu),
            [
                "# feature",
                "Checkout",
                "-",
                "Merge into 'main'",
                "-",
                "Delete...",
                "-",
                "Copy Branch Name"
            ]
        );
        let hard = find_action(
            &menu,
            &["Reset 'main' to Here", "Hard: discard all changes..."],
        )
        .unwrap();
        assert_eq!(
            hard.action,
            Some(MenuAction::RequestReset {
                rev: "abcdef1234".to_string(),
                mode: ResetMode::Hard,
                label: "abcdef1".to_string(),
            })
        );
        assert_eq!(
            find_action(&menu, &["v1.0", "Delete..."]).unwrap().action,
            Some(MenuAction::RequestDeleteTag("v1.0".to_string()))
        );
    }

    #[test]
    fn git_menu_on_head_disables_merge_and_hides_current_branch_actions() {
        let mut head_ref = label("main", RefKind::Branch);
        head_ref.is_head = true;
        let c = commit("abc", vec![head_ref]);
        let ctx = MenuContext {
            kind: VcsKind::Git,
            current_branch: Some("main"),
            head_id: Some("abc"),
            compare_rev: "abc1234",
        };
        let menu = commit_menu(&c, &ctx);
        let merge = find_action(&menu, &["Merge into 'main'"]).unwrap();
        assert!(!merge.enabled && merge.action.is_none());
        let main = find_action(&menu, &["main"]).unwrap();
        assert_eq!(labels(&main.submenu), ["# main", "Copy Branch Name"]);

        // Detached HEAD: actions name HEAD.
        let ctx = MenuContext {
            kind: VcsKind::Git,
            current_branch: None,
            head_id: None,
            compare_rev: "abc1234",
        };
        assert!(find_action(&commit_menu(&c, &ctx), &["Reset 'HEAD' to Here"]).is_some());
    }

    #[test]
    fn sidebar_menus_offer_the_old_panel_actions() {
        let git = SidebarMenuContext {
            kind: VcsKind::Git,
            current_branch: Some("main"),
            remote_url: Some("https://example.invalid/r.git"),
            has_stashes: true,
        };
        let branch = SidebarItem::LocalBranch {
            name: "feature/x".to_string(),
            current: false,
            target: "abc".to_string(),
        };
        let menu = sidebar_menu(&branch, &git);
        assert_eq!(
            find_action(&menu, &["Merge 'feature/x' into 'main'"])
                .unwrap()
                .action,
            Some(MenuAction::MergeRev("feature/x".to_string()))
        );
        assert!(find_action(&menu, &["Delete..."]).is_some());
        let current = SidebarItem::LocalBranch {
            name: "main".to_string(),
            current: true,
            target: "abc".to_string(),
        };
        assert!(find_action(&sidebar_menu(&current, &git), &["Checkout"]).is_none());

        let remote = sidebar_menu(&SidebarItem::Remote("origin".to_string()), &git);
        for label in ["Fetch 'origin'", "Prune 'origin'", "Copy URL", "Remove..."] {
            assert!(find_action(&remote, &[label]).is_some(), "missing {label}");
        }
        let stashes = sidebar_menu(&SidebarItem::Header(SectionKey::Stashes), &git);
        assert!(find_action(&stashes, &["Clear All Stashes..."]).is_some());
        assert!(sidebar_menu(&SidebarItem::Folder, &git).is_empty());

        let jj = SidebarMenuContext {
            kind: VcsKind::Jj,
            current_branch: None,
            remote_url: None,
            has_stashes: false,
        };
        let ops = sidebar_menu(&SidebarItem::Operations, &jj);
        assert_eq!(
            find_action(&ops, &["Undo Last Operation"]).unwrap().action,
            Some(MenuAction::JjUndo)
        );
        let bookmark = sidebar_menu(&branch, &jj);
        assert!(find_action(&bookmark, &["New Change Here"]).is_some());
        assert!(find_action(&bookmark, &["Checkout"]).is_none());
    }

    #[test]
    fn jj_menu_uses_jj_operations() {
        let mut c = commit("abc", vec![label("trunk", RefKind::Bookmark)]);
        c.change_id = Some("qpvuntsm".to_string());
        let ctx = MenuContext {
            kind: VcsKind::Jj,
            current_branch: None,
            head_id: None,
            compare_rev: "abc1234",
        };
        let menu = commit_menu(&c, &ctx);
        assert_eq!(
            find_action(&menu, &["Edit (Check Out)"]).unwrap().action,
            Some(MenuAction::JjEdit("abc".to_string()))
        );
        assert_eq!(
            find_action(&menu, &["Copy Change ID"]).unwrap().action,
            Some(MenuAction::Copy {
                what: "change id",
                text: "qpvuntsm".to_string()
            })
        );
        assert!(find_action(&menu, &["trunk", "New Change Here"]).is_some());
        assert!(find_action(&menu, &["Cherry-pick Commit"]).is_none());
    }
}
