//! Per-repository view state, background operations and events.
use std::collections::{HashMap, HashSet};

use crate::context_menu::{MenuAction, MenuContext, MenuEntry};
use crate::diff::DiffFile;
use crate::diff::{self, DiffLine, GraphRow};
use crate::file_tree::{FileContent, FileTree, TreeRow};
use crate::settings::{DetailPosition, DetailTab, Settings};
use crate::sidebar_tree::{self, SidebarInput, SidebarItem, SidebarRow};
use crate::ui::{self, Editor};
use crate::vcs::{
    self, ChangedFile, Commit, FileStatus, GitOp, InProgressKind, JjOp, Op, Repo, RepoSnapshot,
    ResetMode, SharedOp, VcsKind,
};
use futures::StreamExt;
use gpui::prelude::*;
use gpui::*;
use std::path::{Path, PathBuf};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    /// All commits (the default view).
    History,
    /// Local (working-copy) changes.
    Changes,
    /// Remote management.
    Remotes,
    /// The selected stash (git) or the operation log (jj).
    Stashes,
    /// Repository Settings (author, signing, remotes, workflow).
    Settings,
}

impl Section {
    pub fn label(self, kind: VcsKind) -> &'static str {
        match (self, kind) {
            (Section::History, VcsKind::Git) => "All Commits",
            (Section::History, VcsKind::Jj) => "Log",
            (Section::Changes, VcsKind::Git) => "Local Changes",
            (Section::Changes, VcsKind::Jj) => "Working Copy",
            (Section::Remotes, _) => "Remotes",
            (Section::Stashes, VcsKind::Jj) => "Operation Log",
            (Section::Stashes, VcsKind::Git) => "Stashes",
            (Section::Settings, _) => "Repository Settings",
        }
    }

    pub fn icon(self, kind: VcsKind) -> ui::Icon {
        match (self, kind) {
            (Section::History, _) => ui::Icon::History,
            (Section::Changes, _) => ui::Icon::Diff,
            (Section::Remotes, _) => ui::Icon::Remote,
            (Section::Stashes, VcsKind::Jj) => ui::Icon::History,
            (Section::Stashes, VcsKind::Git) => ui::Icon::Stash,
            (Section::Settings, _) => ui::Icon::Settings,
        }
    }
}

#[derive(Clone)]
pub struct CommitDetail {
    pub commit_id: String,
    /// The full commit message (summary and body).
    pub message: String,
    /// The body parsed as Markdown.
    pub body_markdown: Rc<Vec<crate::markdown::Block>>,
    pub lines: Rc<Vec<DiffLine>>,
    /// The diff's per-file sections (the Changes tab's file list).
    pub files: Rc<Vec<DiffFile>>,
}

/// The Changes tab's selected file: its slice of the commit diff.
pub(crate) struct ChangeView {
    pub commit_id: String,
    pub index: usize,
    pub lines: Rc<Vec<DiffLine>>,
    pub list: DiffLists,
}

/// The Files tab: the selected commit's tree and the file being viewed.
pub(crate) struct CommitFilesState {
    pub commit_id: String,
    pub tree: Option<Rc<FileTree>>,
    pub error: Option<String>,
    pub expanded: HashSet<String>,
    /// Visible tree rows, recomputed when a folder is toggled.
    pub rows: Rc<Vec<TreeRow>>,
    pub selected: Option<String>,
    pub content: Option<LoadedFile>,
    pub content_loading: bool,
}

pub(crate) struct LoadedFile {
    pub path: String,
    pub content: Rc<FileContent>,
    pub list: ListState,
}

#[derive(Clone)]
pub struct FileDiff {
    /// The diff's bytes as git printed them, for building single-hunk
    /// patches (never re-encoded, so non-UTF-8 text survives).
    pub raw: Rc<Vec<u8>>,
    pub lines: Rc<Vec<DiffLine>>,
    pub list: DiffLists,
}

/// A loaded diff's list states for both layouts, and its side-by-side rows
/// (computed once, so switching layouts is instant).
#[derive(Clone)]
pub struct DiffLists {
    pub unified: ListState,
    pub split_rows: Rc<Vec<diff::SplitRow>>,
    pub split: ListState,
    /// For each unified line / side-by-side row that is a hunk header: the
    /// hunk's index in the file (for per-hunk actions).
    pub unified_hunks: Rc<Vec<Option<usize>>>,
    pub split_hunks: Rc<Vec<Option<usize>>>,
}

/// The layout work behind [`DiffLists`], which can run off the UI thread.
pub(crate) struct DiffLayout {
    split_rows: Vec<diff::SplitRow>,
    unified_hunks: Vec<Option<usize>>,
    split_hunks: Vec<Option<usize>>,
    line_count: usize,
}

impl DiffLists {
    pub fn new(lines: &[DiffLine]) -> Self {
        Self::from_layout(DiffLists::layout(lines))
    }

    pub(crate) fn from_layout(layout: DiffLayout) -> Self {
        Self {
            unified: diff_list_state(layout.line_count),
            split: diff_list_state(layout.split_rows.len()),
            split_rows: Rc::new(layout.split_rows),
            unified_hunks: Rc::new(layout.unified_hunks),
            split_hunks: Rc::new(layout.split_hunks),
        }
    }

    pub(crate) fn layout(lines: &[DiffLine]) -> DiffLayout {
        let split_rows = diff::side_by_side(lines);
        let mut hunk = 0;
        let mut number = |is_hunk: bool| {
            is_hunk.then(|| {
                hunk += 1;
                hunk - 1
            })
        };
        let unified_hunks: Vec<Option<usize>> = lines
            .iter()
            .map(|l| number(l.kind == diff::DiffKind::Hunk))
            .collect();
        hunk = 0;
        let mut number = |is_hunk: bool| {
            is_hunk.then(|| {
                hunk += 1;
                hunk - 1
            })
        };
        let split_hunks: Vec<Option<usize>> = split_rows
            .iter()
            .map(|r| number(matches!(r, diff::SplitRow::Full(l) if l.kind == diff::DiffKind::Hunk)))
            .collect();
        DiffLayout {
            split_rows,
            unified_hunks,
            split_hunks,
            line_count: lines.len(),
        }
    }
}

/// Which list a changed file was picked from (Git's index or working tree).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeSide {
    Staged,
    Unstaged,
}

/// Sidebar keys of the two top entries.
pub(crate) const SIDEBAR_CHANGES: &str = "view:changes";

pub(crate) const SIDEBAR_HISTORY: &str = "view:history";

pub(crate) const SIDEBAR_SETTINGS: &str = "view:settings";

/// An open commit context menu.
pub(crate) struct ContextMenuState {
    pub commit_id: String,
    /// Where the menu was opened, in window coordinates.
    pub position: Point<Pixels>,
    pub entries: Vec<MenuEntry>,
    /// Index of the top-level item whose sub-menu is showing.
    pub open_submenu: Option<usize>,
}

/// Drag payload for the History list / details splitter.
pub(crate) struct DetailSplitDrag;

/// Nothing follows the pointer while resizing; the splitter itself moves.
pub(crate) struct SplitDragGhost;

impl Render for SplitDragGhost {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

/// List state for a wrapped diff of `count` lines, starting at the top.
pub(crate) fn diff_list_state(count: usize) -> ListState {
    ListState::new(count, ListAlignment::Top, px(600.))
}

#[derive(Clone, PartialEq, Eq)]
struct FileDiffFingerprint {
    path: String,
    status: FileStatus,
    staged: bool,
    unstaged: bool,
    orig_path: Option<String>,
    file_mtime_nanos: Option<u128>,
    file_ctime_nanos: Option<i128>,
    file_len: u64,
    file_content_hash: Option<u64>,
    index_mtime_nanos: Option<u128>,
    index_ctime_nanos: Option<i128>,
}

fn metadata_fingerprint(path: &Path) -> (Option<u128>, Option<i128>, u64) {
    match std::fs::metadata(path) {
        Ok(meta) => {
            let mtime = meta
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|duration| duration.as_nanos());
            let ctime = {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    Some((meta.ctime() as i128) * 1_000_000_000 + meta.ctime_nsec() as i128)
                }
                #[cfg(not(unix))]
                {
                    None
                }
            };
            (mtime, ctime, meta.len())
        }
        Err(_) => (None, None, 0),
    }
}

const MAX_CONTENT_HASH_BYTES: u64 = 256 * 1024;

fn content_hash(path: &Path, len: u64) -> Option<u64> {
    if len > MAX_CONTENT_HASH_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    Some(hasher.finish())
}

/// Stat the selected file and the git index and hash small files. This does
/// file I/O, so it must only run on a background thread.
fn compute_file_diff_fingerprint(repo_path: &Path, file: &ChangedFile) -> FileDiffFingerprint {
    let full_path = repo_path.join(&file.path);
    let (file_mtime_nanos, file_ctime_nanos, file_len) = metadata_fingerprint(&full_path);
    let file_content_hash = if full_path.is_file() {
        content_hash(&full_path, file_len)
    } else {
        None
    };
    let (index_mtime_nanos, index_ctime_nanos) = git_index_path(repo_path)
        .map(|path| {
            let (mtime, ctime, _) = metadata_fingerprint(&path);
            (mtime, ctime)
        })
        .unwrap_or((None, None));
    FileDiffFingerprint {
        path: file.path.clone(),
        status: file.status,
        staged: file.staged,
        unstaged: file.unstaged,
        orig_path: file.orig_path.clone(),
        file_mtime_nanos,
        file_ctime_nanos,
        file_len,
        file_content_hash,
        index_mtime_nanos,
        index_ctime_nanos,
    }
}

fn git_index_path(repo_path: &Path) -> Option<PathBuf> {
    let dot_git = repo_path.join(".git");
    if dot_git.is_dir() {
        return Some(dot_git.join("index"));
    }
    if dot_git.is_file() {
        let text = std::fs::read_to_string(&dot_git).ok()?;
        let rest = text.trim().strip_prefix("gitdir:")?.trim();
        let gitdir = PathBuf::from(rest);
        let gitdir = if gitdir.is_absolute() {
            gitdir
        } else {
            repo_path.join(gitdir)
        };
        return Some(gitdir.join("index"));
    }
    None
}

#[derive(Clone)]
pub enum ConfirmKind {
    DiscardFile {
        tab: Entity<RepoView>,
        path: String,
        orig_path: Option<String>,
        untracked: bool,
    },
    RestoreJjFile {
        tab: Entity<RepoView>,
        path: String,
        orig_path: Option<String>,
    },
    DiscardHunk {
        tab: Entity<RepoView>,
        patch: Vec<u8>,
    },
    DeleteBranch {
        tab: Entity<RepoView>,
        name: String,
    },
    DeleteBookmark {
        tab: Entity<RepoView>,
        name: String,
    },
    AbandonCommit {
        tab: Entity<RepoView>,
        id: String,
    },
    DropStash {
        tab: Entity<RepoView>,
        index: usize,
        id: Option<String>,
    },
    DeleteTag {
        tab: Entity<RepoView>,
        name: String,
    },
    RemoveRemote {
        tab: Entity<RepoView>,
        name: String,
    },
    ClearStashes {
        tab: Entity<RepoView>,
    },
    Reset {
        tab: Entity<RepoView>,
        rev: String,
        mode: ResetMode,
    },
    Rebase {
        tab: Entity<RepoView>,
        rev: String,
    },
    AbortOperation {
        tab: Entity<RepoView>,
    },
    /// Retry a rejected push with a lease.
    ForcePush {
        tab: Entity<RepoView>,
        offer: ForcePushOffer,
    },
    DeleteRemoteBranch {
        tab: Entity<RepoView>,
        remote: String,
        branch: String,
    },
    /// Unstage a submodule and check out its recorded commit.
    ResetSubmodule {
        tab: Entity<RepoView>,
        path: String,
    },
    JjOpRestore {
        tab: Entity<RepoView>,
        id: String,
    },
    JjOpRevert {
        tab: Entity<RepoView>,
        id: String,
    },
    /// Close the repository's tab (Repository Settings).
    CloseRepo {
        tab: Entity<RepoView>,
    },
    Quit,
}

#[derive(Clone)]
pub struct ConfirmDialog {
    pub title: String,
    pub message: String,
    pub confirm_label: String,
    pub kind: ConfirmKind,
}

#[derive(Clone)]
pub enum PromptKind {
    NewBranch {
        tab: Entity<RepoView>,
    },
    NewBookmark {
        tab: Entity<RepoView>,
        rev: String,
    },
    StashPush {
        tab: Entity<RepoView>,
    },
    BranchAt {
        tab: Entity<RepoView>,
        rev: String,
    },
    NewTag {
        tab: Entity<RepoView>,
        rev: String,
    },
    SavePatch {
        tab: Entity<RepoView>,
        rev: String,
    },
    PushUpstream {
        tab: Entity<RepoView>,
        branch: String,
    },
    Compare {
        tab: Entity<RepoView>,
    },
    RenameBranch {
        tab: Entity<RepoView>,
        old: String,
    },
    SetUpstream {
        tab: Entity<RepoView>,
        branch: String,
    },
    SquashInto {
        tab: Entity<RepoView>,
        rev: String,
    },
    PushBookmark {
        tab: Entity<RepoView>,
        /// The resolved push remote (None when ambiguous).
        remote: Option<String>,
    },
    MoveBookmark {
        tab: Entity<RepoView>,
        /// The change id to point at.
        rev: String,
    },
    RenameBookmark {
        tab: Entity<RepoView>,
        old: String,
    },
    JjRebase {
        tab: Entity<RepoView>,
        mode: crate::vcs::JjRebaseMode,
        rev: String,
    },
    Init {
        vcs: VcsKind,
    },
}

#[derive(Clone)]
pub struct PromptDialog {
    pub title: String,
    pub description: String,
    pub confirm_label: String,
    pub input: Entity<Editor>,
    pub kind: PromptKind,
}

pub enum RepoEvent {
    Toast {
        message: String,
        is_error: bool,
    },
    Confirm(ConfirmDialog),
    Prompt(PromptDialog),
    /// Open the Add Remote dialog for this tab.
    AddRemote(Entity<RepoView>),
    /// Open the interactive rebase dialog, with `preset` (a commit and what
    /// to do with it) already chosen.
    InteractiveRebase {
        tab: Entity<RepoView>,
        plan: vcs::RebasePlan,
        preset: Option<(String, vcs::RebaseAction)>,
    },
    /// Open the Push... dialog.
    PushOptions {
        tab: Entity<RepoView>,
        branch: String,
        target: String,
        set_upstream: bool,
        /// (target, its remote-tracking commit) when the dialog opened.
        lease: Option<(String, String)>,
    },
    /// Open the Pull... dialog.
    PullOptions {
        tab: Entity<RepoView>,
        /// The checked-out branch the pull goes into.
        into: String,
        remotes: Vec<String>,
        /// Remote-tracking branches, as `remote/branch`.
        branches: Vec<String>,
        upstream: Option<String>,
        /// What a plain pull does here (`pull.rebase`).
        rebase: bool,
    },
    /// Open the dialog choosing files of a jj change to split or squash.
    ChooseFiles {
        tab: Entity<RepoView>,
        rev: String,
        files: Vec<crate::vcs::jj::ChangedEntry>,
    },
    /// Open (or switch to) the repository at this path in a tab.
    OpenRepository(std::path::PathBuf),
    /// Open the description editor of a jj change.
    Describe {
        tab: Entity<RepoView>,
        /// What to describe (the change id).
        rev: String,
        /// The commit id, to find it again.
        commit: String,
        /// Short change id for the title.
        label: String,
        /// The description as loaded (saving it unchanged does nothing).
        original: String,
        /// The text to show.
        message: String,
    },
}

impl EventEmitter<RepoEvent> for RepoView {}

pub struct RepoView {
    pub(crate) repo: Repo,
    pub(crate) snapshot: RepoSnapshot,
    pub(crate) loaded: bool,
    stats_request: u64,
    stats_requested: bool,
    pub(crate) stats_loading: bool,
    pub(crate) loading: bool,
    /// The current load was asked for (initial load, Refresh): show it.
    /// Automatic refreshes (file watcher, timer) stay quiet.
    pub(crate) loading_visible: bool,
    /// Completed repository loads (tests use it to see refreshes).
    pub(crate) refresh_count: u64,
    /// The file watcher, once running (see `start_watching`).
    watcher: Option<crate::watcher::RepoWatcher>,
    /// Changes saw while Katana itself was busy; refresh once it is done.
    pending_changes: Vec<crate::watcher::Change>,
    /// Repository-state changes until then are Katana's own doing.
    /// The repository state (`watcher::state_fingerprint`) as of the last
    /// load: metadata events that leave it unchanged are Katana's own.
    state_seen: Option<u64>,
    pub(crate) error: Option<String>,
    pub(crate) section: Section,
    pub(crate) selected_commit: Option<String>,
    pub(crate) commit_detail: Option<CommitDetail>,
    pub(crate) detail_loading: bool,
    pub(crate) detail_request: u64,
    /// Numbers whole-history searches, so a superseded one is ignored.
    search_request: u64,
    /// Numbers comparisons, so a superseded one is ignored.
    compare_request: u64,
    pub(crate) selected_file: Option<String>,
    /// Which of the selected file's changes are shown (Git: staged or not).
    pub(crate) selected_side: ChangeSide,
    pub(crate) file_diff: Option<FileDiff>,
    pub(crate) file_diff_loading: bool,
    /// A background fingerprint check of the selected file is in flight.
    pub(crate) file_diff_checking: bool,
    pub(crate) file_diff_request: u64,
    file_diff_fingerprint: Option<FileDiffFingerprint>,
    pub(crate) selected_stash: usize,
    pub(crate) filter: Entity<Editor>,
    /// The composer: a one-line summary and the description (body).
    pub(crate) commit_summary: Entity<Editor>,
    pub(crate) commit_message: Entity<Editor>,
    pub(crate) amend: bool,
    pub(crate) graph: Vec<GraphRow>,
    pub(crate) visible_commits: Rc<Vec<Commit>>,
    pub(crate) visible_graph: Rc<Vec<GraphRow>>,
    pub(crate) commit_scroll: UniformListScrollHandle,
    pub(crate) files_scroll: UniformListScrollHandle,
    pub(crate) load_request: u64,
    pub(crate) operation: Option<String>,
    pub(crate) focus_handle: FocusHandle,
    pub(crate) context_menu: Option<ContextMenuState>,
    pub(crate) change_view: Option<ChangeView>,
    pub(crate) commit_files: Option<CommitFilesState>,
    files_request: u64,
    content_request: u64,
    /// Sidebar tree: its filter, open nodes (set on the first snapshot) and
    /// the selected row's key.
    pub(crate) sidebar_filter: Entity<Editor>,
    pub(crate) sidebar_expanded: Option<HashSet<String>>,
    /// The last built sidebar rows and the filter text they were built for;
    /// cleared when the snapshot or the open nodes change.
    sidebar_cache: std::cell::RefCell<Option<(String, Rc<Vec<SidebarRow>>)>>,
    pub(crate) sidebar_selected: Option<String>,
    /// The stash shown in the Stashes view.
    pub(crate) stash_detail: Option<StashDetail>,
    pub(crate) stash_change: Option<ChangeView>,
    pub(crate) stash_loading: bool,
    stash_request: u64,
    /// The Repository Settings form, while it is (or was last) open.
    pub(crate) settings_page: Option<crate::repo_settings::SettingsPage>,
    /// Remote connection tests by remote name.
    pub(crate) remote_tests: HashMap<String, crate::repo_settings::RemoteTest>,
    /// A background (automatic) fetch is running.
    pub(crate) background_fetch: bool,
    /// The selected conflicted file's conflicts.
    pub(crate) conflict: Option<crate::conflict_view::ConflictEditor>,
    pub(crate) conflict_request: u64,
    /// The interactive rebase dialog's commits are loading.
    pub(crate) rebase_loading: bool,
    /// A search of the whole history (Enter in the filter box).
    pub(crate) search: Option<HistorySearch>,
    /// A comparison of two revisions, shown in place of the history.
    pub(crate) compare: Option<CompareState>,
    /// Background lookups an action waits on before it starts (push
    /// destination, lease, force offer); the script's `wait` counts them.
    pub(crate) pending_lookups: usize,
    /// jj: the push remote is being resolved before a push.
    pub(crate) resolving_push: bool,
    /// The latest Describe request (an older load that finishes late is
    /// dropped).
    describe_request: u64,
    pub(crate) last_auto_fetch: std::time::Instant,
    pub(crate) auto_fetch_failed: bool,
    _subscriptions: Vec<Subscription>,
}

