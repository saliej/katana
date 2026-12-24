//! The commit context menu (right-click in History), as plain data so the
//! renderer, the script interface and the tests share one definition.
//!
//! Every action maps onto an existing `RepoView` operation; destructive ones
//! go through the same confirmation dialogs as before.
use crate::sidebar_tree::{SectionKey, SidebarItem};

use crate::vcs::{Branch, Commit, RebaseAction, RefKind, ResetMode, VcsKind};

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
    /// jj: squash a change into its parent.
    JjSquashIntoParent(String),
    /// jj: ask which change to squash into.
    JjSquashInto(String),
    /// jj: choose files of a change to split off or squash.
    JjChooseFiles(String),
    /// jj: move line changes into the ancestors that last touched them.
    JjAbsorb(String),
    /// jj: push a bookmark (creating it on the remote if new).
    JjPushBookmark(String),
    /// jj: point a bookmark at a change (by change id).
    JjBookmarkSet {
        name: String,
        rev: String,
    },
    /// jj: ask which bookmark to move to (or create at) a change.
    JjMoveBookmarkHere(String),
    JjRenameBookmark(String),
    /// jj: start / stop tracking `name@remote`.
    JjTrack(String),
    JjUntrack(String),
    /// jj: push a change under a generated `push-...` bookmark.
    JjPushChange(String),
    /// jj: edit the description of a change.
    JjDescribe(String),
    /// jj: ask where to rebase a change (by change id).
    JjRebaseOnto {
        mode: crate::vcs::JjRebaseMode,
        rev: String,
    },
    /// jj: rebase the working copy's branch onto this change.
    JjRebaseCurrentHere(String),
    // Sidebar items.
    NewBranch,
    /// Git: push one tag, or all (None).
    PushTags(Option<String>),
    /// Git: ask for a new name.
    RenameBranch(String),
    /// Git: ask which remote branch to track.
    SetUpstream(String),
    UnsetUpstream(String),
    /// Git: ask before deleting a remote branch (`origin/x`) on its remote.
    RequestDeleteRemoteBranch(String),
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
    /// Open the interactive rebase dialog from `from`, with `preset` chosen.
    InteractiveRebase {
        from: String,
        preset: Option<(String, crate::vcs::RebaseAction)>,
    },
    /// Compare two revisions in place of the history.
    Compare {
        base: String,
        target: String,
        branch_point: bool,
        label: String,
    },
    /// Ask for the revisions to compare, starting from this text.
    PromptCompare(String),
    /// Open a submodule (by path) in its own tab.
    OpenSubmodule(String),
    /// Check out the recorded commit of the submodules at these paths (all
    /// when empty), cloning them first with `init`.
    UpdateSubmodules {
        paths: Vec<String>,
        init: bool,
    },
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
    /// All branches / bookmarks (jj: whether remote ones are tracked).
    pub branches: &'a [Branch],
    /// jj: change ids shared by several visible commits (divergent), which
    /// jj refuses as revisions: those commits are named by commit id.
    pub divergent: &'a [String],
    /// jj: the working copy's loaded ancestors (commit ids).
    pub working_copy_ancestors: &'a std::collections::HashSet<String>,
}

