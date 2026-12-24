//! Version-control abstraction shared by the Git and Jujutsu backends.
//!
//! Git startup reads use gix with a CLI fallback. Writes, patches, and
//! Jujutsu operations use the installed command-line tools.
pub mod config;

pub mod git;

pub mod jj;

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VcsKind {
    #[default]
    Git,
    Jj,
}

impl VcsKind {
    pub fn short_label(self) -> &'static str {
        match self {
            VcsKind::Git => "GIT",
            VcsKind::Jj => "JJ",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            VcsKind::Git => "Git",
            VcsKind::Jj => "Jujutsu",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Repo {
    pub path: PathBuf,
    pub kind: VcsKind,
}

/// `Path::canonicalize`, minus the `\\?\` verbatim prefix it adds on Windows
/// whenever the plain form names the same path (as the `dunce` crate does),
/// so paths shown to the user and passed to git look like `C:\src\repo`.
pub fn canonicalize(path: &Path) -> std::io::Result<PathBuf> {
    let canonical = path.canonicalize()?;
    if cfg!(windows)
        && let Some(simplified) = canonical.to_str().and_then(strip_verbatim_prefix)
    {
        return Ok(PathBuf::from(simplified));
    }
    Ok(canonical)
}

/// The non-verbatim form of a `\\?\` path, or None when dropping the prefix
/// would change its meaning (too long, reserved device names, components
/// ending in a dot or space, `.`/`..` or forward slashes).
fn strip_verbatim_prefix(path: &str) -> Option<String> {
    let rest = path.strip_prefix(r"\\?\")?;
    let (plain, components) = if let Some(unc) = rest.strip_prefix(r"UNC\") {
        (format!(r"\\{unc}"), unc)
    } else {
        let bytes = rest.as_bytes();
        if bytes.len() < 3 || !bytes[0].is_ascii_alphabetic() || &bytes[1..3] != b":\\" {
            return None;
        }
        (rest.to_string(), &rest[3..])
    };
    if plain.len() >= 260 || components.contains('/') {
        return None;
    }
    const RESERVED: [&str; 22] = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    let ok = components
        .split('\\')
        .filter(|c| !c.is_empty())
        .all(|component| {
            let stem = component.split('.').next().unwrap_or(component).trim_end();
            component != "."
                && component != ".."
                && !component.ends_with(['.', ' '])
                && !RESERVED.iter().any(|r| r.eq_ignore_ascii_case(stem))
        });
    ok.then_some(plain)
}

/// Detect the repository that owns `path` (walking up parent directories).
/// A directory containing `.jj` is treated as Jujutsu (which also covers
/// colocated jj + git repositories, where jj is the primary backend).
pub fn detect(path: &Path) -> Result<Repo, String> {
    let canonical = canonicalize(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut current = if canonical.is_file() {
        canonical
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| canonical.clone())
    } else {
        canonical
    };
    loop {
        if current.join(".jj").is_dir() {
            return Ok(Repo {
                path: current,
                kind: VcsKind::Jj,
            });
        }
        if current.join(".git").exists() {
            return Ok(Repo {
                path: current,
                kind: VcsKind::Git,
            });
        }
        if !current.pop() {
            break;
        }
    }
    Err(format!(
        "No Git or Jujutsu repository found at or above {}",
        path.display()
    ))
}

/// Does this exact directory look like a repository root?
pub fn repo_kind_in_dir(path: &Path) -> Option<VcsKind> {
    if path.join(".jj").is_dir() {
        Some(VcsKind::Jj)
    } else if path.join(".git").exists() {
        Some(VcsKind::Git)
    } else {
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
    Untracked,
    Conflicted,
    Copied,
    TypeChange,
}

impl FileStatus {
    pub fn code(self) -> &'static str {
        match self {
            FileStatus::Added => "A",
            FileStatus::Modified => "M",
            FileStatus::Deleted => "D",
            FileStatus::Renamed => "R",
            FileStatus::Untracked => "?",
            FileStatus::Conflicted => "!",
            FileStatus::Copied => "C",
            FileStatus::TypeChange => "T",
        }
    }

    pub fn from_char(c: char) -> Self {
        match c {
            'A' => FileStatus::Added,
            'D' => FileStatus::Deleted,
            'R' => FileStatus::Renamed,
            'C' => FileStatus::Copied,
            'T' => FileStatus::TypeChange,
            'U' => FileStatus::Conflicted,
            '?' => FileStatus::Untracked,
            _ => FileStatus::Modified,
        }
    }

    pub fn color(self) -> u32 {
        match self {
            FileStatus::Added | FileStatus::Untracked => crate::theme::GREEN,
            FileStatus::Modified | FileStatus::TypeChange => crate::theme::YELLOW,
            FileStatus::Deleted => crate::theme::RED,
            FileStatus::Renamed | FileStatus::Copied => crate::theme::CYAN,
            FileStatus::Conflicted => crate::theme::ORANGE,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangedFile {
    pub path: String,
    pub orig_path: Option<String>,
    pub status: FileStatus,
    /// The change is in the Git index (staged).
    pub staged: bool,
    /// The change is in the working tree (unstaged). For jj all working-copy
    /// changes set this flag.
    pub unstaged: bool,
}

impl ChangedFile {
    pub fn display_path(&self) -> String {
        match &self.orig_path {
            Some(orig) => format!("{orig} → {}", self.path),
            None => self.path.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefKind {
    Head,
    Branch,
    RemoteBranch,
    Tag,
    Bookmark,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefLabel {
    pub name: String,
    pub kind: RefKind,
    pub is_head: bool,
}

#[derive(Clone, Debug)]
pub struct Commit {
    pub id: String,
    pub short_id: String,
    pub change_id: Option<String>,
    pub parents: Vec<String>,
    pub author: String,
    pub author_email: String,
    pub date: String,
    pub summary: String,
    pub refs: Vec<RefLabel>,
    pub is_working_copy: bool,
    pub conflicted: bool,
}

impl Commit {
    pub fn short_change_id(&self) -> Option<&str> {
        self.change_id.as_deref()
    }

    pub fn matches(&self, needle_lower: &str) -> bool {
        if needle_lower.is_empty() {
            return true;
        }
        self.summary.to_lowercase().contains(needle_lower)
            || self.author.to_lowercase().contains(needle_lower)
            || self.id.to_lowercase().contains(needle_lower)
            || self
                .change_id
                .as_deref()
                .is_some_and(|c| c.to_lowercase().contains(needle_lower))
            || self
                .refs
                .iter()
                .any(|r| r.name.to_lowercase().contains(needle_lower))
    }
}

#[derive(Clone, Debug)]
pub struct Branch {
    pub name: String,
    pub is_current: bool,
    pub is_remote: bool,
    pub target: String,
    pub summary: String,
    /// The remote branch is tracked by a local one (jj; Git remote-tracking
    /// branches always count as tracked).
    pub tracked: bool,
    /// jj: the bookmark points at several commits (`target` is `-`).
    pub conflict: bool,
}

impl Branch {
    /// For a remote branch (`name@remote` in jj, `remote/name` in Git): the
    /// remote's name.
    pub fn jj_remote(&self) -> Option<&str> {
        self.is_remote
            .then(|| self.name.rsplit_once('@').map(|(_, remote)| remote))
            .flatten()
    }

    /// For a jj remote bookmark: the bookmark's name without `@remote`.
    pub fn jj_local_name(&self) -> &str {
        match self.jj_remote() {
            Some(remote) => &self.name[..self.name.len() - remote.len() - 1],
            None => &self.name,
        }
    }
}

/// A Git submodule of the repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Submodule {
    /// The name in `.gitmodules` (often the path).
    pub name: String,
    /// Where it lives, relative to the repository root.
    pub path: String,
    /// As written in `.gitmodules`.
    pub url: String,
    /// The commit the repository records for it (in the index).
    pub recorded: Option<String>,
    /// The commit checked out in it; None until it is initialized.
    pub checked_out: Option<String>,
    /// The submodule has uncommitted changes to tracked files.
    pub modified: bool,
    /// The submodule has untracked files.
    pub untracked: bool,
}

impl Submodule {
    pub fn initialized(&self) -> bool {
        self.checked_out.is_some()
    }

    /// Checked out at a different commit than the one recorded.
    pub fn moved(&self) -> bool {
        self.checked_out.is_some() && self.recorded != self.checked_out
    }

    /// A short state for display.
    pub fn state_label(&self) -> &'static str {
        if !self.initialized() {
            "not initialized"
        } else if self.moved() {
            "new commits"
        } else if self.modified {
            "modified"
        } else if self.untracked {
            "untracked files"
        } else {
            "up to date"
        }
    }
}

#[derive(Clone, Debug)]
pub struct Stash {
    /// Display reference, e.g. `stash@{0}`.
    pub id: String,
    pub message: String,
    /// Full commit id used to verify the stash has not shifted.
    pub commit: String,
}

#[derive(Clone, Debug)]
pub struct OpEntry {
    /// The full operation id (shown shortened).
    pub id: String,
    pub description: String,
    /// When it ran, relative ("3 minutes ago").
    pub ago: String,
}

#[derive(Clone, Debug)]
pub struct RemoteInfo {
    pub name: String,
    /// The URLs as configured, credentials included: use the `shown_`
    /// forms for anything displayed.
    pub fetch_url: String,
    pub push_url: String,
}

impl RemoteInfo {
    pub fn shown_fetch_url(&self) -> String {
        display_url(&self.fetch_url)
    }

    pub fn shown_push_url(&self) -> String {
        display_url(&self.push_url)
    }
}

#[derive(Clone, Debug)]
pub struct BlameLine {
    pub line_no: u32,
    pub commit: String,
    pub author: String,
    pub date: String,
    pub content: String,
    pub uncommitted: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResetMode {
    Soft,
    Mixed,
    Hard,
}

#[derive(Clone, Debug)]
pub struct CommandLogEntry {
    pub time: String,
    pub cwd: PathBuf,
    pub program: String,
    pub args: Vec<String>,
    pub ok: bool,
    pub output: String,
}

impl CommandLogEntry {
    pub fn command_line(&self) -> String {
        if self.args.is_empty() {
            self.program.clone()
        } else {
            format!("{} {}", self.program, self.args.join(" "))
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InProgressKind {
    Merge,
    Rebase,
    CherryPick,
    Revert,
    /// `git am` applying patches (it shares `rebase-apply` with rebase).
    Am,
}

impl InProgressKind {
    pub fn label(self) -> &'static str {
        match self {
            InProgressKind::Merge => "Merge in progress",
            InProgressKind::Rebase => "Rebase in progress",
            InProgressKind::CherryPick => "Cherry-pick in progress",
            InProgressKind::Revert => "Revert in progress",
            InProgressKind::Am => "Applying patches (git am)",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            InProgressKind::Merge => "merge",
            InProgressKind::Rebase => "rebase",
            InProgressKind::CherryPick => "cherry-pick",
            InProgressKind::Revert => "revert",
            InProgressKind::Am => "am",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct RepoSnapshot {
    /// Human readable current branch / working copy label.
    pub head_label: String,
    pub head_id: Option<String>,
    pub head_change_id: Option<String>,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub commits: Vec<Commit>,
    pub files: Vec<ChangedFile>,
    pub branches: Vec<Branch>,
    pub tags: Vec<String>,
    pub stashes: Vec<Stash>,
    /// Git submodules (none for jj, which has no submodules).
    pub submodules: Vec<Submodule>,
    pub operations: Vec<OpEntry>,
    pub remotes: Vec<RemoteInfo>,
    pub status_note: Option<String>,
    pub in_progress: Option<InProgressKind>,
    /// Lines added and removed per path in the index (Git) ...
    pub staged_stats: std::collections::HashMap<String, LineStats>,
    /// ... and in the working tree (Git; jj leaves both empty).
    pub unstaged_stats: std::collections::HashMap<String, LineStats>,
    /// Git: each local branch's upstream (`origin/main`), when it has one.
    pub upstreams: std::collections::HashMap<String, String>,
}

/// Lines added and removed by a change; `None` counts mean binary.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LineStats {
    pub added: Option<u32>,
    pub removed: Option<u32>,
}

impl RepoSnapshot {
    pub fn carry_change_stats(&mut self, previous: &mut Self) {
        if previous.staged_stats.is_empty() && previous.unstaged_stats.is_empty() {
            return;
        }
        for file in &self.files {
            if file.staged
                && let Some((path, stats)) = previous.staged_stats.remove_entry(&file.path)
            {
                self.staged_stats.insert(path, stats);
            }
            if file.unstaged
                && file.status != FileStatus::Untracked
                && let Some((path, stats)) = previous.unstaged_stats.remove_entry(&file.path)
            {
                self.unstaged_stats.insert(path, stats);
            }
        }
    }

    pub fn staged_count(&self) -> usize {
        self.files.iter().filter(|f| f.staged).count()
    }

    pub fn unstaged_count(&self) -> usize {
        self.files.iter().filter(|f| f.unstaged).count()
    }

    pub fn has_staged(&self) -> bool {
        self.files.iter().any(|f| f.staged)
    }

    pub fn conflict_count(&self) -> usize {
        self.files
            .iter()
            .filter(|f| f.status == FileStatus::Conflicted)
            .count()
    }
}

/// Operations supported by both Git and Jujutsu backends.
#[derive(Clone, Debug)]
pub enum SharedOp {
    AddRemote {
        name: String,
        url: String,
    },
    RemoveRemote(String),
    FetchRemote(String),
    BranchAt {
        name: String,
        rev: String,
    },
    CreateTag {
        name: String,
        rev: String,
    },
    DeleteTag(String),
    CheckoutBranch(String),
    CheckoutDetached(String),
    /// Resolve a conflicted file (a path relative to the root).
    ResolveConflict {
        path: String,
        with: ResolveWith,
    },
}

/// How a conflicted file is resolved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolveWith {
    /// Git's "ours" (jj: the first side).
    Ours,
    /// Git's "theirs" (jj: the second side).
    Theirs,
    /// This content, written to the file.
    Text(String),
}

/// A conflicted file's path checked to stay inside the repository.
pub(crate) fn checked_conflict_path(root: &Path, path: &str) -> Result<PathBuf, String> {
    let relative = Path::new(path);
    if path.is_empty()
        || relative.is_absolute()
        || relative
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return Err(format!("`{path}` is not a path in the repository"));
    }
    Ok(root.join(relative))
}

/// Write a resolved file, refusing to follow a symbolic link out of the
/// repository.
pub(crate) fn write_resolved(file: &Path, path: &str, text: &str) -> Result<(), String> {
    if std::fs::symlink_metadata(file).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(format!(
            "`{path}` is a symbolic link: use one side for the whole file"
        ));
    }
    std::fs::write(file, text).map_err(|e| format!("{path}: {e}"))
}

/// Operations only meaningful for Git repositories.
#[derive(Clone, Debug)]
pub enum GitOp {
    Stage(Vec<String>),
    Unstage(Vec<String>),
    StageAll,
    UnstageAll,
    DiscardFile {
        path: String,
        orig_path: Option<String>,
        untracked: bool,
    },
    Commit {
        message: String,
        amend: bool,
    },
    CreateBranch(String),
    DeleteBranch(String),
    StashPush(String),
    StashPop {
        index: usize,
        id: Option<String>,
    },
    StashDrop {
        index: usize,
        id: Option<String>,
    },
    StashApply {
        index: usize,
        id: Option<String>,
    },
    StashClear,
    Fetch,
    Pull,
    /// Pull `remote_branch` from `remote` into the current branch: rebase
    /// onto it or merge it, optionally stashing local changes around it.
    PullFrom {
        remote: String,
        remote_branch: String,
        rebase: bool,
        /// `--autostash`: stash local changes first, reapply them after.
        autostash: bool,
    },
    Push,
    /// Push `local` to `remote_branch` on `remote`, with options.
    PushTo {
        remote: String,
        local: String,
        remote_branch: String,
        /// `--force-with-lease`: overwrite only what was last fetched.
        force: bool,
        /// The remote branch's expected commit for the lease (captured
        /// when the user saw it), else the remote-tracking ref at push time.
        lease: Option<String>,
        /// `--follow-tags`: annotated tags on the pushed commits too.
        tags: bool,
        /// `--set-upstream`.
        set_upstream: bool,
    },
    /// Push one tag, or all of them (None).
    PushTags {
        remote: String,
        tag: Option<String>,
    },
    RenameBranch {
        old: String,
        new: String,
    },
    /// Track `upstream` (`origin/main`) from `branch`, or stop (None).
    SetUpstream {
        branch: String,
        upstream: Option<String>,
    },
    /// Delete `branch` on `remote` (`git push <remote> --delete`).
    DeleteRemoteBranch {
        remote: String,
        branch: String,
    },
    /// Push `local` to `remote_branch` on `remote` and track it there.
    PushSetUpstream {
        remote: String,
        local: String,
        remote_branch: String,
    },
    PruneRemote(String),
    CherryPick(String),
    Revert(String),
    /// Apply a patch (one hunk) to the index (`cached`) or the working tree,
    /// in `reverse` to unstage or discard it.
    ApplyPatch {
        patch: Vec<u8>,
        cached: bool,
        reverse: bool,
    },
    Reset {
        rev: String,
        mode: ResetMode,
    },
    Merge(String),
    Rebase(String),
    /// Replay the commits after `base` (all of them when None) as `steps`
    /// say, oldest first.
    InteractiveRebase {
        base: Option<String>,
        /// HEAD and the branch when the steps were chosen: the rebase
        /// refuses to run if either moved since.
        head: String,
        branch: Option<String>,
        steps: Vec<RebaseStep>,
    },
    ContinueOperation(InProgressKind),
    AbortOperation(InProgressKind),
    SkipOperation(InProgressKind),
    /// Rewrite the commit-graph file (Repository Settings maintenance).
    WriteCommitGraph,
    /// `git submodule update [--init] --recursive` for `paths` (all when
    /// empty): check out each submodule's recorded commit.
    SubmoduleUpdate {
        paths: Vec<String>,
        init: bool,
    },
    /// Unstage a submodule's new commit and check out the recorded one.
    ResetSubmodule(String),
}

/// What a jj rebase moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JjRebaseMode {
    /// The change alone (`-r`); its descendants stay, on its parent.
    Revision,
    /// The change and its descendants (`-s`).
    Source,
    /// The whole branch the change is on, relative to the destination
    /// (`-b`).
    Branch,
}

impl JjRebaseMode {
    pub fn flag(self) -> &'static str {
        match self {
            JjRebaseMode::Revision => "-r",
            JjRebaseMode::Source => "-s",
            JjRebaseMode::Branch => "-b",
        }
    }
}

/// What an interactive rebase does with a commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RebaseAction {
    Pick,
    /// Keep it with a new message.
    Reword,
    /// Meld it into the commit before it, keeping both messages.
    Squash,
    /// Meld it into the commit before it, keeping that commit's message.
    Fixup,
    Drop,
}

impl RebaseAction {
    pub const ALL: [RebaseAction; 5] = [
        RebaseAction::Pick,
        RebaseAction::Reword,
        RebaseAction::Squash,
        RebaseAction::Fixup,
        RebaseAction::Drop,
    ];

    pub fn label(self) -> &'static str {
        match self {
            RebaseAction::Pick => "Pick",
            RebaseAction::Reword => "Reword",
            RebaseAction::Squash => "Squash",
            RebaseAction::Fixup => "Fixup",
            RebaseAction::Drop => "Drop",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            RebaseAction::Pick => "pick",
            RebaseAction::Reword => "reword",
            RebaseAction::Squash => "squash",
            RebaseAction::Fixup => "fixup",
            RebaseAction::Drop => "drop",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        RebaseAction::ALL
            .into_iter()
            .find(|a| a.name() == name.trim().to_ascii_lowercase())
    }

    /// Melds into the commit before it.
    pub fn melds(self) -> bool {
        matches!(self, RebaseAction::Squash | RebaseAction::Fixup)
    }
}

/// One commit of an interactive rebase.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RebaseStep {
    pub id: String,
    pub action: RebaseAction,
    /// The new message, for `Reword`.
    pub message: Option<String>,
}

/// Check the steps (oldest first) before running them; `from_root` when
/// they start at the root commit.
pub fn validate_rebase_steps(steps: &[RebaseStep], from_root: bool) -> Result<(), String> {
    if from_root && steps.iter().all(|s| s.action == RebaseAction::Drop) {
        return Err("Dropping every commit down to the root would leave nothing".to_string());
    }
    match steps.iter().find(|s| s.action != RebaseAction::Drop) {
        Some(first) if first.action.melds() => {
            return Err(format!(
                "The oldest commit kept cannot be {}ed: there is no commit before it to meld into",
                first.action.name()
            ));
        }
        _ => {}
    }
    for step in steps {
        if step.id.is_empty() || !step.id.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(format!("`{}` is not a commit id", step.id));
        }
        if step.action == RebaseAction::Reword
            && step.message.as_deref().is_none_or(|m| m.trim().is_empty())
        {
            return Err("A reworded commit needs a message".to_string());
        }
    }
    Ok(())
}

/// The commits an interactive rebase from a commit can rewrite.
#[derive(Clone, Debug)]
pub struct RebasePlan {
    /// The commit before the first one (None: from the root).
    pub base: Option<String>,
    /// HEAD when the plan was made.
    pub head: String,
    /// Newest first, as in the history.
    pub commits: Vec<RebaseCommit>,
    /// How many of them are on a remote branch.
    pub pushed: usize,
    /// The branch being rewritten (None when HEAD is detached).
    pub branch: Option<String>,
}

#[derive(Clone, Debug)]
pub struct RebaseCommit {
    pub id: String,
    pub short_id: String,
    /// The full message.
    pub message: String,
}

impl RebaseCommit {
    pub fn summary(&self) -> &str {
        self.message.lines().next().unwrap_or("")
    }
}

/// Operations only meaningful for Jujutsu repositories.
#[derive(Clone, Debug)]
pub enum JjOp {
    /// `jj rebase <mode> <rev> --onto <onto>`.
    Rebase {
        mode: JjRebaseMode,
        rev: String,
        onto: String,
    },
    Describe(String),
    /// Set the description of any change (empty clears it).
    DescribeRev {
        rev: String,
        message: String,
    },
    Commit(String),
    New,
    Edit(String),
    Abandon(String),
    Squash,
    Undo,
    /// Restore paths from the parent revision (both sides of a rename).
    RestoreFiles(Vec<String>),
    BookmarkCreate {
        name: String,
        rev: String,
    },
    BookmarkDelete(String),
    /// Point a bookmark at a change (creating it if missing); moving it
    /// backwards or sideways is allowed (jj warns).
    BookmarkSet {
        name: String,
        rev: String,
    },
    BookmarkRename {
        old: String,
        new: String,
    },
    /// Start or stop tracking `name@remote`.
    BookmarkTrack(String),
    BookmarkUntrack(String),
    Duplicate(String),
    NewChild(String),
    GitFetch,
    GitPush,
    /// Move changes from `from` into `into` (its parent when None), all of
    /// them or only `paths`. jj combines the descriptions.
    SquashInto {
        from: String,
        into: Option<String>,
        paths: Vec<String>,
    },
    /// Split `paths` of change `rev` off, described as `message`: they keep
    /// the change id (jj's choice); the rest becomes a new change on top,
    /// keeping the original description.
    Split {
        rev: String,
        message: String,
        paths: Vec<String>,
    },
    /// Move each line change of `from` into the ancestor that last touched
    /// that line (`jj absorb`).
    Absorb(String),
    /// Push one bookmark, creating (and tracking) it on the remote if it is
    /// new, then the tracked bookmarks as a plain push would.
    PushBookmark {
        name: String,
        remote: Option<String>,
        /// Start tracking an existing, untracked `name@remote` first.
        track: bool,
        /// Then push the tracked bookmarks too (the Push button's flow).
        and_tracked: bool,
    },
    /// Push a change under a generated `push-<change id>` bookmark.
    PushChange {
        rev: String,
        remote: Option<String>,
    },
    /// Put the repository back as it was after operation `id`
    /// (`jj op restore`, itself a new, undoable operation).
    OpRestore(String),
    /// Undo operation `id` alone, keeping the later ones (`jj op revert`).
    OpRevert(String),
}

/// A repository operation. Shared operations are implemented by both
/// backends; backend-specific enums keep the routing type-checked.
#[derive(Clone, Debug)]
pub enum Op {
    Shared(SharedOp),
    Git(GitOp),
    Jj(JjOp),
}

/// Validate a branch / bookmark / tag / remote name before passing it to a
/// version-control CLI. Rejects empty names, leading `-` (option injection),
/// and characters that git refs forbid.
pub(crate) fn validate_ref_name(name: &str) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Name cannot be empty".to_string());
    }
    if name.starts_with('-') {
        return Err(format!("Invalid name `{name}`: must not start with '-'"));
    }
    if name == "@" || name == "HEAD" {
        return Err(format!("Invalid name `{name}`"));
    }
    if name.ends_with('/') || name.ends_with('.') || name.starts_with('/') {
        return Err(format!(
            "Invalid name `{name}`: must not start or end with '/' or end with '.'"
        ));
    }
    if name.contains("..")
        || name.contains("@{")
        || name.contains("//")
        || name.contains('\\')
        || name.ends_with(".lock")
        || name
            .split('/')
            .any(|part| part.starts_with('.') || part.ends_with(".lock"))
    {
        return Err(format!("Invalid name `{name}`"));
    }
    if name.chars().any(|c| {
        c.is_control() || c.is_whitespace() || matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | ']')
    }) {
        return Err(format!("Invalid name `{name}`"));
    }
    Ok(())
}

/// Validate a revision expression (commit id, ref, revset) so it cannot be
/// interpreted as a command-line option.
pub(crate) fn validate_rev(rev: &str) -> Result<(), String> {
    let rev = rev.trim();
    if rev.is_empty() {
        return Err("Revision cannot be empty".to_string());
    }
    if rev.starts_with('-') {
        return Err(format!("Invalid revision `{rev}`: must not start with '-'"));
    }
    if rev
        .chars()
        .any(|c| c.is_control() || c == '\n' || c == '\r' || c == '\0')
    {
        return Err(format!("Invalid revision `{rev}`"));
    }
    Ok(())
}

/// Split a push target like `origin/feature/x` into the remote and the
/// branch on it. Remote names may contain `/`, so the longest known remote
/// that prefixes the text wins.
pub fn parse_push_target(text: &str, remotes: &[&str]) -> Result<(String, String), String> {
    let text = text.trim();
    let remote = remotes
        .iter()
        .filter(|r| {
            text.len() > r.len() + 1 && text.starts_with(*r) && text[r.len()..].starts_with('/')
        })
        .max_by_key(|r| r.len())
        .ok_or_else(|| {
            format!(
                "Start with a remote name, e.g. {}/{}",
                remotes.first().copied().unwrap_or("origin"),
                text.rsplit('/').next().unwrap_or(text)
            )
        })?;
    let branch = &text[remote.len() + 1..];
    validate_ref_name(branch)?;
    Ok((remote.to_string(), branch.to_string()))
}

pub(crate) fn validate_remote_name(name: &str) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Remote name cannot be empty".to_string());
    }
    if name.starts_with('-') {
        return Err(format!(
            "Invalid remote name `{name}`: must not start with '-'"
        ));
    }
    if name.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(format!("Invalid remote name `{name}`"));
    }
    Ok(())
}