/// A search over the whole history, and its results.
pub(crate) struct HistorySearch {
    /// The filter text searched for.
    pub text: String,
    pub loading: bool,
    pub results: Option<Rc<Vec<Commit>>>,
    pub error: Option<String>,
    request: u64,
    graph: Rc<Vec<GraphRow>>,
}

/// The id of the comparison's first row, which shows all its changes.
/// (Not a valid git or jj revision, so it cannot be mistaken for one.)
pub(crate) const COMPARE_ROW: &str = "(all changes)";

/// Two revisions being compared.
pub(crate) struct CompareState {
    pub spec: vcs::CompareSpec,
    /// How the revisions are shown (`main...feature`).
    pub label: String,
    pub loading: bool,
    pub error: Option<String>,
    pub result: Option<CompareResult>,
    request: u64,
    /// What was selected before, to go back to.
    previous_selection: Option<String>,
    /// Not loaded yet: select All Changes when it is.
    fresh: bool,
}

pub(crate) struct CompareResult {
    pub base_id: String,
    pub target_id: String,
    pub from_id: String,
    /// The All Changes row, then the commits.
    pub rows: Rc<Vec<Commit>>,
    graph: Rc<Vec<GraphRow>>,
    pub lines: Rc<Vec<DiffLine>>,
    pub files: Rc<Vec<DiffFile>>,
    /// Lines added and removed.
    pub added: usize,
    pub removed: usize,
}

impl CompareResult {
    pub fn commit_count(&self) -> usize {
        self.rows.len() - 1
    }
}

/// The diff saved in a stash, split into files like a commit's.
pub(crate) struct StashDetail {
    pub commit: String,
    pub lines: Rc<Vec<DiffLine>>,
    pub files: Rc<Vec<DiffFile>>,
}

impl RepoView {
    pub fn new(repo: Repo, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| Editor::new("Filter commits…", false, cx));
        let commit_summary = cx.new(|cx| Editor::new("Summary", false, cx));
        let commit_message = cx.new(|cx| Editor::new("Description", true, cx));
        let sidebar_filter = cx.new(|cx| Editor::new("Filter", false, cx));
        let focus_handle = cx.focus_handle();

        let mut subscriptions = Vec::new();
        subscriptions.push(cx.observe(&filter, |this, _, cx| {
            // Editing the text after a search goes back to live filtering.
            if this
                .search
                .as_ref()
                .is_some_and(|s| s.text != this.filter.read(cx).text().trim())
            {
                this.search = None;
            }
            this.recompute_filter(cx);
            cx.notify();
        }));
        subscriptions.push(cx.observe(&commit_message, |_, _, cx| {
            cx.notify();
        }));
        subscriptions.push(cx.observe(&commit_summary, |_, _, cx| {
            cx.notify();
        }));
        subscriptions.push(cx.observe(&sidebar_filter, |_, _, cx| {
            cx.notify();
        }));

        let snapshot = RepoSnapshot::default();