/// jj: how to name `commit` in a command: its change id (which follows
/// rewrites), or its commit id when the change id is divergent.
fn jj_rev(commit: &Commit, divergent: &[String]) -> String {
    match &commit.change_id {
        Some(change) if !divergent.contains(change) => change.clone(),
        _ => commit.id.clone(),
    }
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
    /// Git: the upstream of the menu's local branch, if it has one.
    pub upstream: Option<&'a str>,
    /// The submodule of a submodule row.
    pub submodule: Option<&'a crate::vcs::Submodule>,
    /// Any submodule is not initialized yet (for the section menu).
    pub uninitialized_submodules: bool,
    /// All branches / bookmarks (jj: whether remote ones are tracked).
    pub branches: &'a [Branch],
    /// jj: the change ids of the working copy and its first parent.
    pub working_copy: Option<(String, Option<String>)>,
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
                MenuEntry::item("Rename...", MenuAction::RenameBranch(name.clone())),
                MenuEntry::item(
                    match ctx.upstream {
                        Some(upstream) => format!("Change Upstream (now '{upstream}')..."),
                        None => "Set Upstream...".to_string(),
                    },
                    MenuAction::SetUpstream(name.clone()),
                ),
            ]);
            if ctx.upstream.is_some() {
                entries.push(MenuEntry::item(
                    "Unset Upstream",
                    MenuAction::UnsetUpstream(name.clone()),
                ));
            }
            entries.extend([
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
                MenuEntry::item(
                    "Delete from Remote...",
                    MenuAction::RequestDeleteRemoteBranch(name.clone()),
                ),
                branch_compare_entry(&format!("refs/remotes/{name}"), name, &current_rev, current),
                MenuEntry::Separator,
                copy("Copy Branch Name", "branch name", name),
            ]);
            entries
        }
        (SidebarItem::LocalBranch { name, target, .. }, VcsKind::Jj) => vec![
            MenuEntry::Header(name.clone()),
            MenuEntry::item("New Change Here", MenuAction::CheckoutBranch(name.clone())),
            // A deleted (or conflicted) bookmark has no target: pushing it
            // deletes it on the remote.
            MenuEntry::item(
                if target == "-" {
                    format!("Push Deletion of '{name}'")
                } else {
                    format!("Push '{name}'")
                },
                MenuAction::JjPushBookmark(name.clone()),
            ),
            MenuEntry::Separator,
            match ctx.working_copy {
                Some((ref here, _)) => MenuEntry::item(
                    "Move to Working Copy",
                    MenuAction::JjBookmarkSet {
                        name: name.clone(),
                        rev: here.clone(),
                    },
                ),
                None => MenuEntry::disabled("Move to Working Copy"),
            },
            match ctx.working_copy {
                Some((_, Some(ref parent))) => MenuEntry::item(
                    "Move to Parent of Working Copy",
                    MenuAction::JjBookmarkSet {
                        name: name.clone(),
                        rev: parent.clone(),
                    },
                ),
                _ => MenuEntry::disabled("Move to Parent of Working Copy"),
            },
            // A deleted bookmark (no target, not conflicted) cannot be renamed.
            if target == "-"
                && !ctx
                    .branches
                    .iter()
                    .any(|b| !b.is_remote && &b.name == name && b.conflict)
            {
                MenuEntry::disabled("Rename...")
            } else {
                MenuEntry::item("Rename...", MenuAction::JjRenameBookmark(name.clone()))
            },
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
            track_item(name, ctx.branches),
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
                entries.push(MenuEntry::item(
                    format!("Push Tag '{name}'"),
                    MenuAction::PushTags(Some(name.clone())),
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
        (SidebarItem::Submodule(path), _) => {
            let initialized = ctx.submodule.is_some_and(|s| s.initialized());
            let mut entries = Vec::new();
            if initialized {
                entries.push(MenuEntry::item(
                    "Open Submodule",
                    MenuAction::OpenSubmodule(path.clone()),
                ));
                entries.push(MenuEntry::item(
                    "Update (Check Out Recorded Commit)",
                    MenuAction::UpdateSubmodules {
                        paths: vec![path.clone()],
                        init: false,
                    },
                ));
            } else {
                entries.push(MenuEntry::item(
                    "Initialize and Update",
                    MenuAction::UpdateSubmodules {
                        paths: vec![path.clone()],
                        init: true,
                    },
                ));
            }
            entries.push(MenuEntry::Separator);
            entries.push(copy("Copy Path", "submodule path", path));
            if let Some(url) = ctx
                .submodule
                .map(|s| s.url.as_str())
                .filter(|u| !u.is_empty())
            {
                entries.push(copy("Copy URL", "submodule URL", url));
            }
            entries
        }
        (SidebarItem::Header(SectionKey::Submodules), _) => {
            let mut entries = vec![MenuEntry::item(
                "Update All Submodules",
                MenuAction::UpdateSubmodules {
                    paths: Vec::new(),
                    init: false,
                },
            )];
            if ctx.uninitialized_submodules {
                entries.push(MenuEntry::item(
                    "Initialize and Update All",
                    MenuAction::UpdateSubmodules {
                        paths: Vec::new(),
                        init: true,
                    },
                ));
            }
            entries
        }
        (SidebarItem::Header(SectionKey::Tags), VcsKind::Git) => {
            vec![MenuEntry::item("Push All Tags", MenuAction::PushTags(None))]
        }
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
    // Rewriting history: the commit must be in the current branch (the
    // dialog says so when it is not).
    let rewrite = |label: &str, from: &str, preset: Option<RebaseAction>| {
        MenuEntry::item(
            label,
            MenuAction::InteractiveRebase {
                from: from.to_string(),
                preset: preset.map(|action| (id.clone(), action)),
            },
        )
    };
    entries.push(rewrite("Interactive Rebase from Here...", &id, None));
    entries.push(rewrite("Reword...", &id, Some(RebaseAction::Reword)));
    match commit.parents.as_slice() {
        [parent] => {
            entries.push(rewrite(
                "Squash into Parent...",
                parent,
                Some(RebaseAction::Squash),
            ));
        }
        _ => entries.push(MenuEntry::disabled("Squash into Parent...")),
    }
    entries.push(rewrite("Drop...", &id, Some(RebaseAction::Drop)));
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

/// jj: Track or Untrack for a remote bookmark, by whether it is tracked.
fn track_item(name: &str, branches: &[Branch]) -> MenuEntry {
    let tracked = branches
        .iter()
        .any(|b| b.is_remote && b.name == name && b.tracked);
    if tracked {
        MenuEntry::item(
            format!("Untrack '{name}'"),
            MenuAction::JjUntrack(name.to_string()),
        )
    } else {
        MenuEntry::item(
            format!("Track '{name}'"),
            MenuAction::JjTrack(name.to_string()),
        )
    }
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
                sub.push(MenuEntry::item(
                    format!("Push '{name}'"),
                    MenuAction::JjPushBookmark(name.clone()),
                ));
                sub.push(MenuEntry::item(
                    "Rename...",
                    MenuAction::JjRenameBookmark(name.clone()),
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
                sub.push(track_item(&name, ctx.branches));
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
        "Describe...",
        MenuAction::JjDescribe(id.clone()),
    ));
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
    let change = jj_rev(commit, ctx.divergent);
    // Not the working copy or one of its ancestors: there @'s branch
    // would not move.
    if !commit.is_working_copy && !ctx.working_copy_ancestors.contains(&commit.id) {
        entries.push(MenuEntry::item(
            "Rebase Current Branch Here",
            MenuAction::JjRebaseCurrentHere(change.clone()),
        ));
    }
    use crate::vcs::JjRebaseMode;
    entries.push(MenuEntry::submenu(
        "Rebase",
        vec![
            MenuEntry::item(
                "This Change Onto...",
                MenuAction::JjRebaseOnto {
                    mode: JjRebaseMode::Revision,
                    rev: change.clone(),
                },
            ),
            MenuEntry::item(
                "With Descendants Onto...",
                MenuAction::JjRebaseOnto {
                    mode: JjRebaseMode::Source,
                    rev: change.clone(),
                },
            ),
            MenuEntry::item(
                "Its Branch Onto...",
                MenuAction::JjRebaseOnto {
                    mode: JjRebaseMode::Branch,
                    rev: change.clone(),
                },
            ),
        ],
    ));
    entries.push(MenuEntry::submenu(
        "Squash",
        vec![
            MenuEntry::item(
                "Into Parent",
                MenuAction::JjSquashIntoParent(change.clone()),
            ),
            MenuEntry::item("Into...", MenuAction::JjSquashInto(change.clone())),
            MenuEntry::item("Choose Files...", MenuAction::JjChooseFiles(change.clone())),
        ],
    ));
    entries.push(MenuEntry::item(
        "Split...",
        MenuAction::JjChooseFiles(change.clone()),
    ));
    entries.push(MenuEntry::item(
        "Absorb Into Ancestors",
        MenuAction::JjAbsorb(change),
    ));
    entries.push(MenuEntry::Separator);
    entries.push(MenuEntry::item(
        "New Bookmark...",
        MenuAction::NewBranchAt(id.clone()),
    ));
    entries.push(MenuEntry::item(
        "Move Bookmark Here...",
        MenuAction::JjMoveBookmarkHere(jj_rev(commit, ctx.divergent)),
    ));
    entries.push(MenuEntry::item(
        "New Tag...",
        MenuAction::NewTagAt(id.clone()),
    ));
    entries.push(MenuEntry::item(
        "Push Change (New push- Bookmark)",
        MenuAction::JjPushChange(commit.change_id.clone().unwrap_or_else(|| id.clone())),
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
    #[test]
    fn jj_names_divergent_changes_by_commit_id() {
        use super::{Commit, jj_rev};
        let commit = Commit {
            id: "c0ffee".to_string(),
            short_id: "c0ffee".to_string(),
            change_id: Some("zyx".to_string()),
            parents: Vec::new(),
            author: String::new(),
            author_email: String::new(),
            date: String::new(),
            summary: String::new(),
            refs: Vec::new(),
            is_working_copy: false,
            conflicted: false,
        };
        assert_eq!(jj_rev(&commit, &[]), "zyx");
        assert_eq!(jj_rev(&commit, &["zyx".to_string()]), "c0ffee");
    }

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
        let no_ancestors = std::collections::HashSet::new();
        let ctx = MenuContext {
            kind: VcsKind::Git,
            current_branch: Some("main"),
            head_id: Some("ffff"),
            branches: &[],
            divergent: &[],
            working_copy_ancestors: &no_ancestors,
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
        let no_ancestors = std::collections::HashSet::new();
        let ctx = MenuContext {
            kind: VcsKind::Git,
            current_branch: Some("main"),
            head_id: Some("abc"),
            branches: &[],
            divergent: &[],
            working_copy_ancestors: &no_ancestors,
            compare_rev: "abc1234",
        };
        let menu = commit_menu(&c, &ctx);
        let merge = find_action(&menu, &["Merge into 'main'"]).unwrap();
        assert!(!merge.enabled && merge.action.is_none());
        let main = find_action(&menu, &["main"]).unwrap();
        assert_eq!(labels(&main.submenu), ["# main", "Copy Branch Name"]);

        // Detached HEAD: actions name HEAD.
        let no_ancestors = std::collections::HashSet::new();
        let ctx = MenuContext {
            kind: VcsKind::Git,
            current_branch: None,
            head_id: None,
            branches: &[],
            divergent: &[],
            working_copy_ancestors: &no_ancestors,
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
            submodule: None,
            uninitialized_submodules: false,
            branches: &[],
            working_copy: None,
            upstream: None,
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
            submodule: None,
            uninitialized_submodules: false,
            branches: &[],
            working_copy: None,
            upstream: None,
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
        let no_ancestors = std::collections::HashSet::new();
        let ctx = MenuContext {
            kind: VcsKind::Jj,
            current_branch: None,
            head_id: None,
            branches: &[],
            divergent: &[],
            working_copy_ancestors: &no_ancestors,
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