pub fn run_op(repo: &Repo, op: &Op) -> Result<String, String> {
    as_operation(|| run_op_inner(repo, op))
}

fn run_op_inner(repo: &Repo, op: &Op) -> Result<String, String> {
    match (repo.kind, op) {
        (VcsKind::Git, Op::Shared(shared)) => git::run_shared(repo, shared),
        (VcsKind::Git, Op::Git(git_op)) => git::run_git_op(repo, git_op),
        (VcsKind::Jj, Op::Shared(shared)) => jj::run_shared(repo, shared),
        (VcsKind::Jj, Op::Jj(jj_op)) => jj::run_jj_op(repo, jj_op),
        (VcsKind::Git, Op::Jj(_)) => {
            Err("This operation is only available for Jujutsu repositories".to_string())
        }
        (VcsKind::Jj, Op::Git(_)) => {
            Err("This operation is only available for Git repositories".to_string())
        }
    }
}

pub fn load(repo: &Repo) -> Result<RepoSnapshot, String> {
    match repo.kind {
        VcsKind::Git => git::load(repo),
        VcsKind::Jj => jj::load(repo),
    }
}

/// Load the unified diff text for a file in the working tree (or staged area).
/// The diff of a working-copy file, as raw bytes (decode for display only).
pub fn load_working_file_diff(repo: &Repo, file: &ChangedFile) -> Result<Vec<u8>, String> {
    match repo.kind {
        VcsKind::Git => git::working_file_diff(repo, file),
        VcsKind::Jj => jj::working_file_diff(repo, file).map(String::into_bytes),
    }
}

/// Load the full unified diff for a commit.
pub fn load_commit_diff(repo: &Repo, commit: &Commit) -> Result<String, String> {
    match repo.kind {
        VcsKind::Git => git::commit_diff(repo, commit),
        VcsKind::Jj => jj::commit_diff(repo, commit),
    }
}

/// Directories (relative to the root, `/`-terminated) that git ignores as a
/// whole, such as `target/` or `node_modules/`. Empty when unknown.
pub fn ignored_directories(repo: &Repo) -> Vec<String> {
    if repo.kind == VcsKind::Jj && !repo.path.join(".git").exists() {
        return Vec::new();
    }
    let args: Vec<String> = [
        "ls-files",
        "-z",
        "--others",
        "--ignored",
        "--exclude-standard",
        "--directory",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let policy = classify_command("git", &args);
    match execute_process(&repo.path, "git", &args, policy) {
        Ok(output) if output.ok => String::from_utf8_lossy(&output.stdout)
            .split('\0')
            .filter(|p| p.ends_with('/'))
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    }
}

/// Which of `paths` (relative to the repository root) git ignores. None
/// when that cannot be determined (not a Git working tree, git failed).
/// jj repositories answer through their colocated Git repository.
pub fn ignored_paths(repo: &Repo, paths: &[String]) -> Option<HashSet<String>> {
    if paths.is_empty() {
        return Some(HashSet::new());
    }
    if repo.kind == VcsKind::Jj && !repo.path.join(".git").exists() {
        return None;
    }
    // NUL-separated on stdin and stdout, so any file name round-trips.
    let args: Vec<String> = ["check-ignore", "-z", "--stdin"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let mut input = Vec::new();
    for path in paths {
        input.extend_from_slice(path.as_bytes());
        input.push(0);
    }
    let policy = classify_command("git", &args);
    let output = execute_process_with_input(&repo.path, "git", &args, policy, Some(&input)).ok()?;
    // Exit status 1 means "none ignored"; anything else failing is unknown.
    if !output.ok && !output.stdout.is_empty() {
        return None;
    }
    if !output.ok && !output.stderr.trim().is_empty() {
        return None;
    }
    Some(
        String::from_utf8_lossy(&output.stdout)
            .split('\0')
            .filter(|p| !p.is_empty())
            .map(str::to_string)
            .collect(),
    )
}

/// Load the diff saved in a stash (Git only).
pub fn load_stash_diff(repo: &Repo, stash: &Stash) -> Result<String, String> {
    match repo.kind {
        VcsKind::Git => git::stash_diff(repo, &stash.commit),
        VcsKind::Jj => Err("Jujutsu has no stashes".to_string()),
    }
}

/// List every file in a commit's tree.
pub fn load_commit_files(repo: &Repo, rev: &str) -> Result<Vec<String>, String> {
    match repo.kind {
        VcsKind::Git => git::commit_files(repo, rev),
        VcsKind::Jj => jj::commit_files(repo, rev),
    }
}

/// Load a file's contents as of a commit.
pub fn load_file_at(
    repo: &Repo,
    rev: &str,
    path: &str,
) -> Result<crate::file_tree::FileContent, String> {
    match repo.kind {
        VcsKind::Git => git::file_at(repo, rev, path),
        VcsKind::Jj => jj::file_at(repo, rev, path),
    }
}

/// Load a commit's full message (summary and body).
pub fn load_commit_message(repo: &Repo, commit: &Commit) -> Result<String, String> {
    match repo.kind {
        VcsKind::Git => git::commit_message(repo, commit),
        VcsKind::Jj => jj::commit_message(repo, commit),
    }
}

/// Load blame information for a file in the repository (working copy / `@`).
pub fn blame(repo: &Repo, path: &str) -> Result<Vec<BlameLine>, String> {
    match repo.kind {
        VcsKind::Git => git::blame(repo, path),
        VcsKind::Jj => jj::blame(repo, path),
    }
}

/// List commits touching a file.
/// A search over the whole history: every given part must match.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HistoryQuery {
    /// Words (or quoted phrases) that must all be in the commit message.
    pub message: Vec<String>,
    /// Text in the author's name or email (case-insensitive).
    pub author: Option<String>,
    /// A file (or directory) the commit changed.
    pub path: Option<String>,
    /// Text in a line the commit added or removed.
    pub content: Option<String>,
}

impl HistoryQuery {
    /// Parse the filter box's text: `author:`, `path:` and `content:`
    /// prefixes (any case; a value with spaces in double quotes, the last
    /// one counts), the rest is message words. None when there is nothing
    /// to search for.
    pub fn parse(text: &str) -> Option<Self> {
        let mut query = HistoryQuery::default();
        let mut rest = text.trim();
        while !rest.is_empty() {
            let (token, after) = next_token(rest);
            rest = after.trim_start();
            let slot = token.split_once(':').and_then(|(prefix, value)| {
                let slot = match prefix.to_ascii_lowercase().as_str() {
                    "author" => &mut query.author,
                    "path" => &mut query.path,
                    "content" => &mut query.content,
                    _ => return None,
                };
                Some((slot, value))
            });
            match slot {
                Some((slot, value)) => {
                    let value = value.replace('"', "");
                    if !value.is_empty() {
                        *slot = Some(value);
                    }
                }
                None => {
                    let word = token.replace('"', "");
                    if !word.is_empty() {
                        query.message.push(word);
                    }
                }
            }
        }
        (query != HistoryQuery::default()).then_some(query)
    }

    /// Whether the text uses a prefix (`author:`, `path:`, `content:`).
    pub fn is_prefixed(text: &str) -> bool {
        HistoryQuery::parse(text)
            .is_some_and(|q| q.author.is_some() || q.path.is_some() || q.content.is_some())
    }

    /// Whether a loaded commit matches the message words and author (on
    /// the summary line; path and content need a search).
    pub fn matches_loaded(&self, commit: &Commit) -> bool {
        let summary = commit.summary.to_lowercase();
        self.message
            .iter()
            .all(|word| summary.contains(&word.to_lowercase()))
            && self.author.as_ref().is_none_or(|author| {
                let author = author.to_lowercase();
                commit.author.to_lowercase().contains(&author)
                    || commit.author_email.to_lowercase().contains(&author)
            })
    }
}

/// The next whitespace-separated token, keeping a `"..."` value together
/// (also after a `prefix:`).
fn next_token(text: &str) -> (&str, &str) {
    let mut in_quotes = false;
    for (ix, c) in text.char_indices() {
        match c {
            '"' => in_quotes = !in_quotes,
            c if c.is_whitespace() && !in_quotes => return (&text[..ix], &text[ix..]),
            _ => {}
        }
    }
    (text, "")
}

/// Search the whole history (newest 600 matches).
pub fn search_history(
    repo: &Repo,
    query: &HistoryQuery,
    local_branches: &HashSet<String>,
) -> Result<Vec<Commit>, String> {
    match repo.kind {
        VcsKind::Git => git::search_history(repo, query, local_branches),
        VcsKind::Jj => jj::search_history(repo, query),
    }
}

/// Two revisions to compare: `base..target` (the difference between
/// them), or `base...target` (what `target` changed since it branched off).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompareSpec {
    pub base: String,
    pub target: String,
    pub branch_point: bool,
}