        Self {
            repo,
            snapshot,
            loaded: false,
            stats_request: 0,
            stats_requested: false,
            stats_loading: false,
            loading: false,
            loading_visible: false,
            refresh_count: 0,
            watcher: None,
            pending_changes: Vec::new(),
            state_seen: None,
            error: None,
            section: Section::History,
            selected_commit: None,
            commit_detail: None,
            detail_loading: false,
            detail_request: 0,
            search_request: 0,
            compare_request: 0,
            selected_file: None,
            selected_side: ChangeSide::Unstaged,
            file_diff: None,
            file_diff_loading: false,
            file_diff_checking: false,
            file_diff_request: 0,
            file_diff_fingerprint: None,
            selected_stash: 0,
            filter,
            commit_summary,
            commit_message,
            amend: false,
            graph: Vec::new(),
            visible_commits: Rc::new(Vec::new()),
            visible_graph: Rc::new(Vec::new()),
            commit_scroll: UniformListScrollHandle::new(),
            files_scroll: UniformListScrollHandle::new(),
            load_request: 0,
            operation: None,
            focus_handle,
            context_menu: None,
            change_view: None,
            commit_files: None,
            files_request: 0,
            content_request: 0,
            sidebar_filter,
            sidebar_expanded: None,
            sidebar_cache: std::cell::RefCell::new(None),
            sidebar_selected: Some(SIDEBAR_HISTORY.to_string()),
            stash_detail: None,
            stash_change: None,
            stash_loading: false,
            stash_request: 0,
            settings_page: None,
            remote_tests: HashMap::new(),
            background_fetch: false,
            resolving_push: false,
            describe_request: 0,
            pending_lookups: 0,
            search: None,
            compare: None,
            rebase_loading: false,
            conflict: None,
            conflict_request: 0,
            last_auto_fetch: std::time::Instant::now(),
            auto_fetch_failed: false,
            _subscriptions: subscriptions,
        }
    }

    pub fn repo_name(&self) -> String {
        self.repo
            .path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| self.repo.path.display().to_string())
    }

    pub fn is_busy(&self) -> bool {
        self.loading || self.operation.is_some()
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus_handle.clone()
    }

    pub fn set_section(&mut self, section: Section, cx: &mut Context<Self>) {
        self.section = section;
        self.load_change_stats(cx);
        // Keep the sidebar highlight on the entry for what is shown.
        self.sidebar_selected = match (section, self.repo.kind) {
            (Section::History, _) => Some(SIDEBAR_HISTORY.to_string()),
            (Section::Changes, _) => Some(SIDEBAR_CHANGES.to_string()),
            (Section::Stashes, VcsKind::Jj) => Some("ops".to_string()),
            (Section::Stashes, VcsKind::Git) => Some(format!("stash:{}", self.selected_stash)),
            (Section::Remotes, _) => None,
            (Section::Settings, _) => Some(SIDEBAR_SETTINGS.to_string()),
        };
        if section == Section::Settings {
            self.open_settings_page(cx);
        }
        if section == Section::Stashes && self.repo.kind == VcsKind::Git {
            self.load_stash_detail(cx);
        }
        cx.notify();
    }

    // ------------------------------------------------------------------
    // Loading / refreshing
    // ------------------------------------------------------------------
    // Only Changes renders line counts. Each snapshot invalidates any
    // outstanding counts, even if the same paths are still modified.
    fn load_change_stats(&mut self, cx: &mut Context<Self>) {
        if self.section != Section::Changes
            || self.repo.kind != VcsKind::Git
            || !self.loaded
            || self.stats_requested
        {
            return;
        }
        self.stats_requested = true;
        let staged = self.snapshot.files.iter().any(|f| f.staged);
        let unstaged = self
            .snapshot
            .files
            .iter()
            .any(|f| f.unstaged && f.status != FileStatus::Untracked);
        if !staged && !unstaged {
            return;
        }
        let request = self.stats_request;
        let path = self.repo.path.clone();
        self.stats_loading = true;
        cx.spawn(async move |this, cx| {
            let (index, worktree) = cx
                .background_spawn(async move {
                    (
                        staged.then(|| vcs::git::diff_numstat(&path, true)),
                        unstaged.then(|| vcs::git::diff_numstat(&path, false)),
                    )
                })
                .await;
            this.update(cx, |this, cx| {
                if request == this.stats_request {
                    this.stats_loading = false;
                    this.snapshot.staged_stats = index.unwrap_or_default();
                    this.snapshot.unstaged_stats = worktree.unwrap_or_default();
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.refresh_with_reload(true, cx);
    }

    /// Auto-refresh tick: skip reloading unchanged commit/file diffs.
    pub fn refresh_auto(&mut self, cx: &mut Context<Self>) {
        self.refresh_with_reload(false, cx);
    }

    /// Whether the file watcher is running for this tab.
    pub(crate) fn watching(&self) -> bool {
        self.watcher.is_some()
    }

    /// Start watching the repository for changes (see `watcher.rs`). The
    /// tree walk to register watches runs in the background; if watching
    /// cannot start (e.g. the inotify watch limit), the tab keeps polling.
    pub fn start_watching(&mut self, cx: &mut Context<Self>) {
        let repo = self.repo.clone();
        cx.spawn(async move |this, cx| {
            let started = cx
                .background_spawn(async move { crate::watcher::watch(repo) })
                .await;
            let mut changes = match started {
                Ok((watcher, changes)) => {
                    let attached = this.update(cx, |this, _| this.watcher = Some(watcher));
                    if attached.is_err() {
                        return;
                    }
                    changes
                }
                Err(err) => {
                    eprintln!("katana: not watching for file changes ({err}); polling instead");
                    return;
                }
            };
            // Batch events: a save or checkout touches many files at once.
            while let Some(first) = changes.next().await {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(300))
                    .await;
                let mut batch = vec![first];
                while let Ok(change) = changes.try_recv() {
                    batch.push(change);
                }
                if this
                    .update(cx, |this, cx| this.on_files_changed(batch, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    /// A batch of watcher changes: refresh unless they are Katana's own
    /// doing (the repository state is as last loaded) or only touch files
    /// git ignores.
    fn on_files_changed(&mut self, batch: Vec<crate::watcher::Change>, cx: &mut Context<Self>) {
        use crate::watcher::Change;
        if self.loading || self.operation.is_some() {
            // Do not race the running command; look again afterwards.
            self.pending_changes.extend(batch);
            return;
        }
        let metadata = batch.contains(&Change::Metadata);
        let mut paths: Vec<String> = batch
            .into_iter()
            .filter_map(|c| match c {
                Change::Worktree(path) => Some(path),
                Change::Metadata => None,
            })
            .collect();
        paths.sort();
        paths.dedup();
        if !metadata && paths.is_empty() {
            return;
        }
        if paths.len() > 256 {
            self.refresh_auto(cx);
            return;
        }
        let repo = self.repo.clone();
        let seen = self.state_seen;
        cx.spawn(async move |this, cx| {
            let check = paths.clone();
            let (state, ignored) = cx
                .background_spawn(async move {
                    let state = metadata.then(|| crate::watcher::state_fingerprint(&repo));
                    (state, vcs::ignored_paths(&repo, &check))
                })
                .await;
            let state_changed = state.is_some() && state != seen;
            // Edits that only touch ignored files (build output) change
            // nothing Katana shows.
            let worktree_changed = !paths.is_empty()
                && !ignored.is_some_and(|set| paths.iter().all(|p| set.contains(p)));
            if state_changed || worktree_changed {
                this.update(cx, |this, cx| this.refresh_auto(cx)).ok();
            }
        })
        .detach();
    }

    /// Katana's own command or refresh just finished: catch up on changes
    /// seen meanwhile (checked against the state it left behind).
    pub(crate) fn after_own_activity(&mut self, cx: &mut Context<Self>) {
        if !self.pending_changes.is_empty() && self.operation.is_none() && !self.loading {
            let batch = std::mem::take(&mut self.pending_changes);
            self.on_files_changed(batch, cx);
        }
    }

    fn refresh_with_reload(&mut self, force_reload: bool, cx: &mut Context<Self>) {
        // Do not race an in-flight operation; its fresh snapshot will be
        // applied when it completes.
        if self.operation.is_some() {
            return;
        }
        self.load_request += 1;
        let request_id = self.load_request;
        self.loading = true;
        // Only refreshes the user asked for show "Loading".
        self.loading_visible = force_reload;
        let repo = self.repo.clone();
        let preview = !self.loaded && repo.kind == VcsKind::Git;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let (tx, mut rx) = futures::channel::mpsc::unbounded();
            let job = cx.background_spawn(async move {
                // After loading, so the load's own writes (index
                // refresh, jj snapshot) are part of what was seen.
                let result = if preview {
                    vcs::git::load_with_preview(&repo, Some(tx))
                } else {
                    drop(tx);
                    vcs::load(&repo)
                };
                (result, crate::watcher::state_fingerprint(&repo))
            });
            while let Some(commits) = rx.next().await {
                this.update(cx, |this, cx| {
                    if request_id == this.load_request && !this.loaded {
                        this.snapshot.commits = commits;
                        this.graph = diff::compute_graph(&this.snapshot.commits);
                        this.recompute_filter(cx);
                        cx.notify();
                    }
                })
                .ok();
            }
            let (result, state) = job.await;
            this.update(cx, |this, cx| {
                if this.load_request != request_id {
                    return;
                }
                this.loading = false;
                this.loading_visible = false;
                this.refresh_count += 1;
                this.state_seen = Some(state);
                this.after_own_activity(cx);
                match result {
                    Ok(snapshot) => {
                        this.error = None;
                        this.apply_snapshot_inner(snapshot, force_reload, cx);
                    }
                    Err(err) => {
                        if !this.loaded {
                            this.selected_commit = None;
                            this.snapshot.commits.clear();
                            this.graph.clear();
                            this.recompute_filter(cx);
                        }
                        this.error = Some(err);
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn apply_snapshot(&mut self, snapshot: RepoSnapshot, cx: &mut Context<Self>) {
        self.apply_snapshot_inner(snapshot, true, cx);
    }

    fn apply_snapshot_inner(
        &mut self,
        mut snapshot: RepoSnapshot,
        force_reload: bool,
        cx: &mut Context<Self>,
    ) {
        let previous_head = (
            self.snapshot.head_id.clone(),
            self.snapshot.head_label.clone(),
            self.snapshot.head_change_id.clone(),
        );
        let previous_files = self.snapshot.files.clone();
        let previous_history = history_fingerprint(&self.snapshot);
        let previous_selected_commit = self.selected_commit.clone();
        let previous_selected_file = self.selected_file.clone();
        let previous_selected_change_id = self
            .selected_commit
            .as_ref()
            .and_then(|id| self.find_commit(id))
            .and_then(|commit| commit.change_id.clone());

        // Keep displaying counts for unchanged paths while numstat refreshes.
        snapshot.carry_change_stats(&mut self.snapshot);
        self.snapshot = snapshot;
        self.sidebar_cache.replace(None);
        self.loaded = true;
        self.stats_request += 1;
        self.stats_requested = false;
        self.stats_loading = false;
        self.load_change_stats(cx);
        self.graph = diff::compute_graph(&self.snapshot.commits);
        self.recompute_filter(cx);
        // Search results go stale when the history changes: search again.
        if previous_history != history_fingerprint(&self.snapshot)
            && self.search.as_ref().is_some_and(|s| s.results.is_some())
        {
            self.run_search(cx);
        }

        // A comparison follows the revisions it names.
        if previous_history != history_fingerprint(&self.snapshot) && self.compare.is_some() {
            self.run_compare(cx);
        }
        // Rows outside the loaded history (comparison, search) stay selected.
        let resolved_selection = if self
            .selected_commit
            .as_deref()
            .is_some_and(|id| self.visible_commits.iter().any(|c| c.id == id))
        {
            self.selected_commit.clone()
        } else {
            resolve_selection_after_snapshot(
                self.repo.kind,
                &self.snapshot.commits,
                self.selected_commit.as_deref(),
                previous_selected_change_id.as_deref(),
            )
        };
        let valid_commit =
            resolved_selection.is_some() && self.selected_commit == resolved_selection;
        self.selected_commit = resolved_selection;
        if !valid_commit {
            self.commit_detail = None;
        }

        let valid_file = self
            .selected_file
            .as_ref()
            .is_some_and(|path| self.snapshot.files.iter().any(|f| &f.path == path));
        if !valid_file {
            self.selected_file = self.snapshot.files.first().map(|f| f.path.clone());
            self.file_diff = None;
            self.file_diff_fingerprint = None;
        }

        if self.selected_stash >= self.snapshot.stashes.len() {
            self.selected_stash = 0;
        }
        if self.section == Section::Stashes && self.repo.kind == VcsKind::Git {
            // The stash list may have changed (pop, drop, new stash).
            self.load_stash_detail(cx);
        }

        let selected_commit_changed = previous_selected_commit != self.selected_commit;
        let selected_file_changed = previous_selected_file != self.selected_file;
        let files_changed = previous_files != self.snapshot.files;
        let head_changed = previous_head.0 != self.snapshot.head_id
            || previous_head.1 != self.snapshot.head_label
            || previous_head.2 != self.snapshot.head_change_id;

        // Auto-refresh ticks can skip unchanged diffs; manual refresh and
        // post-operation snapshots always reload. The selected file's metadata
        // and the git index mtime detect edits that leave status flags intact.
        let detail_stale = force_reload
            || selected_commit_changed
            || match (&self.selected_commit, &self.commit_detail) {
                (Some(id), Some(detail)) => &detail.commit_id != id,
                (Some(_), None) => !self.detail_loading,
                (None, Some(_)) => true,
                (None, None) => false,
            };
        if detail_stale {
            self.load_commit_detail(cx);
        }
        let diff_stale = force_reload
            || selected_file_changed
            || files_changed
            || head_changed
            || match (&self.selected_file, &self.file_diff) {
                (Some(_), Some(_)) => false,
                (Some(_), None) => !self.file_diff_loading,
                (None, Some(_)) => true,
                (None, None) => false,
            };
        if diff_stale {
            self.load_selected_file_diff(cx);
        } else if self.file_diff.is_some() && !self.file_diff_loading {
            // Edits that keep the status flags intact are caught by the file
            // and index fingerprint, which is checked off the UI thread.
            self.reload_selected_file_diff_if_changed(cx);
        }
        cx.notify();
    }

    pub(crate) fn recompute_filter(&mut self, cx: &App) {
        // A comparison shows its commits, narrowed by the filter.
        if let Some(result) = self.compare.as_ref().and_then(|c| c.result.as_ref()) {
            let needle = self.filter.read(cx).text().trim().to_lowercase();
            let indices: Vec<usize> = (0..result.rows.len())
                .filter(|&ix| ix == 0 || result.rows[ix].matches(&needle))
                .collect();
            self.visible_commits =
                Rc::new(indices.iter().map(|&ix| result.rows[ix].clone()).collect());
            self.visible_graph = Rc::new(
                indices
                    .iter()
                    .filter_map(|&ix| result.graph.get(ix).cloned())
                    .collect(),
            );
            return;
        }
        // A whole-history search shows its results instead.
        if let Some(search) = self.search.as_ref()
            && let Some(results) = search.results.clone()
        {
            self.visible_graph = search.graph.clone();
            self.visible_commits = results;
            return;
        }
        let text = self.filter.read(cx).text().trim().to_string();
        let needle = text.to_lowercase();
        // A query with prefixes narrows by its words and author until Enter.
        let query = vcs::HistoryQuery::is_prefixed(&text)
            .then(|| vcs::HistoryQuery::parse(&text))
            .flatten();
        let indices: Vec<usize> = self
            .snapshot
            .commits
            .iter()
            .enumerate()
            .filter(|(_, commit)| match &query {
                Some(query) => query.matches_loaded(commit),
                None => commit.matches(&needle),
            })
            .map(|(ix, _)| ix)
            .collect();
        self.visible_commits = Rc::new(
            indices
                .iter()
                .filter_map(|&ix| self.snapshot.commits.get(ix).cloned())
                .collect(),
        );
        self.visible_graph = Rc::new(
            indices
                .iter()
                .filter_map(|&ix| self.graph.get(ix).cloned())
                .collect(),
        );
    }

    /// A commit by id: in the loaded history, or among search results
    /// (which can go further back).
    pub(crate) fn find_commit(&self, id: &str) -> Option<&Commit> {
        self.snapshot
            .commits
            .iter()
            .find(|c| c.id == id)
            .or_else(|| {
                self.search
                    .as_ref()
                    .and_then(|s| s.results.as_ref())
                    .and_then(|results| results.iter().find(|c| c.id == id))
            })
            .or_else(|| {
                self.compare
                    .as_ref()
                    .and_then(|c| c.result.as_ref())
                    .and_then(|r| r.rows.iter().find(|c| c.id == id))
            })
    }

    /// The selected commit, unless it is a comparison's All Changes row.
    pub(crate) fn selected_rev(&self) -> Option<String> {
        self.selected_commit.clone().filter(|id| id != COMPARE_ROW)
    }

    /// Show a commit of the history, leaving a comparison if need be.
    pub(crate) fn show_in_history(&mut self, id: String, cx: &mut Context<Self>) {
        if self.compare.is_some() && !self.visible_commits.iter().any(|c| c.id == id) {
            self.compare = None;
            self.recompute_filter(cx);
        }
        self.select_commit(id.clone(), cx);
        if let Some(ix) = self.visible_commits.iter().position(|c| c.id == id) {
            self.commit_scroll
                .scroll_to_item(ix, ScrollStrategy::Center);
        }
    }

    /// How a commit is named in a comparison: its change id in jj (which
    /// follows rewrites) unless that is divergent, else its commit id.
    pub(crate) fn compare_rev(&self, commit: &Commit) -> String {
        match (&commit.change_id, self.repo.kind) {
            (Some(change), VcsKind::Jj) if !self.is_divergent(change) => {
                change.chars().take(12).collect()
            }
            (_, VcsKind::Jj) => commit.id.clone(),
            (_, VcsKind::Git) => commit.short_id.clone(),
        }
    }

    /// Whether several visible commits share a jj change id.
    pub(crate) fn is_divergent(&self, change_id: &str) -> bool {
        self.snapshot
            .commits
            .iter()
            .filter(|c| c.change_id.as_deref() == Some(change_id))
            .count()
            > 1
    }

    /// The revision that stands for the current state: HEAD, or jj's `@`.
    pub(crate) fn current_rev(&self) -> &'static str {
        match self.repo.kind {
            VcsKind::Git => "HEAD",
            VcsKind::Jj => "@",
        }
    }

    /// Compare two revisions, typed as `base..target` or `base...target`.
    /// False (with a toast) when the text does not parse.
    pub fn compare_text(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        match vcs::CompareSpec::parse(text, self.current_rev()) {
            Ok(spec) => {
                let label = spec.label();
                self.start_compare(spec, label, cx);
                true
            }
            Err(err) => {
                self.emit_toast(err, true, cx);
                false
            }
        }
    }

    /// Show the commits and combined changes between two revisions in
    /// place of the history.
    pub fn start_compare(&mut self, spec: vcs::CompareSpec, label: String, cx: &mut Context<Self>) {
        // The search text would narrow the comparison: drop both.
        if self.search.take().is_some() {
            self.filter.update(cx, |ed, cx| ed.set_text("", cx));
        }
        self.section = Section::History;
        let request = 0;
        let previous_selection = match self.compare.take() {
            Some(previous) => previous.previous_selection,
            None => self.selected_commit.clone(),
        };
        self.change_view = None;
        self.compare = Some(CompareState {
            spec: spec.clone(),
            label,
            loading: true,
            error: None,
            result: None,
            request,
            previous_selection,
            fresh: true,
        });
        self.recompute_filter(cx);
        self.run_compare(cx);
        cx.notify();
    }

    /// (Re)load the comparison; a reload keeps showing the old result.
    fn run_compare(&mut self, cx: &mut Context<Self>) {
        self.compare_request += 1;
        let request = self.compare_request;
        let Some(compare) = self.compare.as_mut() else {
            return;
        };
        compare.request = request;
        compare.loading = true;
        let spec = compare.spec.clone();
        let label = compare.label.clone();
        let repo = self.repo.clone();
        let locals: HashSet<String> = self
            .snapshot
            .branches
            .iter()
            .filter(|b| !b.is_remote)
            .map(|b| b.name.clone())
            .collect();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let mut comparison = vcs::compare(&repo, &spec, &locals)?;
                    let lines = diff::parse_diff(&comparison.diff);
                    let files = diff::split_files(&lines);
                    let count = |kind| lines.iter().filter(|l| l.kind == kind).count();
                    let stats = (count(diff::DiffKind::Add), count(diff::DiffKind::Del));
                    let all = Commit {
                        id: COMPARE_ROW.to_string(),
                        short_id: String::new(),
                        change_id: None,
                        parents: comparison
                            .commits
                            .first()
                            .map(|c| vec![c.id.clone()])
                            .unwrap_or_default(),
                        author: String::new(),
                        author_email: String::new(),
                        date: String::new(),
                        summary: format!("All changes in {label}"),
                        refs: Vec::new(),
                        is_working_copy: false,
                        conflicted: false,
                    };
                    let mut rows = vec![all];
                    rows.extend(std::mem::take(&mut comparison.commits));
                    let graph = diff::compute_subset_graph(&rows);
                    Ok::<_, String>((comparison, rows, graph, lines, files, stats))
                })
                .await
                .map(
                    |(comparison, rows, graph, lines, files, stats)| CompareResult {
                        added: stats.0,
                        removed: stats.1,
                        base_id: comparison.base_id,
                        target_id: comparison.target_id,
                        from_id: comparison.from_id,
                        rows: Rc::new(rows),
                        graph: Rc::new(graph),
                        lines: Rc::new(lines),
                        files: Rc::new(files),
                    },
                );
            this.update(cx, |this, cx| {
                let Some(compare) = this.compare.as_mut().filter(|c| c.request == request) else {
                    return;
                };
                compare.loading = false;
                let fresh = std::mem::take(&mut compare.fresh);
                match result {
                    Ok(result) => {
                        compare.result = Some(result);
                        compare.error = None;
                    }
                    // A rerun keeps the last result under the error.
                    Err(err) => compare.error = Some(err),
                }
                // The file shown belongs to the previous result.
                this.change_view = None;
                this.recompute_filter(cx);
                // Open on All Changes; keep a commit the user picked.
                let keep = !fresh
                    && this.selected_commit.as_deref().is_some_and(|id| {
                        id != COMPARE_ROW && this.visible_commits.iter().any(|c| c.id == id)
                    });
                if this.compare.as_ref().is_some_and(|c| c.result.is_some()) {
                    if keep {
                        this.load_commit_detail(cx);
                    } else {
                        this.selected_commit = None;
                        this.select_commit(COMPARE_ROW.to_string(), cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn clear_compare(&mut self, cx: &mut Context<Self>) {
        let Some(compare) = self.compare.take() else {
            return;
        };
        self.recompute_filter(cx);
        let in_history = |id: &String| self.snapshot.commits.iter().any(|c| &c.id == id);
        let selection = self
            .selected_commit
            .clone()
            .filter(in_history)
            .or_else(|| compare.previous_selection.filter(in_history))
            .or_else(|| self.snapshot.commits.first().map(|c| c.id.clone()));
        self.selected_commit = None;
        self.commit_detail = None;
        if let Some(id) = selection {
            self.select_commit(id, cx);
        }
        cx.notify();
    }

    /// Search the whole history for the filter box's text (Enter).
    pub fn start_search(&mut self, cx: &mut Context<Self>) {
        let text = self.filter.read(cx).text().trim().to_string();
        if self.compare.is_some() {
            if text.is_empty() {
                return;
            }
            self.clear_compare(cx);
        }
        if vcs::HistoryQuery::parse(&text).is_none() {
            self.search = None;
            self.recompute_filter(cx);
            cx.notify();
            return;
        }
        self.search = Some(HistorySearch {
            text,
            loading: true,
            results: None,
            error: None,
            request: 0,
            graph: Rc::new(Vec::new()),
        });
        self.run_search(cx);
    }

    /// (Re)run the current search; a rerun keeps showing the old results
    /// until the new ones arrive.
    fn run_search(&mut self, cx: &mut Context<Self>) {
        self.search_request += 1;
        let request = self.search_request;
        let Some(search) = self.search.as_mut() else {
            return;
        };
        let Some(query) = vcs::HistoryQuery::parse(&search.text) else {
            return;
        };
        search.request = request;
        search.loading = true;
        let repo = self.repo.clone();
        let locals: HashSet<String> = self
            .snapshot
            .branches
            .iter()
            .filter(|b| !b.is_remote)
            .map(|b| b.name.clone())
            .collect();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let commits = vcs::search_history(&repo, &query, &locals)?;
                    let graph = diff::compute_subset_graph(&commits);
                    Ok::<_, String>((commits, graph))
                })
                .await;
            this.update(cx, |this, cx| {
                // The selected result, to find again after a rewrite.
                let selected_change = this
                    .selected_commit
                    .as_deref()
                    .and_then(|id| this.find_commit(id))
                    .and_then(|c| c.change_id.clone());
                let Some(search) = this.search.as_mut().filter(|s| s.request == request) else {
                    return;
                };
                search.loading = false;
                match result {
                    Ok((commits, graph)) => {
                        search.results = Some(Rc::new(commits));
                        search.graph = Rc::new(graph);
                        search.error = None;
                    }
                    Err(err) => {
                        search.results = None;
                        search.error = Some(err);
                    }
                }
                this.recompute_filter(cx);
                let selected = this.selected_commit.clone();
                if selected
                    .as_deref()
                    .is_some_and(|id| this.find_commit(id).is_none())
                {
                    let replacement = resolve_selection_after_snapshot(
                        this.repo.kind,
                        &this.visible_commits,
                        selected.as_deref(),
                        selected_change.as_deref(),
                    )
                    .or_else(|| this.snapshot.commits.first().map(|c| c.id.clone()));
                    this.selected_commit = None;
                    this.commit_detail = None;
                    if let Some(id) = replacement {
                        this.select_commit(id, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn clear_search(&mut self, cx: &mut Context<Self>) {
        self.search = None;
        self.filter.update(cx, |editor, cx| editor.set_text("", cx));
        self.recompute_filter(cx);
        // A result from beyond the loaded history is gone with the search.
        if let Some(id) = self.selected_commit.clone()
            && self.find_commit(&id).is_none()
        {
            self.selected_commit = None;
            self.commit_detail = None;
            if let Some(first) = self.snapshot.commits.first().map(|c| c.id.clone()) {
                self.select_commit(first, cx);
            }
        }
        cx.notify();
    }

    fn load_commit_detail(&mut self, cx: &mut Context<Self>) {
        self.ensure_commit_files(cx);
        self.detail_request += 1;
        let request_id = self.detail_request;
        // A comparison's All Changes row: its diff is already loaded.
        if self.selected_commit.as_deref() == Some(COMPARE_ROW) {
            self.detail_loading = false;
            self.commit_detail = self.compare.as_ref().and_then(|c| {
                let r = c.result.as_ref()?;
                Some(CommitDetail {
                    commit_id: COMPARE_ROW.to_string(),
                    message: r.rows[0].summary.clone(),
                    body_markdown: Rc::new(Vec::new()),
                    lines: r.lines.clone(),
                    files: r.files.clone(),
                })
            });
            return;
        }
        let Some(commit_id) = self.selected_commit.clone() else {
            self.commit_detail = None;
            self.detail_loading = false;
            return;
        };
        let Some(commit) = self.find_commit(&commit_id).cloned() else {
            self.commit_detail = None;
            self.detail_loading = false;
            return;
        };
        self.detail_loading = true;
        let repo = self.repo.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let diff = vcs::load_commit_diff(&repo, &commit)?;
                    // The message is extra detail; a failure must not hide the diff.
                    let message = vcs::load_commit_message(&repo, &commit)
                        .unwrap_or_else(|_| commit.summary.clone());
                    // The body (after the summary line), parsed as Markdown.
                    let body = message
                        .split_once('\n')
                        .map(|(_, body)| body.trim())
                        .unwrap_or("");
                    let markdown = crate::markdown::parse(body);
                    // Parsing a large diff takes a while: not on the UI thread.
                    let lines = diff::parse_diff(&diff);
                    let files = diff::split_files(&lines);
                    Ok::<_, String>((message, markdown, lines, files))
                })
                .await;
            this.update(cx, |this, cx| {
                if this.detail_request != request_id {
                    return;
                }
                this.detail_loading = false;
                match result {
                    Ok((message, markdown, lines, files)) => {
                        this.commit_detail = Some(CommitDetail {
                            commit_id,
                            message: message.trim_end().to_string(),
                            body_markdown: Rc::new(markdown),
                            files: Rc::new(files),
                            lines: Rc::new(lines),
                        });
                    }
                    Err(err) => {
                        this.error = Some(err);
                        this.commit_detail = None;
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn load_selected_file_diff(&mut self, cx: &mut Context<Self>) {
        self.start_file_diff_load(None, cx);
    }

    fn reload_selected_file_diff_if_changed(&mut self, cx: &mut Context<Self>) {
        let Some(known) = self.file_diff_fingerprint.clone() else {
            self.load_selected_file_diff(cx);
            return;
        };
        self.start_file_diff_load(Some(known), cx);
    }

    /// Load the selected file's diff in the background. With `unless_matches`
    /// the fingerprint is computed first and the load is skipped (leaving the
    /// current diff in place) when it is unchanged.
    fn start_file_diff_load(
        &mut self,
        unless_matches: Option<FileDiffFingerprint>,
        cx: &mut Context<Self>,
    ) {
        self.file_diff_request += 1;
        let request_id = self.file_diff_request;
        self.ensure_conflict_editor(cx);
        let Some(path) = self.selected_file.clone() else {
            self.file_diff = None;
            self.file_diff_loading = false;
            self.file_diff_checking = false;
            self.file_diff_fingerprint = None;
            return;
        };
        let Some(mut file) = self.snapshot.files.iter().find(|f| f.path == path).cloned() else {
            self.file_diff = None;
            self.file_diff_loading = false;
            self.file_diff_checking = false;
            self.file_diff_fingerprint = None;
            return;
        };
        if self.repo.kind == VcsKind::Git {
            // Show only the chosen side's changes (follow the file to the
            // other side when, say, it was just staged).
            match self.selected_side {
                ChangeSide::Staged if !file.staged => self.selected_side = ChangeSide::Unstaged,
                ChangeSide::Unstaged if !file.unstaged && file.staged => {
                    self.selected_side = ChangeSide::Staged
                }
                _ => {}
            }
            match self.selected_side {
                ChangeSide::Staged => file.unstaged = false,
                ChangeSide::Unstaged => file.staged = false,
            }
        }
        let check_only = unless_matches.is_some();
        if check_only {
            self.file_diff_checking = true;
        } else {
            self.file_diff_loading = true;
            self.file_diff_checking = false;
        }
        let repo = self.repo.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    // Fingerprint before diffing so an edit racing the diff
                    // is seen as a change on the next refresh.
                    let fingerprint = compute_file_diff_fingerprint(&repo.path, &file);
                    if unless_matches.as_ref() == Some(&fingerprint) {
                        return None;
                    }
                    let diff = vcs::load_working_file_diff(&repo, &file).map(|raw| {
                        let lines = diff::parse_diff(&String::from_utf8_lossy(&raw));
                        let layout = DiffLists::layout(&lines);
                        (raw, lines, layout)
                    });
                    Some((fingerprint, diff))
                })
                .await;
            this.update(cx, |this, cx| {
                if this.file_diff_request != request_id {
                    return;
                }
                this.file_diff_loading = false;
                this.file_diff_checking = false;
                let Some((fingerprint, result)) = result else {
                    cx.notify();
                    return;
                };
                this.file_diff_fingerprint = Some(fingerprint);
                match result {
                    Ok((raw, lines, layout)) => {
                        this.file_diff = Some(FileDiff {
                            list: DiffLists::from_layout(layout),
                            lines: Rc::new(lines),
                            raw: Rc::new(raw),
                        });
                    }
                    Err(err) => {
                        this.error = Some(err);
                        this.file_diff = None;
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Dock the commit details panel to the right of or below the history,
    /// persisting the choice for all tabs.
    pub fn set_detail_position(&mut self, position: DetailPosition, cx: &mut Context<Self>) {
        cx.global_mut::<Settings>().set_detail_position(position);
        cx.notify();
    }

    fn sidebar_input(&self) -> SidebarInput<'_> {
        SidebarInput {
            kind: self.repo.kind,
            branches: &self.snapshot.branches,
            remotes: &self.snapshot.remotes,
            tags: &self.snapshot.tags,
            stashes: &self.snapshot.stashes,
            submodules: &self.snapshot.submodules,
        }
    }

    /// The sidebar rows for the current snapshot and filter. The first call
    /// after loading fixes the initially open nodes.
    pub(crate) fn sidebar_rows(&mut self, cx: &App) -> Rc<Vec<SidebarRow>> {
        if self.sidebar_expanded.is_none() && self.loaded {
            self.sidebar_expanded = Some(sidebar_tree::default_expanded(&self.sidebar_input()));
            self.sidebar_cache.replace(None);
        }
        self.current_sidebar_rows(cx)
    }

    /// The sidebar rows without changing any state (built once per change,
    /// not per frame).
    pub(crate) fn current_sidebar_rows(&self, cx: &App) -> Rc<Vec<SidebarRow>> {
        let filter = self.sidebar_filter.read(cx).text();
        if let Some((cached_filter, rows)) = &*self.sidebar_cache.borrow()
            && cached_filter == filter
        {
            return rows.clone();
        }
        let input = self.sidebar_input();
        let defaults;
        let expanded = match &self.sidebar_expanded {
            Some(expanded) => expanded,
            None => {
                defaults = sidebar_tree::default_expanded(&input);
                &defaults
            }
        };
        let rows = Rc::new(sidebar_tree::build_rows(&input, expanded, filter));
        self.sidebar_cache
            .replace(Some((filter.to_string(), rows.clone())));
        rows
    }

    pub fn toggle_sidebar_node(&mut self, key: &str, cx: &mut Context<Self>) {
        self.sidebar_cache.replace(None);
        let expanded = self.sidebar_expanded.get_or_insert_with(HashSet::new);
        if !expanded.remove(key) {
            expanded.insert(key.to_string());
        }
        cx.notify();
    }

    /// Click on a sidebar row: open folders, jump to a ref's commit, show a
    /// stash; double-clicking a local branch checks it out.
    pub fn activate_sidebar_row(
        &mut self,
        row: &SidebarRow,
        click_count: usize,
        cx: &mut Context<Self>,
    ) {
        match &row.item {
            SidebarItem::Header(_) | SidebarItem::Folder | SidebarItem::Remote(_) => {
                self.toggle_sidebar_node(&row.key, cx);
                return;
            }
            SidebarItem::LocalBranch {
                name,
                current,
                target,
            } => {
                if click_count >= 2 && !current {
                    self.checkout_branch(name.clone(), cx);
                }
                self.show_commit_in_history(|c| c.id.starts_with(target.as_str()), name, cx);
            }
            SidebarItem::RemoteBranch { name, target } => {
                self.show_commit_in_history(|c| c.id.starts_with(target.as_str()), name, cx);
            }
            SidebarItem::Tag(name) => {
                self.show_commit_in_history(
                    |c| {
                        c.refs
                            .iter()
                            .any(|r| r.kind == crate::vcs::RefKind::Tag && &r.name == name)
                    },
                    name,
                    cx,
                );
            }
            SidebarItem::Stash { index } => self.select_stash(*index, cx),
            SidebarItem::Operations => self.set_section(Section::Stashes, cx),
            // Double-click opens it, like a repository.
            SidebarItem::Submodule(path) => {
                if click_count >= 2 {
                    self.open_submodule(path, cx);
                }
            }
        }
        self.sidebar_selected = Some(row.key.clone());
        cx.notify();
    }

    /// Switch to All Commits and select (and scroll to) the first commit
    /// matching `is_target`.
    fn show_commit_in_history(
        &mut self,
        is_target: impl Fn(&crate::vcs::Commit) -> bool,
        name: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self
            .snapshot
            .commits
            .iter()
            .find(|c| is_target(c))
            .map(|c| c.id.clone())
        else {
            self.emit_toast(
                format!("'{name}' points to a commit outside the loaded history"),
                true,
                cx,
            );
            return;
        };
        self.section = Section::History;
        if !self.visible_commits.iter().any(|c| c.id == id) {
            // Hidden by the commit filter, a search or a comparison: clear
            // it so the commit shows.
            self.search = None;
            self.compare = None;
            self.filter
                .update(cx, |ed, cx| ed.set_text(String::new(), cx));
            self.recompute_filter(cx);
        }
        self.select_commit(id.clone(), cx);
        if let Some(ix) = self.visible_commits.iter().position(|c| c.id == id) {
            self.commit_scroll
                .scroll_to_item(ix, ScrollStrategy::Center);
        }
    }

    /// Show a stash's changes in the Stashes view.
    pub fn select_stash(&mut self, index: usize, cx: &mut Context<Self>) {
        self.selected_stash = index;
        self.section = Section::Stashes;
        self.sidebar_selected = Some(format!("stash:{index}"));
        self.load_stash_detail(cx);
        cx.notify();
    }

    fn load_stash_detail(&mut self, cx: &mut Context<Self>) {
        let Some(stash) = self.snapshot.stashes.get(self.selected_stash).cloned() else {
            self.stash_detail = None;
            return;
        };
        if self
            .stash_detail
            .as_ref()
            .is_some_and(|d| d.commit == stash.commit)
        {
            return;
        }
        self.stash_request += 1;
        let request = self.stash_request;
        self.stash_loading = true;
        let repo = self.repo.clone();
        cx.spawn(async move |this, cx| {
            let commit = stash.commit.clone();
            let result = cx
                .background_spawn(async move {
                    vcs::load_stash_diff(&repo, &stash).map(|raw| {
                        let lines = diff::parse_diff(&raw);
                        let files = diff::split_files(&lines);
                        (lines, files)
                    })
                })
                .await;
            this.update(cx, |this, cx| {
                if this.stash_request != request {
                    return;
                }
                this.stash_loading = false;
                match result {
                    Ok((lines, files)) => {
                        this.stash_detail = Some(StashDetail {
                            commit,
                            lines: Rc::new(lines),
                            files: Rc::new(files),
                        });
                        this.stash_change = None;
                    }
                    Err(err) => {
                        this.stash_detail = None;
                        this.error = Some(err);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Show the `index`th file of the selected stash.
    pub fn select_stash_change(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(detail) = &self.stash_detail else {
            return;
        };
        let Some(file) = detail.files.get(index) else {
            return;
        };
        let lines: Vec<DiffLine> = detail.lines[file.range.clone()].to_vec();
        self.stash_change = Some(ChangeView {
            commit_id: detail.commit.clone(),
            index,
            list: DiffLists::new(&lines),
            lines: Rc::new(lines),
        });
        cx.notify();
    }

    pub fn set_detail_tab(&mut self, tab: DetailTab, cx: &mut Context<Self>) {
        cx.global_mut::<Settings>().set_detail_tab(tab);
        self.ensure_commit_files(cx);
        cx.notify();
    }

    /// Show the `index`th file of the selected commit's diff (Changes tab).
    pub fn select_change(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(detail) = &self.commit_detail else {
            return;
        };
        let Some(file) = detail.files.get(index) else {
            return;
        };
        let lines: Vec<DiffLine> = detail.lines[file.range.clone()].to_vec();
        self.change_view = Some(ChangeView {
            commit_id: detail.commit_id.clone(),
            index,
            list: DiffLists::new(&lines),
            lines: Rc::new(lines),
        });
        cx.notify();
    }

    /// The Changes tab's view, defaulting to the commit's first file.
    pub(crate) fn current_change_view(&mut self, cx: &mut Context<Self>) -> Option<&ChangeView> {
        let detail = self.commit_detail.as_ref()?;
        let stale = self
            .change_view
            .as_ref()
            .is_none_or(|v| v.commit_id != detail.commit_id);
        if stale {
            if detail.files.is_empty() {
                self.change_view = None;
            } else {
                self.select_change(0, cx);
            }
        }
        self.change_view.as_ref()
    }

    /// Load the selected commit's file tree when the Files tab needs it.
    fn ensure_commit_files(&mut self, cx: &mut Context<Self>) {
        if !self.loaded || cx.global::<Settings>().detail_tab != DetailTab::Files {
            return;
        }
        let Some(commit_id) = self.selected_commit.clone().filter(|id| id != COMPARE_ROW) else {
            self.commit_files = None;
            return;
        };
        if self
            .commit_files
            .as_ref()
            .is_some_and(|f| f.commit_id == commit_id)
        {
            return;
        }
        // Keep the open folders and selected file when moving between
        // commits, so browsing history stays on the same place.
        let (expanded, selected) = match self.commit_files.take() {
            Some(prev) => (prev.expanded, prev.selected),
            None => (HashSet::new(), None),
        };
        self.commit_files = Some(CommitFilesState {
            commit_id: commit_id.clone(),
            tree: None,
            error: None,
            expanded,
            rows: Rc::new(Vec::new()),
            selected: None,
            content: None,
            content_loading: false,
        });
        self.files_request += 1;
        let request = self.files_request;
        let repo = self.repo.clone();
        let rev = commit_id.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    vcs::load_commit_files(&repo, &rev)
                        .map(|paths| FileTree::build(paths.iter().map(String::as_str)))
                })
                .await;
            this.update(cx, |this, cx| {
                if this.files_request != request {
                    return;
                }
                let Some(state) = this.commit_files.as_mut() else {
                    return;
                };
                match result {
                    Ok(tree) => {
                        let tree = Rc::new(tree);
                        state.rows = Rc::new(tree.visible_rows(&state.expanded));
                        state.tree = Some(tree);
                    }
                    Err(err) => state.error = Some(err),
                }
                let reopen = selected.filter(|path| {
                    state
                        .rows
                        .iter()
                        .any(|row| !row.is_dir && &row.path == path)
                });
                if let Some(path) = reopen {
                    this.select_tree_file(path, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn toggle_tree_folder(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(state) = self.commit_files.as_mut() else {
            return;
        };
        if !state.expanded.remove(&path) {
            state.expanded.insert(path);
        }
        if let Some(tree) = &state.tree {
            state.rows = Rc::new(tree.visible_rows(&state.expanded));
        }
        cx.notify();
    }

    /// Show a file's contents as of the selected commit (Files tab).
    pub fn select_tree_file(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(state) = self.commit_files.as_mut() else {
            return;
        };
        state.selected = Some(path.clone());
        state.content_loading = true;
        self.content_request += 1;
        let request = self.content_request;
        let repo = self.repo.clone();
        let rev = state.commit_id.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let file_path = path.clone();
            let result = cx
                .background_spawn(async move { vcs::load_file_at(&repo, &rev, &file_path) })
                .await;
            this.update(cx, |this, cx| {
                if this.content_request != request {
                    return;
                }
                let Some(state) = this.commit_files.as_mut() else {
                    return;
                };
                state.content_loading = false;
                match result {
                    Ok(content) => {
                        let count = match &content {
                            FileContent::Text(lines) => lines.len(),
                            _ => 0,
                        };
                        state.content = Some(LoadedFile {
                            path,
                            content: Rc::new(content),
                            list: diff_list_state(count),
                        });
                    }
                    Err(err) => {
                        state.content = None;
                        this.error = Some(err);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Select a commit and open its context menu at `position`.
    pub fn open_commit_menu(
        &mut self,
        id: String,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(commit) = self.find_commit(&id).cloned() else {
            return;
        };
        self.select_commit(id.clone(), cx);
        if id == COMPARE_ROW {
            return;
        }
        if !self.loaded {
            return;
        }
        let current_branch = self
            .snapshot
            .branches
            .iter()
            .find(|b| b.is_current && !b.is_remote)
            .map(|b| b.name.clone());
        let head_id = match self.repo.kind {
            VcsKind::Git => self.snapshot.head_id.clone(),
            VcsKind::Jj => self
                .snapshot
                .commits
                .iter()
                .find(|c| c.is_working_copy)
                .map(|c| c.id.clone()),
        };
        let compare_rev = self.compare_rev(&commit);
        let entries = crate::context_menu::commit_menu(
            &commit,
            &MenuContext {
                kind: self.repo.kind,
                current_branch: current_branch.as_deref(),
                head_id: head_id.as_deref(),
                branches: &self.snapshot.branches,
                divergent: &self.divergent_changes(),
                working_copy_ancestors: &self.working_copy_ancestors(),
                compare_rev: &compare_rev,
            },
        );
        self.context_menu = Some(ContextMenuState {
            commit_id: id,
            position,
            entries,
            open_submenu: None,
        });
        cx.notify();
    }

    /// Open the right-click menu of a sidebar row (if it has one).
    pub fn open_sidebar_menu(
        &mut self,
        row: &SidebarRow,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let current_branch = self
            .snapshot
            .branches
            .iter()
            .find(|b| b.is_current && !b.is_remote)
            .map(|b| b.name.clone());
        let remote_url = match &row.item {
            SidebarItem::Remote(name) => self
                .snapshot
                .remotes
                .iter()
                .find(|r| &r.name == name)
                .map(|r| r.fetch_url.clone()),
            _ => None,
        };
        let entries = crate::context_menu::sidebar_menu(
            &row.item,
            &crate::context_menu::SidebarMenuContext {
                kind: self.repo.kind,
                current_branch: current_branch.as_deref(),
                remote_url: remote_url.as_deref(),
                has_stashes: !self.snapshot.stashes.is_empty(),
                submodule: match &row.item {
                    SidebarItem::Submodule(path) => {
                        self.snapshot.submodules.iter().find(|s| &s.path == path)
                    }
                    _ => None,
                },
                uninitialized_submodules: self.snapshot.submodules.iter().any(|s| !s.initialized()),
                branches: &self.snapshot.branches,
                working_copy: self.jj_working_copy_changes(),
                upstream: match &row.item {
                    SidebarItem::LocalBranch { name, .. } => {
                        self.snapshot.upstreams.get(name).map(String::as_str)
                    }
                    _ => None,
                },
            },
        );
        if entries.is_empty() {
            return;
        }
        self.sidebar_selected = Some(row.key.clone());
        self.context_menu = Some(ContextMenuState {
            commit_id: row.key.clone(),
            position,
            entries,
            open_submenu: None,
        });
        cx.notify();
    }

    pub fn close_context_menu(&mut self, cx: &mut Context<Self>) {
        if self.context_menu.take().is_some() {
            cx.notify();
        }
    }

    pub fn set_open_submenu(&mut self, index: Option<usize>, cx: &mut Context<Self>) {
        if let Some(menu) = &mut self.context_menu
            && menu.open_submenu != index
        {
            menu.open_submenu = index;
            cx.notify();
        }
    }

    /// Close the menu and run the chosen action.
    pub fn run_menu_action(&mut self, action: MenuAction, cx: &mut Context<Self>) {
        self.context_menu = None;
        match action {
            MenuAction::CheckoutBranch(name) => self.checkout_branch(name, cx),
            MenuAction::MergeRev(rev) => self.merge_commit(rev, cx),
            MenuAction::RequestDeleteBranch(name) => self.request_delete_branch(name, cx),
            MenuAction::RequestDeleteTag(name) => self.request_delete_tag(name, cx),
            MenuAction::Copy { what, text } => self.copy_text(what, text, cx),
            MenuAction::NewBranchAt(rev) => self.prompt_branch_at(rev, cx),
            MenuAction::NewTagAt(rev) => self.prompt_new_tag(rev, cx),
            MenuAction::RequestRebase { rev, label } => self.request_rebase(rev, label, cx),
            MenuAction::RequestReset { rev, mode, label } => {
                self.request_reset(rev, mode, label, cx)
            }
            MenuAction::CheckoutCommit(rev) => self.checkout_detached(rev, cx),
            MenuAction::CherryPick(rev) => self.cherry_pick(rev, cx),
            MenuAction::Revert(rev) => self.revert_commit(rev, cx),
            MenuAction::SavePatch(rev) => self.prompt_save_patch(rev, cx),
            MenuAction::Compare {
                base,
                target,
                branch_point,
                label,
            } => self.start_compare(
                vcs::CompareSpec {
                    base,
                    target,
                    branch_point,
                },
                label,
                cx,
            ),
            MenuAction::PromptCompare(text) => self.prompt_compare(text, cx),
            MenuAction::InteractiveRebase { from, preset } => {
                self.open_interactive_rebase(from, preset, cx)
            }
            MenuAction::JjEdit(rev) => self.jj_edit(rev, cx),
            MenuAction::JjNewChild(rev) => self.new_child_commit(rev, cx),
            MenuAction::JjDuplicate(rev) => self.duplicate_commit(rev, cx),
            MenuAction::JjAbandon { id, label } => self.request_abandon(id, label, cx),
            MenuAction::NewBranch => match self.repo.kind {
                VcsKind::Git => self.prompt_new_branch(cx),
                VcsKind::Jj => self.prompt_new_bookmark(cx),
            },
            MenuAction::FetchRemote(name) => self.fetch_remote(name, cx),
            MenuAction::PruneRemote(name) => self.prune_remote(name, cx),
            MenuAction::RequestRemoveRemote(name) => self.request_remove_remote(name, cx),
            MenuAction::AddRemote => self.prompt_add_remote(cx),
            MenuAction::ShowRemotes => self.set_section(Section::Remotes, cx),
            MenuAction::StashPush => self.prompt_stash_push(cx),
            MenuAction::StashApply(index) => self.stash_apply(index, cx),
            MenuAction::StashPop(index) => self.stash_pop(index, cx),
            MenuAction::RequestDropStash(index) => self.request_drop_stash(index, cx),
            MenuAction::RequestClearStashes => self.request_clear_stashes(cx),
            MenuAction::ShowOperations => self.set_section(Section::Stashes, cx),
            MenuAction::JjUndo => self.jj_undo(cx),
            MenuAction::OpenSubmodule(path) => self.open_submodule(&path, cx),
            MenuAction::UpdateSubmodules { paths, init } => self.update_submodules(paths, init, cx),
            MenuAction::JjPushBookmark(name) => self.jj_push_bookmark(name, cx),
            MenuAction::JjBookmarkSet { name, rev } => {
                self.jj_set_bookmark(name, rev, cx);
            }
            MenuAction::JjMoveBookmarkHere(rev) => self.prompt_move_bookmark(rev, cx),
            MenuAction::JjRenameBookmark(name) => self.prompt_rename_bookmark(name, cx),
            MenuAction::JjTrack(name) => {
                self.run_op("Track", Op::Jj(JjOp::BookmarkTrack(name)), false, cx)
            }
            MenuAction::JjUntrack(name) => {
                self.run_op("Untrack", Op::Jj(JjOp::BookmarkUntrack(name)), false, cx)
            }
            MenuAction::JjPushChange(rev) => self.jj_push_change(rev, cx),
            MenuAction::JjDescribe(rev) => self.request_describe(rev, cx),
            MenuAction::JjRebaseOnto { mode, rev } => self.prompt_jj_rebase(mode, rev, cx),
            MenuAction::JjRebaseCurrentHere(onto) => {
                self.jj_rebase(crate::vcs::JjRebaseMode::Branch, "@".to_string(), onto, cx);
            }
            MenuAction::JjSquashIntoParent(rev) => {
                self.jj_squash_into(rev, None, Vec::new(), cx);
            }
            MenuAction::JjSquashInto(rev) => self.prompt_squash_into(rev, cx),
            MenuAction::JjChooseFiles(rev) => self.request_choose_files(rev, cx),
            MenuAction::JjAbsorb(rev) => {
                self.run_op("Absorb", Op::Jj(JjOp::Absorb(rev)), false, cx);
            }
            MenuAction::RenameBranch(name) => self.prompt_rename_branch(name, cx),
            MenuAction::SetUpstream(name) => self.prompt_set_upstream(name, cx),
            MenuAction::UnsetUpstream(name) => {
                self.run_op(
                    "Unset upstream",
                    Op::Git(GitOp::SetUpstream {
                        branch: name,
                        upstream: None,
                    }),
                    false,
                    cx,
                );
            }
            MenuAction::RequestDeleteRemoteBranch(name) => {
                self.request_delete_remote_branch(name, cx)
            }
            MenuAction::PushTags(tag) => self.push_tags(tag, cx),
        }
        cx.notify();
    }

    pub fn select_commit(&mut self, id: String, cx: &mut Context<Self>) {
        if self.selected_commit.as_deref() == Some(id.as_str()) && self.commit_detail.is_some() {
            return;
        }
        self.selected_commit = Some(id);
        self.commit_detail = None;
        // The live snapshot resolves preview selections after a rewrite.
        if self.loaded {
            self.load_commit_detail(cx);
        }
        cx.notify();
    }

    /// Select a changed file, showing its unstaged changes when it has
    /// any (else the staged ones).
    pub fn select_file(&mut self, path: String, cx: &mut Context<Self>) {
        let side = match self.snapshot.files.iter().find(|f| f.path == path) {
            Some(f) if !f.unstaged && f.staged => ChangeSide::Staged,
            _ => ChangeSide::Unstaged,
        };
        self.select_file_side(path, side, cx);
    }

    /// Select a changed file in the Staged or Unstaged list.
    pub fn select_file_side(&mut self, path: String, side: ChangeSide, cx: &mut Context<Self>) {
        if self.selected_file.as_deref() == Some(path.as_str())
            && self.selected_side == side
            && self.file_diff.is_some()
        {
            return;
        }
        self.selected_file = Some(path);
        self.selected_side = side;
        self.file_diff = None;
        self.file_diff_fingerprint = None;
        self.load_selected_file_diff(cx);
        cx.notify();
    }

    /// The selected file's `hunk`th hunk as a standalone patch, if hunks of
    /// this file can be staged (Git, tracked, not conflicted).
    pub(crate) fn hunk_patch(&self, hunk: usize) -> Option<Vec<u8>> {
        if self.repo.kind != VcsKind::Git {
            return None;
        }
        let path = self.selected_file.as_ref()?;
        let file = self.snapshot.files.iter().find(|f| &f.path == path)?;
        if matches!(file.status, FileStatus::Untracked | FileStatus::Conflicted) {
            return None;
        }
        diff::hunk_patch(&self.file_diff.as_ref()?.raw, hunk)
    }

    pub fn stage_hunk(&mut self, hunk: usize, cx: &mut Context<Self>) {
        self.apply_hunk("Stage hunk", hunk, true, false, cx);
    }

    pub fn unstage_hunk(&mut self, hunk: usize, cx: &mut Context<Self>) {
        self.apply_hunk("Unstage hunk", hunk, true, true, cx);
    }

    fn apply_hunk(
        &mut self,
        label: &str,
        hunk: usize,
        cached: bool,
        reverse: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(patch) = self.hunk_patch(hunk) else {
            self.emit_toast(
                "This change cannot be split into hunks".to_string(),
                true,
                cx,
            );
            return;
        };
        let op = Op::Git(GitOp::ApplyPatch {
            patch,
            cached,
            reverse,
        });
        self.run_op(label, op, false, cx);
    }

    /// Ask before throwing a hunk's working-tree changes away.
    pub fn request_discard_hunk(&mut self, hunk: usize, cx: &mut Context<Self>) {
        let Some(patch) = self.hunk_patch(hunk) else {
            return;
        };
        let tab = cx.entity();
        let path = self.selected_file.clone().unwrap_or_default();
        cx.emit(RepoEvent::Confirm(ConfirmDialog {
            title: "Discard hunk".to_string(),
            message: format!("Discard this hunk's changes to `{path}`? They cannot be recovered."),
            confirm_label: "Discard hunk".to_string(),
            kind: ConfirmKind::DiscardHunk { tab, patch },
        }));
    }

    pub fn execute_discard_hunk(&mut self, patch: Vec<u8>, cx: &mut Context<Self>) {
        let op = Op::Git(GitOp::ApplyPatch {
            patch,
            cached: false,
            reverse: true,
        });
        self.run_op("Discard hunk", op, false, cx);
    }

    /// The commit message: the summary line, a blank line, the description.
    pub(crate) fn composed_message(&self, cx: &App) -> String {
        let summary = self.commit_summary.read(cx).text().trim().to_string();
        let body = self.commit_message.read(cx).text().trim().to_string();
        match (summary.is_empty(), body.is_empty()) {
            (false, false) => format!("{summary}\n\n{body}"),
            (false, true) => summary,
            (true, _) => body,
        }
    }

    /// Fill the composer from a whole message (first line = summary).
    pub(crate) fn set_composed_message(&mut self, message: &str, cx: &mut Context<Self>) {
        let (summary, body) = match message.split_once('\n') {
            Some((summary, body)) => (summary.trim().to_string(), body.trim().to_string()),
            None => (message.trim().to_string(), String::new()),
        };
        self.commit_summary
            .update(cx, |ed, cx| ed.set_text(summary, cx));
        self.commit_message
            .update(cx, |ed, cx| ed.set_text(body, cx));
    }

    pub fn move_commit_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.visible_commits.is_empty() {
            return;
        }
        let current = self
            .selected_commit
            .as_ref()
            .and_then(|id| self.visible_commits.iter().position(|c| &c.id == id));
        let next = match current {
            Some(ix) => {
                (ix as isize + delta).clamp(0, self.visible_commits.len() as isize - 1) as usize
            }
            None => 0,
        };
        let Some(commit) = self.visible_commits.get(next) else {
            return;
        };
        let id = commit.id.clone();
        self.commit_scroll
            .scroll_to_item(next, ScrollStrategy::Nearest);
        self.select_commit(id, cx);
    }

    pub fn copy_text(&mut self, label: &str, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.emit_toast(format!("Copied {label}"), false, cx);
    }

    pub(crate) fn emit_toast(&mut self, message: String, is_error: bool, cx: &mut Context<Self>) {
        cx.emit(RepoEvent::Toast { message, is_error });
    }

    pub(crate) fn busy(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.loaded && self.loading {
            self.emit_toast("Waiting for repository status".to_string(), false, cx);
            return true;
        }
        if self.operation.is_some() {
            self.emit_toast("Another operation is still running…".to_string(), true, cx);
            true
        } else {
            false
        }
    }

    pub(crate) fn run_op(
        &mut self,
        label: &str,
        op: Op,
        clear_message: bool,
        cx: &mut Context<Self>,
    ) {
        // A push the remote may reject for being behind can be retried
        // with a lease.
        let force_retry = self.force_retry_target(&op);
        self.run_op_then(label, op, clear_message, cx, move |this, failed, cx| {
            if failed.is_some()
                && let Some(target) = force_retry
            {
                this.consider_force_retry(target, cx);
            }
        });
    }

    /// [`Self::run_op`], then `then` with the operation's error (None on
    /// success). Returns false when another operation is running (nothing
    /// was started).
    pub(crate) fn run_op_then(
        &mut self,
        label: &str,
        op: Op,
        clear_message: bool,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Option<String>, &mut Context<Self>) + 'static,
    ) -> bool {
        if self.busy(cx) {
            return false;
        }
        // Invalidate any refresh that started before this operation so its
        // stale snapshot cannot overwrite the post-operation state.
        self.load_request += 1;
        self.loading = false;
        self.operation = Some(label.to_string());
        let label = label.to_string();
        cx.notify();
        let repo = self.repo.clone();
        cx.spawn(async move |this, cx| {
            let (op_result, snapshot, state) = cx
                .background_spawn(async move {
                    let op_result = vcs::run_op(&repo, &op);
                    let snapshot = vcs::load(&repo);
                    (
                        op_result,
                        snapshot,
                        crate::watcher::state_fingerprint(&repo),
                    )
                })
                .await;
            this.update(cx, |this, cx| {
                this.operation = None;
                this.state_seen = Some(state);
                this.after_own_activity(cx);
                let mut failed = None;
                match op_result {
                    Ok(output) => {
                        if clear_message {
                            this.amend = false;
                            this.set_composed_message("", cx);
                        }
                        let summary = summarize_output(&output, &label);
                        this.emit_toast(summary, false, cx);
                        match snapshot {
                            Ok(snapshot) => {
                                this.error = None;
                                this.apply_snapshot(snapshot, cx);
                            }
                            Err(err) => {
                                this.error = Some(err);
                                cx.notify();
                            }
                        }
                    }
                    Err(err) => {
                        // Reported by the toast; the status bar's error is
                        // for a repository that cannot be read.
                        crate::askpass::note_failure(&err);
                        this.emit_toast(truncate_output(&err), true, cx);
                        if let Ok(snapshot) = snapshot {
                            this.apply_snapshot(snapshot, cx);
                        } else {
                            cx.notify();
                        }
                        failed = Some(err);
                    }
                }
                then(this, failed, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        true
    }

    // ------------------------------------------------------------------
    // Git / jj actions
    // ------------------------------------------------------------------
    pub fn stage_all(&mut self, cx: &mut Context<Self>) {
        if self.repo.kind == VcsKind::Git {
            self.run_op("Stage all", Op::Git(GitOp::StageAll), false, cx);
        }
    }

    pub fn unstage_all(&mut self, cx: &mut Context<Self>) {
        if self.repo.kind == VcsKind::Git {
            self.run_op("Unstage all", Op::Git(GitOp::UnstageAll), false, cx);
        }
    }

    pub fn stage_file(&mut self, path: String, cx: &mut Context<Self>) {
        self.run_op("Stage file", Op::Git(GitOp::Stage(vec![path])), false, cx);
    }

    pub fn unstage_file(&mut self, path: String, cx: &mut Context<Self>) {
        let mut paths = vec![path.clone()];
        if let Some(file) = self.snapshot.files.iter().find(|f| f.path == path)
            && let Some(orig) = &file.orig_path
            && orig != &path
        {
            paths.push(orig.clone());
        }
        self.run_op("Unstage file", Op::Git(GitOp::Unstage(paths)), false, cx);
    }

    pub fn commit_current(&mut self, cx: &mut Context<Self>) {
        let message = self.composed_message(cx);
        if message.is_empty() {
            self.emit_toast("Enter a commit message first".to_string(), true, cx);
            return;
        }
        let op = match self.repo.kind {
            VcsKind::Git => Op::Git(GitOp::Commit {
                message,
                amend: self.amend,
            }),
            VcsKind::Jj => Op::Jj(JjOp::Commit(message)),
        };
        self.run_op("Commit", op, true, cx);
    }

    pub fn jj_describe(&mut self, cx: &mut Context<Self>) {
        let message = self.composed_message(cx);
        if message.is_empty() {
            self.emit_toast("Enter a description first".to_string(), true, cx);
            return;
        }
        self.run_op("Describe", Op::Jj(JjOp::Describe(message)), true, cx);
    }

    /// Open the description editor for any change, filled with its
    /// current description (loaded first: summaries are only first lines).
    pub fn request_describe(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(commit) = self.snapshot.commits.iter().find(|c| c.id == id).cloned() else {
            return;
        };
        self.describe_request += 1;
        let request = self.describe_request;
        let repo = self.repo.clone();
        cx.spawn(async move |this, cx| {
            let message = cx
                .background_spawn({
                    let commit = commit.clone();
                    async move { vcs::load_commit_message(&repo, &commit) }
                })
                .await;
            this.update(cx, |this, cx| {
                // A later Describe replaced this one.
                if this.describe_request != request {
                    return;
                }
                match message {
                    Ok(message) => this.open_describe(&commit, message.trim_end().to_string(), cx),
                    Err(err) => this.emit_toast(err, true, cx),
                }
            })
            .ok();
        })
        .detach();
    }

    fn open_describe(&mut self, commit: &Commit, message: String, cx: &mut Context<Self>) {
        let label = commit
            .short_change_id()
            .map(|c| c.chars().take(8).collect())
            .unwrap_or_else(|| commit.short_id.clone());
        cx.emit(RepoEvent::Describe {
            tab: cx.entity(),
            // By change id: the commit id goes stale as soon as the working
            // copy is snapshotted again, and describing a stale commit id
            // makes the change divergent. jj refuses a divergent change id.
            rev: commit
                .change_id
                .clone()
                .unwrap_or_else(|| commit.id.clone()),
            commit: commit.id.clone(),
            label,
            original: message.clone(),
            message,
        });
    }

    /// Save a description. Returns false when nothing was started (another
    /// operation is running), so the dialog can stay open. If jj refuses
    /// (an immutable commit, say), the dialog reopens with the text.
    pub fn describe_change(
        &mut self,
        rev: String,
        commit: String,
        original: String,
        message: String,
        cx: &mut Context<Self>,
    ) -> bool {
        // As typed: only trailing whitespace goes (jj adds the final newline).
        let message = message.trim_end().to_string();
        if message == original {
            return true;
        }
        let op = Op::Jj(JjOp::DescribeRev {
            rev,
            message: message.clone(),
        });
        self.run_op_then("Describe", op, false, cx, move |this, failed, cx| {
            if failed.is_some()
                && let Some(commit) = this
                    .snapshot
                    .commits
                    .iter()
                    .find(|c| c.id == commit)
                    .cloned()
            {
                this.open_describe(&commit, message, cx);
            }
        })
    }

    /// The loaded ancestors of the working copy (commit ids, jj).
    fn working_copy_ancestors(&self) -> HashSet<String> {
        let commits = &self.snapshot.commits;
        let by_id: HashMap<&str, &Commit> = commits.iter().map(|c| (c.id.as_str(), c)).collect();
        let mut ancestors = HashSet::new();
        let mut stack: Vec<&str> = commits
            .iter()
            .filter(|c| c.is_working_copy)
            .flat_map(|c| c.parents.iter().map(String::as_str))
            .collect();
        while let Some(id) = stack.pop() {
            if ancestors.insert(id.to_string())
                && let Some(commit) = by_id.get(id)
            {
                stack.extend(commit.parents.iter().map(String::as_str));
            }
        }
        ancestors
    }

    /// Ask where to rebase. `trunk()` is offered unless it means the root
    /// commit (a repository without a remote main branch), checked first.
    fn prompt_jj_rebase(
        &mut self,
        mode: crate::vcs::JjRebaseMode,
        rev: String,
        cx: &mut Context<Self>,
    ) {
        let repo = self.repo.clone();
        cx.spawn(async move |this, cx| {
            let trunk_is_root = cx
                .background_spawn(async move { vcs::jj::trunk_is_root(&repo) })
                .await;
            this.update(cx, |this, cx| {
                this.open_jj_rebase_prompt(mode, rev, !trunk_is_root, cx)
            })
            .ok();
        })
        .detach();
    }

    fn open_jj_rebase_prompt(
        &mut self,
        mode: crate::vcs::JjRebaseMode,
        rev: String,
        offer_trunk: bool,
        cx: &mut Context<Self>,
    ) {
        use crate::vcs::JjRebaseMode;
        let tab = cx.entity();
        let input = cx.new(|cx| {
            let mut editor = Editor::new("bookmark, change id or revset", false, cx);
            if offer_trunk {
                editor.set_text("trunk()", cx);
            }
            editor
        });
        let short: String = rev.chars().take(8).collect();
        let what = match mode {
            JjRebaseMode::Revision => {
                format!("{short} alone (its descendants move onto its parent)")
            }
            JjRebaseMode::Source => format!("{short} and its descendants"),
            JjRebaseMode::Branch => format!("the branch containing {short}"),
        };
        let trunk = if offer_trunk {
            " trunk() is the main branch;"
        } else {
            ""
        };
        cx.emit(RepoEvent::Prompt(PromptDialog {
            title: "Rebase".to_string(),
            description: format!(
                "Rebase {what} onto a bookmark, change id or revset ({trunk} several commits make it a merge):"
            ),
            confirm_label: "Rebase".to_string(),
            input,
            kind: PromptKind::JjRebase { tab, mode, rev },
        }));
    }

    /// Returns false (with a toast) when nothing was started.
    pub fn jj_rebase(
        &mut self,
        mode: crate::vcs::JjRebaseMode,
        rev: String,
        onto: String,
        cx: &mut Context<Self>,
    ) -> bool {
        let onto = onto.trim().to_string();
        if onto.is_empty() {
            self.emit_toast("Enter where to rebase onto".to_string(), true, cx);
            return false;
        }
        if self.busy(cx) {
            return false;
        }
        self.run_op(
            "Rebase",
            Op::Jj(JjOp::Rebase { mode, rev, onto }),
            false,
            cx,
        );
        true
    }

    /// Ask before putting the repository back as it was after operation
    /// `id` (or a prefix of it).
    pub fn request_op_restore(&mut self, id: String, cx: &mut Context<Self>) {
        let ops = &self.snapshot.operations;
        let Some(index) = ops.iter().position(|op| op.id.starts_with(&id)) else {
            return;
        };
        if index == 0 {
            self.emit_toast("That is the current state already".to_string(), false, cx);
            return;
        }
        let op = ops[index].clone();
        let tab = cx.entity();
        cx.emit(RepoEvent::Confirm(ConfirmDialog {
            title: "Restore to an earlier operation".to_string(),
            message: format!(
                "Put the repository back as it was after operation {} ({}, {})? Later changes to changes and bookmarks are undone, files in the working copy go back on disk, and jj's view of remote bookmarks goes back too (fetch again afterwards). It is itself an operation, so it can be undone.",
                &op.id[..op.id.len().min(12)],
                op.description,
                op.ago
            ),
            confirm_label: "Restore".to_string(),
            kind: ConfirmKind::JjOpRestore { tab, id: op.id },
        }));
    }

    /// Ask before undoing operation `id` (or a prefix of it) alone.
    pub fn request_op_revert(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(op) = self
            .snapshot
            .operations
            .iter()
            .find(|op| op.id.starts_with(&id))
            .cloned()
        else {
            return;
        };
        let tab = cx.entity();
        // Reverting a snapshot throws away the edits it recorded.
        let effect = if op.description.starts_with("snapshot working copy") {
            "This discards the uncommitted edits that snapshot recorded: those files change back (or are deleted) on disk."
        } else {
            "Later operations are kept, but files in the working copy may change, and what depends on this operation may end up conflicted."
        };
        cx.emit(RepoEvent::Confirm(ConfirmDialog {
            title: "Revert operation".to_string(),
            message: format!(
                "Undo operation {} ({}, {}) on its own? {effect} It can be undone from the operation log.",
                &op.id[..op.id.len().min(12)],
                op.description,
                op.ago
            ),
            confirm_label: "Revert".to_string(),
            kind: ConfirmKind::JjOpRevert { tab, id: op.id },
        }));
    }

    pub fn jj_op_restore(&mut self, id: String, cx: &mut Context<Self>) {
        self.run_op("Restore operation", Op::Jj(JjOp::OpRestore(id)), false, cx);
    }

    pub fn jj_op_revert(&mut self, id: String, cx: &mut Context<Self>) {
        self.run_op("Revert operation", Op::Jj(JjOp::OpRevert(id)), false, cx);
    }

    pub fn jj_new(&mut self, cx: &mut Context<Self>) {
        self.run_op("New change", Op::Jj(JjOp::New), false, cx);
    }

    pub fn jj_squash(&mut self, cx: &mut Context<Self>) {
        self.run_op("Squash", Op::Jj(JjOp::Squash), false, cx);
    }

    pub fn jj_undo(&mut self, cx: &mut Context<Self>) {
        self.run_op("Undo", Op::Jj(JjOp::Undo), false, cx);
    }

    pub fn jj_edit(&mut self, rev: String, cx: &mut Context<Self>) {
        self.run_op("Edit (checkout)", Op::Jj(JjOp::Edit(rev)), false, cx);
    }

    pub fn create_branch(&mut self, name: String, cx: &mut Context<Self>) {
        self.run_op(
            "Create branch",
            Op::Git(GitOp::CreateBranch(name)),
            false,
            cx,
        );
    }

    pub fn create_bookmark(&mut self, name: String, rev: String, cx: &mut Context<Self>) {
        self.run_op(
            "Create bookmark",
            Op::Jj(JjOp::BookmarkCreate { name, rev }),
            false,
            cx,
        );
    }

    pub fn stash_push(&mut self, message: String, cx: &mut Context<Self>) {
        self.run_op("Stash", Op::Git(GitOp::StashPush(message)), false, cx);
    }

    fn stash_id(&self, index: usize) -> Option<String> {
        self.snapshot.stashes.get(index).map(|s| s.commit.clone())
    }

    pub fn stash_pop(&mut self, index: usize, cx: &mut Context<Self>) {
        let id = self.stash_id(index);
        self.run_op(
            "Pop stash",
            Op::Git(GitOp::StashPop { index, id }),
            false,
            cx,
        );
    }

    pub fn stash_drop(&mut self, index: usize, cx: &mut Context<Self>) {
        let id = self.stash_id(index);
        self.run_op(
            "Drop stash",
            Op::Git(GitOp::StashDrop { index, id }),
            false,
            cx,
        );
    }

    pub fn stash_drop_at(&mut self, index: usize, id: Option<String>, cx: &mut Context<Self>) {
        self.run_op(
            "Drop stash",
            Op::Git(GitOp::StashDrop { index, id }),
            false,
            cx,
        );
    }

    pub fn checkout_branch(&mut self, name: String, cx: &mut Context<Self>) {
        self.run_op(
            "Checkout",
            Op::Shared(SharedOp::CheckoutBranch(name)),
            false,
            cx,
        );
    }

    pub fn fetch(&mut self, cx: &mut Context<Self>) {
        match self.repo.kind {
            VcsKind::Git => self.run_op("Fetch", Op::Git(GitOp::Fetch), false, cx),
            VcsKind::Jj => self.run_op("Fetch", Op::Jj(JjOp::GitFetch), false, cx),
        }
    }

    pub fn pull(&mut self, cx: &mut Context<Self>) {
        if self.repo.kind == VcsKind::Git {
            self.run_op("Pull", Op::Git(GitOp::Pull), false, cx);
        }
    }

    pub fn push(&mut self, cx: &mut Context<Self>) {
        match self.repo.kind {
            VcsKind::Git => {
                // A branch with no upstream: ask where to push it first.
                let current = self
                    .snapshot
                    .branches
                    .iter()
                    .find(|b| b.is_current && !b.is_remote)
                    .map(|b| b.name.clone());
                if let Some(branch) = current
                    && self.snapshot.upstream.is_none()
                {
                    self.prompt_push_upstream(branch, cx);
                    return;
                }
                self.run_op("Push", Op::Git(GitOp::Push), false, cx)
            }
            VcsKind::Jj => self.jj_push(cx),
        }
    }

    pub fn execute_discard(
        &mut self,
        path: String,
        orig_path: Option<String>,
        untracked: bool,
        cx: &mut Context<Self>,
    ) {
        self.run_op(
            "Discard file",
            Op::Git(GitOp::DiscardFile {
                path,
                orig_path,
                untracked,
            }),
            false,
            cx,
        );
    }

    pub fn execute_jj_restore(
        &mut self,
        path: String,
        orig_path: Option<String>,
        cx: &mut Context<Self>,
    ) {
        // A rename is undone on both sides: the new path goes, the old returns.
        let mut paths = vec![path];
        paths.extend(orig_path.filter(|orig| !paths.contains(orig)));
        self.run_op("Restore file", Op::Jj(JjOp::RestoreFiles(paths)), false, cx);
    }

    pub fn execute_delete_branch(&mut self, name: String, cx: &mut Context<Self>) {
        self.run_op(
            "Delete branch",
            Op::Git(GitOp::DeleteBranch(name)),
            false,
            cx,
        );
    }

    pub fn execute_delete_bookmark(&mut self, name: String, cx: &mut Context<Self>) {
        self.run_op(
            "Delete bookmark",
            Op::Jj(JjOp::BookmarkDelete(name)),
            false,
            cx,
        );
    }

    pub fn execute_abandon(&mut self, id: String, cx: &mut Context<Self>) {
        self.run_op("Abandon commit", Op::Jj(JjOp::Abandon(id)), false, cx);
    }

    // ------------------------------------------------------------------
    // Dialogs
    // ------------------------------------------------------------------
    // ------------------------------------------------------------------
    // Extended operations (SourceGit parity)
    // ------------------------------------------------------------------
    pub fn create_branch_at(&mut self, name: String, rev: String, cx: &mut Context<Self>) {
        let op = match self.repo.kind {
            VcsKind::Git => Op::Shared(SharedOp::BranchAt { name, rev }),
            VcsKind::Jj => Op::Jj(JjOp::BookmarkCreate { name, rev }),
        };
        self.run_op("Create branch", op, false, cx);
    }

    pub fn create_tag(&mut self, name: String, rev: String, cx: &mut Context<Self>) {
        self.run_op(
            "Create tag",
            Op::Shared(SharedOp::CreateTag { name, rev }),
            false,
            cx,
        );
    }

    pub fn delete_tag(&mut self, name: String, cx: &mut Context<Self>) {
        self.run_op(
            "Delete tag",
            Op::Shared(SharedOp::DeleteTag(name)),
            false,
            cx,
        );
    }

    pub fn add_remote(&mut self, name: String, url: String, cx: &mut Context<Self>) {
        self.run_op(
            "Add remote",
            Op::Shared(SharedOp::AddRemote { name, url }),
            false,
            cx,
        );
    }

    pub fn remove_remote(&mut self, name: String, cx: &mut Context<Self>) {
        self.run_op(
            "Remove remote",
            Op::Shared(SharedOp::RemoveRemote(name)),
            false,
            cx,
        );
    }

    pub fn fetch_remote(&mut self, name: String, cx: &mut Context<Self>) {
        self.run_op(
            "Fetch remote",
            Op::Shared(SharedOp::FetchRemote(name)),
            false,
            cx,
        );
    }

    pub fn prune_remote(&mut self, name: String, cx: &mut Context<Self>) {
        self.run_op("Prune remote", Op::Git(GitOp::PruneRemote(name)), false, cx);
    }

    pub fn stash_apply(&mut self, index: usize, cx: &mut Context<Self>) {
        let id = self.stash_id(index);
        self.run_op(
            "Apply stash",
            Op::Git(GitOp::StashApply { index, id }),
            false,
            cx,
        );
    }

    pub fn stash_clear(&mut self, cx: &mut Context<Self>) {
        self.run_op("Clear stashes", Op::Git(GitOp::StashClear), false, cx);
    }

    pub fn checkout_detached(&mut self, rev: String, cx: &mut Context<Self>) {
        let op = match self.repo.kind {
            VcsKind::Git => Op::Shared(SharedOp::CheckoutDetached(rev)),
            VcsKind::Jj => Op::Jj(JjOp::Edit(rev)),
        };
        self.run_op("Checkout", op, false, cx);
    }

    pub fn cherry_pick(&mut self, rev: String, cx: &mut Context<Self>) {
        self.run_op("Cherry-pick", Op::Git(GitOp::CherryPick(rev)), false, cx);
    }

    pub fn revert_commit(&mut self, rev: String, cx: &mut Context<Self>) {
        self.run_op("Revert", Op::Git(GitOp::Revert(rev)), false, cx);
    }

    pub fn reset_to(&mut self, rev: String, mode: ResetMode, cx: &mut Context<Self>) {
        self.run_op("Reset", Op::Git(GitOp::Reset { rev, mode }), false, cx);
    }

    pub fn merge_commit(&mut self, rev: String, cx: &mut Context<Self>) {
        self.run_op("Merge", Op::Git(GitOp::Merge(rev)), false, cx);
    }

    pub fn rebase_onto(&mut self, rev: String, cx: &mut Context<Self>) {
        self.run_op("Rebase", Op::Git(GitOp::Rebase(rev)), false, cx);
    }

    pub fn continue_operation(&mut self, cx: &mut Context<Self>) {
        let Some(kind) = self.snapshot.in_progress else {
            self.emit_toast("No operation is in progress".to_string(), true, cx);
            return;
        };
        self.run_op(
            "Continue",
            Op::Git(GitOp::ContinueOperation(kind)),
            false,
            cx,
        );
    }

    pub fn abort_operation(&mut self, cx: &mut Context<Self>) {
        let Some(kind) = self.snapshot.in_progress else {
            self.emit_toast("No operation is in progress".to_string(), true, cx);
            return;
        };
        self.run_op("Abort", Op::Git(GitOp::AbortOperation(kind)), false, cx);
    }

    pub fn request_abort_operation(&mut self, cx: &mut Context<Self>) {
        let Some(kind) = self.snapshot.in_progress else {
            self.emit_toast("No operation is in progress".to_string(), true, cx);
            return;
        };
        let tab = cx.entity();
        cx.emit(RepoEvent::Confirm(ConfirmDialog {
            title: format!("Abort {}", kind.name()),
            message: format!(
                "Abort the in-progress {}? Conflict resolution done so far will be discarded.",
                kind.name()
            ),
            confirm_label: format!("Abort {}", kind.name()),
            kind: ConfirmKind::AbortOperation { tab },
        }));
    }

    pub fn skip_operation(&mut self, cx: &mut Context<Self>) {
        let Some(kind) = self.snapshot.in_progress else {
            self.emit_toast("No operation is in progress".to_string(), true, cx);
            return;
        };
        if kind == InProgressKind::Merge {
            self.emit_toast(
                "Skip is not supported for a merge in progress".to_string(),
                true,
                cx,
            );
            return;
        }
        self.run_op("Skip", Op::Git(GitOp::SkipOperation(kind)), false, cx);
    }

    pub fn duplicate_commit(&mut self, rev: String, cx: &mut Context<Self>) {
        self.run_op("Duplicate", Op::Jj(JjOp::Duplicate(rev)), false, cx);
    }

    pub fn new_child_commit(&mut self, rev: String, cx: &mut Context<Self>) {
        self.run_op("New child change", Op::Jj(JjOp::NewChild(rev)), false, cx);
    }

    pub fn prompt_branch_at(&mut self, rev: String, cx: &mut Context<Self>) {
        let tab = cx.entity();
        let short: String = rev.chars().take(8).collect();
        let noun = if self.repo.kind == VcsKind::Jj {
            "bookmark"
        } else {
            "branch"
        };
        let input = cx.new(|cx| Editor::new("branch-name", false, cx));
        cx.emit(RepoEvent::Prompt(PromptDialog {
            title: "Create branch at commit".to_string(),
            description: format!("Create a {noun} at {short}."),
            confirm_label: "Create".to_string(),
            input,
            kind: PromptKind::BranchAt { tab, rev },
        }));
    }

    pub fn prompt_new_tag(&mut self, rev: String, cx: &mut Context<Self>) {
        let tab = cx.entity();
        let short: String = rev.chars().take(8).collect();
        let input = cx.new(|cx| Editor::new("tag-name", false, cx));
        cx.emit(RepoEvent::Prompt(PromptDialog {
            title: "Create tag".to_string(),
            description: format!("Create a new tag at {short}."),
            confirm_label: "Create tag".to_string(),
            input,
            kind: PromptKind::NewTag { tab, rev },
        }));
    }

    pub fn prompt_compare(&mut self, text: String, cx: &mut Context<Self>) {
        let tab = cx.entity();
        let input = cx.new(|cx| {
            let mut editor = Editor::new("main...feature", false, cx);
            editor.set_text(text, cx);
            editor
        });
        cx.emit(RepoEvent::Prompt(PromptDialog {
            title: "Compare".to_string(),
            description: "Two revisions: base..target for every difference between them, \
                          base...target for what the target changed since it branched off."
                .to_string(),
            confirm_label: "Compare".to_string(),
            input,
            kind: PromptKind::Compare { tab },
        }));
    }

    pub fn prompt_save_patch(&mut self, rev: String, cx: &mut Context<Self>) {
        let tab = cx.entity();
        let short: String = rev.chars().take(8).collect();
        let input = cx.new(|cx| Editor::new("~/commit.patch", false, cx));
        cx.emit(RepoEvent::Prompt(PromptDialog {
            title: "Save commit as patch".to_string(),
            description: format!("Write the patch for {short} to a file."),
            confirm_label: "Save patch".to_string(),
            input,
            kind: PromptKind::SavePatch { tab, rev },
        }));
    }

    /// jj: resolve the push remote (`git.push`, else `origin`, else the only
    /// remote; None when ambiguous) in the background, then continue.
    fn with_jj_push_remote(
        &mut self,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Option<String>, &mut Context<Self>) + 'static,
    ) {
        let repo = self.repo.clone();
        let remotes: Vec<String> = self
            .snapshot
            .remotes
            .iter()
            .map(|r| r.name.clone())
            .collect();
        self.resolving_push = true;
        cx.spawn(async move |this, cx| {
            let remote = cx
                .background_spawn(async move { vcs::jj::push_remote(&repo, &remotes) })
                .await;
            this.update(cx, |this, cx| {
                this.resolving_push = false;
                then(this, remote, cx)
            })
            .ok();
        })
        .detach();
    }

    /// jj Push: a plain push skips bookmarks the remote does not have, so
    /// when one on the working-copy change or its parent is new, ask first.
    fn jj_push(&mut self, cx: &mut Context<Self>) {
        self.with_jj_push_remote(cx, |this, remote, cx| {
            match this.new_bookmark_to_push(remote.as_deref()) {
                Some(name) => this.prompt_push_bookmark(name, remote, cx),
                None => this.run_op("Push", Op::Jj(JjOp::GitPush), false, cx),
            }
        });
    }

    /// The remote bookmark `name@remote`, if jj knows it.
    fn jj_remote_bookmark(&self, name: &str, remote: &str) -> Option<&crate::vcs::Branch> {
        self.snapshot
            .branches
            .iter()
            .find(|b| b.jj_remote() == Some(remote) && b.jj_local_name() == name)
    }

    /// jj: a local bookmark on the working-copy change or its parent (what
    /// was just worked on) that `remote` does not track yet. Bookmarks
    /// elsewhere are left alone: Push never nags about old local-only ones.
    fn new_bookmark_to_push(&self, remote: Option<&str>) -> Option<String> {
        if self.snapshot.remotes.is_empty() {
            return None;
        }
        let working = self.snapshot.commits.iter().find(|c| c.is_working_copy)?;
        let mut near = vec![working.id.as_str()];
        near.extend(working.parents.iter().map(String::as_str));
        let tracked_on = |name: &str| match remote {
            Some(remote) => self
                .jj_remote_bookmark(name, remote)
                .is_some_and(|b| b.tracked),
            None => self
                .snapshot
                .branches
                .iter()
                .any(|b| b.tracked && b.jj_remote().is_some() && b.jj_local_name() == name),
        };
        let mut candidates: Vec<&crate::vcs::Branch> = self
            .snapshot
            .branches
            .iter()
            .filter(|b| !b.is_remote && !b.conflict && b.target != "-")
            .filter(|b| !tracked_on(&b.name))
            .filter(|b| near.iter().any(|id| id.starts_with(&b.target)))
            .collect();
        // The working copy's own bookmark first, then its parent's.
        candidates.sort_by_key(|b| !working.id.starts_with(&b.target));
        candidates.first().map(|b| b.name.clone())
    }

    fn prompt_push_bookmark(
        &mut self,
        name: String,
        remote: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let tab = cx.entity();
        let shown_remote = remote
            .clone()
            .or_else(|| self.snapshot.remotes.first().map(|r| r.name.clone()))
            .unwrap_or_else(|| "origin".to_string());
        let target = format!("{name}@{shown_remote}");
        let input = cx.new(|cx| {
            let mut editor = Editor::new(target.clone(), false, cx);
            editor.set_text(target.clone(), cx);
            editor
        });
        cx.emit(RepoEvent::Prompt(PromptDialog {
            title: "Push bookmark".to_string(),
            description: format!(
                "`{name}` is not on {shown_remote} yet. Push it as bookmark@remote (it is created there and tracked), then the other tracked bookmarks:"
            ),
            confirm_label: "Push".to_string(),
            input,
            kind: PromptKind::PushBookmark { tab, remote },
        }));
    }

    /// Push `name@remote` (or `name` to `default_remote`). Returns false
    /// (with a toast) when the target is not valid, so the prompt can stay.
    pub fn jj_push_bookmark_to(
        &mut self,
        target: &str,
        default_remote: Option<String>,
        and_tracked: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let target = target.trim();
        let known = |remote: &str| self.snapshot.remotes.iter().any(|r| r.name == remote);
        let (name, remote) = match target.rsplit_once('@') {
            Some((name, remote)) if known(remote) => (name.to_string(), Some(remote.to_string())),
            _ => (target.to_string(), default_remote),
        };
        let Some(remote) = remote else {
            self.emit_toast(
                "There are several remotes: write the bookmark as name@remote".to_string(),
                true,
                cx,
            );
            return false;
        };
        let local = self
            .snapshot
            .branches
            .iter()
            .find(|b| !b.is_remote && b.name == name);
        match local {
            None => {
                self.emit_toast(format!("There is no local bookmark `{name}`"), true, cx);
                return false;
            }
            Some(b) if b.conflict => {
                self.emit_toast(
                    format!("`{name}` is conflicted: resolve it before pushing"),
                    true,
                    cx,
                );
                return false;
            }
            Some(_) => {}
        }
        // A remote bookmark that exists but is not tracked: jj refuses to
        // push over it until it is tracked.
        let track = self
            .jj_remote_bookmark(&name, &remote)
            .is_some_and(|b| !b.tracked);
        self.run_op(
            "Push",
            Op::Jj(JjOp::PushBookmark {
                name,
                remote: Some(remote),
                track,
                and_tracked,
            }),
            false,
            cx,
        );
        true
    }

    /// jj: change ids shared by several visible commits (divergent).
    pub(crate) fn divergent_changes(&self) -> Vec<String> {
        let mut seen = HashSet::new();
        let mut divergent = Vec::new();
        for change in self
            .snapshot
            .commits
            .iter()
            .filter_map(|c| c.change_id.as_ref())
        {
            if !seen.insert(change) && !divergent.contains(change) {
                divergent.push(change.clone());
            }
        }
        divergent
    }

    /// Returns false (with a toast) when nothing was started.
    pub fn jj_squash_into(
        &mut self,
        from: String,
        into: Option<String>,
        paths: Vec<String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let into = into.map(|i| i.trim().to_string());
        if into.as_deref() == Some("") {
            self.emit_toast("Enter which change to squash into".to_string(), true, cx);
            return false;
        }
        if self.busy(cx) {
            return false;
        }
        self.run_op(
            "Squash",
            Op::Jj(JjOp::SquashInto { from, into, paths }),
            false,
            cx,
        );
        true
    }

    pub fn jj_split(
        &mut self,
        rev: String,
        message: String,
        paths: Vec<String>,
        cx: &mut Context<Self>,
    ) -> bool {
        if paths.is_empty() {
            self.emit_toast("Tick the files to split off".to_string(), true, cx);
            return false;
        }
        if message.trim().is_empty() {
            self.emit_toast("Describe the part you split off".to_string(), true, cx);
            return false;
        }
        if self.busy(cx) {
            return false;
        }
        self.run_op(
            "Split",
            Op::Jj(JjOp::Split {
                rev,
                message,
                paths,
            }),
            false,
            cx,
        );
        true
    }

    fn prompt_squash_into(&mut self, rev: String, cx: &mut Context<Self>) {
        let tab = cx.entity();
        let input = cx.new(|cx| Editor::new("bookmark, change id or revset", false, cx));
        let short: String = rev.chars().take(8).collect();
        cx.emit(RepoEvent::Prompt(PromptDialog {
            title: "Squash into".to_string(),
            description: format!(
                "Move all of {short}'s changes into (a bookmark, change id or revset); the descriptions are combined:"
            ),
            confirm_label: "Squash".to_string(),
            input,
            kind: PromptKind::SquashInto { tab, rev },
        }));
    }

    /// Load the files a change modifies, then open the dialog to split
    /// some off or squash them into the parent.
    fn request_choose_files(&mut self, rev: String, cx: &mut Context<Self>) {
        let repo = self.repo.clone();
        let query = rev.clone();
        cx.spawn(async move |this, cx| {
            let files = cx
                .background_spawn(async move { vcs::jj::changed_paths(&repo, &query) })
                .await;
            this.update(cx, |this, cx| match files {
                Ok(files) if files.is_empty() => {
                    this.emit_toast("That change has no file changes".to_string(), true, cx)
                }
                Ok(files) => cx.emit(RepoEvent::ChooseFiles {
                    tab: cx.entity(),
                    rev,
                    files,
                }),
                Err(err) => this.emit_toast(err, true, cx),
            })
            .ok();
        })
        .detach();
    }

    /// jj: how to name the working copy and its (first) parent in a
    /// command: `@` and `@-`, which jj resolves after snapshotting, so they
    /// work even when the change ids are divergent or the working copy was
    /// rewritten since the last refresh. A merge's first parent is named by
    /// change id (or commit id when that is divergent).
    fn jj_working_copy_changes(&self) -> Option<(String, Option<String>)> {
        if self.repo.kind != VcsKind::Jj {
            return None;
        }
        let commits = &self.snapshot.commits;
        let working = commits.iter().find(|c| c.is_working_copy)?;
        let parent = match working.parents.as_slice() {
            [] => None,
            [_] => Some("@-".to_string()),
            [first, ..] => {
                let divergent = self.divergent_changes();
                commits
                    .iter()
                    .find(|c| &c.id == first)
                    .map(|c| match &c.change_id {
                        Some(change) if !divergent.contains(change) => change.clone(),
                        _ => c.id.clone(),
                    })
            }
        };
        Some(("@".to_string(), parent))
    }

    /// jj: tell when `name` exists on a remote without being tracked (a new
    /// local bookmark of that name would not be connected to it).
    fn warn_untracked_remote_namesake(&mut self, name: &str, cx: &mut Context<Self>) {
        let untracked: Vec<String> = self
            .snapshot
            .branches
            .iter()
            .filter(|b| b.jj_remote().is_some() && b.jj_local_name() == name && !b.tracked)
            .map(|b| b.name.clone())
            .collect();
        if let Some(remote) = untracked.first() {
            self.emit_toast(
                format!("`{remote}` exists but is not tracked: Track it to connect it to `{name}`"),
                false,
                cx,
            );
        }
    }

    pub fn jj_set_bookmark(&mut self, name: String, rev: String, cx: &mut Context<Self>) -> bool {
        let name = name.trim().to_string();
        if name.is_empty() {
            self.emit_toast("Enter a bookmark name".to_string(), true, cx);
            return false;
        }
        let is_new = !self
            .snapshot
            .branches
            .iter()
            .any(|b| !b.is_remote && b.name == name);
        let started = self.run_op_started(
            "Move bookmark",
            Op::Jj(JjOp::BookmarkSet {
                name: name.clone(),
                rev,
            }),
            cx,
        );
        if started && is_new {
            self.warn_untracked_remote_namesake(&name, cx);
        }
        started
    }

    /// Ask which bookmark to point at change `rev` (an existing one moves,
    /// a new name creates one).
    fn prompt_move_bookmark(&mut self, rev: String, cx: &mut Context<Self>) {
        let tab = cx.entity();
        // A guess: the only bookmark not already here, else one on the
        // working copy or its parent (what was just worked on).
        let commits = &self.snapshot.commits;
        let here: Option<&str> = commits
            .iter()
            .find(|c| c.change_id.as_deref() == Some(rev.as_str()) || c.id == rev)
            .map(|c| c.id.as_str());
        let points_at =
            |b: &crate::vcs::Branch, id: &str| !b.target.is_empty() && id.starts_with(&b.target);
        let locals: Vec<&crate::vcs::Branch> = self
            .snapshot
            .branches
            .iter()
            .filter(|b| !b.is_remote && b.target != "-")
            .filter(|b| !here.is_some_and(|id| points_at(b, id)))
            .collect();
        let near: Vec<&str> = commits
            .iter()
            .find(|c| c.is_working_copy)
            .map(|c| {
                let mut ids = vec![c.id.as_str()];
                ids.extend(c.parents.iter().map(String::as_str));
                ids
            })
            .unwrap_or_default();
        let guess = match locals.as_slice() {
            [only] => only.name.clone(),
            _ => locals
                .iter()
                .find(|b| near.iter().any(|id| points_at(b, id)))
                .map(|b| b.name.clone())
                .unwrap_or_default(),
        };
        let input = cx.new(|cx| {
            let mut editor = Editor::new("bookmark", false, cx);
            editor.set_text(guess.clone(), cx);
            editor
        });
        let short: String = rev.chars().take(8).collect();
        cx.emit(RepoEvent::Prompt(PromptDialog {
            title: "Move bookmark here".to_string(),
            description: format!(
                "Point a bookmark at {short}: an existing one moves (also backwards or sideways), a new name creates one."
            ),
            confirm_label: "Move".to_string(),
            input,
            kind: PromptKind::MoveBookmark { tab, rev },
        }));
    }

    fn prompt_rename_bookmark(&mut self, name: String, cx: &mut Context<Self>) {
        let tab = cx.entity();
        let input = cx.new(|cx| {
            let mut editor = Editor::new(name.clone(), false, cx);
            editor.set_text(name.clone(), cx);
            editor
        });
        let on_remote = self
            .snapshot
            .branches
            .iter()
            .any(|b| b.tracked && b.jj_local_name() == name && b.jj_remote().is_some());
        cx.emit(RepoEvent::Prompt(PromptDialog {
            title: format!("Rename '{name}'"),
            description: if on_remote {
                "jj renames the local bookmark only: push the new name, and push the old one's deletion, to rename it on the remote."
                    .to_string()
            } else {
                "The new name:".to_string()
            },
            confirm_label: "Rename".to_string(),
            input,
            kind: PromptKind::RenameBookmark { tab, old: name },
        }));
    }

    pub fn jj_rename_bookmark(&mut self, old: String, new: String, cx: &mut Context<Self>) -> bool {
        let new = new.trim().to_string();
        if new.is_empty() || new == old {
            self.emit_toast("Enter a new name".to_string(), true, cx);
            return false;
        }
        // A deleted bookmark (still listed while its remote is tracked)
        // does not count: jj renames onto it.
        if self
            .snapshot
            .branches
            .iter()
            .any(|b| !b.is_remote && b.name == new && (b.target != "-" || b.conflict))
        {
            self.emit_toast(format!("`{new}` already exists"), true, cx);
            return false;
        }
        let started = self.run_op_started(
            "Rename bookmark",
            Op::Jj(JjOp::BookmarkRename {
                old,
                new: new.clone(),
            }),
            cx,
        );
        if started {
            self.sidebar_selected = Some(format!("branch:{new}"));
            self.warn_untracked_remote_namesake(&new, cx);
        }
        started
    }

    /// Run an operation; false (with a toast) when none could start
    /// (another is running, or the repository is still loading).
    fn run_op_started(&mut self, label: &str, op: Op, cx: &mut Context<Self>) -> bool {
        if self.busy(cx) {
            return false;
        }
        self.run_op(label, op, false, cx);
        true
    }

    /// Menu: push just this bookmark.
    pub fn jj_push_bookmark(&mut self, name: String, cx: &mut Context<Self>) {
        self.with_jj_push_remote(cx, move |this, remote, cx| {
            this.jj_push_bookmark_to(&name, remote, false, cx);
        });
    }

    /// Push a change (by change id, so a rewrite since the last refresh
    /// pushes the current commit) under a generated `push-...` bookmark.
    pub fn jj_push_change(&mut self, rev: String, cx: &mut Context<Self>) {
        self.with_jj_push_remote(cx, move |this, remote, cx| {
            this.run_op(
                "Push change",
                Op::Jj(JjOp::PushChange { rev, remote }),
                false,
                cx,
            );
        });
    }

    fn prompt_push_upstream(&mut self, branch: String, cx: &mut Context<Self>) {
        let remotes: Vec<&str> = self
            .snapshot
            .remotes
            .iter()
            .map(|r| r.name.as_str())
            .collect();
        let Some(remote) = remotes
            .iter()
            .find(|r| **r == "origin")
            .or_else(|| remotes.first())
            .map(|r| r.to_string())
        else {
            self.emit_toast(
                format!(
                    "`{branch}` has nowhere to go: add a remote first (Remotes > Add Remote...)"
                ),
                true,
                cx,
            );
            return;
        };
        let tab = cx.entity();
        let target = format!("{remote}/{branch}");
        let input = cx.new(|cx| {
            let mut editor = Editor::new(target.clone(), false, cx);
            editor.set_text(target.clone(), cx);
            editor
        });
        cx.emit(RepoEvent::Prompt(PromptDialog {
            title: "Push branch".to_string(),
            description: format!(
                "`{branch}` has no upstream branch yet. Push it to this remote branch and track it:"
            ),
            confirm_label: "Push".to_string(),
            input,
            kind: PromptKind::PushUpstream { tab, branch },
        }));
    }

    pub fn push_set_upstream(
        &mut self,
        target: &str,
        branch: String,
        cx: &mut Context<Self>,
    ) -> bool {
        let remotes: Vec<&str> = self
            .snapshot
            .remotes
            .iter()
            .map(|r| r.name.as_str())
            .collect();
        match vcs::parse_push_target(target, &remotes) {
            Ok((remote, remote_branch)) => {
                let op = Op::Git(GitOp::PushSetUpstream {
                    remote,
                    local: branch,
                    remote_branch,
                });
                self.run_op("Push", op, false, cx);
                true
            }
            Err(err) => {
                self.emit_toast(err, true, cx);
                false
            }
        }
    }

    /// What a push targets, for offering a forced retry when it fails.
    fn force_retry_target(&self, op: &Op) -> Option<RetryTarget> {
        match op {
            Op::Git(GitOp::Push) => {
                let local = self
                    .snapshot
                    .branches
                    .iter()
                    .find(|b| b.is_current && !b.is_remote)?
                    .name
                    .clone();
                Some(RetryTarget::Plain(local))
            }
            Op::Git(GitOp::PushTo {
                remote,
                local,
                remote_branch,
                force: false,
                tags,
                set_upstream,
                ..
            }) => Some(RetryTarget::Known(ForcePushOffer {
                remote: remote.clone(),
                local: local.clone(),
                remote_branch: remote_branch.clone(),
                lease: String::new(),
                tags: *tags,
                set_upstream: *set_upstream,
            })),
            _ => None,
        }
    }

    /// After a failed push: work out (in the background) whether it was
    /// refused because the branch was rewritten — the push destination
    /// git used has a remote-tracking commit the branch does not contain —
    /// and if so offer a lease-protected force for exactly that target.
    fn consider_force_retry(&mut self, target: RetryTarget, cx: &mut Context<Self>) {
        let repo = self.repo.clone();
        self.pending_lookups += 1;
        cx.spawn(async move |this, cx| {
            let offer = cx
                .background_spawn(async move {
                    let mut offer = match target {
                        RetryTarget::Known(offer) => offer,
                        RetryTarget::Plain(local) => {
                            let (remote, remote_branch) =
                                vcs::git::push_destination(&repo, &local)?;
                            ForcePushOffer {
                                remote,
                                local,
                                remote_branch,
                                lease: String::new(),
                                tags: false,
                                set_upstream: false,
                            }
                        }
                    };
                    offer.lease = vcs::git::diverged_from_tracking(
                        &repo,
                        &offer.remote,
                        &offer.remote_branch,
                        &offer.local,
                    )?;
                    Some(offer)
                })
                .await;
            this.update(cx, |this, cx| {
                this.pending_lookups -= 1;
                if let Some(offer) = offer {
                    this.offer_force_push(offer, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn offer_force_push(&mut self, offer: ForcePushOffer, cx: &mut Context<Self>) {
        let tab = cx.entity();
        cx.emit(RepoEvent::Confirm(ConfirmDialog {
            title: "Force push?".to_string(),
            message: format!(
                "{}/{} has commits `{}` does not (this branch was rewritten, by an amend or rebase). Replace them? The push is refused if the remote moved on from {} (what you last fetched) or has commits you never integrated. Fetching and merging or rebasing instead keeps them.",
                offer.remote,
                offer.remote_branch,
                offer.local,
                &offer.lease[..offer.lease.len().min(8)]
            ),
            confirm_label: "Force Push".to_string(),
            kind: ConfirmKind::ForcePush { tab, offer },
        }));
    }

    /// Run a confirmed forced push for exactly the offered target.
    pub fn force_push(&mut self, offer: ForcePushOffer, cx: &mut Context<Self>) {
        self.run_op(
            "Force push",
            Op::Git(GitOp::PushTo {
                remote: offer.remote,
                local: offer.local,
                remote_branch: offer.remote_branch,
                force: true,
                lease: Some(offer.lease),
                tags: offer.tags,
                set_upstream: offer.set_upstream,
            }),
            false,
            cx,
        );
    }

    /// Open the Push... dialog for the current branch (after capturing the
    /// target's remote-tracking commit, which a forced push then leases).
    pub fn open_push_dialog(&mut self, cx: &mut Context<Self>) {
        if self.repo.kind != VcsKind::Git {
            return;
        }
        let Some(branch) = self
            .snapshot
            .branches
            .iter()
            .find(|b| b.is_current && !b.is_remote)
            .map(|b| b.name.clone())
        else {
            self.emit_toast("Check out a branch to push".to_string(), true, cx);
            return;
        };
        let Some(default_remote) = self
            .snapshot
            .remotes
            .iter()
            .find(|r| r.name == "origin")
            .or_else(|| self.snapshot.remotes.first())
            .map(|r| r.name.clone())
        else {
            self.emit_toast(
                "Add a remote first (Remotes > Add Remote...)".to_string(),
                true,
                cx,
            );
            return;
        };
        let target = self
            .snapshot
            .upstream
            .clone()
            .unwrap_or_else(|| format!("{default_remote}/{branch}"));
        let set_upstream = self.snapshot.upstream.is_none();
        let remotes: Vec<String> = self
            .snapshot
            .remotes
            .iter()
            .map(|r| r.name.clone())
            .collect();
        let repo = self.repo.clone();
        self.pending_lookups += 1;
        cx.spawn(async move |this, cx| {
            let lookup = target.clone();
            let lease = cx
                .background_spawn(async move {
                    let names: Vec<&str> = remotes.iter().map(String::as_str).collect();
                    let (remote, remote_branch) = vcs::parse_push_target(&lookup, &names).ok()?;
                    vcs::git::tracking_commit(&repo, &remote, &remote_branch)
                })
                .await;
            this.update(cx, |this, cx| {
                this.pending_lookups -= 1;
                cx.emit(RepoEvent::PushOptions {
                    tab: cx.entity(),
                    branch,
                    lease: lease.map(|oid| (target.clone(), oid)),
                    target,
                    set_upstream,
                });
            })
            .ok();
        })
        .detach();
    }

    /// Open the Pull... dialog for the current branch, its rebase switch
    /// starting from what a plain pull does here.
    pub fn open_pull_dialog(&mut self, cx: &mut Context<Self>) {
        if self.repo.kind != VcsKind::Git {
            return;
        }
        let Some(into) = self
            .snapshot
            .branches
            .iter()
            .find(|b| b.is_current && !b.is_remote)
            .map(|b| b.name.clone())
        else {
            self.emit_toast("Check out a branch to pull into".to_string(), true, cx);
            return;
        };
        if self.snapshot.remotes.is_empty() {
            self.emit_toast(
                "Add a remote first (Remotes > Add Remote...)".to_string(),
                true,
                cx,
            );
            return;
        }
        let remotes: Vec<String> = self
            .snapshot
            .remotes
            .iter()
            .map(|r| r.name.clone())
            .collect();
        let branches: Vec<String> = self
            .snapshot
            .branches
            .iter()
            .filter(|b| b.is_remote)
            .map(|b| b.name.clone())
            .collect();
        let upstream = self.snapshot.upstream.clone();
        let repo = self.repo.clone();
        self.pending_lookups += 1;
        cx.spawn(async move |this, cx| {
            let rebase = cx
                .background_spawn(async move { vcs::git::pull_rebases(&repo) })
                .await;
            this.update(cx, |this, cx| {
                this.pending_lookups -= 1;
                cx.emit(RepoEvent::PullOptions {
                    tab: cx.entity(),
                    into,
                    remotes,
                    branches,
                    upstream,
                    rebase,
                });
            })
            .ok();
        })
        .detach();
    }

    /// Pull `branch` (`remote/name`) from `remote` into the current branch;
    /// false (with a toast) when nothing started.
    pub fn pull_with_options(
        &mut self,
        remote: &str,
        branch: &str,
        rebase: bool,
        autostash: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(remote_branch) = branch
            .strip_prefix(remote)
            .and_then(|rest| rest.strip_prefix('/'))
            .filter(|rest| !rest.is_empty())
        else {
            self.emit_toast(format!("Choose a branch of {remote} to pull"), true, cx);
            return false;
        };
        if self.busy(cx) {
            return false;
        }
        let label = if rebase {
            "Pull (rebase)"
        } else {
            "Pull (merge)"
        };
        self.run_op(
            label,
            Op::Git(GitOp::PullFrom {
                remote: remote.to_string(),
                remote_branch: remote_branch.to_string(),
                rebase,
                autostash,
            }),
            false,
            cx,
        );
        true
    }

    /// Push with options; false (with a toast) when nothing started.
    /// `lease` is the (target, commit) captured when the dialog opened: a
    /// forced push to that target leases that commit.
    #[allow(clippy::too_many_arguments)]
    pub fn push_with_options(
        &mut self,
        local: String,
        target: &str,
        force: bool,
        tags: bool,
        set_upstream: bool,
        lease: Option<(String, String)>,
        cx: &mut Context<Self>,
    ) -> bool {
        let remotes: Vec<&str> = self
            .snapshot
            .remotes
            .iter()
            .map(|r| r.name.as_str())
            .collect();
        let (remote, remote_branch) = match vcs::parse_push_target(target, &remotes) {
            Ok(target) => target,
            Err(err) => {
                self.emit_toast(err, true, cx);
                return false;
            }
        };
        if self.busy(cx) {
            return false;
        }
        let lease = lease
            .filter(|(leased, _)| leased.trim() == target.trim())
            .map(|(_, oid)| oid);
        if set_upstream && remote_branch != local {
            self.emit_toast(
                format!(
                    "Tracking `{remote}/{remote_branch}` from `{local}`: with Git's default push.default, a plain Push then refuses the different name"
                ),
                false,
                cx,
            );
        }
        let label = if force { "Force push" } else { "Push" };
        self.run_op(
            label,
            Op::Git(GitOp::PushTo {
                remote,
                local,
                remote_branch,
                force,
                lease,
                tags,
                set_upstream,
            }),
            false,
            cx,
        );
        true
    }

    /// Push one tag (or all, None) to where a plain push of the current
    /// branch goes (its push remote), else origin, else the first remote.
    pub fn push_tags(&mut self, tag: Option<String>, cx: &mut Context<Self>) {
        let current = self
            .snapshot
            .branches
            .iter()
            .find(|b| b.is_current && !b.is_remote)
            .map(|b| b.name.clone());
        let remotes: Vec<String> = self
            .snapshot
            .remotes
            .iter()
            .map(|r| r.name.clone())
            .collect();
        let repo = self.repo.clone();
        self.pending_lookups += 1;
        cx.spawn(async move |this, cx| {
            let pushed_to = cx
                .background_spawn(async move {
                    current.and_then(|branch| vcs::git::push_destination(&repo, &branch))
                })
                .await;
            this.update(cx, |this, cx| {
                this.pending_lookups -= 1;
                let remote = pushed_to
                    .map(|(remote, _)| remote)
                    .or_else(|| remotes.iter().find(|r| *r == "origin").cloned())
                    .or_else(|| remotes.first().cloned());
                let Some(remote) = remote else {
                    this.emit_toast(
                        "Add a remote first (Remotes > Add Remote...)".to_string(),
                        true,
                        cx,
                    );
                    return;
                };
                let label = if tag.is_some() {
                    "Push tag"
                } else {
                    "Push tags"
                };
                this.run_op(label, Op::Git(GitOp::PushTags { remote, tag }), false, cx);
            })
            .ok();
        })
        .detach();
    }

    fn prompt_rename_branch(&mut self, name: String, cx: &mut Context<Self>) {
        let tab = cx.entity();
        let input = cx.new(|cx| {
            let mut editor = Editor::new(name.clone(), false, cx);
            editor.set_text(name.clone(), cx);
            editor
        });
        let description = match self.snapshot.upstreams.get(&name) {
            Some(upstream) => format!(
                "The new name for `{name}`. Its upstream `{upstream}` keeps its name: push the new branch (and delete the old one on the remote) to rename it there."
            ),
            None => format!("The new name for `{name}`:"),
        };
        cx.emit(RepoEvent::Prompt(PromptDialog {
            title: format!("Rename '{name}'"),
            description,
            confirm_label: "Rename".to_string(),
            input,
            kind: PromptKind::RenameBranch { tab, old: name },
        }));
    }

    pub fn rename_branch(&mut self, old: String, new: String, cx: &mut Context<Self>) -> bool {
        let new = new.trim().to_string();
        if new.is_empty() || new == old {
            self.emit_toast("Enter a new name".to_string(), true, cx);
            return false;
        }
        if self
            .snapshot
            .branches
            .iter()
            .any(|b| !b.is_remote && b.name == new)
        {
            self.emit_toast(format!("A branch `{new}` already exists"), true, cx);
            return false;
        }
        // Names that read as a remote branch or match a tag make refs
        // ambiguous (git then prefixes heads/ and remotes/ everywhere).
        let remote_like = self
            .snapshot
            .remotes
            .iter()
            .any(|r| new.starts_with(&format!("{}/", r.name)));
        if remote_like
            || self
                .snapshot
                .branches
                .iter()
                .any(|b| b.is_remote && b.name == new)
            || self.snapshot.tags.contains(&new)
        {
            self.emit_toast(
                format!(
                    "`{new}` would be ambiguous with a remote branch or tag: pick another name"
                ),
                true,
                cx,
            );
            return false;
        }
        if let Err(err) = vcs::validate_ref_name(&new) {
            self.emit_toast(err, true, cx);
            return false;
        }
        if self.busy(cx) {
            return false;
        }
        self.sidebar_selected = Some(format!("branch:{new}"));
        self.run_op(
            "Rename branch",
            Op::Git(GitOp::RenameBranch { old, new }),
            false,
            cx,
        );
        true
    }

    fn prompt_set_upstream(&mut self, branch: String, cx: &mut Context<Self>) {
        let tab = cx.entity();
        // The current upstream, else the same name on origin (or the
        // first remote).
        let guess = self
            .snapshot
            .upstreams
            .get(&branch)
            .cloned()
            .unwrap_or_else(|| {
                let remote = self
                    .snapshot
                    .remotes
                    .iter()
                    .find(|r| r.name == "origin")
                    .or_else(|| self.snapshot.remotes.first())
                    .map(|r| r.name.clone())
                    .unwrap_or_else(|| "origin".to_string());
                format!("{remote}/{branch}")
            });
        let input = cx.new(|cx| {
            let mut editor = Editor::new("remote/branch", false, cx);
            editor.set_text(guess.clone(), cx);
            editor
        });
        cx.emit(RepoEvent::Prompt(PromptDialog {
            title: format!("Upstream of '{branch}'"),
            description: "The remote branch it pulls from and pushes to (it must exist; fetch first, or push to create it):".to_string(),
            confirm_label: "Set Upstream".to_string(),
            input,
            kind: PromptKind::SetUpstream { tab, branch },
        }));
    }

    pub fn set_upstream(
        &mut self,
        branch: String,
        upstream: String,
        cx: &mut Context<Self>,
    ) -> bool {
        let upstream = upstream.trim().to_string();
        let exists = self
            .snapshot
            .branches
            .iter()
            .any(|b| b.name == upstream && b.name != branch);
        if !exists {
            self.emit_toast(
                format!("There is no branch `{upstream}`: fetch, or push the branch to create it"),
                true,
                cx,
            );
            return false;
        }
        if self.busy(cx) {
            return false;
        }
        self.run_op(
            "Set upstream",
            Op::Git(GitOp::SetUpstream {
                branch,
                upstream: Some(upstream),
            }),
            false,
            cx,
        );
        true
    }

    fn request_delete_remote_branch(&mut self, name: String, cx: &mut Context<Self>) {
        let remotes: Vec<&str> = self
            .snapshot
            .remotes
            .iter()
            .map(|r| r.name.as_str())
            .collect();
        let Ok((remote, branch)) = vcs::parse_push_target(&name, &remotes) else {
            self.emit_toast(format!("`{name}` is not on a known remote"), true, cx);
            return;
        };
        let tab = cx.entity();
        cx.emit(RepoEvent::Confirm(ConfirmDialog {
            title: "Delete remote branch".to_string(),
            message: format!(
                "Delete `{branch}` on {remote} for everyone? Local branches are kept; anyone else using it loses it at their next fetch."
            ),
            confirm_label: "Delete".to_string(),
            kind: ConfirmKind::DeleteRemoteBranch { tab, remote, branch },
        }));
    }

    pub fn delete_remote_branch(&mut self, remote: String, branch: String, cx: &mut Context<Self>) {
        self.run_op(
            "Delete remote branch",
            Op::Git(GitOp::DeleteRemoteBranch { remote, branch }),
            false,
            cx,
        );
    }

    /// Open the submodule at `path` in its own tab (or switch to it).
    pub fn open_submodule(&mut self, path: &str, cx: &mut Context<Self>) {
        let dir = self.repo.path.join(path);
        if !self
            .snapshot
            .submodules
            .iter()
            .any(|s| s.path == path && s.initialized())
        {
            self.emit_toast(
                format!("`{path}` is not initialized: use Initialize and Update first"),
                true,
                cx,
            );
            return;
        }
        cx.emit(RepoEvent::OpenRepository(dir));
    }

    pub fn reset_submodule(&mut self, path: String, cx: &mut Context<Self>) {
        self.run_op(
            "Reset submodule",
            Op::Git(GitOp::ResetSubmodule(path)),
            false,
            cx,
        );
    }

    pub fn update_submodules(&mut self, paths: Vec<String>, init: bool, cx: &mut Context<Self>) {
        let label = match (init, paths.len()) {
            (true, 1) => "Initialize submodule",
            (true, _) => "Initialize submodules",
            (false, 1) => "Update submodule",
            (false, _) => "Update submodules",
        };
        self.run_op(
            label,
            Op::Git(GitOp::SubmoduleUpdate { paths, init }),
            false,
            cx,
        );
    }

    pub fn prompt_add_remote(&mut self, cx: &mut Context<Self>) {
        cx.emit(RepoEvent::AddRemote(cx.entity()));
    }

    pub fn request_delete_tag(&mut self, name: String, cx: &mut Context<Self>) {
        let tab = cx.entity();
        cx.emit(RepoEvent::Confirm(ConfirmDialog {
            title: "Delete tag".to_string(),
            message: format!("Delete tag `{name}`?"),
            confirm_label: "Delete".to_string(),
            kind: ConfirmKind::DeleteTag { tab, name },
        }));
    }

    pub fn request_remove_remote(&mut self, name: String, cx: &mut Context<Self>) {
        let tab = cx.entity();
        cx.emit(RepoEvent::Confirm(ConfirmDialog {
            title: "Remove remote".to_string(),
            message: format!("Remove remote `{name}` and its remote-tracking refs?"),
            confirm_label: "Remove".to_string(),
            kind: ConfirmKind::RemoveRemote { tab, name },
        }));
    }

    pub fn request_clear_stashes(&mut self, cx: &mut Context<Self>) {
        let tab = cx.entity();
        cx.emit(RepoEvent::Confirm(ConfirmDialog {
            title: "Clear stashes".to_string(),
            message: "Delete all stashes? This cannot be undone.".to_string(),
            confirm_label: "Clear all".to_string(),
            kind: ConfirmKind::ClearStashes { tab },
        }));
    }

    pub fn request_reset(
        &mut self,
        rev: String,
        mode: ResetMode,
        label: String,
        cx: &mut Context<Self>,
    ) {
        let tab = cx.entity();
        let (title, message, confirm_label) = match mode {
            ResetMode::Soft => (
                "Soft reset",
                format!("Move HEAD to `{label}` keeping changes staged and in the working tree?"),
                "Reset --soft",
            ),
            ResetMode::Mixed => (
                "Mixed reset",
                format!(
                    "Move HEAD to `{label}` and reset the index while keeping working-tree changes?"
                ),
                "Reset --mixed",
            ),
            ResetMode::Hard => (
                "Hard reset",
                format!("Hard reset HEAD to `{label}`? Uncommitted changes will be discarded."),
                "Reset --hard",
            ),
        };
        cx.emit(RepoEvent::Confirm(ConfirmDialog {
            title: title.to_string(),
            message,
            confirm_label: confirm_label.to_string(),
            kind: ConfirmKind::Reset { tab, rev, mode },
        }));
    }

    /// Load the commits from `from` to HEAD and open the interactive
    /// rebase dialog.
    pub fn open_interactive_rebase(
        &mut self,
        from: String,
        preset: Option<(String, vcs::RebaseAction)>,
        cx: &mut Context<Self>,
    ) {
        if self.repo.kind != VcsKind::Git || self.busy(cx) {
            return;
        }
        let repo = self.repo.clone();
        self.rebase_loading = true;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { vcs::git::rebase_plan(&repo, &from) })
                .await;
            this.update(cx, |this, cx| {
                this.rebase_loading = false;
                match result {
                    Ok(plan) => cx.emit(RepoEvent::InteractiveRebase {
                        tab: cx.entity(),
                        plan,
                        preset,
                    }),
                    Err(err) => this.emit_toast(err, true, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn interactive_rebase(
        &mut self,
        base: Option<String>,
        head: String,
        branch: Option<String>,
        steps: Vec<vcs::RebaseStep>,
        cx: &mut Context<Self>,
    ) {
        self.run_op(
            "Interactive rebase",
            Op::Git(GitOp::InteractiveRebase {
                base,
                head,
                branch,
                steps,
            }),
            false,
            cx,
        );
    }

    pub fn request_rebase(&mut self, rev: String, label: String, cx: &mut Context<Self>) {
        let tab = cx.entity();
        cx.emit(RepoEvent::Confirm(ConfirmDialog {
            title: "Rebase".to_string(),
            message: format!(
                "Rebase the current branch onto `{label}`? This rewrites the current branch's commits."
            ),
            confirm_label: "Rebase".to_string(),
            kind: ConfirmKind::Rebase { tab, rev },
        }));
    }

    pub fn request_discard_file(&mut self, file: &ChangedFile, cx: &mut Context<Self>) {
        let tab = cx.entity();
        let (title, message, confirm_label, kind) = match self.repo.kind {
            VcsKind::Git if self.snapshot.submodules.iter().any(|s| s.path == file.path) => (
                "Reset submodule".to_string(),
                format!(
                    "Unstage `{}` and check it out at the commit the repository records? Commits made in it stay in its history; edits inside it are not discarded (open the submodule for that).",
                    file.path
                ),
                "Reset".to_string(),
                ConfirmKind::ResetSubmodule {
                    tab,
                    path: file.path.clone(),
                },
            ),
            VcsKind::Git => {
                let untracked = file.status == FileStatus::Untracked;
                let message = if untracked && file.path.ends_with('/') {
                    format!(
                        "Permanently delete the untracked folder `{}` and everything in it?",
                        file.path
                    )
                } else if untracked {
                    format!("Permanently delete untracked file `{}`?", file.path)
                } else {
                    format!("Discard all changes to `{}`?", file.path)
                };
                (
                    "Discard changes".to_string(),
                    message,
                    "Discard".to_string(),
                    ConfirmKind::DiscardFile {
                        tab,
                        path: file.path.clone(),
                        orig_path: file.orig_path.clone(),
                        untracked,
                    },
                )
            }
            VcsKind::Jj => (
                "Restore file".to_string(),
                format!("Restore `{}` from its parent revision?", file.path),
                "Restore".to_string(),
                ConfirmKind::RestoreJjFile {
                    tab,
                    path: file.path.clone(),
                    orig_path: file.orig_path.clone(),
                },
            ),
        };
        cx.emit(RepoEvent::Confirm(ConfirmDialog {
            title,
            message,
            confirm_label,
            kind,
        }));
    }

    pub fn request_delete_branch(&mut self, name: String, cx: &mut Context<Self>) {
        let tab = cx.entity();
        let (title, message, confirm_label, kind) = match self.repo.kind {
            VcsKind::Git => (
                "Delete branch".to_string(),
                format!("Force-delete local branch `{name}`?"),
                "Delete".to_string(),
                ConfirmKind::DeleteBranch { tab, name },
            ),
            VcsKind::Jj => (
                "Delete bookmark".to_string(),
                format!("Delete bookmark `{name}`?"),
                "Delete".to_string(),
                ConfirmKind::DeleteBookmark { tab, name },
            ),
        };
        cx.emit(RepoEvent::Confirm(ConfirmDialog {
            title,
            message,
            confirm_label,
            kind,
        }));
    }

    pub fn request_abandon(&mut self, id: String, label: String, cx: &mut Context<Self>) {
        let tab = cx.entity();
        cx.emit(RepoEvent::Confirm(ConfirmDialog {
            title: "Abandon commit".to_string(),
            message: format!("Abandon commit `{label}`? Its descendants will be rebased."),
            confirm_label: "Abandon".to_string(),
            kind: ConfirmKind::AbandonCommit { tab, id },
        }));
    }

    pub fn request_drop_stash(&mut self, index: usize, cx: &mut Context<Self>) {
        let tab = cx.entity();
        let message = self
            .snapshot
            .stashes
            .get(index)
            .map(|s| format!("Drop stash `{}` ({})?", index, s.message))
            .unwrap_or_else(|| format!("Drop stash #{index}?"));
        let id = self.stash_id(index);
        cx.emit(RepoEvent::Confirm(ConfirmDialog {
            title: "Drop stash".to_string(),
            message,
            confirm_label: "Drop".to_string(),
            kind: ConfirmKind::DropStash { tab, index, id },
        }));
    }

    pub fn prompt_new_branch(&mut self, cx: &mut Context<Self>) {
        let tab = cx.entity();
        let input = cx.new(|cx| Editor::new("branch-name", false, cx));
        cx.emit(RepoEvent::Prompt(PromptDialog {
            title: "New branch".to_string(),
            description: "Create a branch at HEAD and switch to it.".to_string(),
            confirm_label: "Create branch".to_string(),
            input,
            kind: PromptKind::NewBranch { tab },
        }));
    }

    pub fn prompt_new_bookmark(&mut self, cx: &mut Context<Self>) {
        let tab = cx.entity();
        let rev = self.selected_rev().unwrap_or_else(|| "@".to_string());
        let short_rev: String = rev.chars().take(8).collect();
        let input = cx.new(|cx| Editor::new("bookmark-name", false, cx));
        cx.emit(RepoEvent::Prompt(PromptDialog {
            title: "Create bookmark".to_string(),
            description: format!("Create a bookmark at revision {short_rev}."),
            confirm_label: "Create bookmark".to_string(),
            input,
            kind: PromptKind::NewBookmark { tab, rev },
        }));
    }

    pub fn prompt_stash_push(&mut self, cx: &mut Context<Self>) {
        let tab = cx.entity();
        let input = cx.new(|cx| Editor::new("Optional stash message", false, cx));
        cx.emit(RepoEvent::Prompt(PromptDialog {
            title: "Stash changes".to_string(),
            description: "Save tracked modifications to the stash.".to_string(),
            confirm_label: "Stash".to_string(),
            input,
            kind: PromptKind::StashPush { tab },
        }));
    }
}

/// What a whole-history search depends on: HEAD, the branch tips and (jj)
/// the latest operation.
fn history_fingerprint(
    snapshot: &RepoSnapshot,
) -> (Option<String>, Vec<(String, String)>, Option<String>) {
    (
        snapshot.head_id.clone(),
        snapshot
            .branches
            .iter()
            .map(|b| (b.name.clone(), b.target.clone()))
            .collect(),
        snapshot.operations.first().map(|op| op.id.clone()),
    )
}

fn resolve_selection_after_snapshot(
    kind: VcsKind,
    commits: &[Commit],
    selected_id: Option<&str>,
    previous_change_id: Option<&str>,
) -> Option<String> {
    if let Some(id) = selected_id
        && commits.iter().any(|commit| commit.id == id)
    {
        return Some(id.to_string());
    }
    if kind == VcsKind::Jj
        && let Some(change_id) = previous_change_id
        && let Some(matched) = commits
            .iter()
            .find(|commit| commit.change_id.as_deref() == Some(change_id))
    {
        // jj rewrites working-copy/descendant commit ids on every snapshot;
        // preserve selection by stable change id when possible.
        return Some(matched.id.clone());
    }
    commits.first().map(|commit| commit.id.clone())
}

fn truncate_output(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return "Operation failed".to_string();
    }
    let lines: Vec<&str> = trimmed.lines().collect();
    let joined = if lines.len() > 4 {
        lines[..4].join("\n")
    } else {
        trimmed.to_string()
    };
    if joined.chars().count() > 400 {
        joined.chars().take(400).collect::<String>() + "…"
    } else {
        joined
    }
}

fn summarize_output(output: &str, label: &str) -> String {
    let trimmed = output.trim();
    if trimmed.is_empty() {
        return format!("{label} completed");
    }
    let first_line = trimmed.lines().next().unwrap_or(trimmed).trim();
    if first_line.chars().count() > 140 {
        first_line.chars().take(140).collect::<String>() + "…"
    } else {
        first_line.to_string()
    }
}

/// What a failed push targeted.
pub(crate) enum RetryTarget {
    /// A plain `git push` of this branch (destination resolved later).
    Plain(String),
    Known(ForcePushOffer),
}

/// A forced push to offer: exactly the target that was refused, leasing
/// the remote-tracking commit seen.
#[derive(Clone, Debug)]
pub struct ForcePushOffer {
    pub remote: String,
    pub local: String,
    pub remote_branch: String,
    pub lease: String,
    pub tags: bool,
    pub set_upstream: bool,
}

#[cfg(test)]
mod tests {
    use super::{Commit, VcsKind, resolve_selection_after_snapshot};

    fn commit(id: &str, change_id: &str) -> Commit {
        Commit {
            id: id.to_string(),
            short_id: id.chars().take(7).collect(),
            change_id: Some(change_id.to_string()),
            parents: Vec::new(),
            author: "Tester".to_string(),
            author_email: "tester@example.com".to_string(),
            date: String::new(),
            summary: String::new(),
            refs: Vec::new(),
            is_working_copy: false,
            conflicted: false,
        }
    }

    #[test]
    fn jj_selection_survives_commit_id_rewrite_via_change_id() {
        let commits = vec![commit("new0", "bbb"), commit("new1", "aaa")];
        // Old selected id "old1" was rewritten to the second commit "new1"
        // with the same change id.
        assert_eq!(
            resolve_selection_after_snapshot(VcsKind::Jj, &commits, Some("old1"), Some("aaa"))
                .as_deref(),
            Some("new1")
        );
        // Unknown change id falls back to the first commit.
        assert_eq!(
            resolve_selection_after_snapshot(VcsKind::Jj, &commits, Some("old1"), Some("zzz"))
                .as_deref(),
            Some("new0")
        );
        // Still-existing id remains selected.
        assert_eq!(
            resolve_selection_after_snapshot(VcsKind::Jj, &commits, Some("new0"), Some("aaa"))
                .as_deref(),
            Some("new0")
        );
    }

    #[test]
    fn git_selection_only_matches_commit_id() {
        let commits = vec![commit("new1", "aaa"), commit("new0", "bbb")];
        assert_eq!(
            resolve_selection_after_snapshot(VcsKind::Git, &commits, Some("old1"), Some("aaa"))
                .as_deref(),
            Some("new1")
        );
        assert_eq!(
            resolve_selection_after_snapshot(VcsKind::Git, &commits, Some("new0"), Some("aaa"))
                .as_deref(),
            Some("new0")
        );
    }
}