impl CompareSpec {
    /// Reads `base..target` or `base...target`; an empty side is `current`
    /// (HEAD, or jj's `@`). A single revision compares it with `current`.
    pub fn parse(text: &str, current: &str) -> Result<Self, String> {
        let text = text.trim();
        let (base, target, branch_point) = if let Some((a, b)) = text.split_once("...") {
            (a, b, true)
        } else if let Some((a, b)) = text.split_once("..") {
            (a, b, false)
        } else {
            (text, "", false)
        };
        let side = |s: &str| {
            let s = s.trim();
            if s.is_empty() {
                current.to_string()
            } else {
                s.to_string()
            }
        };
        let spec = CompareSpec {
            base: side(base),
            target: side(target),
            branch_point,
        };
        for rev in [&spec.base, &spec.target] {
            if rev.starts_with('-') || rev.contains(['\n', '\0']) {
                return Err(format!("`{rev}` is not a revision"));
            }
        }
        if text.is_empty() {
            return Err("Enter the revisions to compare, such as main..feature".to_string());
        }
        Ok(spec)
    }

    /// `base..target` or `base...target`.
    pub fn label(&self) -> String {
        let dots = if self.branch_point { "..." } else { ".." };
        format!("{}{dots}{}", self.base, self.target)
    }
}

/// The result of comparing two revisions.
#[derive(Clone, Debug)]
pub struct Comparison {
    pub base_id: String,
    pub target_id: String,
    /// Where the diff starts: the base, or the branch point.
    pub from_id: String,
    /// Commits in `target` that are not in `base`, newest first (at most 600).
    pub commits: Vec<Commit>,
    /// The unified diff from `from_id` to `target_id`.
    pub diff: String,
}

/// Compare two revisions: the commits between them and the combined diff.
pub fn compare(
    repo: &Repo,
    spec: &CompareSpec,
    local_branches: &HashSet<String>,
) -> Result<Comparison, String> {
    match repo.kind {
        VcsKind::Git => git::compare(repo, spec, local_branches),
        VcsKind::Jj => jj::compare(repo, spec),
    }
}

pub fn file_history(repo: &Repo, path: &str) -> Result<Vec<Commit>, String> {
    match repo.kind {
        VcsKind::Git => git::file_history(repo, path),
        VcsKind::Jj => jj::file_history(repo, path),
    }
}

/// Clone a repository from `url` into `dest` using `git clone`.
/// `git clone`, with `--recurse-submodules` when `submodules` is set.
pub fn clone_repo(url: &str, dest: &Path, submodules: bool) -> Result<String, String> {
    let current = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let dest_abs = if dest.is_absolute() {
        dest.to_path_buf()
    } else {
        current.join(dest)
    };
    let parent = dest_abs
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    if !parent.is_dir() {
        return Err(format!(
            "{}: destination parent directory does not exist",
            dest.display()
        ));
    }
    let mut args = vec!["clone".to_string()];
    if submodules {
        args.push("--recurse-submodules".to_string());
    }
    args.extend([
        "--".to_string(),
        url.to_string(),
        dest_abs.display().to_string(),
    ]);
    // Clone target is not an existing repository yet: skip the repo lock and
    // key the working directory to the destination's parent.
    let policy = CommandPolicy {
        lock: false,
        read_only: false,
        timeout_default_secs: 3600,
        timeout_env: "KATANA_WRITE_TIMEOUT_SECS",
    };
    command_output_with_policy(&parent, "git", &args, policy)
}

/// Create a new repository at `path` and return it.
pub fn init_repo(kind: VcsKind, path: &Path) -> Result<Repo, String> {
    std::fs::create_dir_all(path).map_err(|e| format!("{}: {e}", path.display()))?;
    match kind {
        VcsKind::Git => {
            command_output(path, "git", &["init".to_string()])?;
        }
        VcsKind::Jj => {
            command_output(
                path,
                "jj",
                &[
                    "--color=never".to_string(),
                    "git".to_string(),
                    "init".to_string(),
                    "--colocate".to_string(),
                ],
            )?;
        }
    }
    detect(path)
}

#[derive(Clone, Copy, Debug)]
struct CommandPolicy {
    /// Serialize against other mutating commands for the same repository.
    lock: bool,
    /// Command only reads repository state (safe to run with optional locks
    /// disabled and with a shorter timeout).
    read_only: bool,
    timeout_default_secs: u64,
    timeout_env: &'static str,
}

fn git_subcommand(args: &[String]) -> Option<&str> {
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if matches!(
            arg.as_str(),
            "-c" | "-C" | "--git-dir" | "--work-tree" | "--namespace"
        ) {
            i += 2;
            continue;
        }
        if arg.starts_with('-') {
            i += 1;
            continue;
        }
        return Some(arg.as_str());
    }
    None
}

fn classify_command(program: &str, args: &[String]) -> CommandPolicy {
    let read_policy = CommandPolicy {
        lock: false,
        read_only: true,
        timeout_default_secs: 120,
        timeout_env: "KATANA_READ_TIMEOUT_SECS",
    };
    let write_policy = CommandPolicy {
        lock: true,
        read_only: false,
        timeout_default_secs: 3600,
        timeout_env: "KATANA_WRITE_TIMEOUT_SECS",
    };
    if program == "git" {
        let sub = git_subcommand(args);
        match sub {
            Some("status") => CommandPolicy {
                // Status may refresh the index, so serialize it with mutating
                // commands, but avoid taking git's optional index lock.
                lock: true,
                read_only: true,
                timeout_default_secs: 120,
                timeout_env: "KATANA_READ_TIMEOUT_SECS",
            },
            Some("fetch") | Some("push") => CommandPolicy {
                // Network commands update only refs/remote state; do not hold
                // the repo lock for their full duration.
                lock: false,
                read_only: false,
                timeout_default_secs: 3600,
                timeout_env: "KATANA_WRITE_TIMEOUT_SECS",
            },
            Some("diff") | Some("log") | Some("show") | Some("blame") | Some("rev-parse")
            | Some("show-ref") | Some("for-each-ref") | Some("cat-file") | Some("ls-tree")
            | Some("rev-list") | Some("merge-base") | Some("describe") | Some("version")
            | Some("help") | Some("check-ignore") | Some("ls-files") => read_policy,
            Some("branch") => {
                let listing = args.iter().any(|a| {
                    a == "--format" || a.starts_with("--format=") || a == "-l" || a == "--list"
                });
                if listing { read_policy } else { write_policy }
            }
            Some("tag") => {
                let listing = args
                    .iter()
                    .any(|a| a == "-l" || a == "--list" || a.starts_with("--format"));
                if listing { read_policy } else { write_policy }
            }
            Some("remote") => {
                let listing = args
                    .iter()
                    .any(|a| a == "-v" || a == "--verbose" || a == "show");
                if listing { read_policy } else { write_policy }
            }
            Some("stash") => {
                if args.iter().any(|a| a == "list") {
                    read_policy
                } else {
                    write_policy
                }
            }
            Some("config") => {
                let reading = args.iter().any(|a| {
                    a == "-l" || a == "--list" || a.starts_with("--get") || a == "--show-scope"
                });
                if reading { read_policy } else { write_policy }
            }
            // A connection test: network only, no repository state.
            Some("ls-remote") => CommandPolicy {
                lock: false,
                read_only: true,
                timeout_default_secs: 60,
                timeout_env: "KATANA_READ_TIMEOUT_SECS",
            },
            Some("clone") => CommandPolicy {
                lock: false,
                ..write_policy
            },
            Some(_) => write_policy,
            None => {
                if args.iter().any(|a| a == "--version") {
                    read_policy
                } else {
                    write_policy
                }
            }
        }
    } else if program == "jj" {
        let read_only = args
            .iter()
            .any(|a| a == "--ignore-working-copy" || a == "--version");
        if read_only { read_policy } else { write_policy }
    } else {
        write_policy
    }
}

fn command_timeout(policy: CommandPolicy) -> Option<Duration> {
    let secs = std::env::var(policy.timeout_env)
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(policy.timeout_default_secs);
    if secs == 0 {
        None
    } else {
        Some(Duration::from_secs(secs))
    }
}

thread_local! {
    /// Commands on this thread are part of an operation (see `run_op`).
    static OPERATION: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Extra environment for commands on this thread (see `with_env`).
    static EXTRA_ENV: std::cell::RefCell<Vec<(String, String)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Run `f` with `env` set for the commands it starts (over the defaults,
/// such as `GIT_SEQUENCE_EDITOR`).
pub(crate) fn with_env<T>(env: Vec<(String, String)>, f: impl FnOnce() -> T) -> T {
    /// Puts the previous environment back, also if `f` panics.
    struct Restore(Option<Vec<(String, String)>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            if let Some(previous) = self.0.take() {
                EXTRA_ENV.set(previous);
            }
        }
    }
    let _restore = Restore(Some(EXTRA_ENV.replace(env)));
    f()
}

/// Run `f` as a user operation: a command that succeeds printing only to
/// stderr ("Switched to branch ...") returns that text, for the result
/// toast. Queries return stdout alone, so warnings are never parsed as data.
fn as_operation<T>(f: impl FnOnce() -> T) -> T {
    let previous = OPERATION.replace(true);
    let result = f();
    OPERATION.set(previous);
    result
}

/// Run a command in `cwd`, returning stdout on success or stderr on failure.
pub(crate) fn command_output(cwd: &Path, program: &str, args: &[String]) -> Result<String, String> {
    let policy = classify_command(program, args);
    command_output_with_policy(cwd, program, args, policy)
}

/// Like [`command_output`], with stdout as raw bytes (diffs that are
/// applied again must not go through lossy UTF-8 decoding).
pub(crate) fn command_output_bytes(
    cwd: &Path,
    program: &str,
    args: &[String],
) -> Result<Vec<u8>, String> {
    let policy = classify_command(program, args);
    let output = execute_process(cwd, program, args, policy)?;
    checked_output(cwd, program, args, output).map(|(stdout, _)| stdout)
}

/// Like [`command_output`], feeding `input` to the command's stdin.
pub(crate) fn command_output_with_input(
    cwd: &Path,
    program: &str,
    args: &[String],
    input: &[u8],
) -> Result<String, String> {
    let policy = classify_command(program, args);
    let output = execute_process_with_input(cwd, program, args, policy, Some(input))?;
    output_text(cwd, program, args, output)
}

fn command_output_with_policy(
    cwd: &Path,
    program: &str,
    args: &[String],
    policy: CommandPolicy,
) -> Result<String, String> {
    let output = execute_process(cwd, program, args, policy)?;
    output_text(cwd, program, args, output)
}

fn output_text(
    cwd: &Path,
    program: &str,
    args: &[String],
    output: ProcessOutput,
) -> Result<String, String> {
    let (stdout, stderr) = checked_output(cwd, program, args, output)?;
    let stdout = String::from_utf8_lossy(&stdout).into_owned();
    if OPERATION.get() && stdout.trim().is_empty() {
        Ok(stderr)
    } else {
        Ok(stdout)
    }
}

/// Stdout and stderr of a successful run; the error text (and a log entry)
/// for a failed or timed-out one.
fn checked_output(
    cwd: &Path,
    program: &str,
    args: &[String],
    output: ProcessOutput,
) -> Result<(Vec<u8>, String), String> {
    let stderr = output.stderr;
    if output.timed_out {
        let msg = format!("`{program}` timed out after {}s", output.timeout_secs);
        log_command(cwd, program, args, false, &msg);
        return Err(msg);
    }
    if output.ok {
        let summary = if output.stdout.iter().all(u8::is_ascii_whitespace) {
            stderr.clone()
        } else {
            String::from_utf8_lossy(&output.stdout).into_owned()
        };
        log_command(cwd, program, args, true, &summary);
        Ok((output.stdout, stderr))
    } else {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let msg = if !stderr.trim().is_empty() {
            stderr
        } else if !stdout.trim().is_empty() {
            stdout.into_owned()
        } else {
            format!("`{program}` exited with failure")
        };
        let msg = redact_credentials(msg.trim());
        log_command(cwd, program, args, false, &msg);
        Err(msg)
    }
}

struct ProcessOutput {
    ok: bool,
    stdout: Vec<u8>,
    stderr: String,
    timed_out: bool,
    timeout_secs: u64,
}

static REPO_COMMAND_LOCKS: std::sync::LazyLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

/// Active helper processes: pid -> whether it is a mutating/write command.
static ACTIVE_CHILDREN: std::sync::LazyLock<Mutex<HashMap<i32, bool>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

/// Helper processes started so far (for `KATANA_TRACE_LOAD`).
static SPAWNED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(crate) fn processes_spawned() -> u64 {
    SPAWNED.load(std::sync::atomic::Ordering::Relaxed)
}

/// `KATANA_TRACE_LOAD=1` logs how each Git load went (stderr).
pub(crate) fn trace_loads() -> bool {
    static TRACE: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        std::env::var("KATANA_TRACE_LOAD").is_ok_and(|v| !v.is_empty() && v != "0")
    });
    *TRACE
}

fn register_child(pid: u32, is_write: bool) {
    SPAWNED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if let Ok(mut active) = ACTIVE_CHILDREN.lock() {
        active.insert(pid as i32, is_write);
    }
}

fn unregister_child(pid: u32) {
    if let Ok(mut active) = ACTIVE_CHILDREN.lock() {
        active.remove(&(pid as i32));
    }
}

pub fn active_write_count() -> usize {
    ACTIVE_CHILDREN
        .lock()
        .map(|active| active.values().filter(|is_write| **is_write).count())
        .unwrap_or(0)
}

/// Clean up helper processes on application quit.
///
/// Read-only commands are killed immediately; mutating commands receive
/// SIGTERM and a short grace period so git can release lock files and finish
/// cleanup. Anything still running after the grace period is left detached.
pub fn terminate_active_children() {
    let active: Vec<(i32, bool)> = match ACTIVE_CHILDREN.lock() {
        Ok(mut active) => active.drain().collect(),
        Err(poisoned) => poisoned.into_inner().drain().collect(),
    };
    let mut write_pids = Vec::new();
    for (pid, is_write) in active {
        if pid <= 0 {
            continue;
        }
        if is_write {
            write_pids.push(pid);
            #[cfg(unix)]
            unsafe {
                libc::kill(-pid, libc::SIGTERM);
                libc::kill(pid, libc::SIGTERM);
            }
            // On Windows write children are left to finish; closing the
            // process/job is handled separately.
        } else {
            #[cfg(unix)]
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
                libc::kill(pid, libc::SIGKILL);
            }
            #[cfg(windows)]
            {
                let _ = Command::new("taskkill")
                    .args(["/PID", &pid.to_string(), "/T", "/F"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }
    }
    #[cfg(unix)]
    if !write_pids.is_empty() {
        let deadline = Instant::now() + Duration::from_millis(1500);
        loop {
            let any_alive = write_pids
                .iter()
                .any(|pid| unsafe { libc::kill(*pid, 0) == 0 });
            if !any_alive || Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

fn repo_command_lock(cwd: &Path) -> Arc<Mutex<()>> {
    let key = canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let mut locks = REPO_COMMAND_LOCKS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    locks
        .entry(key)
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

/// Windows process tree tracking for timeouts.
///
/// Each child is spawned suspended, assigned to its own job and only then
/// resumed, so every descendant starts inside the job. The job has no
/// kill-on-close limit: closing the handle after a command completes leaves
/// long-lived helpers (fsmonitor daemon, credential manager caches, hook
/// background tasks) running. The job is terminated only on timeout.
#[cfg(windows)]
mod windows_job {
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, TerminateJobObject,
    };
    use windows_sys::Win32::System::Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME};

    pub struct Job {
        handle: HANDLE,
    }

    impl Job {
        pub fn create() -> Option<Self> {
            let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if handle.is_null() {
                None
            } else {
                Some(Self { handle })
            }
        }

        pub fn assign(&self, child: &Child) -> bool {
            unsafe { AssignProcessToJobObject(self.handle, child.as_raw_handle() as HANDLE) != 0 }
        }

        pub fn terminate(&self) {
            unsafe {
                let _ = TerminateJobObject(self.handle, 1);
            }
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }

    /// Resume every thread of a process created with CREATE_SUSPENDED.
    /// Returns false if no thread could be resumed.
    pub fn resume_process(pid: u32) -> bool {
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            if snapshot == INVALID_HANDLE_VALUE {
                return false;
            }
            let mut entry: THREADENTRY32 = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
            let mut resumed = false;
            let mut more = Thread32First(snapshot, &mut entry) != 0;
            while more {
                if entry.th32OwnerProcessID == pid {
                    let thread = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                    if !thread.is_null() {
                        if ResumeThread(thread) != u32::MAX {
                            resumed = true;
                        }
                        let _ = CloseHandle(thread);
                    }
                }
                more = Thread32Next(snapshot, &mut entry) != 0;
            }
            let _ = CloseHandle(snapshot);
            resumed
        }
    }
}

#[cfg(unix)]
fn configure_child_process(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    // Create a new session with no controlling terminal: interactive prompts
    // opening /dev/tty fail immediately instead of stopping the process, and
    // the session leader's pid is also its process-group id so timeout can
    // kill the whole tree.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            #[cfg(target_os = "linux")]
            {
                // SIGTERM lets git clean up index.lock/sequencer state.
                // Note: PR_SET_PDEATHSIG fires when the *thread* that spawned
                // the child exits, so commands must only be spawned from
                // long-lived threads (GPUI background executors).
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
}

#[cfg(not(unix))]
fn configure_child_process(_cmd: &mut Command) {}

#[cfg(unix)]
fn kill_child_tree(child: &mut std::process::Child) {
    let pid = child.id() as i32;
    if pid > 0 {
        // Negative pid targets the whole session/process group.
        unsafe {
            libc::kill(-pid, libc::SIGTERM);
            libc::kill(pid, libc::SIGTERM);
        }
    }
    // Give the process a short grace period to exit and clean up locks.
    let grace_deadline = Instant::now() + Duration::from_millis(500);
    let mut exited = false;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                exited = true;
                break;
            }
            Ok(None) if Instant::now() < grace_deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            _ => break,
        }
    }
    if pid > 0 {
        // Always finish off the group: helpers that ignore SIGTERM must not
        // outlive the leader. The group id cannot be reused while any member
        // is alive, so this is a no-op once the group is gone. The leader's
        // own pid is only signalled while it is still unreaped.
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
            if !exited {
                libc::kill(pid, libc::SIGKILL);
            }
        }
    }
    if !exited {
        let _ = child.kill();
    }
    let _ = child.wait();
}

/// Windows console processes have no SIGTERM equivalent we can deliver
/// (CREATE_NO_WINDOW children have no window for a polite taskkill, and no
/// shared console for CTRL_BREAK), so a timeout is a hard kill of the tree.
#[cfg(windows)]
fn kill_child_tree(child: &mut std::process::Child, job: Option<&windows_job::Job>) {
    match job {
        Some(job) => job.terminate(),
        None => {
            let pid = child.id().to_string();
            let _ = Command::new("taskkill")
                .args(["/PID", &pid, "/T", "/F"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Spawn a VCS command with non-interactive stdin/environment, a process-group
/// timeout, and lock/timeout policy classification.
fn execute_process(
    cwd: &Path,
    program: &str,
    args: &[String],
    policy: CommandPolicy,
) -> Result<ProcessOutput, String> {
    execute_process_with_input(cwd, program, args, policy, None)
}

/// Run a command, feeding `input` (if any) to its standard input.
fn execute_process_with_input(
    cwd: &Path,
    program: &str,
    args: &[String],
    policy: CommandPolicy,
    input: Option<&[u8]>,
) -> Result<ProcessOutput, String> {
    let repo_lock = if policy.lock {
        Some(repo_command_lock(cwd))
    } else {
        None
    };
    let _repo_guard = repo_lock
        .as_ref()
        .map(|lock| lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner()));
    let mut cmd = Command::new(program);
    cmd.current_dir(cwd)
        .args(args)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_EDITOR", "true")
        .env("GIT_SEQUENCE_EDITOR", "true")
        .env("GIT_PAGER", "cat")
        .env("PAGER", "cat")
        .env("JJ_EDITOR", "true")
        .env("EDITOR", "true")
        .env("VISUAL", "true");
    EXTRA_ENV.with_borrow(|env| {
        for (key, value) in env {
            cmd.env(key, value);
        }
    });
    if policy.read_only && program == "git" {
        // Read-only git commands must not contend for index.lock with the
        // user's terminal commands.
        cmd.env("GIT_OPTIONAL_LOCKS", "0");
    }
    // Preserve the user's own ssh configuration (core.sshCommand, GIT_SSH,
    // bundled ssh). With no terminal, git and ssh ask for credentials
    // (tokens, passwords, passphrases) through Katana's dialog, unless the
    // user configured their own askpass program.
    crate::askpass::configure(&mut cmd);
    hide_console_window(&mut cmd);
    configure_child_process(&mut cmd);
    #[cfg(windows)]
    let child_job = windows_job::Job::create();
    #[cfg(windows)]
    if child_job.is_some() {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW | CREATE_SUSPENDED: assign the job before the
        // child can start any descendants.
        cmd.creation_flags(0x0800_0000 | 0x0000_0004);
    }
    #[cfg(test)]
    apply_test_env(&mut cmd);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to run `{program}`: {e}"))?;
    #[cfg(windows)]
    let child_job = match child_job {
        Some(job) => {
            let assigned = job.assign(&child);
            if !windows_job::resume_process(child.id()) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "failed to start `{program}`: could not resume process"
                ));
            }
            assigned.then_some(job)
        }
        None => None,
    };
    let child_id = child.id();
    register_child(child_id, !policy.read_only);
    if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
        // Written from a thread so a child that stops reading (or fills its
        // output pipes first) cannot block us; closing the pipe ends input.
        let input = input.to_vec();
        std::thread::spawn(move || {
            let _ = stdin.write_all(&input);
        });
    }
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    // Readers append into shared buffers as data arrives, so if a leftover
    // grandchild keeps a pipe open we still return everything read so far.
    let stdout_buf = Arc::new(Mutex::new(Vec::new()));
    let stderr_buf = Arc::new(Mutex::new(Vec::new()));
    let (stdout_tx, stdout_rx) = mpsc::channel();
    let (stderr_tx, stderr_rx) = mpsc::channel();
    {
        let stdout_buf = Arc::clone(&stdout_buf);
        std::thread::spawn(move || {
            if let Some(mut pipe) = stdout_pipe {
                let mut chunk = [0_u8; 8192];
                loop {
                    match pipe.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if let Ok(mut buf) = stdout_buf.lock() {
                                buf.extend_from_slice(&chunk[..n]);
                            }
                        }
                    }
                }
            }
            let _ = stdout_tx.send(());
        });
    }
    {
        let stderr_buf = Arc::clone(&stderr_buf);
        std::thread::spawn(move || {
            if let Some(mut pipe) = stderr_pipe {
                let mut chunk = [0_u8; 8192];
                loop {
                    match pipe.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if let Ok(mut buf) = stderr_buf.lock() {
                                buf.extend_from_slice(&chunk[..n]);
                            }
                        }
                    }
                }
            }
            let _ = stderr_tx.send(());
        });
    }

    let timeout = command_timeout(policy);
    let mut deadline = timeout.map(|timeout| Instant::now() + timeout);
    let mut last_tick = Instant::now();
    let mut status = None;
    let mut timed_out = false;
    loop {
        match child.try_wait() {
            Ok(Some(s)) => {
                status = Some(s);
                break;
            }
            Ok(None) => {
                // Time spent waiting for the user to type a credential does
                // not count against the command's limit.
                let now = Instant::now();
                if crate::askpass::prompt_pending() {
                    deadline = deadline.map(|d| d + (now - last_tick));
                }
                last_tick = now;
                if deadline.is_some_and(|deadline| now >= deadline) {
                    #[cfg(unix)]
                    kill_child_tree(&mut child);
                    #[cfg(windows)]
                    kill_child_tree(&mut child, child_job.as_ref());
                    timed_out = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(e) => {
                #[cfg(unix)]
                kill_child_tree(&mut child);
                #[cfg(windows)]
                kill_child_tree(&mut child, child_job.as_ref());
                unregister_child(child_id);
                return Err(format!("failed to wait for `{program}`: {e}"));
            }
        }
    }
    unregister_child(child_id);
    // Never join the reader threads unconditionally: a grandchild that escaped
    // could keep a pipe open forever. Return whatever was captured so far.
    let collect_grace = if timed_out {
        Duration::from_millis(200)
    } else {
        Duration::from_secs(2)
    };
    let _ = stdout_rx.recv_timeout(collect_grace);
    let _ = stderr_rx.recv_timeout(collect_grace);
    let stdout_bytes = stdout_buf.lock().map(|buf| buf.clone()).unwrap_or_default();
    let stderr_bytes = stderr_buf.lock().map(|buf| buf.clone()).unwrap_or_default();
    Ok(ProcessOutput {
        ok: status.is_some_and(|s| s.success()),
        stdout: stdout_bytes,
        stderr: String::from_utf8_lossy(&stderr_bytes).to_string(),
        timed_out,
        timeout_secs: timeout.map(|t| t.as_secs()).unwrap_or(0),
    })
}

static COMMAND_LOG: std::sync::LazyLock<std::sync::Mutex<Vec<CommandLogEntry>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(Vec::new()));

fn now_unix_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn log_command(cwd: &Path, program: &str, args: &[String], ok: bool, output: &str) {
    let secs = now_unix_secs();
    let time = format_local_time(secs);
    let output: String = redact_credentials(output).chars().take(4000).collect();
    let logged_args: Vec<String> = args.iter().map(|a| redact_credentials(a)).collect();
    if let Ok(mut log) = COMMAND_LOG.lock() {
        log.push(CommandLogEntry {
            time,
            cwd: cwd.to_path_buf(),
            program: program.to_string(),
            args: logged_args,
            ok,
            output,
        });
        if log.len() > 500 {
            let excess = log.len() - 500;
            log.drain(0..excess);
        }
    }
}

/// Remove credentials (userinfo) from URLs before they are recorded in the
/// command log or shown in the UI.
/// A remote URL for display: passwords and tokens hidden, but a user name
/// kept where it is not a secret (`ssh://git@host`, `https://me:***@host`).
pub fn display_url(url: &str) -> String {
    let Some(sep) = url.find("://") else {
        return url.to_string();
    };
    let scheme = url[..sep].to_ascii_lowercase();
    let rest = &url[sep + 3..];
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let Some(at) = rest[..authority_end].rfind('@') else {
        return url.to_string();
    };
    let userinfo = &rest[..at];
    let shown = match userinfo.split_once(':') {
        Some((user, _)) => format!("{user}:***"),
        // A lone ssh user name is not a secret; over HTTP a lone name is
        // often a token.
        None if scheme.contains("ssh") => userinfo.to_string(),
        None => "***".to_string(),
    };
    format!("{}://{shown}{}", &url[..sep], &rest[at..])
}

pub fn redact_credentials(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(sep) = rest.find("://") {
        let after = sep + 3;
        out.push_str(&rest[..after]);
        let remainder = &rest[after..];
        let authority_end = remainder
            .find(|c: char| {
                matches!(
                    c,
                    '/' | '?' | '#' | ' ' | '\t' | '\n' | '\r' | '"' | '\'' | ')' | ']' | '>' | '}'
                )
            })
            .unwrap_or(remainder.len());
        let authority = &remainder[..authority_end];
        if let Some(at) = authority.rfind('@') {
            out.push_str("***");
            out.push_str(&authority[at..]);
        } else {
            out.push_str(authority);
        }
        rest = &remainder[authority_end..];
    }
    out.push_str(rest);
    out
}

/// Recent VCS commands (newest first), optionally filtered to a repository
/// root directory.
pub fn recent_commands(cwd: Option<&Path>, limit: usize) -> Vec<CommandLogEntry> {
    let Ok(log) = COMMAND_LOG.lock() else {
        return Vec::new();
    };
    log.iter()
        .rev()
        .filter(|entry| cwd.is_none_or(|dir| entry.cwd == dir))
        .take(limit)
        .cloned()
        .collect()
}

/// Like `command_output`, but returns both stdout and stderr for progress-style
/// commands (fetch / pull / push) on success.
pub(crate) fn combined_output(
    cwd: &Path,
    program: &str,
    args: &[String],
) -> Result<String, String> {
    let policy = classify_command(program, args);
    let output = execute_process(cwd, program, args, policy)?;
    if output.timed_out {
        let msg = format!("`{program}` timed out after {}s", output.timeout_secs);
        log_command(cwd, program, args, false, &msg);
        return Err(msg);
    }
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = output.stderr;
    let combined = match (stdout.trim().is_empty(), stderr.trim().is_empty()) {
        (_, true) => stdout,
        (true, false) => stderr,
        (false, false) => format!("{stdout}\n{stderr}"),
    };
    let trimmed = redact_credentials(combined.trim());
    if output.ok {
        log_command(cwd, program, args, true, &trimmed);
        Ok(trimmed)
    } else {
        let msg = if trimmed.is_empty() {
            format!("`{program}` exited with failure")
        } else {
            trimmed
        };
        log_command(cwd, program, args, false, &msg);
        Err(msg)
    }
}

#[cfg(test)]
pub(crate) fn test_empty_config_path() -> &'static Path {
    use std::sync::OnceLock;
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| {
        let path = std::env::temp_dir().join("katana-test-empty-config.toml");
        // An empty config file is valid for both git and jj.
        let _ = std::fs::write(&path, "");
        path
    })
    .as_path()
}

#[cfg(test)]
fn apply_test_env(cmd: &mut Command) {
    let empty = test_empty_config_path();
    cmd.env("GIT_CONFIG_GLOBAL", empty)
        .env("GIT_CONFIG_SYSTEM", empty)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("JJ_CONFIG", empty)
        // Test submodules are cloned from local paths, which git refuses
        // by default.
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "protocol.file.allow")
        .env("GIT_CONFIG_VALUE_0", "always");
}

#[cfg(windows)]
pub(crate) fn hide_console_window(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    // CREATE_NO_WINDOW: keep helper processes from flashing a console window.
    cmd.creation_flags(0x0800_0000);
}

#[cfg(not(windows))]
pub(crate) fn hide_console_window(_cmd: &mut Command) {}

fn local_offset_seconds(secs: i64) -> i64 {
    time::OffsetDateTime::from_unix_timestamp(secs)
        .ok()
        .and_then(|dt| time::UtcOffset::local_offset_at(dt).ok())
        .map(|offset| offset.whole_seconds() as i64)
        .unwrap_or(0)
}

fn format_unix_time_with_offset(secs: i64, offset_secs: i64) -> String {
    let local = secs + offset_secs;
    let days = local.div_euclid(86_400);
    let rem = local.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = rem / 3600;
    let minute = (rem % 3600) / 60;
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}")
}

/// Convert a Unix timestamp into `YYYY-MM-DD HH:MM` in the local timezone.
pub fn format_unix_time(secs: i64) -> String {
    format_unix_time_with_offset(secs, local_offset_seconds(secs))
}

/// Convert a Unix timestamp into `HH:MM:SS` in the local timezone.
pub fn format_local_time(secs: i64) -> String {
    let local = secs + local_offset_seconds(secs);
    let rem = local.rem_euclid(86_400);
    format!("{:02}:{:02}:{:02}", rem / 3600, (rem % 3600) / 60, rem % 60)
}

fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    // Howard Hinnant's algorithm, for days relative to 1970-01-01.
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let y = y + if m <= 2 { 1 } else { 0 };
    (y, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    fn diff_text(raw: Vec<u8>) -> String {
        String::from_utf8(raw).expect("UTF-8 diff")
    }

    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};
    pub(super) struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(tag: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let path =
                std::env::temp_dir().join(format!("katana-{tag}-{}-{nanos}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }
    }

    impl std::ops::Deref for TempDir {
        type Target = Path;
        fn deref(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    pub(super) fn temp_dir(tag: &str) -> TempDir {
        TempDir::new(tag)
    }

    pub(super) fn git_cmd(dir: &Path, args: &[&str]) -> std::process::Command {
        let mut cmd = std::process::Command::new("git");
        cmd.current_dir(dir).args(args);
        apply_test_env(&mut cmd);
        cmd
    }

    fn jj_cmd(dir: &Path, args: &[&str]) -> std::process::Command {
        let mut cmd = std::process::Command::new("jj");
        cmd.current_dir(dir).args(args);
        apply_test_env(&mut cmd);
        cmd
    }

    #[test]
    fn formats_unix_timestamps() {
        assert_eq!(format_unix_time_with_offset(0, 0), "1970-01-01 00:00");
        assert_eq!(
            format_unix_time_with_offset(1_700_000_000, 0),
            "2023-11-14 22:13"
        );
        assert_eq!(
            format_unix_time_with_offset(1_793_409_300, 0),
            "2026-10-31 01:15"
        );
        // Fixed offset applies to the rendered local wall clock.
        assert_eq!(
            format_unix_time_with_offset(1_700_000_000, 3600),
            "2023-11-14 23:13"
        );
        let local = format_unix_time(1_700_000_000);
        assert_eq!(local.len(), 16);
        assert_eq!(local.as_bytes()[4], b'-');
        assert_eq!(local.as_bytes()[10], b' ');
    }

    #[test]
    fn redacts_url_credentials_before_logging() {
        assert_eq!(
            redact_credentials("https://alice:secret@example.com/org/repo.git"),
            "https://***@example.com/org/repo.git"
        );
        assert_eq!(
            redact_credentials("clone https://token@host/a.git and http://u:p@b/x"),
            "clone https://***@host/a.git and http://***@b/x"
        );
        // Remote URLs on screen keep user names that are not secrets.
        assert_eq!(
            display_url("https://alice:secret@example.com/org/repo.git"),
            "https://alice:***@example.com/org/repo.git"
        );
        assert_eq!(
            display_url("https://ghp_token@host/a.git"),
            "https://***@host/a.git"
        );
        assert_eq!(
            display_url("ssh://git@example.com/x.git"),
            "ssh://git@example.com/x.git"
        );
        assert_eq!(
            display_url("git@example.com:org/repo.git"),
            "git@example.com:org/repo.git"
        );
        assert_eq!(
            redact_credentials("git@example.com:org/repo.git"),
            "git@example.com:org/repo.git"
        );
        assert_eq!(
            redact_credentials("https://example.com/repo.git"),
            "https://example.com/repo.git"
        );
    }

    #[test]
    fn pull_from_rebases_or_merges_and_can_stash_local_changes() {
        let dir = temp_dir("git-pull-from");
        let git = |cwd: &Path, args: &[&str]| {
            let out = git_cmd(cwd, args).output().unwrap();
            assert!(
                out.status.success(),
                "{args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        let bare = dir.join("remote.git");
        git(&dir, &["init", "-q", "--bare", "-b", "main", "remote.git"]);
        let clone = |name: &str| {
            git(&dir, &["clone", "-q", &bare.display().to_string(), name]);
            let path = dir.join(name);
            git(&path, &["config", "user.name", "Test"]);
            git(&path, &["config", "user.email", "test@example.com"]);
            path
        };
        let theirs = clone("theirs");
        std::fs::write(theirs.join("a.txt"), "base\n").unwrap();
        git(&theirs, &["add", "."]);
        git(&theirs, &["commit", "-qm", "Base"]);
        git(&theirs, &["push", "-q", "origin", "main"]);
        let mine = clone("mine");
        let repo = detect(&mine).unwrap();

        // Both sides commit; mine also has an uncommitted change.
        std::fs::write(theirs.join("theirs.txt"), "theirs\n").unwrap();
        git(&theirs, &["add", "."]);
        git(&theirs, &["commit", "-qm", "Theirs"]);
        git(&theirs, &["push", "-q", "origin", "main"]);
        std::fs::write(mine.join("mine.txt"), "mine\n").unwrap();
        git(&mine, &["add", "."]);
        git(&mine, &["commit", "-qm", "Mine"]);
        std::fs::write(mine.join("a.txt"), "edited\n").unwrap();

        let pull = |rebase, autostash| {
            run_op(
                &repo,
                &Op::Git(GitOp::PullFrom {
                    remote: "origin".into(),
                    remote_branch: "main".into(),
                    rebase,
                    autostash,
                }),
            )
        };
        // Git refuses to rebase over uncommitted changes unless stashing.
        assert!(pull(true, false).is_err());
        pull(true, true).unwrap();
        let theirs_tip = git(&theirs, &["rev-parse", "HEAD"]);
        assert_eq!(git(&mine, &["rev-parse", "HEAD^"]), theirs_tip);
        assert_eq!(git(&mine, &["log", "-1", "--format=%s"]), "Mine");
        assert_eq!(
            std::fs::read_to_string(mine.join("a.txt")).unwrap().trim(),
            "edited"
        );

        // A merge never waits for an editor.
        git(&mine, &["checkout", "-q", "--", "a.txt"]);
        std::fs::write(theirs.join("more.txt"), "more\n").unwrap();
        git(&theirs, &["add", "."]);
        git(&theirs, &["commit", "-qm", "More"]);
        git(&theirs, &["push", "-q", "origin", "main"]);
        pull(false, false).unwrap();
        let parents = git(&mine, &["log", "-1", "--format=%P"]);
        assert_eq!(parents.split(' ').count(), 2, "{parents}");
        assert!(parents.contains(&git(&theirs, &["rev-parse", "HEAD"])));

        // Names that git would read as options are refused.
        let bad = run_op(
            &repo,
            &Op::Git(GitOp::PullFrom {
                remote: "--upload-pack=x".into(),
                remote_branch: "main".into(),
                rebase: false,
                autostash: false,
            }),
        );
        assert!(bad.is_err());
    }

    #[test]
    fn parses_push_targets() {
        let remotes = ["origin", "team/fork"];
        assert_eq!(
            parse_push_target("origin/main", &remotes),
            Ok(("origin".to_string(), "main".to_string()))
        );
        assert_eq!(
            parse_push_target(" origin/feature/x ", &remotes),
            Ok(("origin".to_string(), "feature/x".to_string()))
        );
        // The longest matching remote name wins.
        assert_eq!(
            parse_push_target("team/fork/topic", &remotes),
            Ok(("team/fork".to_string(), "topic".to_string()))
        );
        assert!(parse_push_target("main", &remotes).is_err());
        assert!(parse_push_target("elsewhere/main", &remotes).is_err());
        assert!(parse_push_target("origin/", &remotes).is_err());
        assert!(parse_push_target("origin/-x", &remotes).is_err());
    }

    #[test]
    fn parses_compare_specs() {
        let spec = |text| CompareSpec::parse(text, "HEAD");
        let ok = |base: &str, target: &str, branch_point| {
            Ok(CompareSpec {
                base: base.into(),
                target: target.into(),
                branch_point,
            })
        };
        assert_eq!(spec("main..feature"), ok("main", "feature", false));
        assert_eq!(spec(" main...feature "), ok("main", "feature", true));
        assert_eq!(spec("main..."), ok("main", "HEAD", true));
        assert_eq!(spec("..feature"), ok("HEAD", "feature", false));
        assert_eq!(spec("v1.0"), ok("v1.0", "HEAD", false));
        assert!(spec("").is_err());
        assert!(spec("--output=x..main").is_err());
        assert_eq!(spec("main...feature").unwrap().label(), "main...feature");
    }

    #[test]
    fn parses_history_queries() {
        assert_eq!(HistoryQuery::parse("  "), None);
        assert_eq!(
            HistoryQuery::parse("fix crash"),
            Some(HistoryQuery {
                message: vec!["fix".into(), "crash".into()],
                ..Default::default()
            })
        );
        assert_eq!(
            HistoryQuery::parse(
                r#"Author:"Ada L" path:"my dir"/a.rs content:engine() "login bug""#
            ),
            Some(HistoryQuery {
                message: vec!["login bug".into()],
                author: Some("Ada L".into()),
                path: Some("my dir/a.rs".into()),
                content: Some("engine()".into()),
            })
        );
        // Empty values are ignored.
        assert_eq!(HistoryQuery::parse("author:"), None);
        assert_eq!(HistoryQuery::parse("\"\""), None);
        assert_eq!(
            jj::search_revset(&HistoryQuery::parse(r#"author:ada say "hi""#).unwrap()),
            concat!(
                r#"description(substring-i:"say") & description(substring-i:"hi")"#,
                r#" & author(substring-i:"ada")"#
            )
        );
        assert!(HistoryQuery::is_prefixed("fix author:ada"));
        assert!(!HistoryQuery::is_prefixed("fix: crash"));
        assert_eq!(git::content_regex("a.b(1)"), r"a\.b\(1\)");
    }

    #[test]
    fn splits_jj_remote_bookmark_names() {
        let remote = |name: &str| Branch {
            name: name.to_string(),
            is_current: false,
            is_remote: true,
            target: String::new(),
            summary: String::new(),
            tracked: true,
            conflict: false,
        };
        let b = remote("feat@origin");
        assert_eq!((b.jj_local_name(), b.jj_remote()), ("feat", Some("origin")));
        // A bookmark name may itself contain `@`: the remote is the last part.
        let b = remote("me@work@upstream");
        assert_eq!(
            (b.jj_local_name(), b.jj_remote()),
            ("me@work", Some("upstream"))
        );
        let local = Branch {
            is_remote: false,
            ..remote("feat")
        };
        assert_eq!((local.jj_local_name(), local.jj_remote()), ("feat", None));
    }

    #[test]
    fn rejects_option_injection_names_and_revs() {
        assert!(validate_ref_name("feature/x").is_ok());
        assert!(validate_ref_name("-f").is_err());
        assert!(validate_ref_name("--force").is_err());
        assert!(validate_ref_name("bad name").is_err());
        assert!(validate_ref_name("a..b").is_err());
        assert!(validate_ref_name("v1.0").is_ok());
        assert!(validate_rev("HEAD~1").is_ok());
        assert!(validate_rev("--all").is_err());
        assert!(validate_rev("").is_err());
        assert!(validate_remote_name("-o").is_err());
        assert!(validate_remote_name("origin").is_ok());
    }

    #[test]
    fn detects_git_and_jj_directories() {
        let dir = temp_dir("detect");
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        assert_eq!(detect(&dir).unwrap().kind, VcsKind::Git);
        assert_eq!(repo_kind_in_dir(&dir), Some(VcsKind::Git));

        // A nested directory resolves to the repository root.
        let nested = dir.join("a").join("b");
        std::fs::create_dir_all(&nested).unwrap();
        let repo = detect(&nested).unwrap();
        assert_eq!(repo.kind, VcsKind::Git);
        assert_eq!(repo.path, canonicalize(&dir).unwrap());

        // .jj takes priority (colocated jj + git repositories use jj).
        std::fs::create_dir_all(dir.join(".jj")).unwrap();
        assert_eq!(detect(&dir).unwrap().kind, VcsKind::Jj);
    }

    #[test]
    fn reports_missing_repository() {
        let dir = temp_dir("missing");
        // Ensure we do not accidentally detect a repository above the temp dir.
        let result = detect(&dir);
        assert!(result.is_err());
    }

    #[test]
    fn refresh_preserves_counts_only_for_matching_paths_and_sides() {
        let mut old = RepoSnapshot::default();
        let mut new = RepoSnapshot::default();
        let staged = LineStats {
            added: Some(1),
            removed: Some(2),
        };
        let unstaged = LineStats {
            added: Some(3),
            removed: Some(4),
        };
        for path in ["both", "staged", "removed", "untracked"] {
            old.staged_stats.insert(path.into(), staged);
            old.unstaged_stats.insert(path.into(), unstaged);
            if path != "removed" {
                new.files.push(ChangedFile {
                    path: path.into(),
                    orig_path: None,
                    staged: path != "untracked",
                    unstaged: path != "staged",
                    status: if path == "untracked" {
                        FileStatus::Untracked
                    } else {
                        FileStatus::Modified
                    },
                });
            }
        }
        new.carry_change_stats(&mut old);
        assert_eq!(
            new.staged_stats,
            HashMap::from([("both".into(), staged), ("staged".into(), staged)])
        );
        assert_eq!(
            new.unstaged_stats,
            HashMap::from([("both".into(), unstaged)])
        );
    }

    #[test]
    fn git_backend_roundtrip() {
        let dir = temp_dir("git");
        let repo = Repo {
            path: dir.to_path_buf(),
            kind: VcsKind::Git,
        };
        let git = |args: &[&str]| {
            let out = git_cmd(&dir, args).output().expect("run git");
            assert!(
                out.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "user.email", "tester@example.com"]);
        git(&["config", "user.name", "Tester"]);
        std::fs::write(dir.join("a.txt"), "hello\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "Initial commit"]);

        std::fs::write(dir.join("a.txt"), "hello\nworld\n").unwrap();
        std::fs::write(dir.join("b.txt"), "brand new\n").unwrap();

        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        let snap = git::load_with_preview(&repo, Some(tx)).unwrap();
        let preview = rx.try_recv().unwrap();
        assert_eq!(preview[0].id, snap.commits[0].id);
        assert!(snap.unstaged_stats.is_empty());
        assert_eq!(git::diff_numstat(&dir, false)["a.txt"].added, Some(1));
        assert_eq!(snap.head_label, "main");
        assert_eq!(snap.commits.len(), 1);
        assert_eq!(snap.commits[0].summary, "Initial commit");
        assert_eq!(snap.files.len(), 2);

        let a = snap.files.iter().find(|f| f.path == "a.txt").unwrap();
        assert_eq!(a.status, FileStatus::Modified);
        assert!(a.unstaged && !a.staged);
        let b = snap.files.iter().find(|f| f.path == "b.txt").unwrap();
        assert_eq!(b.status, FileStatus::Untracked);

        let untracked_diff = diff_text(load_working_file_diff(&repo, b).unwrap());
        assert!(untracked_diff.contains("new file mode"));
        assert!(untracked_diff.contains("+brand new"));

        run_op(&repo, &Op::Git(GitOp::Stage(vec!["a.txt".to_string()]))).unwrap();
        let snap = load(&repo).unwrap();
        let a = snap.files.iter().find(|f| f.path == "a.txt").unwrap();
        assert!(a.staged && !a.unstaged);
        let diff = diff_text(load_working_file_diff(&repo, a).unwrap());
        assert!(diff.contains("+world"));

        let new_branch = run_op(&repo, &Op::Git(GitOp::CreateBranch("feature".to_string())));
        assert!(new_branch.is_ok());

        run_op(
            &repo,
            &Op::Git(GitOp::Commit {
                message: "Second commit".to_string(),
                amend: false,
            }),
        )
        .unwrap();
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        let snap = git::load_with_preview(&repo, Some(tx)).unwrap();
        // Reopening after an external commit first shows the cached history,
        // then the new log, before applying branch decorations.
        assert_eq!(rx.try_recv().unwrap()[0].summary, "Initial commit");
        assert_eq!(rx.try_recv().unwrap()[0].summary, "Second commit");
        assert_eq!(snap.commits.len(), 2);
        assert_eq!(snap.commits[0].summary, "Second commit");
        assert_eq!(snap.head_label, "feature");
        let head = snap.commits[0].clone();
        let patch = load_commit_diff(&repo, &head).unwrap();
        assert!(patch.contains("+world"));
        assert_eq!(snap.files.len(), 1); // untracked b.txt remains
    }

    #[test]
    fn reports_which_paths_git_ignores() {
        let dir = temp_dir("check-ignore");
        assert!(git_cmd(&dir, &["init", "-q"]).status().unwrap().success());
        std::fs::write(dir.join(".gitignore"), "target/\n*.log\n").unwrap();
        let repo = Repo {
            path: dir.to_path_buf(),
            kind: VcsKind::Git,
        };
        let paths = |list: &[&str]| list.iter().map(|p| p.to_string()).collect::<Vec<_>>();
        let ignored = ignored_paths(&repo, &paths(&["target/debug/x", "src/a b.rs", "run.log"]))
            .expect("check-ignore");
        assert_eq!(
            ignored,
            ["target/debug/x".to_string(), "run.log".to_string()]
                .into_iter()
                .collect()
        );
        assert!(
            ignored_paths(&repo, &paths(&["src/main.rs"]))
                .unwrap()
                .is_empty()
        );
        assert!(ignored_paths(&repo, &[]).unwrap().is_empty());
    }

    /// A committed Git repository with `files` (name, bytes).
    fn git_repo_with(tag: &str, files: &[(&str, &[u8])]) -> (TempDir, Repo) {
        let dir = temp_dir(tag);
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.email", "t@example.com"],
            &["config", "user.name", "Tester"],
        ] {
            assert!(git_cmd(&dir, args).status().unwrap().success());
        }
        for (name, bytes) in files {
            std::fs::write(dir.join(name), bytes).unwrap();
        }
        assert!(git_cmd(&dir, &["add", "."]).status().unwrap().success());
        assert!(
            git_cmd(&dir, &["commit", "-qm", "Base"])
                .status()
                .unwrap()
                .success()
        );
        let repo = Repo {
            path: dir.to_path_buf(),
            kind: VcsKind::Git,
        };
        (dir, repo)
    }

    #[test]
    fn hunks_keep_text_that_is_not_utf8() {
        // Latin-1: 0xE9 is "e acute", invalid on its own in UTF-8.
        let (dir, repo) = git_repo_with("hunks-latin1", &[("f.txt", b"cafe\nthe end\n")]);
        let edited: &[u8] = b"caf\xe9\nthe end\n";
        std::fs::write(dir.join("f.txt"), edited).unwrap();
        let snap = load(&repo).unwrap();
        let file = snap.files.iter().find(|f| f.path == "f.txt").unwrap();
        let raw = load_working_file_diff(&repo, file).unwrap();
        let patch = crate::diff::hunk_patch(&raw, 0).unwrap();
        run_op(
            &repo,
            &Op::Git(GitOp::ApplyPatch {
                patch,
                cached: true,
                reverse: false,
            }),
        )
        .unwrap();
        let staged = git_cmd(&dir, &["show", ":f.txt"]).output().unwrap().stdout;
        assert_eq!(staged, edited);

        // Discarding a hunk that removes such a line restores its bytes.
        let (dir, repo) = git_repo_with("hunks-latin1-discard", &[("g.txt", b"caf\xe9\nend\n")]);
        std::fs::write(dir.join("g.txt"), b"end\n").unwrap();
        let snap = load(&repo).unwrap();
        let file = snap.files.iter().find(|f| f.path == "g.txt").unwrap();
        let raw = load_working_file_diff(&repo, file).unwrap();
        let patch = crate::diff::hunk_patch(&raw, 0).unwrap();
        run_op(
            &repo,
            &Op::Git(GitOp::ApplyPatch {
                patch,
                cached: false,
                reverse: true,
            }),
        )
        .unwrap();
        assert_eq!(std::fs::read(dir.join("g.txt")).unwrap(), b"caf\xe9\nend\n");
    }

    #[test]
    fn diffs_ignore_output_changing_config() {
        let (dir, repo) = git_repo_with("diff-config", &[("f.txt", b"one\ntwo\n")]);
        for (key, value) in [
            ("diff.noprefix", "true"),
            ("diff.external", "echo EXTERNAL"),
            ("diff.mnemonicPrefix", "true"),
        ] {
            assert!(
                git_cmd(&dir, &["config", key, value])
                    .status()
                    .unwrap()
                    .success()
            );
        }
        std::fs::write(dir.join("f.txt"), b"one\nTWO\n").unwrap();
        let snap = load(&repo).unwrap();
        let file = snap.files.iter().find(|f| f.path == "f.txt").unwrap();
        let raw = load_working_file_diff(&repo, file).unwrap();
        let text = diff_text(raw.clone());
        assert!(
            text.contains("--- a/f.txt") && !text.contains("EXTERNAL"),
            "{text}"
        );
        let patch = crate::diff::hunk_patch(&raw, 0).unwrap();
        run_op(
            &repo,
            &Op::Git(GitOp::ApplyPatch {
                patch,
                cached: true,
                reverse: false,
            }),
        )
        .unwrap();
        let snap = load(&repo).unwrap();
        assert!(snap.files.iter().any(|f| f.path == "f.txt" && f.staged));
        let head = snap.commits.first().unwrap().clone();
        let shown = load_commit_diff(&repo, &head).unwrap();
        assert!(
            shown.contains("+++ b/f.txt") && !shown.contains("EXTERNAL"),
            "{shown}"
        );
    }

    #[test]
    fn warnings_are_not_parsed_as_data() {
        let (dir, repo) = git_repo_with("broken-ref", &[("f.txt", b"x\n")]);
        std::fs::write(dir.join(".git/refs/tags/broken"), "garbage\n").unwrap();
        let snap = load(&repo).unwrap();
        assert!(snap.tags.is_empty(), "{:?}", snap.tags);
        // The history still loads (HEAD's), with a note on what is missing.
        assert_eq!(snap.commits.len(), 1);
        assert!(
            snap.status_note
                .as_deref()
                .is_some_and(|n| n.contains("current branch")),
            "{:?}",
            snap.status_note
        );
        // Operations still report what git said on stderr.
        let out = run_op(&repo, &Op::Git(GitOp::CreateBranch("topic".to_string()))).unwrap();
        let switched = run_op(
            &repo,
            &Op::Shared(SharedOp::CheckoutBranch("topic".to_string())),
        );
        assert!(switched.unwrap().contains("topic"), "{out}");
    }

    #[test]
    fn discarding_untracked_entries_is_careful() {
        let (dir, repo) = git_repo_with("discard-untracked", &[("f.txt", b"x\n")]);
        let discard = |path: &str| {
            run_op(
                &repo,
                &Op::Git(GitOp::DiscardFile {
                    path: path.to_string(),
                    orig_path: None,
                    untracked: true,
                }),
            )
        };
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.join("missing-target"), dir.join("dangling")).unwrap();
            discard("dangling").unwrap();
            assert!(std::fs::symlink_metadata(dir.join("dangling")).is_err());
        }
        // A nested repository is refused, not deleted.
        std::fs::create_dir_all(dir.join("vendor/lib/.git")).unwrap();
        std::fs::write(dir.join("vendor/lib/.git/HEAD"), "ref: refs/heads/main\n").unwrap();
        assert!(discard("vendor/").is_err());
        assert!(dir.join("vendor/lib/.git/HEAD").exists());
        // An ordinary untracked folder goes.
        std::fs::create_dir_all(dir.join("scratch/deep")).unwrap();
        std::fs::write(dir.join("scratch/deep/a.txt"), "a").unwrap();
        discard("scratch/").unwrap();
        assert!(!dir.join("scratch").exists());
    }

    #[test]
    fn detects_and_aborts_git_am() {
        let (dir, repo) = git_repo_with("git-am", &[("f.txt", b"base\n")]);
        let git = |args: &[&str]| {
            let out = git_cmd(&dir, args).output().unwrap();
            String::from_utf8_lossy(&out.stdout).to_string()
        };
        std::fs::write(dir.join("f.txt"), "patched\n").unwrap();
        git(&["commit", "-qam", "Patch"]);
        let patch = git(&["format-patch", "-1", "--stdout"]);
        std::fs::write(dir.join(".git/test-am.patch"), patch).unwrap();
        git(&["reset", "-q", "--hard", "HEAD~1"]);
        std::fs::write(dir.join("f.txt"), "conflicting\n").unwrap();
        git(&["commit", "-qam", "Conflict"]);
        let patch_path = dir.join(".git/test-am.patch").display().to_string();
        assert!(
            !git_cmd(&dir, &["am", &patch_path])
                .status()
                .unwrap()
                .success()
        );
        let snap = load(&repo).unwrap();
        assert_eq!(snap.in_progress, Some(InProgressKind::Am));
        run_op(&repo, &Op::Git(GitOp::AbortOperation(InProgressKind::Am))).unwrap();
        assert_eq!(load(&repo).unwrap().in_progress, None);
    }

    #[test]
    fn submodules_are_listed_updated_and_reset() {
        let (lib_dir, _lib) = git_repo_with("sub-lib", &[("lib.txt", b"v1\n")]);
        let (dir, repo) = git_repo_with("sub-parent", &[("app.txt", b"app\n")]);
        let git = |dir: &Path, args: &[&str]| {
            let out = git_cmd(dir, args).output().unwrap();
            assert!(
                out.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        let url = lib_dir.display().to_string();
        git(
            &dir,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                "-q",
                &url,
                "libs/lib",
            ],
        );
        git(&dir, &["commit", "-qm", "Add lib"]);

        let snap = load(&repo).unwrap();
        assert_eq!(snap.submodules.len(), 1, "{:?}", snap.submodules);
        let sub = &snap.submodules[0];
        assert_eq!(
            (sub.path.as_str(), sub.name.as_str(), sub.url.as_str()),
            ("libs/lib", "libs/lib", url.as_str())
        );
        assert!(sub.initialized() && !sub.moved());
        assert_eq!(sub.state_label(), "up to date");
        assert!(snap.files.is_empty(), "{:?}", snap.files);

        // A commit inside the submodule: new commits, and a gitlink diff.
        let inner = dir.join("libs/lib");
        std::fs::write(inner.join("lib.txt"), "v2\n").unwrap();
        git(
            &inner,
            &[
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@x",
                "commit",
                "-qam",
                "v2",
            ],
        );
        let snap = load(&repo).unwrap();
        assert_eq!(snap.submodules[0].state_label(), "new commits");
        let entry = snap
            .files
            .iter()
            .find(|f| f.path == "libs/lib")
            .expect("gitlink entry");
        let diff = diff_text(load_working_file_diff(&repo, entry).unwrap());
        assert!(
            diff.contains("-Subproject commit") && diff.contains("+Subproject commit"),
            "{diff}"
        );

        // Reset: back to the recorded commit.
        run_op(
            &repo,
            &Op::Git(GitOp::ResetSubmodule("libs/lib".to_string())),
        )
        .unwrap();
        let snap = load(&repo).unwrap();
        assert_eq!(snap.submodules[0].state_label(), "up to date");

        // Edits inside it.
        std::fs::write(inner.join("lib.txt"), "edited\n").unwrap();
        let snap = load(&repo).unwrap();
        assert!(snap.submodules[0].modified, "{:?}", snap.submodules[0]);
        assert_eq!(snap.submodules[0].state_label(), "modified");
        std::fs::write(inner.join("lib.txt"), "v1\n").unwrap();

        // A clone without submodules lists it as not initialized; updating
        // with init checks it out. With submodules it is there at once.
        let plain = temp_dir("sub-clone-plain");
        clone_repo(&dir.display().to_string(), &plain.join("c"), false).unwrap();
        let cloned = detect(&plain.join("c")).unwrap();
        let snap = load(&cloned).unwrap();
        assert_eq!(snap.submodules[0].state_label(), "not initialized");
        run_op(
            &cloned,
            &Op::Git(GitOp::SubmoduleUpdate {
                paths: vec!["libs/lib".to_string()],
                init: true,
            }),
        )
        .unwrap();
        assert_eq!(
            load(&cloned).unwrap().submodules[0].state_label(),
            "up to date"
        );
        let full = temp_dir("sub-clone-full");
        clone_repo(&dir.display().to_string(), &full.join("c"), true).unwrap();
        let snap = load(&detect(&full.join("c")).unwrap()).unwrap();
        assert!(snap.submodules[0].initialized());
        assert!(full.join("c/libs/lib/lib.txt").is_file());
    }

    #[test]
    fn file_actions_treat_paths_literally() {
        let (dir, repo) = git_repo_with(
            "literal-paths",
            &[("[id].tsx", b"a\n"), ("i.tsx", b"i\n"), ("d.tsx", b"d\n")],
        );
        for name in ["[id].tsx", "i.tsx", "d.tsx"] {
            std::fs::write(dir.join(name), b"changed\n").unwrap();
        }
        run_op(
            &repo,
            &Op::Git(GitOp::DiscardFile {
                path: "[id].tsx".to_string(),
                orig_path: None,
                untracked: false,
            }),
        )
        .unwrap();
        assert_eq!(std::fs::read(dir.join("[id].tsx")).unwrap(), b"a\n");
        assert_eq!(std::fs::read(dir.join("i.tsx")).unwrap(), b"changed\n");
        assert_eq!(std::fs::read(dir.join("d.tsx")).unwrap(), b"changed\n");

        run_op(&repo, &Op::Git(GitOp::Stage(vec!["[id].tsx".to_string()]))).unwrap();
        std::fs::write(dir.join("[id].tsx"), b"again\n").unwrap();
        run_op(&repo, &Op::Git(GitOp::Stage(vec!["[id].tsx".to_string()]))).unwrap();
        let snap = load(&repo).unwrap();
        let staged: Vec<&str> = snap
            .files
            .iter()
            .filter(|f| f.staged)
            .map(|f| f.path.as_str())
            .collect();
        assert_eq!(staged, ["[id].tsx"]);
        // The working-file diff is for that file alone.
        let file = snap.files.iter().find(|f| f.path == "[id].tsx").unwrap();
        let diff = diff_text(load_working_file_diff(&repo, file).unwrap());
        assert!(!diff.contains("i.tsx") && diff.contains("+again"), "{diff}");
    }

    #[test]
    fn stages_unstages_and_discards_single_hunks() {
        let dir = temp_dir("hunks");
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.email", "t@example.com"],
            &["config", "user.name", "Tester"],
        ] {
            assert!(git_cmd(&dir, args).status().unwrap().success());
        }
        let base: String = (1..=20).map(|n| format!("line {n}\n")).collect();
        std::fs::write(dir.join("f.txt"), &base).unwrap();
        assert!(git_cmd(&dir, &["add", "."]).status().unwrap().success());
        assert!(
            git_cmd(&dir, &["commit", "-qm", "Base"])
                .status()
                .unwrap()
                .success()
        );
        // Two changes far enough apart to be separate hunks.
        let edited = base
            .replace("line 2\n", "line two\n")
            .replace("line 19\n", "line nineteen\n");
        std::fs::write(dir.join("f.txt"), &edited).unwrap();
        let repo = Repo {
            path: dir.to_path_buf(),
            kind: VcsKind::Git,
        };
        let git_out = |args: &[&str]| {
            String::from_utf8_lossy(&git_cmd(&dir, args).output().unwrap().stdout).to_string()
        };
        let unstaged = git_out(&["diff", "--", "f.txt"]);
        let first = crate::diff::hunk_patch(unstaged.as_bytes(), 0).unwrap();

        // Stage only the first hunk.
        run_op(
            &repo,
            &Op::Git(GitOp::ApplyPatch {
                patch: first.clone(),
                cached: true,
                reverse: false,
            }),
        )
        .unwrap();
        let staged = git_out(&["diff", "--cached"]);
        assert!(
            staged.contains("+line two") && !staged.contains("nineteen"),
            "{staged}"
        );
        let remaining = git_out(&["diff"]);
        assert!(remaining.contains("+line nineteen") && !remaining.contains("line two"));

        // Unstage it again.
        let staged_patch = crate::diff::hunk_patch(staged.as_bytes(), 0).unwrap();
        run_op(
            &repo,
            &Op::Git(GitOp::ApplyPatch {
                patch: staged_patch,
                cached: true,
                reverse: true,
            }),
        )
        .unwrap();
        assert!(git_out(&["diff", "--cached"]).is_empty());

        // Discard the second hunk from the working tree.
        let unstaged = git_out(&["diff", "--", "f.txt"]);
        let second = crate::diff::hunk_patch(unstaged.as_bytes(), 1).unwrap();
        run_op(
            &repo,
            &Op::Git(GitOp::ApplyPatch {
                patch: second,
                cached: false,
                reverse: true,
            }),
        )
        .unwrap();
        let content = std::fs::read_to_string(dir.join("f.txt")).unwrap();
        assert!(content.contains("line two\n") && content.contains("line 19\n"));
    }

    #[test]
    fn lists_and_reads_files_at_a_commit() {
        use crate::file_tree::FileContent;
        let dir = temp_dir("files-at");
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.email", "t@example.com"],
            &["config", "user.name", "Tester"],
        ] {
            assert!(git_cmd(&dir, args).status().unwrap().success());
        }
        std::fs::create_dir_all(dir.join("src/deep")).unwrap();
        std::fs::write(dir.join("src/deep/a b.txt"), "one\ttwo\nthree\n").unwrap();
        std::fs::write(dir.join("logo.bin"), b"\x89PNG\0\0\x01").unwrap();
        assert!(git_cmd(&dir, &["add", "."]).status().unwrap().success());
        assert!(
            git_cmd(&dir, &["commit", "-qm", "Files"])
                .status()
                .unwrap()
                .success()
        );
        // A later edit must not leak into the earlier commit's view.
        std::fs::write(dir.join("src/deep/a b.txt"), "changed\n").unwrap();
        let repo = Repo {
            path: dir.to_path_buf(),
            kind: VcsKind::Git,
        };
        let mut files = load_commit_files(&repo, "HEAD").unwrap();
        files.sort();
        assert_eq!(files, ["logo.bin", "src/deep/a b.txt"]);
        assert_eq!(
            load_file_at(&repo, "HEAD", "src/deep/a b.txt").unwrap(),
            FileContent::Text(vec!["one    two".to_string(), "three".to_string()])
        );
        assert_eq!(
            load_file_at(&repo, "HEAD", "logo.bin").unwrap(),
            FileContent::Binary
        );
        assert!(load_file_at(&repo, "HEAD", "missing.txt").is_err());
    }

    #[test]
    fn jj_lists_and_reads_files_at_a_commit() {
        use crate::file_tree::FileContent;
        if std::process::Command::new("jj")
            .arg("--version")
            .output()
            .map(|o| !o.status.success())
            .unwrap_or(true)
        {
            return;
        }
        let dir = temp_dir("jj-files-at");
        let jj = |args: &[&str]| {
            let out = jj_cmd(&dir, args).output().expect("run jj");
            assert!(
                out.status.success(),
                "jj {args:?} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        jj(&["git", "init", "--colocate"]);
        std::fs::write(dir.join("quote\"d.txt"), "hi\n").unwrap();
        jj(&["file", "list"]);
        let repo = Repo {
            path: dir.to_path_buf(),
            kind: VcsKind::Jj,
        };
        assert_eq!(load_commit_files(&repo, "@").unwrap(), ["quote\"d.txt"]);
        assert_eq!(
            load_file_at(&repo, "@", "quote\"d.txt").unwrap(),
            FileContent::Text(vec!["hi".to_string()])
        );
    }

    #[test]
    fn jj_file_actions_use_exact_paths_and_restore_renames() {
        if std::process::Command::new("jj")
            .arg("--version")
            .output()
            .map(|o| !o.status.success())
            .unwrap_or(true)
        {
            return;
        }
        let dir = temp_dir("jj-exact-paths");
        let jj = |args: &[&str]| {
            let out = jj_cmd(&dir, args).output().expect("run jj");
            assert!(
                out.status.success(),
                "jj {args:?} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        jj(&["git", "init", "--colocate"]);
        for name in ["[id].tsx", "i.tsx", "a (b).txt", "old.txt"] {
            std::fs::write(dir.join(name), "base\n").unwrap();
        }
        jj(&["new"]);
        for name in ["[id].tsx", "i.tsx", "a (b).txt"] {
            std::fs::write(dir.join(name), "changed\n").unwrap();
        }
        std::fs::rename(dir.join("old.txt"), dir.join("new.txt")).unwrap();
        let repo = Repo {
            path: dir.to_path_buf(),
            kind: VcsKind::Jj,
        };
        let snap = load(&repo).unwrap();
        let file = |path: &str| snap.files.iter().find(|f| f.path == path).unwrap().clone();
        let diff = diff_text(load_working_file_diff(&repo, &file("a (b).txt")).unwrap());
        assert!(diff.contains("+changed"), "{diff}");
        assert_eq!(
            file_history(&repo, "[id].tsx").unwrap().len(),
            2,
            "both the base and the change touch [id].tsx"
        );

        run_op(
            &repo,
            &Op::Jj(JjOp::RestoreFiles(vec!["[id].tsx".to_string()])),
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("[id].tsx")).unwrap(),
            "base\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("i.tsx")).unwrap(),
            "changed\n"
        );

        let renamed = file("new.txt");
        assert_eq!(renamed.orig_path.as_deref(), Some("old.txt"));
        run_op(
            &repo,
            &Op::Jj(JjOp::RestoreFiles(vec![
                "new.txt".to_string(),
                "old.txt".to_string(),
            ])),
        )
        .unwrap();
        assert!(dir.join("old.txt").exists() && !dir.join("new.txt").exists());
    }

    #[test]
    fn jj_backend_roundtrip() {
        if std::process::Command::new("jj")
            .arg("--version")
            .output()
            .map(|o| !o.status.success())
            .unwrap_or(true)
        {
            // jj is not installed; skip the test rather than failing.
            return;
        }
        let dir = temp_dir("jj");
        let repo = Repo {
            path: dir.to_path_buf(),
            kind: VcsKind::Jj,
        };
        let jj = |args: &[&str]| {
            let out = jj_cmd(&dir, args).output().expect("run jj");
            assert!(
                out.status.success(),
                "jj {args:?} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        jj(&["git", "init", "--colocate"]);
        jj(&["config", "set", "--repo", "user.name", "Tester"]);
        jj(&[
            "config",
            "set",
            "--repo",
            "user.email",
            "tester@example.com",
        ]);
        std::fs::write(dir.join("a.txt"), "alpha\n").unwrap();
        jj(&["describe", "-m", "Initial change"]);
        jj(&["new", "-m", "Work in progress"]);
        std::fs::write(dir.join("a.txt"), "alpha\nbeta\n").unwrap();
        std::fs::write(dir.join("extra.txt"), "extra\n").unwrap();

        let snap = load(&repo).unwrap();
        assert!(snap.commits.len() >= 2);
        let wc = snap
            .commits
            .iter()
            .find(|c| c.is_working_copy)
            .expect("working copy commit");
        assert!(wc.change_id.is_some());
        assert_eq!(wc.summary, "Work in progress");
        assert_eq!(snap.files.len(), 2);
        let file = snap.files.iter().find(|f| f.path == "a.txt").unwrap();
        let diff = diff_text(load_working_file_diff(&repo, file).unwrap());
        assert!(diff.contains("+beta"));

        run_op(&repo, &Op::Jj(JjOp::Commit("Finish work".to_string()))).unwrap();
        let snap = load(&repo).unwrap();
        let finished = snap
            .commits
            .iter()
            .find(|c| c.summary == "Finish work")
            .expect("committed change");
        let patch = load_commit_diff(&repo, finished).unwrap();
        assert!(patch.contains("+beta"));
        assert!(snap.files.is_empty(), "new working copy should be clean");

        // Undo restores the previous state.
        run_op(&repo, &Op::Jj(JjOp::Undo)).unwrap();
        let snap = load(&repo).unwrap();
        let wc = snap.commits.iter().find(|c| c.is_working_copy).unwrap();
        assert_eq!(wc.summary, "Work in progress");
    }

    #[test]
    fn git_extended_operations_roundtrip() {
        let dir = temp_dir("git-extended");
        let repo = Repo {
            path: dir.to_path_buf(),
            kind: VcsKind::Git,
        };
        let git = |args: &[&str]| {
            let out = git_cmd(&dir, args).output().expect("run git");
            assert!(
                out.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "user.email", "tester@example.com"]);
        git(&["config", "user.name", "Tester"]);
        std::fs::write(dir.join("notes.txt"), "base\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "Base commit"]);
        std::fs::write(dir.join("notes.txt"), "base\nmore\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "Add more"]);

        let snap = load(&repo).unwrap();
        let second = snap.commits[0].clone();
        let base = snap.commits[1].clone();

        run_op(
            &repo,
            &Op::Shared(SharedOp::CreateTag {
                name: "v1".to_string(),
                rev: base.id.clone(),
            }),
        )
        .unwrap();
        run_op(
            &repo,
            &Op::Shared(SharedOp::BranchAt {
                name: "feature".to_string(),
                rev: base.id.clone(),
            }),
        )
        .unwrap();
        run_op(
            &repo,
            &Op::Shared(SharedOp::AddRemote {
                name: "origin".to_string(),
                url: "https://example.com/repo.git".to_string(),
            }),
        )
        .unwrap();

        let snap = load(&repo).unwrap();
        assert!(snap.tags.contains(&"v1".to_string()));
        assert!(
            snap.branches
                .iter()
                .any(|b| b.name == "feature" && !b.is_current)
        );
        assert_eq!(snap.remotes.len(), 1);
        assert_eq!(snap.remotes[0].name, "origin");
        assert_eq!(snap.remotes[0].fetch_url, "https://example.com/repo.git");

        // Revert then reset hard back.
        run_op(&repo, &Op::Git(GitOp::Revert(second.id.clone()))).unwrap();
        let snap = load(&repo).unwrap();
        assert!(snap.commits[0].summary.starts_with("Revert"));
        assert_eq!(snap.commits.len(), 3);
        run_op(
            &repo,
            &Op::Git(GitOp::Reset {
                rev: second.id.clone(),
                mode: ResetMode::Hard,
            }),
        )
        .unwrap();
        let snap = load(&repo).unwrap();
        assert_eq!(snap.commits.len(), 2);
        assert_eq!(snap.commits[0].id, second.id);

        // Detached checkout and back to main.
        run_op(
            &repo,
            &Op::Shared(SharedOp::CheckoutDetached(base.id.clone())),
        )
        .unwrap();
        let snap = load(&repo).unwrap();
        assert!(snap.head_label.starts_with("detached"));
        assert_eq!(snap.head_id.as_deref(), Some(base.id.as_str()));
        run_op(
            &repo,
            &Op::Shared(SharedOp::CheckoutBranch("main".to_string())),
        )
        .unwrap();

        // Stash push/apply/clear.
        std::fs::write(dir.join("notes.txt"), "base\nmore\nstashed\n").unwrap();
        run_op(&repo, &Op::Git(GitOp::StashPush("wip".to_string()))).unwrap();
        let snap = load(&repo).unwrap();
        assert_eq!(snap.stashes.len(), 1);
        assert!(snap.files.is_empty());
        let stash_id = load(&repo).unwrap().stashes[0].commit.clone();
        run_op(
            &repo,
            &Op::Git(GitOp::StashApply {
                index: 0,
                id: Some(stash_id),
            }),
        )
        .unwrap();
        let snap = load(&repo).unwrap();
        assert!(
            snap.files
                .iter()
                .any(|f| f.path == "notes.txt" && f.unstaged)
        );
        assert_eq!(snap.stashes.len(), 1, "apply keeps the stash");
        run_op(&repo, &Op::Git(GitOp::StashClear)).unwrap();
        let snap = load(&repo).unwrap();
        assert!(snap.stashes.is_empty());

        // Create a commit on feature, then cherry-pick it onto main.
        run_op(
            &repo,
            &Op::Git(GitOp::DiscardFile {
                path: "notes.txt".to_string(),
                orig_path: None,
                untracked: false,
            }),
        )
        .unwrap();
        run_op(
            &repo,
            &Op::Shared(SharedOp::CheckoutBranch("feature".to_string())),
        )
        .unwrap();
        std::fs::write(dir.join("feature.txt"), "feature\n").unwrap();
        run_op(&repo, &Op::Git(GitOp::StageAll)).unwrap();
        run_op(
            &repo,
            &Op::Git(GitOp::Commit {
                message: "Feature commit".to_string(),
                amend: false,
            }),
        )
        .unwrap();
        let feature_commit = load(&repo).unwrap().commits[0].clone();
        run_op(
            &repo,
            &Op::Shared(SharedOp::CheckoutBranch("main".to_string())),
        )
        .unwrap();
        run_op(
            &repo,
            &Op::Git(GitOp::CherryPick(feature_commit.id.clone())),
        )
        .unwrap();
        let snap = load(&repo).unwrap();
        assert_eq!(snap.commits[0].summary, "Feature commit");

        // Blame and file history work against the real repository.
        let blame_lines = blame(&repo, "notes.txt").unwrap();
        assert_eq!(blame_lines.len(), 2);
        assert_eq!(blame_lines[0].content, "base");
        let history = file_history(&repo, "notes.txt").unwrap();
        assert!(!history.is_empty());

        run_op(&repo, &Op::Shared(SharedOp::DeleteTag("v1".to_string()))).unwrap();
        run_op(
            &repo,
            &Op::Shared(SharedOp::RemoveRemote("origin".to_string())),
        )
        .unwrap();
        run_op(&repo, &Op::Git(GitOp::DeleteBranch("feature".to_string()))).unwrap();
        let snap = load(&repo).unwrap();
        assert!(snap.tags.is_empty());
        assert!(snap.remotes.is_empty());
        assert!(!snap.branches.iter().any(|b| b.name == "feature"));
    }

    #[test]
    fn init_clone_and_jj_extended_operations() {
        if std::process::Command::new("jj")
            .arg("--version")
            .output()
            .map(|o| !o.status.success())
            .unwrap_or(true)
        {
            return;
        }
        // init_repo creates Git and jj repositories that detect properly.
        let git_dir = temp_dir("init-git");
        let git_repo = init_repo(VcsKind::Git, &git_dir).unwrap();
        assert_eq!(git_repo.kind, VcsKind::Git);
        assert!(git_dir.join(".git").exists());
        let git_out = git_cmd(&git_dir, &["config", "user.email", "t@example.com"])
            .output()
            .unwrap();
        assert!(git_out.status.success());

        // Clone the local Git repository.
        let clone_dir = temp_dir("clone-git");
        std::fs::remove_dir_all(&*clone_dir).unwrap();
        clone_repo(&git_dir.display().to_string(), &clone_dir, true).unwrap();
        let cloned = detect(&clone_dir).unwrap();
        assert_eq!(cloned.kind, VcsKind::Git);

        let jj_dir = temp_dir("init-jj");
        let jj_repo = init_repo(VcsKind::Jj, &jj_dir).unwrap();
        assert_eq!(jj_repo.kind, VcsKind::Jj);
        assert!(jj_dir.join(".jj").is_dir());
        let jj = |args: &[&str]| {
            let out = jj_cmd(&jj_dir, args).output().expect("run jj");
            assert!(
                out.status.success(),
                "jj {args:?} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        jj(&["config", "set", "--repo", "user.name", "Tester"]);
        jj(&[
            "config",
            "set",
            "--repo",
            "user.email",
            "tester@example.com",
        ]);
        std::fs::write(jj_dir.join("a.txt"), "alpha\n").unwrap();
        jj(&["describe", "-m", "Base"]);
        jj(&["new", "-m", "Feature"]);
        std::fs::write(jj_dir.join("a.txt"), "alpha\nbeta\n").unwrap();

        run_op(
            &jj_repo,
            &Op::Shared(SharedOp::CreateTag {
                name: "v1".to_string(),
                rev: "@".to_string(),
            }),
        )
        .unwrap();
        run_op(
            &jj_repo,
            &Op::Shared(SharedOp::AddRemote {
                name: "origin".to_string(),
                url: "https://example.com/jj.git".to_string(),
            }),
        )
        .unwrap();
        let snap = load(&jj_repo).unwrap();
        assert!(snap.tags.contains(&"v1".to_string()));
        assert_eq!(snap.remotes.len(), 1);

        let before = snap.commits.len();
        let parent = snap.commits[1].id.clone();
        run_op(&jj_repo, &Op::Jj(JjOp::Duplicate(parent.clone()))).unwrap();
        let snap = load(&jj_repo).unwrap();
        assert!(snap.commits.len() > before);

        let lines = blame(&jj_repo, "a.txt").unwrap();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].content, "alpha");
        assert_eq!(lines[1].content, "beta");
        let history = file_history(&jj_repo, "a.txt").unwrap();
        assert!(!history.is_empty());

        run_op(&jj_repo, &Op::Jj(JjOp::NewChild("@-".to_string()))).unwrap();
        let snap = load(&jj_repo).unwrap();
        let wc = snap.commits.iter().find(|c| c.is_working_copy).unwrap();
        assert!(wc.summary.is_empty());
        assert_eq!(wc.parents.len(), 1);

        run_op(&jj_repo, &Op::Shared(SharedOp::DeleteTag("v1".to_string()))).unwrap();
        run_op(
            &jj_repo,
            &Op::Shared(SharedOp::RemoveRemote("origin".to_string())),
        )
        .unwrap();
        let snap = load(&jj_repo).unwrap();
        assert!(snap.tags.is_empty());
        assert!(snap.remotes.is_empty());
    }

    #[test]
    fn git_checkout_remote_branch_creates_tracking_branch() {
        let source = temp_dir("remote-source");
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.email", "t@example.com"],
            &["config", "user.name", "Tester"],
        ] {
            assert!(git_cmd(&source, args).status().unwrap().success());
        }
        std::fs::write(source.join("a.txt"), "base\n").unwrap();
        assert!(git_cmd(&source, &["add", "."]).status().unwrap().success());
        assert!(
            git_cmd(&source, &["commit", "-qm", "Base"])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            git_cmd(&source, &["switch", "-c", "feature"])
                .status()
                .unwrap()
                .success()
        );
        std::fs::write(source.join("b.txt"), "feature\n").unwrap();
        assert!(git_cmd(&source, &["add", "."]).status().unwrap().success());
        assert!(
            git_cmd(&source, &["commit", "-qm", "Feature"])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            git_cmd(&source, &["switch", "main"])
                .status()
                .unwrap()
                .success()
        );

        let clone = temp_dir("remote-clone");
        std::fs::remove_dir_all(&*clone).unwrap();
        clone_repo(&source.display().to_string(), &clone, true).unwrap();
        let repo = detect(&clone).unwrap();
        let snap = load(&repo).unwrap();
        assert!(
            snap.branches
                .iter()
                .any(|b| b.name == "origin/feature" && b.is_remote),
            "branches: {:?}",
            snap.branches.iter().map(|b| &b.name).collect::<Vec<_>>()
        );

        // Checking out a remote branch must create a local tracking branch,
        // not silently detach HEAD.
        let checkout_out = run_op(
            &repo,
            &Op::Shared(SharedOp::CheckoutBranch("origin/feature".to_string())),
        )
        .unwrap();
        assert!(
            checkout_out.starts_with("Created local branch `feature` tracking `origin/feature`"),
            "unexpected checkout output: {checkout_out}"
        );
        let snap = load(&repo).unwrap();
        assert_eq!(snap.head_label, "feature");
        assert!(
            snap.branches
                .iter()
                .any(|b| b.name == "feature" && b.is_current && !b.is_remote)
        );

        let again = run_op(
            &repo,
            &Op::Shared(SharedOp::CheckoutBranch("origin/feature".to_string())),
        )
        .unwrap();
        assert!(
            again.starts_with("Checked out local branch `feature` tracking `origin/feature`"),
            "unexpected checkout output: {again}"
        );

        // A non-ref path must fail instead of being checked out as a path.
        std::fs::write(clone.join("a.txt"), "dirty\n").unwrap();
        let err = run_op(
            &repo,
            &Op::Shared(SharedOp::CheckoutBranch("a.txt".to_string())),
        )
        .unwrap_err();
        assert!(!err.is_empty());
        assert_eq!(
            std::fs::read_to_string(clone.join("a.txt")).unwrap(),
            "dirty\n"
        );

        // A local branch with the same short name but a different upstream
        // must not be silently reused for a remote checkout.
        assert!(
            git_cmd(&clone, &["switch", "main"])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            git_cmd(&clone, &["branch", "-D", "feature"])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            git_cmd(&clone, &["branch", "feature", "origin/main"])
                .status()
                .unwrap()
                .success()
        );
        let err = run_op(
            &repo,
            &Op::Shared(SharedOp::CheckoutBranch("origin/feature".to_string())),
        )
        .unwrap_err();
        assert!(err.contains("already exists"), "unexpected error: {err}");
    }

    #[test]
    fn git_staged_rename_unstage_and_discard_handle_both_paths() {
        let dir = temp_dir("rename-ops");
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.email", "t@example.com"],
            &["config", "user.name", "Tester"],
        ] {
            assert!(git_cmd(&dir, args).status().unwrap().success());
        }
        std::fs::write(dir.join("old.txt"), "hello\n").unwrap();
        assert!(git_cmd(&dir, &["add", "."]).status().unwrap().success());
        assert!(
            git_cmd(&dir, &["commit", "-qm", "Base"])
                .status()
                .unwrap()
                .success()
        );
        let repo = Repo {
            path: dir.to_path_buf(),
            kind: VcsKind::Git,
        };

        assert!(
            git_cmd(&dir, &["mv", "old.txt", "new.txt"])
                .status()
                .unwrap()
                .success()
        );
        let snap = load(&repo).unwrap();
        let renamed = snap
            .files
            .iter()
            .find(|f| f.status == FileStatus::Renamed)
            .expect("staged rename");
        assert_eq!(renamed.path, "new.txt");
        assert_eq!(renamed.orig_path.as_deref(), Some("old.txt"));

        // Unstage must include both the new and original path.
        run_op(
            &repo,
            &Op::Git(GitOp::Unstage(vec![
                "new.txt".to_string(),
                "old.txt".to_string(),
            ])),
        )
        .unwrap();
        let snap = load(&repo).unwrap();
        assert!(
            !snap.files.iter().any(|f| f.staged),
            "rename should be fully unstaged: {:?}",
            snap.files
        );
        assert!(
            snap.files
                .iter()
                .any(|f| f.path == "new.txt" && f.status == FileStatus::Untracked)
        );

        // Discarding a staged rename must restore the original file and remove
        // the new path instead of deleting the file entirely.
        let _ = std::fs::remove_file(dir.join("new.txt"));
        run_op(
            &repo,
            &Op::Git(GitOp::Reset {
                rev: "HEAD".to_string(),
                mode: ResetMode::Hard,
            }),
        )
        .unwrap();
        assert!(dir.join("old.txt").exists());
        assert!(
            git_cmd(&dir, &["mv", "old.txt", "new.txt"])
                .status()
                .unwrap()
                .success()
        );
        run_op(
            &repo,
            &Op::Git(GitOp::DiscardFile {
                path: "new.txt".to_string(),
                orig_path: Some("old.txt".to_string()),
                untracked: false,
            }),
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("old.txt")).unwrap(),
            "hello\n"
        );
        assert!(!dir.join("new.txt").exists());
        assert!(load(&repo).unwrap().files.is_empty());
    }

    #[test]
    fn git_stash_identity_and_name_validation() {
        let dir = temp_dir("stash-id");
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.email", "t@example.com"],
            &["config", "user.name", "Tester"],
        ] {
            assert!(git_cmd(&dir, args).status().unwrap().success());
        }
        std::fs::write(dir.join("f.txt"), "base\n").unwrap();
        assert!(git_cmd(&dir, &["add", "."]).status().unwrap().success());
        assert!(
            git_cmd(&dir, &["commit", "-qm", "Base"])
                .status()
                .unwrap()
                .success()
        );
        let repo = Repo {
            path: dir.to_path_buf(),
            kind: VcsKind::Git,
        };

        std::fs::write(dir.join("f.txt"), "one\n").unwrap();
        run_op(&repo, &Op::Git(GitOp::StashPush("one".to_string()))).unwrap();
        let first_stash = load(&repo).unwrap().stashes[0].commit.clone();
        std::fs::write(dir.join("f.txt"), "two\n").unwrap();
        run_op(&repo, &Op::Git(GitOp::StashPush("two".to_string()))).unwrap();
        let snap = load(&repo).unwrap();
        assert_eq!(snap.stashes.len(), 2);
        assert_ne!(snap.stashes[0].commit, first_stash);

        // Applying with a stale stash id must fail rather than pop the wrong one.
        let err = run_op(
            &repo,
            &Op::Git(GitOp::StashApply {
                index: 0,
                id: Some(first_stash.clone()),
            }),
        )
        .unwrap_err();
        assert!(err.contains("changed"), "unexpected error: {err}");
        assert!(run_op(&repo, &Op::Git(GitOp::StashApply { index: 9, id: None })).is_err());

        // Name/rev validation rejects option injection.
        assert!(run_op(&repo, &Op::Git(GitOp::CreateBranch("-f".to_string()))).is_err());
        assert!(
            run_op(
                &repo,
                &Op::Shared(SharedOp::CreateTag {
                    name: "--bad".to_string(),
                    rev: "HEAD".to_string(),
                })
            )
            .is_err()
        );
        assert!(
            run_op(
                &repo,
                &Op::Shared(SharedOp::CheckoutDetached("--all".to_string()))
            )
            .is_err()
        );
        assert!(
            run_op(
                &repo,
                &Op::Shared(SharedOp::AddRemote {
                    name: "-x".to_string(),
                    url: "https://example.com/x.git".to_string(),
                })
            )
            .is_err()
        );

        // Pop with the matching id applies the newest stash and keeps the old one.
        let newest = load(&repo).unwrap().stashes[0].commit.clone();
        run_op(
            &repo,
            &Op::Git(GitOp::StashPop {
                index: 0,
                id: Some(newest),
            }),
        )
        .unwrap();
        let snap = load(&repo).unwrap();
        assert_eq!(snap.stashes.len(), 1);
        assert_eq!(snap.stashes[0].commit, first_stash);
        assert!(snap.files.iter().any(|f| f.path == "f.txt" && f.unstaged));
    }

    #[test]
    fn git_detects_in_progress_merge_and_can_abort_or_continue() {
        let dir = temp_dir("merge-state");
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.email", "t@example.com"],
            &["config", "user.name", "Tester"],
        ] {
            assert!(git_cmd(&dir, args).status().unwrap().success());
        }
        std::fs::write(dir.join("f.txt"), "base\n").unwrap();
        assert!(git_cmd(&dir, &["add", "."]).status().unwrap().success());
        assert!(
            git_cmd(&dir, &["commit", "-qm", "Base"])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            git_cmd(&dir, &["switch", "-c", "feature"])
                .status()
                .unwrap()
                .success()
        );
        std::fs::write(dir.join("f.txt"), "feature\n").unwrap();
        assert!(
            git_cmd(&dir, &["commit", "-qam", "Feature"])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            git_cmd(&dir, &["switch", "main"])
                .status()
                .unwrap()
                .success()
        );
        std::fs::write(dir.join("f.txt"), "main\n").unwrap();
        assert!(
            git_cmd(&dir, &["commit", "-qam", "Main"])
                .status()
                .unwrap()
                .success()
        );
        let repo = Repo {
            path: dir.to_path_buf(),
            kind: VcsKind::Git,
        };

        assert!(run_op(&repo, &Op::Git(GitOp::Merge("feature".to_string()))).is_err());
        let snap = load(&repo).unwrap();
        assert_eq!(snap.in_progress, Some(InProgressKind::Merge));
        assert!(
            snap.status_note
                .unwrap_or_default()
                .contains("Merge in progress")
        );
        assert!(
            snap.files
                .iter()
                .any(|f| f.status == FileStatus::Conflicted)
        );

        run_op(
            &repo,
            &Op::Git(GitOp::AbortOperation(InProgressKind::Merge)),
        )
        .unwrap();
        let snap = load(&repo).unwrap();
        assert_eq!(snap.in_progress, None);
        assert!(snap.files.is_empty());

        // Conflict again; skip is unsupported for merges, then resolve and continue.
        assert!(run_op(&repo, &Op::Git(GitOp::Merge("feature".to_string()))).is_err());
        assert!(run_op(&repo, &Op::Git(GitOp::SkipOperation(InProgressKind::Merge))).is_err());
        std::fs::write(dir.join("f.txt"), "resolved\n").unwrap();
        run_op(&repo, &Op::Git(GitOp::Stage(vec!["f.txt".to_string()]))).unwrap();
        run_op(
            &repo,
            &Op::Git(GitOp::ContinueOperation(InProgressKind::Merge)),
        )
        .unwrap();
        let snap = load(&repo).unwrap();
        assert_eq!(snap.in_progress, None);
        assert_eq!(snap.commits.len(), 4);
        assert!(snap.commits[0].summary.to_lowercase().contains("merge"));

        // A conflicting cherry-pick can be skipped.
        assert!(run_op(&repo, &Op::Git(GitOp::CherryPick("feature".to_string()))).is_err());
        let snap = load(&repo).unwrap();
        assert_eq!(snap.in_progress, Some(InProgressKind::CherryPick));
        run_op(
            &repo,
            &Op::Git(GitOp::SkipOperation(InProgressKind::CherryPick)),
        )
        .unwrap();
        let snap = load(&repo).unwrap();
        assert_eq!(snap.in_progress, None);
        assert_eq!(snap.commits.len(), 4);
    }

    #[test]
    fn jj_remote_bookmarks_checkout_and_single_conflict_note() {
        if jj_cmd(Path::new("."), &["--version"]).output().is_err()
            || jj_cmd(Path::new("."), &["--version"])
                .output()
                .map(|o| !o.status.success())
                .unwrap_or(true)
        {
            return;
        }
        let source = temp_dir("jj-remote-src");
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.email", "t@example.com"],
            &["config", "user.name", "Tester"],
        ] {
            assert!(git_cmd(&source, args).status().unwrap().success());
        }
        std::fs::write(source.join("a.txt"), "base\n").unwrap();
        assert!(git_cmd(&source, &["add", "."]).status().unwrap().success());
        assert!(
            git_cmd(&source, &["commit", "-qm", "Base"])
                .status()
                .unwrap()
                .success()
        );

        let dir = temp_dir("jj-remote");
        let repo = init_repo(VcsKind::Jj, &dir).unwrap();
        for args in [
            &["config", "set", "--repo", "user.name", "Tester"][..],
            &[
                "config",
                "set",
                "--repo",
                "user.email",
                "tester@example.com",
            ],
        ] {
            assert!(jj_cmd(&dir, args).status().unwrap().success());
        }
        run_op(
            &repo,
            &Op::Shared(SharedOp::AddRemote {
                name: "origin".to_string(),
                url: source.display().to_string(),
            }),
        )
        .unwrap();
        run_op(&repo, &Op::Jj(JjOp::GitFetch)).unwrap();
        run_op(
            &repo,
            &Op::Jj(JjOp::BookmarkCreate {
                name: "local-only".to_string(),
                rev: "@".to_string(),
            }),
        )
        .unwrap();
        let snap = load(&repo).unwrap();
        assert!(
            snap.branches.iter().all(|b| !b.name.ends_with("@git")),
            "synthetic @git bookmarks must be filtered: {:?}",
            snap.branches.iter().map(|b| &b.name).collect::<Vec<_>>()
        );
        assert!(
            snap.branches
                .iter()
                .any(|b| b.name == "local-only" && !b.is_remote)
        );
        let remote = snap
            .branches
            .iter()
            .find(|b| b.name == "main@origin" && b.is_remote)
            .unwrap_or_else(|| {
                panic!(
                    "remote bookmark missing: {:?}",
                    snap.branches.iter().map(|b| &b.name).collect::<Vec<_>>()
                )
            });
        let target = remote.target.clone();
        // The log labels the commit with the remote bookmark, not a local one.
        let labelled = snap
            .commits
            .iter()
            .find(|c| c.id.starts_with(&target) || target.starts_with(&c.id))
            .expect("commit of main@origin");
        let labels: Vec<(&str, RefKind)> = labelled
            .refs
            .iter()
            .map(|r| (r.name.as_str(), r.kind))
            .collect();
        assert!(
            labels.contains(&("main@origin", RefKind::RemoteBranch))
                && !labels.iter().any(|(name, _)| *name == "main"),
            "{labels:?}"
        );
        run_op(
            &repo,
            &Op::Shared(SharedOp::CheckoutBranch("main@origin".to_string())),
        )
        .unwrap();
        let snap = load(&repo).unwrap();
        let wc = snap.commits.iter().find(|c| c.is_working_copy).unwrap();
        assert!(wc.parents.iter().any(|p| p.starts_with(&target)));

        // A single conflicted commit (not the working copy) still produces a
        // status note.
        let cdir = temp_dir("jj-single-conflict");
        let crepo = init_repo(VcsKind::Jj, &cdir).unwrap();
        for args in [
            &["config", "set", "--repo", "user.name", "Tester"][..],
            &[
                "config",
                "set",
                "--repo",
                "user.email",
                "tester@example.com",
            ],
        ] {
            assert!(jj_cmd(&cdir, args).status().unwrap().success());
        }
        std::fs::write(cdir.join("a.txt"), "base\n").unwrap();
        assert!(
            jj_cmd(&cdir, &["commit", "-m", "Base"])
                .status()
                .unwrap()
                .success()
        );
        std::fs::write(cdir.join("a.txt"), "left\n").unwrap();
        assert!(
            jj_cmd(&cdir, &["commit", "-m", "Left"])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            jj_cmd(&cdir, &["new", "description(substring:\"Base\")"])
                .status()
                .unwrap()
                .success()
        );
        std::fs::write(cdir.join("a.txt"), "right\n").unwrap();
        assert!(
            jj_cmd(&cdir, &["commit", "-m", "Right"])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            jj_cmd(
                &cdir,
                &[
                    "new",
                    "description(substring:\"Left\")",
                    "description(substring:\"Right\")",
                ]
            )
            .status()
            .unwrap()
            .success()
        );
        let snap = load(&crepo).unwrap();
        assert!(
            snap.status_note
                .unwrap_or_default()
                .contains("Working copy has conflicts")
        );
        assert!(
            jj_cmd(&cdir, &["commit", "-m", "Conflict"])
                .status()
                .unwrap()
                .success()
        );
        // Move to a clean working copy so the conflicted commit is only in
        // history, not the current working-copy commit.
        assert!(
            jj_cmd(&cdir, &["new", "description(substring:\"Base\")"])
                .status()
                .unwrap()
                .success()
        );
        let snap = load(&crepo).unwrap();
        assert_eq!(snap.in_progress, None);
        assert!(
            !snap
                .commits
                .iter()
                .find(|c| c.is_working_copy)
                .unwrap()
                .conflicted
        );
        assert!(
            snap.status_note
                .unwrap_or_default()
                .contains("1 conflicted commit"),
            "commits: {:?}",
            snap.commits
                .iter()
                .map(|c| (c.summary.clone(), c.conflicted))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn command_log_redacts_credentials_in_args_and_output() {
        let dir = temp_dir("log-redact");
        log_command(
            &dir,
            "git",
            &[
                "clone".to_string(),
                "https://alice:secret@example.com/repo.git".to_string(),
            ],
            false,
            "fatal: unable to access 'https://bob:token@example.com/repo.git/'",
        );
        let entries = recent_commands(Some(&dir), 5);
        assert_eq!(entries.len(), 1);
        let line = entries[0].command_line();
        assert!(line.contains("https://***@example.com/repo.git"), "{line}");
        assert!(!line.contains("secret") && !line.contains("alice"));
        assert!(!entries[0].output.contains("token"));
        assert!(!entries[0].output.contains("bob"));
    }

    #[cfg(unix)]
    #[test]
    fn command_runner_closes_stdin_so_prompts_cannot_hang() {
        let dir = temp_dir("stdin-null");
        // `cat` would read from the inherited terminal/stdin indefinitely if
        // stdin were not redirected to /dev/null.
        let out = command_output(
            &dir,
            "sh",
            &["-c".to_string(), "cat; echo done".to_string()],
        )
        .unwrap();
        assert_eq!(out.trim(), "done");
    }

    #[test]
    fn git_untracked_diff_is_capped_and_special_paths_roundtrip() {
        let dir = temp_dir("untracked-cap");
        assert!(
            git_cmd(&dir, &["init", "-q", "-b", "main"])
                .status()
                .unwrap()
                .success()
        );
        let repo = Repo {
            path: dir.to_path_buf(),
            kind: VcsKind::Git,
        };
        let large = dir.join("huge.bin");
        let file = std::fs::File::create(&large).unwrap();
        file.set_len(2 * 1024 * 1024).unwrap();
        let weird = if cfg!(windows) {
            "weird [name] #1.txt"
        } else {
            "weird\"name.txt"
        };
        std::fs::write(dir.join(weird), "hello\n").unwrap();

        let snap = load(&repo).unwrap();
        assert!(snap.files.iter().any(|f| f.path == weird));
        let huge = snap
            .files
            .iter()
            .find(|f| f.path == "huge.bin")
            .expect("huge file");
        let diff = diff_text(load_working_file_diff(&repo, huge).unwrap());
        assert!(diff.contains("too large"), "diff: {diff:.200}");
        assert!(diff.len() < 1024);
        let parsed = crate::diff::parse_diff(&diff);
        assert!(
            parsed
                .iter()
                .all(|line| line.kind != crate::diff::DiffKind::Add),
            "oversized notice must be metadata, not file content: {parsed:#?}"
        );
        assert!(parsed.iter().any(
            |line| line.kind == crate::diff::DiffKind::Meta && line.text.contains("too large")
        ));
        run_op(&repo, &Op::Git(GitOp::Stage(vec![weird.to_string()]))).unwrap();
        assert!(
            load(&repo)
                .unwrap()
                .files
                .iter()
                .any(|f| f.path == weird && f.staged)
        );
    }

    #[test]
    fn classifies_command_locks_and_timeout_policies() {
        let git_args =
            |args: &[&str]| -> Vec<String> { args.iter().map(|a| a.to_string()).collect() };
        let diff = classify_command("git", &git_args(&["--no-pager", "diff", "--", "a.txt"]));
        assert!(diff.read_only && !diff.lock);
        assert_eq!(diff.timeout_env, "KATANA_READ_TIMEOUT_SECS");
        assert_eq!(diff.timeout_default_secs, 120);

        let status = classify_command("git", &git_args(&["status", "--porcelain=v2"]));
        assert!(status.read_only && status.lock);

        let add = classify_command("git", &git_args(&["add", "-A"]));
        assert!(!add.read_only && add.lock);
        assert_eq!(add.timeout_env, "KATANA_WRITE_TIMEOUT_SECS");
        assert_eq!(add.timeout_default_secs, 3600);

        let fetch = classify_command("git", &git_args(&["fetch", "--all"]));
        assert!(!fetch.lock && !fetch.read_only);
        let push = classify_command("git", &git_args(&["push"]));
        assert!(!push.lock && !push.read_only);

        let branch_list = classify_command(
            "git",
            &git_args(&["branch", "-r", "--format=%(refname:short)"]),
        );
        assert!(branch_list.read_only && !branch_list.lock);
        let branch_delete = classify_command("git", &git_args(&["branch", "-D", "--", "x"]));
        assert!(!branch_delete.read_only && branch_delete.lock);

        let jj_read = classify_command(
            "jj",
            &git_args(&["--color=never", "--ignore-working-copy", "log"]),
        );
        assert!(jj_read.read_only && !jj_read.lock);
        let jj_write = classify_command("jj", &git_args(&["--color=never", "new"]));
        assert!(!jj_write.read_only && jj_write.lock);
    }

    #[cfg(unix)]
    #[test]
    fn timeout_kills_process_group_and_returns_promptly() {
        let dir = temp_dir("timeout");
        let policy = CommandPolicy {
            lock: false,
            read_only: false,
            timeout_default_secs: 1,
            timeout_env: "KATANA_UNUSED_TEST_TIMEOUT",
        };
        let start = Instant::now();
        let output = execute_process(
            &dir,
            "sh",
            &[
                "-c".to_string(),
                "echo started; sleep 30 & wait".to_string(),
            ],
            policy,
        )
        .unwrap();
        assert!(output.timed_out);
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("started"),
            "partial stdout was lost: {:?}",
            output.stdout
        );
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "timeout took {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn strips_verbatim_prefix_only_when_equivalent() {
        assert_eq!(
            strip_verbatim_prefix(r"\\?\C:\src\katana").as_deref(),
            Some(r"C:\src\katana")
        );
        assert_eq!(
            strip_verbatim_prefix(r"\\?\UNC\server\share\repo").as_deref(),
            Some(r"\\server\share\repo")
        );
        assert_eq!(strip_verbatim_prefix(r"C:\src"), None);
        assert_eq!(strip_verbatim_prefix(r"\\?\C:\src\con.txt"), None);
        assert_eq!(strip_verbatim_prefix(r"\\?\C:\src\trailing."), None);
        assert_eq!(strip_verbatim_prefix(r"\\?\Volume{1234}\x"), None);
        let long = format!(r"\\?\C:\{}", "a".repeat(300));
        assert_eq!(strip_verbatim_prefix(&long), None);
    }

    #[cfg(unix)]
    #[test]
    fn timeout_kills_group_members_that_ignore_sigterm() {
        let dir = temp_dir("timeout-ignore-term");
        let pidfile = dir.join("helper.pid");
        let policy = CommandPolicy {
            lock: false,
            read_only: false,
            timeout_default_secs: 1,
            timeout_env: "KATANA_UNUSED_TEST_TIMEOUT",
        };
        // The leader exits on SIGTERM; the helper ignores it.
        let script = format!(
            "sh -c 'trap \"\" TERM; echo $$ > {}; exec sleep 30' >/dev/null 2>&1 & sleep 30",
            pidfile.display()
        );
        let output = execute_process(&dir, "sh", &["-c".to_string(), script], policy).unwrap();
        assert!(output.timed_out);
        let pid: i32 = std::fs::read_to_string(&pidfile)
            .expect("helper pid")
            .trim()
            .parse()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut alive = true;
        while Instant::now() < deadline {
            // Treat zombies awaiting reaping by init as dead.
            let state = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok();
            alive = match state {
                Some(stat) => !stat
                    .rsplit_once(") ")
                    .is_some_and(|(_, rest)| rest.starts_with('Z')),
                None => unsafe { libc::kill(pid, 0) == 0 },
            };
            if !alive {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        if alive {
            unsafe {
                libc::kill(pid, libc::SIGKILL);
            }
        }
        assert!(!alive, "helper ignoring SIGTERM survived the timeout kill");
    }

    #[cfg(unix)]
    #[test]
    fn child_process_has_no_controlling_terminal() {
        let dir = temp_dir("no-tty");
        let policy = CommandPolicy {
            lock: false,
            read_only: false,
            timeout_default_secs: 5,
            timeout_env: "KATANA_UNUSED_TEST_TIMEOUT",
        };
        let start = Instant::now();
        let output = execute_process(
            &dir,
            "sh",
            &["-c".to_string(), "echo x > /dev/tty".to_string()],
            policy,
        )
        .unwrap();
        assert!(!output.timed_out, "tty open should fail fast, not hang");
        assert!(!output.ok);
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "tty prompt stalled for {:?}",
            start.elapsed()
        );
        assert!(
            output.stderr.contains("/dev/tty")
                || String::from_utf8_lossy(&output.stdout).contains("/dev/tty"),
            "stderr: {}, stdout: {}",
            output.stderr,
            String::from_utf8_lossy(&output.stdout)
        );
    }

    #[cfg(unix)]
    #[test]
    fn normal_exit_keeps_partial_output_when_pipe_stays_open() {
        let dir = temp_dir("pipe-held");
        let policy = CommandPolicy {
            lock: false,
            read_only: false,
            timeout_default_secs: 10,
            timeout_env: "KATANA_UNUSED_TEST_TIMEOUT",
        };
        let start = Instant::now();
        let output = execute_process(
            &dir,
            "sh",
            &["-c".to_string(), "echo hello; sleep 3 &".to_string()],
            policy,
        )
        .unwrap();
        assert!(output.ok);
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("hello"),
            "partial stdout was lost: {:?}",
            output.stdout
        );
        assert!(start.elapsed() < Duration::from_secs(6));
    }

    #[cfg(unix)]
    #[test]
    fn command_errors_are_redacted() {
        let dir = temp_dir("err-redact");
        let err = command_output(
            &dir,
            "sh",
            &[
                "-c".to_string(),
                "echo 'fatal: https://user:secret@example.com/x.git' >&2; exit 1".to_string(),
            ],
        )
        .unwrap_err();
        assert!(err.contains("https://***@example.com/x.git"), "{err}");
        assert!(!err.contains("secret") && !err.contains("user"));
    }
}
