//! Application shell: tabbed repositories, command palette, dialogs and toasts.
use std::collections::VecDeque;

use crate::repo_view::{ConfirmDialog, ConfirmKind, PromptDialog, PromptKind, RepoEvent, RepoView};
use crate::script::{ScriptConfig, ScriptState};
use crate::session::{self, Session};
use crate::settings::{DetailPosition, Settings};
use crate::ui::{Down, Editor, Enter, Up};
use crate::vcs::{self, BlameLine, Commit, Repo, ResetMode, VcsKind};
use gpui::prelude::*;
use gpui::*;
use std::path::{Path, PathBuf};
use std::time::Duration;

actions!(
    katana,
    [
        Quit,
        Refresh,
        NewTab,
        CloseTab,
        NextTab,
        PrevTab,
        Palette,
        PrevCommit,
        NextCommit,
        DismissOverlay,
        PaletteNextCategory,
        CommitChanges,
        SelectTab1,
        SelectTab2,
        SelectTab3,
        SelectTab4,
        SelectTab5,
        SelectTab6,
        SelectTab7,
        SelectTab8,
        SelectTab9,
    ]
);

#[derive(Clone)]
pub struct DirEntryInfo {
    pub name: String,
    pub path: PathBuf,
    pub kind: Option<VcsKind>,
}

#[derive(Clone)]
pub struct OpenDialog {
    pub current_dir: PathBuf,
    pub path_input: Entity<Editor>,
    pub dirs: Vec<DirEntryInfo>,
    pub error: Option<String>,
}

#[derive(Clone)]
pub struct BlameDialog {
    pub path: String,
    pub lines: Vec<BlameLine>,
}

#[derive(Clone)]
pub struct FileHistoryDialog {
    pub path: String,
    pub commits: Vec<Commit>,
}

/// Push with options: target, force with lease, tags, upstream.
#[derive(Clone)]
pub struct PushDialog {
    pub tab: Entity<RepoView>,
    pub branch: String,
    pub target: Entity<Editor>,
    /// (target, remote-tracking commit) captured when it opened.
    pub lease: Option<(String, String)>,
    pub force: bool,
    pub tags: bool,
    pub set_upstream: bool,
}

/// The Push dialog's switches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PushOption {
    Force,
    Tags,
    SetUpstream,
}

/// Pull with options: which remote branch, merge or rebase, autostash.
#[derive(Clone)]
pub struct PullDialog {
    pub tab: Entity<RepoView>,
    /// The checked-out branch the pull goes into.
    pub into: String,
    pub remotes: Vec<String>,
    /// Every remote-tracking branch, as `remote/branch`.
    pub branches: Vec<String>,
    pub upstream: Option<String>,
    pub remote: String,
    /// The chosen remote-tracking branch (`remote/branch`); empty when the
    /// remote has none.
    pub branch: String,
    pub rebase: bool,
    pub autostash: bool,
    /// The open drop-down list, if any.
    pub menu: Option<PullMenu>,
}

/// The Pull dialog's drop-down lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PullMenu {
    Remote,
    Branch,
}

/// The Pull dialog's switches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PullOption {
    Rebase,
    Autostash,
}

impl PullDialog {
    /// Starts from the upstream's remote and branch, else `origin` (or the
    /// first remote) and its branch of the same name.
    pub fn new(
        tab: Entity<RepoView>,
        into: String,
        remotes: Vec<String>,
        branches: Vec<String>,
        upstream: Option<String>,
        rebase: bool,
    ) -> Self {
        let remote = default_pull_remote(&remotes, upstream.as_deref());
        let mut dialog = Self {
            tab,
            into,
            remotes,
            branches,
            upstream,
            remote: String::new(),
            branch: String::new(),
            rebase,
            autostash: false,
            menu: None,
        };
        dialog.select_remote(&remote);
        dialog
    }

    /// The remote-tracking branches of the chosen remote.
    pub fn remote_branches(&self) -> Vec<&str> {
        branches_of(&self.remote, &self.branches, &self.remotes)
    }

    /// Choose a remote and the branch it most likely means.
    pub fn select_remote(&mut self, remote: &str) {
        self.remote = remote.to_string();
        let branches = self.remote_branches();
        self.branch = default_pull_branch(&branches, remote, &self.into, self.upstream.as_deref());
        self.menu = None;
    }
}

/// The upstream's remote, else `origin`, else the first remote.
fn default_pull_remote(remotes: &[String], upstream: Option<&str>) -> String {
    upstream
        .and_then(|u| remote_of(u, remotes))
        .or_else(|| remotes.iter().find(|r| *r == "origin").cloned())
        .or_else(|| remotes.first().cloned())
        .unwrap_or_default()
}

/// `remote`'s branches among `branches` (all remote-tracking branches).
fn branches_of<'a>(remote: &str, branches: &'a [String], remotes: &[String]) -> Vec<&'a str> {
    branches
        .iter()
        .filter(|b| remote_of(b, remotes).as_deref() == Some(remote))
        .map(String::as_str)
        .collect()
}

/// The upstream if it is one of `branches`, else the branch named like
/// `into`, else the first; empty when `remote` has no branches.
fn default_pull_branch(
    branches: &[&str],
    remote: &str,
    into: &str,
    upstream: Option<&str>,
) -> String {
    let same_name = format!("{remote}/{into}");
    upstream
        .filter(|u| branches.contains(u))
        .or_else(|| branches.iter().copied().find(|b| *b == same_name))
        .or_else(|| branches.first().copied())
        .unwrap_or_default()
        .to_string()
}

/// The remote a remote-tracking branch belongs to (the longest matching
/// name: remote names may contain '/').
fn remote_of(branch: &str, remotes: &[String]) -> Option<String> {
    remotes
        .iter()
        .filter(|r| {
            branch.len() > r.len() + 1
                && branch.starts_with(r.as_str())
                && branch[r.len()..].starts_with('/')
        })
        .max_by_key(|r| r.len())
        .cloned()
}

/// Choosing files of a jj change to split off or squash into the parent.
#[derive(Clone)]
pub struct FilesDialog {
    pub tab: Entity<RepoView>,
    pub rev: String,
    /// One entry per file, or per rename (both its paths).
    pub files: Vec<crate::vcs::jj::ChangedEntry>,
    pub checked: Vec<bool>,
    /// The description of the part split off.
    pub message: Entity<Editor>,
}

/// Editing the description of a jj change.
#[derive(Clone)]
pub struct DescribeDialog {
    pub tab: Entity<RepoView>,
    pub rev: String,
    pub commit: String,
    pub label: String,
    pub original: String,
    pub input: Entity<Editor>,
}

#[derive(Clone)]
pub struct AddRemoteDialog {
    pub tab: Entity<RepoView>,
    pub name_input: Entity<Editor>,
    pub url_input: Entity<Editor>,
    /// Used when the name is left empty.
    pub default_name: String,
    pub error: Option<String>,
}

/// The interactive rebase dialog: the commits newest first, as in the
/// history.
#[derive(Clone)]
pub struct RebaseDialog {
    pub tab: Entity<RepoView>,
    pub base: Option<String>,
    pub head: String,
    /// Scrolls the list to a row.
    pub scroll: ScrollHandle,
    pub branch: Option<String>,
    pub pushed: usize,
    pub rows: Vec<RebaseRow>,
    /// The order the commits were in, newest first.
    pub original: Vec<String>,
    pub error: Option<String>,
}

#[derive(Clone)]
pub struct RebaseRow {
    pub commit: vcs::RebaseCommit,
    pub action: vcs::RebaseAction,
    /// The message, edited for a reword.
    pub message: Entity<Editor>,
}

impl RebaseDialog {
    /// The steps for git, oldest first.
    pub fn steps(&self, cx: &App) -> Vec<vcs::RebaseStep> {
        self.rows
            .iter()
            .rev()
            .map(|row| vcs::RebaseStep {
                id: row.commit.id.clone(),
                action: row.action,
                message: (row.action == vcs::RebaseAction::Reword)
                    .then(|| row.message.read(cx).text().to_string()),
            })
            .collect()
    }

    /// Whether running it would change anything.
    pub fn changes_anything(&self, cx: &App) -> bool {
        let order: Vec<&str> = self.rows.iter().map(|r| r.commit.id.as_str()).collect();
        order != self.original.iter().map(String::as_str).collect::<Vec<_>>()
            || self.rows.iter().any(|row| match row.action {
                vcs::RebaseAction::Pick => false,
                vcs::RebaseAction::Reword => {
                    row.message.read(cx).text().trim_end() != row.commit.message.trim_end()
                }
                _ => true,
            })
    }
}

#[derive(Clone)]
pub struct CloneDialog {
    pub url_input: Entity<Editor>,
    pub dest_input: Entity<Editor>,
    pub error: Option<String>,
    pub busy: bool,
    /// Also clone the submodules (`--recurse-submodules`).
    pub submodules: bool,
}

#[derive(Clone)]
pub enum Overlay {
    Palette,
    OpenRepo(OpenDialog),
    Prompt(PromptDialog),
    Confirm(ConfirmDialog),
    Clone(CloneDialog),
    AddRemote(AddRemoteDialog),
    InteractiveRebase(RebaseDialog),
    Push(PushDialog),
    Pull(PullDialog),
    Files(FilesDialog),
    Describe(DescribeDialog),
    Blame(BlameDialog),
    FileHistory(FileHistoryDialog),
    CommandLog,
    Help,
}

/// What to open at startup.
pub struct Startup {
    /// Repositories named on the command line.
    pub paths: Vec<PathBuf>,
    /// Also open the current directory's repository (no paths were given).
    pub use_current_dir: bool,
}

pub struct Tab {
    /// Repository root, as saved in the session.
    pub path: PathBuf,
    pub view: Entity<RepoView>,
    _observe: Subscription,
    _subscribe: Subscription,
}

pub struct Toast {
    pub id: u64,
    pub message: String,
    pub is_error: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CmdId {
    OpenRepo,
    Clone,
    InitGit,
    InitJj,
    CommandLog,
    DockDetailsRight,
    DockDetailsBottom,
    Refresh,
    Blame,
    FileHistory,
    Fetch,
    Pull,
    Push,
    Commit,
    ToggleAmend,
    StageAll,
    UnstageAll,
    StashPush,
    StashPop,
    NewBranch,
    NewBookmark,
    Describe,
    JjNew,
    JjSquash,
    JjUndo,
    AbandonSelected,
    DescribeSelected,
    EditSelected,
    GoHistory,
    GoChanges,
    GoRemotes,
    GoSettings,
    UpdateSubmodules,
    GoStashes,
    AddRemote,
    PushOptions,
    PullOptions,
    CherryPick,
    Revert,
    ResetSoft,
    ResetMixed,
    ResetHard,
    CheckoutDetached,
    MergeCommit,
    RebaseOnto,
    InteractiveRebase,
    BranchAt,
    TagAt,
    SavePatch,
    Compare,
    StashApply,
    StashClear,
    DuplicateCommit,
    NewChildCommit,
    CloseTab,
    NextTab,
    PrevTab,
    Help,
    Quit,
    /// Generated: check out the `n`th local branch of the active repository.
    CheckoutBranchAt(usize),
    /// Generated: switch to the `n`th tab.
    SwitchTab(usize),
}

/// Palette sections, in display order (also the category filter tabs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaletteCategory {
    Git,
    Branches,
    Views,
    Repos,
}

impl PaletteCategory {
    pub const ALL: [PaletteCategory; 4] = [
        PaletteCategory::Git,
        PaletteCategory::Branches,
        PaletteCategory::Views,
        PaletteCategory::Repos,
    ];

    pub fn label(self) -> &'static str {
        match self {
            PaletteCategory::Git => "Git",
            PaletteCategory::Branches => "Branches",
            PaletteCategory::Views => "Views",
            PaletteCategory::Repos => "Repos",
        }
    }

    /// Section heading in the unfiltered list.
    pub fn heading(self) -> &'static str {
        match self {
            PaletteCategory::Git => "Git",
            PaletteCategory::Branches => "Branches & Tags",
            PaletteCategory::Views => "Views & Layout",
            PaletteCategory::Repos => "Repositories",
        }
    }

    fn of(id: CmdId) -> Self {
        use CmdId::*;
        match id {
            NewBranch | NewBookmark | BranchAt | TagAt | CheckoutDetached | MergeCommit
            | RebaseOnto | InteractiveRebase | CheckoutBranchAt(_) => PaletteCategory::Branches,
            GoHistory | GoChanges | GoStashes | GoRemotes | GoSettings | DockDetailsRight
            | DockDetailsBottom | CommandLog | Blame | FileHistory | Help | Compare => {
                PaletteCategory::Views
            }
            OpenRepo | Clone | InitGit | InitJj | CloseTab | NextTab | PrevTab | SwitchTab(_)
            | Quit => PaletteCategory::Repos,
            _ => PaletteCategory::Git,
        }
    }
}

pub struct PaletteItem {
    pub id: CmdId,
    pub label: SharedString,
    pub detail: SharedString,
    pub shortcut: &'static str,
    pub enabled: bool,
    /// A short monospace hint after the label (a branch name, a path).
    pub context: Option<SharedString>,
}

impl PaletteItem {
    pub fn category(&self) -> PaletteCategory {
        PaletteCategory::of(self.id)
    }
}

const TAB_SHORTCUTS: [&str; 9] = [
    "Ctrl+1", "Ctrl+2", "Ctrl+3", "Ctrl+4", "Ctrl+5", "Ctrl+6", "Ctrl+7", "Ctrl+8", "Ctrl+9",
];

pub struct KatanaApp {
    pub(crate) tabs: Vec<Tab>,
    pub(crate) active: usize,
    pub(crate) overlay: Option<Overlay>,
    pub(crate) toasts: Vec<Toast>,
    pub(crate) next_toast_id: u64,
    pub(crate) palette_selection: usize,
    /// The palette's category filter (None = all).
    pub(crate) palette_category: Option<PaletteCategory>,
    pub(crate) palette_input: Entity<Editor>,
    pub(crate) pending_focus: Option<FocusHandle>,
    pub(crate) dialog_focus: FocusHandle,
    pub(crate) welcome_error: Option<String>,
    pub(crate) last_title: String,
    /// The main window, so its title can follow the tabs even while it is
    /// not being redrawn (minimized, hidden, or the session is locked).
    window: Option<AnyWindowHandle>,
    pub(crate) clone_busy: bool,
    pub(crate) overlay_loading: bool,
    pub(crate) overlay_request: u64,
    pub(crate) quit_allowed: bool,
    /// Save the open tabs to the session file as they change.
    session_enabled: bool,
    pub(crate) script: ScriptState,
    /// Credential prompts from git/ssh, answered first-in first-out.
    pub(crate) credentials: VecDeque<CredentialPrompt>,
    _subscriptions: Vec<Subscription>,
}

/// A git/ssh credential prompt shown as a dialog (see askpass.rs).
pub(crate) struct CredentialPrompt {
    pub request: crate::askpass::CredentialRequest,
    pub input: Entity<Editor>,
    /// Keep the answer in memory for the rest of the session.
    pub remember: bool,
}

impl KatanaApp {
    pub fn new(cx: &mut Context<Self>, startup: Startup, script_config: ScriptConfig) -> Self {
        let palette_input = cx.new(|cx| Editor::new("Type a command…", false, cx));
        let dialog_focus = cx.focus_handle();
        let script_enabled = script_config.source.is_some();
        let mut subscriptions = Vec::new();
        subscriptions.push(cx.observe(&palette_input, |this, _, cx| {
            this.palette_selection = 0;
            cx.notify();
        }));

        let mut app = Self {
            tabs: Vec::new(),
            active: 0,
            overlay: None,
            toasts: Vec::new(),
            next_toast_id: 0,
            palette_selection: 0,
            palette_category: None,
            palette_input,
            pending_focus: None,
            dialog_focus,
            welcome_error: None,
            last_title: String::new(),
            window: None,
            clone_busy: false,
            overlay_loading: false,
            overlay_request: 0,
            quit_allowed: false,
            // Enabled once the startup tabs are open, and never for scripts.
            session_enabled: false,
            script: ScriptState::from_config(script_config),
            credentials: VecDeque::new(),
            _subscriptions: subscriptions,
        };

        if let Some(mut requests) = crate::askpass::start() {
            cx.spawn(async move |this, cx| {
                use futures::StreamExt as _;
                while let Some(event) = requests.next().await {
                    let handled = this.update(cx, |app, cx| match event {
                        crate::askpass::AskpassEvent::Request(request) => {
                            app.push_credential(request, cx)
                        }
                        crate::askpass::AskpassEvent::Abandoned(id) => {
                            app.drop_abandoned_credential(id, cx)
                        }
                    });
                    if handled.is_err() {
                        break;
                    }
                }
            })
            .detach();
        }

        app.open_startup_tabs(startup, script_enabled, cx);
        if !script_enabled {
            let env_interval = std::env::var("KATANA_AUTO_REFRESH_SECS")
                .ok()
                .and_then(|v| v.parse::<u64>().ok());
            let tick_secs = env_interval.unwrap_or(5);
            if tick_secs > 0 {
                let explicit_interval = env_interval.is_some();
                cx.spawn(async move |this, cx| {
                    let mut tick_count: u64 = 0;
                    loop {
                        cx.background_executor()
                            .timer(Duration::from_secs(tick_secs))
                            .await;
                        tick_count = tick_count.wrapping_add(1);
                        let current_tick = tick_count;
                        let updated = this.update(cx, |app, cx| {
                            if app.overlay.is_none()
                                && !app.clone_busy
                                && let Some(view) = app.active_view()
                            {
                                view.update(cx, |view, cx| {
                                    // jj snapshots the working copy on every
                                    // command, so poll it less often by
                                    // default to avoid op-log noise.
                                    // With the file watcher running, polling is
                                    // only a safety net (once a minute).
                                    let due = if view.watching() && !explicit_interval {
                                        current_tick.is_multiple_of(12)
                                    } else {
                                        explicit_interval
                                            || view.repo.kind != VcsKind::Jj
                                            || current_tick.is_multiple_of(6)
                                    };
                                    if due
                                        && view.loaded
                                        && !view.loading
                                        && view.operation.is_none()
                                    {
                                        view.refresh_auto(cx);
                                    }
                                });
                            }
                        });
                        if updated.is_err() {
                            break;
                        }
                    }
                })
                .detach();
            }
        }
        if !script_enabled {
            // Background fetching (per repository, Repository Settings).
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_secs(30))
                        .await;
                    let updated = this.update(cx, |app, cx| {
                        for tab in &app.tabs {
                            tab.view.update(cx, |view, cx| view.maybe_auto_fetch(cx));
                        }
                    });
                    if updated.is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
        if app.script.enabled {
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(10))
                        .await;
                    if this.update(cx, crate::script::tick).is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
        app
    }

    fn push_credential(
        &mut self,
        request: crate::askpass::CredentialRequest,
        cx: &mut Context<Self>,
    ) {
        let secret = request.is_secret();
        let input = cx.new(|cx| {
            let mut editor = Editor::new("", false, cx);
            editor.masked = secret;
            editor
        });
        // Without a credential helper nothing would keep the answer; one-time
        // codes, PINs and host confirmations are never kept by default.
        use crate::askpass::PromptKind;
        let remember = request.helper.is_none()
            && matches!(
                request.kind(),
                PromptKind::Username | PromptKind::Password | PromptKind::Passphrase
            );
        if self.credentials.is_empty() {
            self.pending_focus = Some(input.read(cx).focus_handle.clone());
        }
        self.credentials.push_back(CredentialPrompt {
            request,
            input,
            remember,
        });
        cx.activate(true);
        cx.notify();
    }

    /// Answer (or with `submit` false, cancel) the front credential prompt.
    pub(crate) fn answer_credential(&mut self, submit: bool, cx: &mut Context<Self>) {
        let Some(prompt) = self.credentials.pop_front() else {
            return;
        };
        let answer = submit.then(|| prompt.input.read(cx).text().to_string());
        prompt.request.answer(answer, prompt.remember);
        self.pending_focus = match self.credentials.front() {
            Some(next) => Some(next.input.read(cx).focus_handle.clone()),
            None if self.overlay.is_some() => Some(self.dialog_focus.clone()),
            None => self.active_view().map(|v| v.read(cx).focus_handle()),
        };
        cx.notify();
    }

    /// git or ssh stopped waiting for prompt `id`: close it.
    fn drop_abandoned_credential(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(index) = self.credentials.iter().position(|p| p.request.id == id) else {
            return;
        };
        if index == 0 {
            self.answer_credential(false, cx);
        } else {
            self.credentials.remove(index);
            cx.notify();
        }
    }

    pub(crate) fn toggle_credential_remember(&mut self, cx: &mut Context<Self>) {
        if let Some(prompt) = self.credentials.front_mut() {
            prompt.remember = !prompt.remember;
            cx.notify();
        }
    }

    pub(crate) fn active_view(&self) -> Option<Entity<RepoView>> {
        self.tabs.get(self.active).map(|t| t.view.clone())
    }

    pub(crate) fn invalidate_overlay_request(&mut self) {
        self.overlay_request = self.overlay_request.wrapping_add(1);
        self.overlay_loading = false;
    }

    /// Describe the write work still in flight, or None when nothing is
    /// running. The quit dialog shows this so the user sees exactly what
    /// confirming will terminate.
    fn running_write_work(&self, cx: &App) -> Option<String> {
        let mut items: Vec<String> = self
            .tabs
            .iter()
            .filter_map(|tab| {
                let view = tab.view.read(cx);
                view.operation
                    .as_ref()
                    .map(|op| format!("{} ({})", op, view.repo_name()))
            })
            .collect();
        if self.clone_busy {
            items.push("Clone".to_string());
        }
        if items.is_empty() {
            let writes = crate::vcs::active_write_count();
            if writes > 0 {
                items.push(format!("{writes} mutating command(s)"));
            }
        }
        if items.is_empty() {
            None
        } else {
            Some(items.join(", "))
        }
    }

    fn quit_dialog_message(work: &str) -> String {
        format!(
            "Still running: {work}. Quit anyway? Mutating commands will be asked to terminate cleanly first."
        )
    }

    /// Returns true when it is safe to close immediately; otherwise shows a
    /// confirmation dialog so in-flight write operations are not killed silently.
    pub(crate) fn confirm_quit_if_busy(&mut self, cx: &mut Context<Self>) -> bool {
        let work = if self.quit_allowed {
            None
        } else {
            self.running_write_work(cx)
        };
        let Some(work) = work else {
            self.quit_allowed = true;
            return true;
        };
        self.invalidate_overlay_request();
        self.pending_focus = Some(self.dialog_focus.clone());
        self.overlay = Some(Overlay::Confirm(ConfirmDialog {
            title: "Quit while an operation is running?".to_string(),
            message: Self::quit_dialog_message(&work),
            confirm_label: "Quit anyway".to_string(),
            kind: ConfirmKind::Quit,
        }));
        cx.notify();
        false
    }

    /// Keep an open quit confirmation in sync with the running work: quit as
    /// requested once everything has drained, otherwise refresh the message.
    fn recheck_quit_dialog(&mut self, cx: &mut Context<Self>) {
        let Some(Overlay::Confirm(dialog)) = &self.overlay else {
            return;
        };
        if !matches!(dialog.kind, ConfirmKind::Quit) {
            return;
        }
        match self.running_write_work(cx) {
            None => {
                self.overlay = None;
                self.quit_allowed = true;
                cx.quit();
            }
            Some(work) => {
                let message = Self::quit_dialog_message(&work);
                if let Some(Overlay::Confirm(dialog)) = &mut self.overlay
                    && dialog.message != message
                {
                    dialog.message = message;
                    cx.notify();
                }
            }
        }
    }

    pub(crate) fn attach_window(&mut self, handle: AnyWindowHandle, cx: &mut Context<Self>) {
        self.window = Some(handle);
        self.sync_title(cx);
    }

    /// Update the window title for the active tab. Deferred, because this
    /// can run while the window itself is being updated.
    pub(crate) fn sync_title(&mut self, cx: &mut Context<Self>) {
        let repo_name = self.active_view().map(|view| view.read(cx).repo_name());
        let title = crate::version::window_title(repo_name.as_deref());
        if title == self.last_title {
            return;
        }
        self.last_title = title.clone();
        if let Some(handle) = self.window {
            cx.defer(move |cx| {
                handle
                    .update(cx, |_, window, _| window.set_window_title(&title))
                    .ok();
            });
        }
    }

    /// Open the restored session plus the requested repositories (see
    /// [`session::merge_startup`]), then start saving the session.
    fn open_startup_tabs(
        &mut self,
        startup: Startup,
        script_enabled: bool,
        cx: &mut Context<Self>,
    ) {
        let mut errors = Vec::new();
        let mut repos: Vec<Repo> = Vec::new();
        let mut requested = Vec::new();
        for path in &startup.paths {
            match vcs::detect(path) {
                Ok(repo) => {
                    requested.push(repo.path.clone());
                    repos.push(repo);
                }
                Err(err) => errors.push(err),
            }
        }
        let cwd_repo = startup
            .use_current_dir
            .then(std::env::current_dir)
            .and_then(Result::ok)
            .map(|cwd| vcs::detect(&cwd));

        // Scripts start from a clean slate unless a test opts in.
        let use_session = !script_enabled || std::env::var_os("KATANA_SCRIPT_SESSION").is_some();
        let restore = use_session && cx.global::<Settings>().restore_session;
        let mut restored = Vec::new();
        let mut restored_active = None;
        let mut missing = 0;
        if restore {
            let saved = Session::load();
            for (ix, path) in saved.repos.iter().enumerate() {
                match vcs::detect(path) {
                    // Only reopen the repository root that was saved, not a
                    // parent repository that happens to contain the path.
                    Ok(repo) if &repo.path == path => {
                        if ix == saved.active {
                            restored_active = Some(repo.path.clone());
                        }
                        restored.push(repo.path.clone());
                        repos.push(repo);
                    }
                    _ => missing += 1,
                }
            }
        }
        match cwd_repo {
            Some(Ok(repo)) => {
                requested.push(repo.path.clone());
                repos.push(repo);
            }
            // As before, a non-repository working directory is only reported
            // when there is nothing else to show.
            Some(Err(err)) if restored.is_empty() => errors.push(err),
            _ => {}
        }

        let (tabs, active) =
            session::merge_startup(&restored, restored_active.as_deref(), &requested);
        for path in &tabs {
            if let Some(repo) = repos.iter().find(|r| &r.path == path) {
                self.open_repo(repo.clone(), cx);
            }
        }
        if !tabs.is_empty() {
            self.switch_tab(active, cx);
        }
        if !errors.is_empty() {
            self.welcome_error = Some(errors.join("\n"));
        }
        if missing > 0 {
            self.push_toast(
                format!(
                    "{missing} repositor{} from the last session no longer exist{}",
                    if missing == 1 { "y" } else { "ies" },
                    if missing == 1 { "s" } else { "" },
                ),
                false,
                cx,
            );
        }
        self.session_enabled = use_session;
        self.save_session();
    }

    /// Record the open tabs so the next start can reopen them.
    fn save_session(&self) {
        if !self.session_enabled {
            return;
        }
        Session {
            repos: self.tabs.iter().map(|t| t.path.clone()).collect(),
            active: self.active,
        }
        .save();
    }

    pub fn open_repo(&mut self, repo: Repo, cx: &mut Context<Self>) {
        let view = cx.new(|cx| RepoView::new(repo, cx));
        let observe = cx.observe(&view, |app, _, cx| {
            app.recheck_quit_dialog(cx);
            cx.notify();
        });
        let subscribe = cx.subscribe(&view, |app, _emitter, event: &RepoEvent, cx| match event {
            RepoEvent::Toast { message, is_error } => {
                app.push_toast(message.clone(), *is_error, cx);
            }
            RepoEvent::Confirm(dialog) => {
                app.invalidate_overlay_request();
                app.pending_focus = Some(app.dialog_focus.clone());
                app.overlay = Some(Overlay::Confirm(dialog.clone()));
                cx.notify();
            }
            RepoEvent::AddRemote(tab) => app.open_add_remote_dialog(tab.clone(), cx),
            RepoEvent::OpenRepository(path) => app.open_or_switch_to(path.clone(), cx),
            RepoEvent::Describe {
                tab,
                rev,
                commit,
                label,
                original,
                message,
            } => {
                // Moved on while it loaded (another tab or dialog): drop it.
                if app.overlay.is_some() || app.active_view().as_ref() != Some(tab) {
                    return;
                }
                let input = cx.new(|cx| {
                    let mut editor = Editor::new("(no description)", true, cx);
                    editor.set_text(message.clone(), cx);
                    editor
                });
                app.invalidate_overlay_request();
                app.pending_focus = Some(input.read(cx).focus_handle.clone());
                app.overlay = Some(Overlay::Describe(DescribeDialog {
                    tab: tab.clone(),
                    rev: rev.clone(),
                    commit: commit.clone(),
                    label: label.clone(),
                    original: original.clone(),
                    input,
                }));
                cx.notify();
            }
            RepoEvent::ChooseFiles { tab, rev, files } => {
                // Moved on while it loaded (another tab or dialog): drop it.
                if app.overlay.is_some() || app.active_view().as_ref() != Some(tab) {
                    return;
                }
                let message =
                    cx.new(|cx| Editor::new("Description of the part split off", false, cx));
                app.invalidate_overlay_request();
                app.pending_focus = Some(message.read(cx).focus_handle.clone());
                app.overlay = Some(Overlay::Files(FilesDialog {
                    tab: tab.clone(),
                    rev: rev.clone(),
                    checked: vec![false; files.len()],
                    files: files.clone(),
                    message,
                }));
                cx.notify();
            }
            RepoEvent::PushOptions {
                tab,
                branch,
                target,
                set_upstream,
                lease,
            } => {
                let input = cx.new(|cx| {
                    let mut editor = Editor::new("remote/branch", false, cx);
                    editor.set_text(target.clone(), cx);
                    editor
                });
                app.invalidate_overlay_request();
                app.pending_focus = Some(input.read(cx).focus_handle.clone());
                app.overlay = Some(Overlay::Push(PushDialog {
                    tab: tab.clone(),
                    branch: branch.clone(),
                    target: input,
                    lease: lease.clone(),
                    force: false,
                    tags: false,
                    set_upstream: *set_upstream,
                }));
                cx.notify();
            }
            RepoEvent::PullOptions {
                tab,
                into,
                remotes,
                branches,
                upstream,
                rebase,
            } => {
                app.invalidate_overlay_request();
                app.pending_focus = Some(app.dialog_focus.clone());
                app.overlay = Some(Overlay::Pull(PullDialog::new(
                    tab.clone(),
                    into.clone(),
                    remotes.clone(),
                    branches.clone(),
                    upstream.clone(),
                    *rebase,
                )));
                cx.notify();
            }
            RepoEvent::InteractiveRebase { tab, plan, preset } => {
                app.open_rebase_dialog(tab.clone(), plan.clone(), preset.clone(), cx)
            }
            RepoEvent::Prompt(dialog) => {
                app.invalidate_overlay_request();
                app.pending_focus = Some(dialog.input.read(cx).focus_handle.clone());
                app.overlay = Some(Overlay::Prompt(dialog.clone()));
                cx.notify();
            }
        });
        let focus = view.read(cx).focus_handle();
        let path = view.read(cx).repo.path.clone();
        // Scripts stay deterministic: no watcher unless a test opts in.
        let watch = crate::watcher::enabled()
            && (!self.script.enabled || std::env::var_os("KATANA_SCRIPT_WATCH").is_some());
        view.update(cx, |view, cx| {
            view.refresh(cx);
            if watch {
                view.start_watching(cx);
            }
        });
        self.tabs.push(Tab {
            path,
            view,
            _observe: observe,
            _subscribe: subscribe,
        });
        self.active = self.tabs.len() - 1;
        self.overlay = None;
        self.welcome_error = None;
        self.pending_focus = Some(focus);
        self.save_session();
        self.sync_title(cx);
        cx.notify();
    }

    pub(crate) fn close_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        self.invalidate_overlay_request();
        let closed_view = self.tabs[index].view.clone();
        self.tabs.remove(index);
        if self.tabs.is_empty() {
            self.active = 0;
            self.overlay = None;
        } else {
            if self.active >= self.tabs.len() {
                self.active = self.tabs.len() - 1;
            } else if index < self.active {
                self.active -= 1;
            }
            // Drop dialogs that referred to the closed tab so a later confirm
            // cannot run an operation on a dead repository view.
            if self
                .overlay
                .as_ref()
                .is_some_and(|overlay| overlay_targets_view(overlay, &closed_view))
            {
                self.overlay = None;
            }
        }
        self.save_session();
        self.sync_title(cx);
        cx.notify();
    }

    /// Switch to the tab of the repository at `path`, opening it if needed.
    pub(crate) fn open_or_switch_to(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let repo = match vcs::detect(&path) {
            Ok(repo) => repo,
            Err(err) => {
                self.push_toast(err, true, cx);
                return;
            }
        };
        match self.tabs.iter().position(|t| t.path == repo.path) {
            Some(index) => self.switch_tab(index, cx),
            None => self.open_repo(repo, cx),
        }
    }

    pub(crate) fn switch_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        self.active = index;
        self.overlay = None;
        self.invalidate_overlay_request();
        let focus = self.tabs[index].view.read(cx).focus_handle();
        self.pending_focus = Some(focus);
        self.save_session();
        self.sync_title(cx);
        cx.notify();
    }

    pub(crate) fn next_tab(&mut self, cx: &mut Context<Self>) {
        if self.tabs.len() > 1 {
            let next = (self.active + 1) % self.tabs.len();
            self.switch_tab(next, cx);
        }
    }

    pub(crate) fn prev_tab(&mut self, cx: &mut Context<Self>) {
        if self.tabs.len() > 1 {
            let prev = (self.active + self.tabs.len() - 1) % self.tabs.len();
            self.switch_tab(prev, cx);
        }
    }

    pub(crate) fn push_toast(&mut self, message: String, is_error: bool, cx: &mut Context<Self>) {
        self.next_toast_id += 1;
        let id = self.next_toast_id;
        let message = if message.chars().count() > 600 {
            message.chars().take(600).collect::<String>() + "…"
        } else {
            message
        };
        self.toasts.push(Toast {
            id,
            message,
            is_error,
        });
        if self.toasts.len() > 4 {
            self.toasts.remove(0);
        }
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(6)).await;
            this.update(cx, |app, cx| {
                app.toasts.retain(|t| t.id != id);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // ------------------------------------------------------------------
    // Open repository dialog
    // ------------------------------------------------------------------
    fn make_open_dialog(dir: PathBuf, cx: &mut Context<Self>) -> OpenDialog {
        let path_text = dir.display().to_string();
        let path_input = cx.new(|cx| Editor::new("Path to repository…", false, cx));
        path_input.update(cx, |ed, cx| {
            ed.set_text(path_text, cx);
            ed.select_all(cx);
        });
        let (dirs, error) = match load_dirs(&dir) {
            Ok(dirs) => (dirs, None),
            Err(err) => (Vec::new(), Some(err)),
        };
        OpenDialog {
            current_dir: dir,
            path_input,
            dirs,
            error,
        }
    }

    pub(crate) fn open_repo_dialog(&mut self, cx: &mut Context<Self>) {
        let start = self
            .active_view()
            .map(|view| view.read(cx).repo.path.clone())
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));
        let dialog = Self::make_open_dialog(start, cx);
        self.invalidate_overlay_request();
        self.pending_focus = Some(dialog.path_input.read(cx).focus_handle.clone());
        self.overlay = Some(Overlay::OpenRepo(dialog));
        cx.notify();
    }

    pub(crate) fn navigate_dialog(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let canonical = match crate::vcs::canonicalize(&path) {
            Ok(p) => p,
            Err(err) => {
                if let Some(Overlay::OpenRepo(dialog)) = &mut self.overlay {
                    dialog.error = Some(format!("{}: {err}", path.display()));
                }
                cx.notify();
                return;
            }
        };
        let dir = if canonical.is_file() {
            canonical
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or(canonical)
        } else {
            canonical
        };
        let (dirs, error) = match load_dirs(&dir) {
            Ok(dirs) => (dirs, None),
            Err(err) => (Vec::new(), Some(err)),
        };
        let display = dir.display().to_string();
        if let Some(Overlay::OpenRepo(dialog)) = &mut self.overlay {
            dialog.current_dir = dir;
            dialog.dirs = dirs;
            dialog.error = error;
            let input = dialog.path_input.clone();
            input.update(cx, |ed, cx| ed.set_text(display, cx));
            // Keep typing in the path field after clicking a folder.
            self.pending_focus = Some(input.read(cx).focus_handle.clone());
        }
        cx.notify();
    }

    pub(crate) fn submit_open_dialog(&mut self, cx: &mut Context<Self>) {
        let Some(Overlay::OpenRepo(dialog)) = self.overlay.clone() else {
            return;
        };
        let raw = dialog.path_input.read(cx).text().trim().to_string();
        if raw.is_empty() {
            return;
        }
        let expanded = expand_tilde(&raw);
        let candidate = if expanded.is_absolute() {
            expanded
        } else {
            dialog.current_dir.join(expanded)
        };
        match vcs::detect(&candidate) {
            Ok(repo) => self.open_repo(repo, cx),
            Err(_) => {
                if candidate.is_dir() {
                    self.navigate_dialog(candidate, cx);
                    if let Some(Overlay::OpenRepo(dialog)) = &mut self.overlay {
                        dialog.error = Some("Not a Git or Jujutsu repository".to_string());
                    }
                    cx.notify();
                } else if let Some(Overlay::OpenRepo(dialog)) = &mut self.overlay {
                    dialog.error = Some(format!("Path does not exist: {}", candidate.display()));
                    cx.notify();
                }
            }
        }
    }

    pub(crate) fn open_dialog_current(&mut self, cx: &mut Context<Self>) {
        let Some(Overlay::OpenRepo(dialog)) = self.overlay.clone() else {
            return;
        };
        match vcs::detect(&dialog.current_dir) {
            Ok(repo) => self.open_repo(repo, cx),
            Err(_) => {
                if let Some(Overlay::OpenRepo(d)) = &mut self.overlay {
                    d.error = Some("This folder is not a Git or Jujutsu repository".to_string());
                }
                cx.notify();
            }
        }
    }

    pub(crate) fn open_current_dir(&mut self, cx: &mut Context<Self>) {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        match vcs::detect(&cwd) {
            Ok(repo) => self.open_repo(repo, cx),
            Err(err) => {
                self.welcome_error = Some(err);
                cx.notify();
            }
        }
    }

    // ------------------------------------------------------------------
    // Prompt / confirm dialogs
    // ------------------------------------------------------------------
    pub(crate) fn submit_prompt(&mut self, cx: &mut Context<Self>) {
        if let Some(Overlay::Prompt(dialog)) = &self.overlay
            && matches!(dialog.kind, PromptKind::Init { .. })
            && dialog.input.read(cx).text().trim().is_empty()
        {
            self.push_toast("Enter a path for the new repository".to_string(), true, cx);
            cx.notify();
            return;
        }
        let Some(Overlay::Prompt(dialog)) = self.overlay.take() else {
            return;
        };
        let value = dialog.input.read(cx).text().trim().to_string();
        let reopen = dialog.clone();
        match dialog.kind {
            PromptKind::MoveBookmark { tab, rev } => {
                let started =
                    tab.update(cx, |view, cx| view.jj_set_bookmark(value.clone(), rev, cx));
                if !started {
                    self.overlay = Some(Overlay::Prompt(reopen));
                }
            }
            PromptKind::RenameBookmark { tab, old } => {
                let started = tab.update(cx, |view, cx| {
                    view.jj_rename_bookmark(old, value.clone(), cx)
                });
                if !started {
                    self.overlay = Some(Overlay::Prompt(reopen));
                }
            }
            PromptKind::PushBookmark { tab, remote } => {
                let started = tab.update(cx, |view, cx| {
                    view.jj_push_bookmark_to(&value, remote, true, cx)
                });
                if !started {
                    self.overlay = Some(Overlay::Prompt(reopen));
                }
            }
            PromptKind::JjRebase { tab, mode, rev } => {
                let started =
                    tab.update(cx, |view, cx| view.jj_rebase(mode, rev, value.clone(), cx));
                if !started {
                    self.overlay = Some(Overlay::Prompt(reopen));
                }
            }
            PromptKind::SquashInto { tab, rev } => {
                let started = tab.update(cx, |view, cx| {
                    view.jj_squash_into(rev, Some(value.clone()), Vec::new(), cx)
                });
                if !started {
                    self.overlay = Some(Overlay::Prompt(reopen));
                }
            }
            PromptKind::RenameBranch { tab, old } => {
                let started = tab.update(cx, |view, cx| view.rename_branch(old, value.clone(), cx));
                if !started {
                    self.overlay = Some(Overlay::Prompt(reopen));
                }
            }
            PromptKind::SetUpstream { tab, branch } => {
                let started =
                    tab.update(cx, |view, cx| view.set_upstream(branch, value.clone(), cx));
                if !started {
                    self.overlay = Some(Overlay::Prompt(reopen));
                }
            }
            PromptKind::PushUpstream { tab, branch } => {
                let started = tab.update(cx, |view, cx| view.push_set_upstream(&value, branch, cx));
                if !started {
                    // Keep the dialog so the target can be corrected.
                    self.overlay = Some(Overlay::Prompt(reopen));
                }
            }
            PromptKind::Compare { tab } => {
                if !tab.update(cx, |view, cx| view.compare_text(&value, cx)) {
                    self.overlay = Some(Overlay::Prompt(reopen));
                }
            }
            PromptKind::NewBranch { tab } => {
                if value.is_empty() {
                    self.push_toast("Branch name cannot be empty".to_string(), true, cx);
                } else {
                    tab.update(cx, |view, cx| view.create_branch(value, cx));
                }
            }
            PromptKind::NewBookmark { tab, rev } => {
                if value.is_empty() {
                    self.push_toast("Bookmark name cannot be empty".to_string(), true, cx);
                } else {
                    tab.update(cx, |view, cx| view.create_bookmark(value, rev, cx));
                }
            }
            PromptKind::StashPush { tab } => {
                tab.update(cx, |view, cx| view.stash_push(value, cx));
            }
            PromptKind::BranchAt { tab, rev } => {
                if value.is_empty() {
                    self.push_toast("Name cannot be empty".to_string(), true, cx);
                } else {
                    tab.update(cx, |view, cx| view.create_branch_at(value, rev, cx));
                }
            }
            PromptKind::NewTag { tab, rev } => {
                if value.is_empty() {
                    self.push_toast("Tag name cannot be empty".to_string(), true, cx);
                } else {
                    tab.update(cx, |view, cx| view.create_tag(value, rev, cx));
                }
            }
            PromptKind::SavePatch { tab, rev } => {
                let (repo, commit) = {
                    let view = tab.read(cx);
                    let commit = view.find_commit(&rev).cloned();
                    (view.repo.clone(), commit)
                };
                match commit {
                    Some(commit) => {
                        let raw = expand_tilde(&value);
                        let path = if raw.is_absolute() {
                            raw
                        } else {
                            std::env::current_dir()
                                .unwrap_or_else(|_| PathBuf::from("."))
                                .join(raw)
                        };
                        cx.spawn(async move |this, cx| {
                            let result = cx
                                .background_spawn(async move {
                                    let patch = vcs::load_commit_diff(&repo, &commit)?;
                                    std::fs::write(&path, patch)
                                        .map_err(|e| format!("{}: {e}", path.display()))?;
                                    Ok::<String, String>(path.display().to_string())
                                })
                                .await;
                            this.update(cx, |app, cx| {
                                match result {
                                    Ok(path) => {
                                        app.push_toast(format!("Saved patch to {path}"), false, cx)
                                    }
                                    Err(err) => app.push_toast(err, true, cx),
                                }
                                cx.notify();
                            })
                            .ok();
                        })
                        .detach();
                    }
                    None => {
                        self.push_toast("Commit not found".to_string(), true, cx);
                    }
                }
            }
            PromptKind::Init { vcs } => {
                if value.is_empty() {
                    self.push_toast("Enter a path for the new repository".to_string(), true, cx);
                    cx.notify();
                    return;
                }
                let raw = expand_tilde(&value);
                let path = if raw.is_absolute() {
                    raw
                } else {
                    std::env::current_dir()
                        .unwrap_or_else(|_| PathBuf::from("."))
                        .join(raw)
                };
                cx.spawn(async move |this, cx| {
                    let result = cx
                        .background_spawn(async move {
                            let repo = vcs::init_repo(vcs, &path)?;
                            Ok::<_, String>(repo)
                        })
                        .await;
                    this.update(cx, |app, cx| {
                        match result {
                            Ok(repo) => {
                                app.push_toast("Repository initialized".to_string(), false, cx);
                                app.open_repo(repo, cx);
                            }
                            Err(err) => app.push_toast(err, true, cx),
                        }
                        cx.notify();
                    })
                    .ok();
                })
                .detach();
            }
        }
        cx.notify();
    }

    pub(crate) fn accept_confirm(&mut self, cx: &mut Context<Self>) {
        let Some(Overlay::Confirm(dialog)) = self.overlay.take() else {
            return;
        };
        match dialog.kind {
            ConfirmKind::DiscardFile {
                tab,
                path,
                orig_path,
                untracked,
            } => {
                tab.update(cx, |view, cx| {
                    view.execute_discard(path, orig_path, untracked, cx)
                });
            }
            ConfirmKind::RestoreJjFile {
                tab,
                path,
                orig_path,
            } => {
                tab.update(cx, |view, cx| view.execute_jj_restore(path, orig_path, cx));
            }
            ConfirmKind::DiscardHunk { tab, patch } => {
                tab.update(cx, |view, cx| view.execute_discard_hunk(patch, cx));
            }
            ConfirmKind::DeleteBranch { tab, name } => {
                tab.update(cx, |view, cx| view.execute_delete_branch(name, cx));
            }
            ConfirmKind::DeleteBookmark { tab, name } => {
                tab.update(cx, |view, cx| view.execute_delete_bookmark(name, cx));
            }
            ConfirmKind::AbandonCommit { tab, id, .. } => {
                tab.update(cx, |view, cx| view.execute_abandon(id, cx));
            }
            ConfirmKind::DropStash { tab, index, id } => {
                tab.update(cx, |view, cx| view.stash_drop_at(index, id, cx));
            }
            ConfirmKind::DeleteTag { tab, name } => {
                tab.update(cx, |view, cx| view.delete_tag(name, cx));
            }
            ConfirmKind::ResetSubmodule { tab, path } => {
                tab.update(cx, |view, cx| view.reset_submodule(path, cx));
            }
            ConfirmKind::JjOpRestore { tab, id } => {
                tab.update(cx, |view, cx| view.jj_op_restore(id, cx));
            }
            ConfirmKind::JjOpRevert { tab, id } => {
                tab.update(cx, |view, cx| view.jj_op_revert(id, cx));
            }
            ConfirmKind::DeleteRemoteBranch {
                tab,
                remote,
                branch,
            } => {
                tab.update(cx, |view, cx| view.delete_remote_branch(remote, branch, cx));
            }
            ConfirmKind::ForcePush { tab, offer } => {
                tab.update(cx, |view, cx| view.force_push(offer, cx));
            }
            ConfirmKind::CloseRepo { tab } => {
                if let Some(index) = self.tabs.iter().position(|t| t.view == tab) {
                    self.close_tab(index, cx);
                }
            }
            ConfirmKind::RemoveRemote { tab, name } => {
                tab.update(cx, |view, cx| view.remove_remote(name, cx));
            }
            ConfirmKind::ClearStashes { tab } => {
                tab.update(cx, |view, cx| view.stash_clear(cx));
            }
            ConfirmKind::Reset { tab, rev, mode } => {
                tab.update(cx, |view, cx| view.reset_to(rev, mode, cx));
            }
            ConfirmKind::Rebase { tab, rev } => {
                tab.update(cx, |view, cx| view.rebase_onto(rev, cx));
            }
            ConfirmKind::AbortOperation { tab, .. } => {
                tab.update(cx, |view, cx| view.abort_operation(cx));
            }
            ConfirmKind::Quit => {
                // Re-check on accept: if work started after the dialog was
                // shown, show it again instead of terminating it unseen.
                match self.running_write_work(cx) {
                    Some(work) if Self::quit_dialog_message(&work) != dialog.message => {
                        self.pending_focus = Some(self.dialog_focus.clone());
                        self.overlay = Some(Overlay::Confirm(ConfirmDialog {
                            message: Self::quit_dialog_message(&work),
                            ..dialog
                        }));
                    }
                    _ => {
                        self.quit_allowed = true;
                        cx.quit();
                    }
                }
            }
        }
        cx.notify();
    }

    // ------------------------------------------------------------------
    // Clone / init / blame / file history / command log
    // ------------------------------------------------------------------
    fn open_add_remote_dialog(&mut self, tab: Entity<RepoView>, cx: &mut Context<Self>) {
        let existing: Vec<String> = tab
            .read(cx)
            .snapshot
            .remotes
            .iter()
            .map(|r| r.name.clone())
            .collect();
        let existing: Vec<&str> = existing.iter().map(String::as_str).collect();
        let default_name = crate::add_remote::default_name(&existing);
        let name_input = cx.new(|cx| {
            let mut editor = Editor::new(default_name.clone(), false, cx);
            editor.set_text(default_name.clone(), cx);
            editor
        });
        let url_input = cx.new(|cx| Editor::new("https://github.com/owner/repo.git", false, cx));
        self.invalidate_overlay_request();
        // Usually only the URL needs typing (or pasting).
        self.pending_focus = Some(url_input.read(cx).focus_handle.clone());
        self.overlay = Some(Overlay::AddRemote(AddRemoteDialog {
            tab,
            name_input,
            url_input,
            default_name,
            error: None,
        }));
        cx.notify();
    }

    pub(crate) fn open_rebase_dialog(
        &mut self,
        tab: Entity<RepoView>,
        plan: vcs::RebasePlan,
        preset: Option<(String, vcs::RebaseAction)>,
        cx: &mut Context<Self>,
    ) {
        if let Some((id, _)) = &preset
            && !plan.commits.iter().any(|c| &c.id == id)
        {
            let short: String = id.chars().take(8).collect();
            self.push_toast(format!("{short} is not in the current branch"), true, cx);
            return;
        }
        let rows: Vec<RebaseRow> = plan
            .commits
            .into_iter()
            .map(|commit| {
                let action = match &preset {
                    Some((id, action)) if *id == commit.id => *action,
                    _ => vcs::RebaseAction::Pick,
                };
                let message = cx.new(|cx| {
                    let mut editor = Editor::new("Commit message", true, cx);
                    editor.set_text(commit.message.clone(), cx);
                    editor
                });
                RebaseRow {
                    commit,
                    action,
                    message,
                }
            })
            .collect();
        // A reword starts in its message.
        self.pending_focus = rows
            .iter()
            .find(|r| r.action == vcs::RebaseAction::Reword)
            .map(|r| r.message.read(cx).focus_handle.clone())
            .or_else(|| Some(self.dialog_focus.clone()));
        // Show the chosen commit (often at the bottom of a long list).
        let scroll = ScrollHandle::new();
        if let Some(ix) = rows
            .iter()
            .position(|r| r.action != vcs::RebaseAction::Pick)
        {
            scroll.scroll_to_item(ix);
        }
        self.invalidate_overlay_request();
        self.overlay = Some(Overlay::InteractiveRebase(RebaseDialog {
            tab,
            base: plan.base,
            head: plan.head,
            scroll,
            branch: plan.branch,
            pushed: plan.pushed,
            original: rows.iter().map(|r| r.commit.id.clone()).collect(),
            rows,
            error: None,
        }));
        cx.notify();
    }

    /// Change what the dialog's row `index` does.
    pub(crate) fn set_rebase_action(
        &mut self,
        index: usize,
        action: vcs::RebaseAction,
        cx: &mut Context<Self>,
    ) {
        if let Some(Overlay::InteractiveRebase(dialog)) = &mut self.overlay
            && let Some(row) = dialog.rows.get_mut(index)
        {
            row.action = action;
            dialog.error = None;
            // Into the message for a reword; otherwise back to the dialog,
            // as a focused message editor may have just gone.
            self.pending_focus = Some(if action == vcs::RebaseAction::Reword {
                row.message.read(cx).focus_handle.clone()
            } else {
                self.dialog_focus.clone()
            });
            cx.notify();
        }
    }

    /// Move the dialog's row `index` up (newer) or down (older).
    pub(crate) fn move_rebase_row(&mut self, index: usize, up: bool, cx: &mut Context<Self>) {
        if let Some(Overlay::InteractiveRebase(dialog)) = &mut self.overlay {
            let other = if up {
                index.checked_sub(1)
            } else {
                Some(index + 1)
            };
            if let Some(other) = other.filter(|&o| o < dialog.rows.len())
                && index < dialog.rows.len()
            {
                dialog.rows.swap(index, other);
                dialog.error = None;
                cx.notify();
            }
        }
    }

    pub(crate) fn submit_rebase(&mut self, cx: &mut Context<Self>) {
        let Some(Overlay::InteractiveRebase(dialog)) = self.overlay.clone() else {
            return;
        };
        let steps = dialog.steps(cx);
        let checked = if dialog.changes_anything(cx) {
            vcs::validate_rebase_steps(&steps, dialog.base.is_none())
        } else {
            Err("Nothing to change: pick another action or move a commit".to_string())
        };
        match checked {
            Ok(()) => {
                self.overlay = None;
                self.pending_focus = Some(dialog.tab.read(cx).focus_handle());
                dialog.tab.update(cx, |view, cx| {
                    view.interactive_rebase(dialog.base, dialog.head, dialog.branch, steps, cx)
                });
            }
            Err(err) => {
                if let Some(Overlay::InteractiveRebase(open)) = &mut self.overlay {
                    open.error = Some(err);
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn toggle_push_option(&mut self, option: PushOption, cx: &mut Context<Self>) {
        if let Some(Overlay::Push(dialog)) = &mut self.overlay {
            let flag = match option {
                PushOption::Force => &mut dialog.force,
                PushOption::Tags => &mut dialog.tags,
                PushOption::SetUpstream => &mut dialog.set_upstream,
            };
            *flag = !*flag;
            cx.notify();
        }
    }

    pub(crate) fn submit_push(&mut self, cx: &mut Context<Self>) {
        let Some(Overlay::Push(dialog)) = self.overlay.take() else {
            return;
        };
        let target = dialog.target.read(cx).text().to_string();
        let started = dialog.tab.update(cx, |view, cx| {
            view.push_with_options(
                dialog.branch.clone(),
                &target,
                dialog.force,
                dialog.tags,
                dialog.set_upstream,
                dialog.lease.clone(),
                cx,
            )
        });
        if started {
            if let Some(view) = self.active_view() {
                self.pending_focus = Some(view.read(cx).focus_handle());
            }
        } else {
            self.overlay = Some(Overlay::Push(dialog));
        }
        cx.notify();
    }

    pub(crate) fn toggle_pull_option(&mut self, option: PullOption, cx: &mut Context<Self>) {
        if let Some(Overlay::Pull(dialog)) = &mut self.overlay {
            let flag = match option {
                PullOption::Rebase => &mut dialog.rebase,
                PullOption::Autostash => &mut dialog.autostash,
            };
            *flag = !*flag;
            dialog.menu = None;
            cx.notify();
        }
    }

    /// Open a drop-down list of the Pull dialog, or close it (None, or the
    /// one already open).
    pub(crate) fn toggle_pull_menu(&mut self, menu: Option<PullMenu>, cx: &mut Context<Self>) {
        if let Some(Overlay::Pull(dialog)) = &mut self.overlay {
            dialog.menu = if dialog.menu == menu { None } else { menu };
            cx.notify();
        }
    }

    /// Choose the Pull dialog's remote; false if there is no such remote.
    pub(crate) fn select_pull_remote(&mut self, remote: &str, cx: &mut Context<Self>) -> bool {
        let Some(Overlay::Pull(dialog)) = &mut self.overlay else {
            return false;
        };
        if !dialog.remotes.iter().any(|r| r == remote) {
            return false;
        }
        dialog.select_remote(remote);
        cx.notify();
        true
    }

    /// Choose the Pull dialog's branch (`remote/branch`, of the chosen
    /// remote); false if the remote has no such branch.
    pub(crate) fn select_pull_branch(&mut self, branch: &str, cx: &mut Context<Self>) -> bool {
        let Some(Overlay::Pull(dialog)) = &mut self.overlay else {
            return false;
        };
        if !dialog.remote_branches().contains(&branch) {
            return false;
        }
        dialog.branch = branch.to_string();
        dialog.menu = None;
        cx.notify();
        true
    }

    pub(crate) fn submit_pull(&mut self, cx: &mut Context<Self>) {
        let Some(Overlay::Pull(dialog)) = self.overlay.take() else {
            return;
        };
        let started = dialog.tab.update(cx, |view, cx| {
            view.pull_with_options(
                &dialog.remote,
                &dialog.branch,
                dialog.rebase,
                dialog.autostash,
                cx,
            )
        });
        if started {
            if let Some(view) = self.active_view() {
                self.pending_focus = Some(view.read(cx).focus_handle());
            }
        } else {
            self.overlay = Some(Overlay::Pull(PullDialog {
                menu: None,
                ..dialog
            }));
        }
        cx.notify();
    }

    pub(crate) fn toggle_file_choice(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(Overlay::Files(dialog)) = &mut self.overlay
            && let Some(checked) = dialog.checked.get_mut(index)
        {
            *checked = !*checked;
            cx.notify();
        }
    }

    /// Split the ticked files off (`split`), or squash them into the
    /// parent. The dialog stays open when nothing could start.
    pub(crate) fn submit_files(&mut self, split: bool, cx: &mut Context<Self>) {
        let Some(Overlay::Files(dialog)) = self.overlay.take() else {
            return;
        };
        let paths: Vec<String> = dialog
            .files
            .iter()
            .zip(&dialog.checked)
            .filter(|(_, checked)| **checked)
            .flat_map(|(entry, _)| entry.paths.clone())
            .collect();
        let message = dialog.message.read(cx).text().to_string();
        let started = dialog.tab.update(cx, |view, cx| {
            if paths.is_empty() {
                view.emit_toast("Tick the files first".to_string(), true, cx);
                false
            } else if split {
                view.jj_split(dialog.rev.clone(), message, paths, cx)
            } else {
                view.jj_squash_into(dialog.rev.clone(), None, paths, cx)
            }
        });
        if started {
            if let Some(view) = self.active_view() {
                self.pending_focus = Some(view.read(cx).focus_handle());
            }
        } else {
            self.overlay = Some(Overlay::Files(dialog));
        }
        cx.notify();
    }

    pub(crate) fn submit_describe(&mut self, cx: &mut Context<Self>) {
        let Some(Overlay::Describe(dialog)) = self.overlay.take() else {
            return;
        };
        let message = dialog.input.read(cx).text().to_string();
        let started = dialog.tab.update(cx, |view, cx| {
            view.describe_change(
                dialog.rev.clone(),
                dialog.commit.clone(),
                dialog.original.clone(),
                message,
                cx,
            )
        });
        if started {
            if let Some(view) = self.active_view() {
                self.pending_focus = Some(view.read(cx).focus_handle());
            }
        } else {
            // Another operation is running: keep the text.
            self.overlay = Some(Overlay::Describe(dialog));
        }
        cx.notify();
    }

    pub(crate) fn submit_add_remote(&mut self, cx: &mut Context<Self>) {
        let Some(Overlay::AddRemote(dialog)) = self.overlay.clone() else {
            return;
        };
        let existing: Vec<String> = dialog
            .tab
            .read(cx)
            .snapshot
            .remotes
            .iter()
            .map(|r| r.name.clone())
            .collect();
        let existing: Vec<&str> = existing.iter().map(String::as_str).collect();
        let parsed = crate::add_remote::parse(
            dialog.name_input.read(cx).text(),
            dialog.url_input.read(cx).text(),
            &dialog.default_name,
            &existing,
        );
        match parsed {
            Ok((name, url)) => {
                self.overlay = None;
                if let Some(view) = self.active_view() {
                    self.pending_focus = Some(view.read(cx).focus_handle());
                }
                dialog
                    .tab
                    .update(cx, |view, cx| view.add_remote(name, url, cx));
            }
            Err(err) => {
                if let Some(Overlay::AddRemote(open)) = &mut self.overlay {
                    open.error = Some(err);
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn open_clone_dialog(&mut self, cx: &mut Context<Self>) {
        let url_input = cx.new(|cx| Editor::new("Repository URL", false, cx));
        let dest_input = cx.new(|cx| Editor::new("Destination folder (optional)", false, cx));
        let focus = url_input.read(cx).focus_handle.clone();
        self.invalidate_overlay_request();
        self.pending_focus = Some(focus);
        self.overlay = Some(Overlay::Clone(CloneDialog {
            url_input,
            dest_input,
            error: None,
            busy: false,
            submodules: true,
        }));
        cx.notify();
    }

    pub(crate) fn start_clone(&mut self, url: String, dest: String, cx: &mut Context<Self>) {
        let submodules = match &self.overlay {
            Some(Overlay::Clone(dialog)) => dialog.submodules,
            _ => true,
        };
        let url = url.trim().to_string();
        if url.is_empty() {
            self.push_toast("Repository URL cannot be empty".to_string(), true, cx);
            return;
        }
        if self.clone_busy {
            self.push_toast("A clone is already running".to_string(), true, cx);
            return;
        }
        let dest_raw = if dest.trim().is_empty() {
            derive_dest_from_url(&url)
        } else {
            dest.trim().to_string()
        };
        if dest_raw.is_empty() {
            self.push_toast("Destination folder is required".to_string(), true, cx);
            return;
        }
        let raw = expand_tilde(&dest_raw);
        let dest_path = if raw.is_absolute() {
            raw
        } else {
            std::env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("."))
                .join(raw)
        };
        self.clone_busy = true;
        if let Some(Overlay::Clone(dialog)) = &mut self.overlay {
            dialog.busy = true;
            dialog.error = None;
        }
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let url = url;
                    let dest_for_clone = dest_path.clone();
                    let output = vcs::clone_repo(&url, &dest_for_clone, submodules)?;
                    let repo = vcs::detect(&dest_for_clone)?;
                    Ok::<(String, Repo), String>((output, repo))
                })
                .await;
            this.update(cx, |app, cx| {
                app.clone_busy = false;
                match result {
                    Ok((output, repo)) => {
                        let msg = output
                            .lines()
                            .find(|l| !l.trim().is_empty())
                            .unwrap_or("Clone complete")
                            .to_string();
                        app.push_toast(msg, false, cx);
                        app.open_repo(repo, cx);
                    }
                    Err(err) => {
                        if let Some(Overlay::Clone(dialog)) = &mut app.overlay {
                            dialog.busy = false;
                            dialog.error = Some(err.clone());
                        }
                        app.push_toast(err, true, cx);
                    }
                }
                app.recheck_quit_dialog(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn submit_clone(&mut self, cx: &mut Context<Self>) {
        let Some(Overlay::Clone(dialog)) = self.overlay.clone() else {
            return;
        };
        if dialog.busy {
            return;
        }
        let url = dialog.url_input.read(cx).text().to_string();
        let dest = dialog.dest_input.read(cx).text().to_string();
        self.start_clone(url, dest, cx);
    }

    pub(crate) fn open_init_prompt(&mut self, vcs_kind: VcsKind, cx: &mut Context<Self>) {
        let input = cx.new(|cx| Editor::new("Path for new repository", false, cx));
        let focus = input.read(cx).focus_handle.clone();
        self.invalidate_overlay_request();
        self.pending_focus = Some(focus);
        self.overlay = Some(Overlay::Prompt(PromptDialog {
            title: format!("Initialize {} repository", vcs_kind.label()),
            description: "Create a new repository in this folder (created if missing).".to_string(),
            confirm_label: "Initialize".to_string(),
            input,
            kind: PromptKind::Init { vcs: vcs_kind },
        }));
        cx.notify();
    }

    pub(crate) fn show_blame(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.active_view() else {
            self.push_toast("Open a repository first".to_string(), true, cx);
            return;
        };
        let path = view.read(cx).selected_file.clone();
        let Some(path) = path else {
            self.push_toast(
                "Select a file in Changes to view its blame".to_string(),
                true,
                cx,
            );
            return;
        };
        self.show_blame_for(path, cx);
    }

    pub(crate) fn show_blame_for(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(view) = self.active_view() else {
            self.push_toast("Open a repository first".to_string(), true, cx);
            return;
        };
        let repo = view.read(cx).repo.clone();
        self.overlay_request = self.overlay_request.wrapping_add(1);
        let request_id = self.overlay_request;
        self.overlay_loading = true;
        let active_view = view.clone();
        cx.spawn(async move |this, cx| {
            let repo_for_task = repo.clone();
            let path_for_task = path.clone();
            let result = cx
                .background_spawn(async move { vcs::blame(&repo_for_task, &path_for_task) })
                .await;
            this.update(cx, |app, cx| {
                if app.overlay_request != request_id {
                    return;
                }
                app.overlay_loading = false;
                if app.active_view().as_ref() != Some(&active_view) || app.overlay.is_some() {
                    cx.notify();
                    return;
                }
                match result {
                    Ok(lines) => {
                        app.overlay = Some(Overlay::Blame(BlameDialog {
                            path: path.clone(),
                            lines,
                        }));
                    }
                    Err(err) => app.push_toast(err, true, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn show_file_history(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.active_view() else {
            self.push_toast("Open a repository first".to_string(), true, cx);
            return;
        };
        let path = view.read(cx).selected_file.clone();
        let Some(path) = path else {
            self.push_toast(
                "Select a file in Changes to view its history".to_string(),
                true,
                cx,
            );
            return;
        };
        self.show_file_history_for(path, cx);
    }

    pub(crate) fn show_file_history_for(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(view) = self.active_view() else {
            self.push_toast("Open a repository first".to_string(), true, cx);
            return;
        };
        let repo = view.read(cx).repo.clone();
        self.overlay_request = self.overlay_request.wrapping_add(1);
        let request_id = self.overlay_request;
        self.overlay_loading = true;
        let active_view = view.clone();
        cx.spawn(async move |this, cx| {
            let repo_for_task = repo.clone();
            let path_for_task = path.clone();
            let result = cx
                .background_spawn(async move { vcs::file_history(&repo_for_task, &path_for_task) })
                .await;
            this.update(cx, |app, cx| {
                if app.overlay_request != request_id {
                    return;
                }
                app.overlay_loading = false;
                if app.active_view().as_ref() != Some(&active_view) || app.overlay.is_some() {
                    cx.notify();
                    return;
                }
                match result {
                    Ok(commits) => {
                        app.overlay = Some(Overlay::FileHistory(FileHistoryDialog {
                            path: path.clone(),
                            commits,
                        }));
                    }
                    Err(err) => app.push_toast(err, true, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn open_command_log(&mut self, cx: &mut Context<Self>) {
        self.invalidate_overlay_request();
        self.overlay = Some(Overlay::CommandLog);
        cx.notify();
    }

    // ------------------------------------------------------------------
    // Command palette
    // ------------------------------------------------------------------
    pub(crate) fn open_palette(&mut self, cx: &mut Context<Self>) {
        self.palette_input.update(cx, |ed, cx| ed.set_text("", cx));
        self.palette_selection = 0;
        self.palette_category = None;
        self.invalidate_overlay_request();
        self.overlay = Some(Overlay::Palette);
        self.pending_focus = Some(self.palette_input.read(cx).focus_handle.clone());
        cx.notify();
    }

    pub(crate) fn toggle_palette(&mut self, cx: &mut Context<Self>) {
        if matches!(self.overlay, Some(Overlay::Palette)) {
            self.overlay = None;
            self.invalidate_overlay_request();
            cx.notify();
        } else {
            self.open_palette(cx);
        }
    }

    pub(crate) fn all_palette_items(&self, cx: &App) -> Vec<PaletteItem> {
        let view = self.tabs.get(self.active).map(|t| t.view.read(cx));
        let kind = view.as_ref().map(|v| v.repo.kind);
        let has_tab = view.is_some();
        let detail_position = cx.global::<Settings>().detail_position;
        let is_git = kind == Some(VcsKind::Git);
        let is_jj = kind == Some(VcsKind::Jj);
        let has_changes = view.as_ref().is_some_and(|v| !v.snapshot.files.is_empty());
        let has_staged = view.as_ref().is_some_and(|v| v.snapshot.has_staged());
        let has_stashes = view
            .as_ref()
            .is_some_and(|v| !v.snapshot.stashes.is_empty());
        let has_selected = view.as_ref().is_some_and(|v| v.selected_rev().is_some());
        let has_file = view
            .as_ref()
            .is_some_and(|v| v.selected_file.is_some() && !v.snapshot.files.is_empty());

        let stashes_label = if is_jj {
            "Go to Operations"
        } else {
            "Go to Stashes"
        };

        vec![
            PaletteItem {
                id: CmdId::OpenRepo,
                label: "Open repository…".into(),
                detail: "Open a Git or Jujutsu repository in a new tab".into(),
                shortcut: "Ctrl+T",
                enabled: true,
                context: None,
            },
            PaletteItem {
                id: CmdId::Refresh,
                label: "Refresh repository".into(),
                detail: "Reload status, history, branches and diffs".into(),
                shortcut: "Ctrl+R",
                enabled: has_tab,
                context: None,
            },
            PaletteItem {
                id: CmdId::Commit,
                label: if is_jj {
                    "Commit working copy"
                } else {
                    "Commit staged changes"
                }
                .into(),
                detail: "Commit using the message in the composer".into(),
                shortcut: "Ctrl+Enter",
                enabled: has_tab,
                context: None,
            },
            PaletteItem {
                id: CmdId::ToggleAmend,
                label: "Toggle amend last commit".into(),
                detail: "Rewrite HEAD instead of creating a new commit".into(),
                shortcut: "",
                enabled: is_git,
                context: None,
            },
            PaletteItem {
                id: CmdId::Fetch,
                label: "Fetch from remotes".into(),
                detail: "Download new commits without integrating them".into(),
                shortcut: "",
                enabled: has_tab,
                context: None,
            },
            PaletteItem {
                id: CmdId::Pull,
                label: "Pull (fast-forward)".into(),
                detail: "Fetch and fast-forward the current branch".into(),
                shortcut: "",
                enabled: is_git,
                context: None,
            },
            PaletteItem {
                id: CmdId::Push,
                label: "Push".into(),
                detail: "Push commits / bookmarks to the remote".into(),
                shortcut: "",
                enabled: has_tab,
                context: None,
            },
            PaletteItem {
                id: CmdId::StageAll,
                label: "Stage all changes".into(),
                detail: "Stage every modification in the working tree".into(),
                shortcut: "",
                enabled: is_git && has_changes,
                context: None,
            },
            PaletteItem {
                id: CmdId::UnstageAll,
                label: "Unstage all changes".into(),
                detail: "Reset the index back to HEAD".into(),
                shortcut: "",
                enabled: is_git && has_staged,
                context: None,
            },
            PaletteItem {
                id: CmdId::StashPush,
                label: "Stash changes".into(),
                detail: "Save tracked modifications to a new stash".into(),
                shortcut: "",
                enabled: is_git,
                context: None,
            },
            PaletteItem {
                id: CmdId::StashPop,
                label: "Pop latest stash".into(),
                detail: "Apply and remove stash@{0}".into(),
                shortcut: "",
                enabled: is_git && has_stashes,
                context: None,
            },
            PaletteItem {
                id: CmdId::NewBranch,
                label: "New branch…".into(),
                detail: "Create a branch at HEAD and switch to it".into(),
                shortcut: "",
                enabled: is_git,
                context: None,
            },
            PaletteItem {
                id: CmdId::NewBookmark,
                label: "Create bookmark…".into(),
                detail: "Create a jj bookmark at the selected revision".into(),
                shortcut: "",
                enabled: is_jj,
                context: None,
            },
            PaletteItem {
                id: CmdId::Describe,
                label: "Describe working copy".into(),
                detail: "Set the description of the working-copy change".into(),
                shortcut: "",
                enabled: is_jj,
                context: None,
            },
            PaletteItem {
                id: CmdId::JjNew,
                label: "New empty change".into(),
                detail: "Start a new change on top of the working copy".into(),
                shortcut: "",
                enabled: is_jj,
                context: None,
            },
            PaletteItem {
                id: CmdId::JjSquash,
                label: "Squash into parent".into(),
                detail: "Move working-copy changes into the parent change".into(),
                shortcut: "",
                enabled: is_jj,
                context: None,
            },
            PaletteItem {
                id: CmdId::JjUndo,
                label: "Undo last operation".into(),
                detail: "Restore the previous repository state (jj undo)".into(),
                shortcut: "",
                enabled: is_jj,
                context: None,
            },
            PaletteItem {
                id: CmdId::EditSelected,
                label: "Edit selected commit (checkout)".into(),
                detail: "Make the selected commit the working copy".into(),
                shortcut: "",
                enabled: is_jj && has_selected,
                context: None,
            },
            PaletteItem {
                id: CmdId::DescribeSelected,
                label: "Describe selected change...".into(),
                detail: "Edit the description of the selected change".into(),
                shortcut: "",
                enabled: is_jj && has_selected,
                context: None,
            },
            PaletteItem {
                id: CmdId::AbandonSelected,
                label: "Abandon selected commit".into(),
                detail: "Remove the selected commit, rebasing descendants".into(),
                shortcut: "",
                enabled: is_jj && has_selected,
                context: None,
            },
            PaletteItem {
                id: CmdId::GoHistory,
                label: "Show All Commits".into(),
                detail: "Show the commit graph (the default view)".into(),
                shortcut: "",
                enabled: has_tab,
                context: None,
            },
            PaletteItem {
                id: CmdId::GoChanges,
                label: "Show Local Changes".into(),
                detail: "Show working-tree changes and the commit composer".into(),
                shortcut: "",
                enabled: has_tab,
                context: None,
            },
            PaletteItem {
                id: CmdId::GoStashes,
                label: stashes_label.into(),
                detail: "Show stashes or the jj operation log".into(),
                shortcut: "",
                enabled: has_tab,
                context: None,
            },
            PaletteItem {
                id: CmdId::Clone,
                label: "Clone repository…".into(),
                detail: "Clone a Git repository into a new folder and open it".into(),
                shortcut: "",
                enabled: true,
                context: None,
            },
            PaletteItem {
                id: CmdId::InitGit,
                label: "Init Git repository…".into(),
                detail: "Create a new Git repository in a folder".into(),
                shortcut: "",
                enabled: true,
                context: None,
            },
            PaletteItem {
                id: CmdId::InitJj,
                label: "Init Jujutsu repository…".into(),
                detail: "Create a new colocated jj/git repository".into(),
                shortcut: "",
                enabled: true,
                context: None,
            },
            PaletteItem {
                id: CmdId::DockDetailsRight,
                label: "Show commit details on the right".into(),
                detail: "Dock the History details panel beside the commit list".into(),
                shortcut: "",
                enabled: detail_position != DetailPosition::Right,
                context: None,
            },
            PaletteItem {
                id: CmdId::DockDetailsBottom,
                label: "Show commit details at the bottom".into(),
                detail: "Dock the History details panel below the commit list".into(),
                shortcut: "",
                enabled: detail_position != DetailPosition::Bottom,
                context: None,
            },
            PaletteItem {
                id: CmdId::CommandLog,
                label: "Show command log".into(),
                detail: "Recent git/jj commands run by Katana with their output".into(),
                shortcut: "",
                enabled: true,
                context: None,
            },
            PaletteItem {
                id: CmdId::Blame,
                label: "Blame selected file".into(),
                detail: "Show line-by-line authorship for the selected change file".into(),
                shortcut: "",
                enabled: has_tab && has_file,
                context: None,
            },
            PaletteItem {
                id: CmdId::FileHistory,
                label: "File history of selected file".into(),
                detail: "List commits that touched the selected change file".into(),
                shortcut: "",
                enabled: has_tab && has_file,
                context: None,
            },
            PaletteItem {
                id: CmdId::PullOptions,
                label: "Pull...".into(),
                detail: "Pull a chosen remote branch: merge or rebase, stash local changes".into(),
                shortcut: "",
                enabled: has_tab && !is_jj,
                context: None,
            },
            PaletteItem {
                id: CmdId::PushOptions,
                label: "Push...".into(),
                detail: "Push to a chosen branch, force with lease, include tags".into(),
                shortcut: "",
                enabled: has_tab && !is_jj,
                context: None,
            },
            PaletteItem {
                id: CmdId::AddRemote,
                label: "Add remote…".into(),
                detail: "Add a named remote URL to this repository".into(),
                shortcut: "",
                enabled: has_tab,
                context: None,
            },
            PaletteItem {
                id: CmdId::GoRemotes,
                label: "Go to Remotes".into(),
                detail: "Show configured remotes".into(),
                shortcut: "",
                enabled: has_tab,
                context: None,
            },
            PaletteItem {
                id: CmdId::UpdateSubmodules,
                label: "Update Submodules".into(),
                detail: "Initialize and check out every submodule's recorded commit".into(),
                shortcut: "",
                enabled: has_tab,
                context: None,
            },
            PaletteItem {
                id: CmdId::GoSettings,
                label: "Repository Settings".into(),
                detail: "Author, signing, remotes, fetch and pull behavior".into(),
                shortcut: "",
                enabled: has_tab,
                context: None,
            },
            PaletteItem {
                id: CmdId::CheckoutDetached,
                label: "Checkout selected commit (detached)".into(),
                detail: "Switch to the selected commit in detached HEAD mode".into(),
                shortcut: "",
                enabled: is_git && has_selected,
                context: None,
            },
            PaletteItem {
                id: CmdId::BranchAt,
                label: "Create branch at selected commit…".into(),
                detail: if is_jj {
                    "Create a jj bookmark at the selected commit"
                } else {
                    "Create a branch at the selected commit"
                }
                .into(),
                shortcut: "",
                enabled: has_selected,
                context: None,
            },
            PaletteItem {
                id: CmdId::TagAt,
                label: "Create tag at selected commit…".into(),
                detail: "Create a tag pointing at the selected commit".into(),
                shortcut: "",
                enabled: has_selected,
                context: None,
            },
            PaletteItem {
                id: CmdId::SavePatch,
                label: "Save selected commit as patch…".into(),
                detail: "Write the commit's diff to a .patch file".into(),
                shortcut: "",
                enabled: has_selected,
                context: None,
            },
            PaletteItem {
                id: CmdId::Compare,
                label: "Compare revisions…".into(),
                detail: "Show the commits and changes between two revisions".into(),
                shortcut: "",
                enabled: has_tab,
                context: None,
            },
            PaletteItem {
                id: CmdId::CherryPick,
                label: "Cherry-pick selected commit".into(),
                detail: "Apply the selected commit on top of HEAD".into(),
                shortcut: "",
                enabled: is_git && has_selected,
                context: None,
            },
            PaletteItem {
                id: CmdId::Revert,
                label: "Revert selected commit".into(),
                detail: "Create a commit that reverts the selected commit".into(),
                shortcut: "",
                enabled: is_git && has_selected,
                context: None,
            },
            PaletteItem {
                id: CmdId::MergeCommit,
                label: "Merge selected commit into HEAD".into(),
                detail: "Merge the selected commit into the current branch".into(),
                shortcut: "",
                enabled: is_git && has_selected,
                context: None,
            },
            PaletteItem {
                id: CmdId::RebaseOnto,
                label: "Rebase current branch onto selected commit".into(),
                detail: "Replay current branch commits on top of the selected commit".into(),
                shortcut: "",
                enabled: is_git && has_selected,
                context: None,
            },
            PaletteItem {
                id: CmdId::InteractiveRebase,
                label: "Interactive rebase from selected commit…".into(),
                detail: "Reword, squash, fixup, reorder or drop it and the commits after it".into(),
                shortcut: "",
                enabled: is_git && has_selected,
                context: None,
            },
            PaletteItem {
                id: CmdId::ResetSoft,
                label: "Reset to selected commit (soft)".into(),
                detail: "Move HEAD while keeping index and working tree".into(),
                shortcut: "",
                enabled: is_git && has_selected,
                context: None,
            },
            PaletteItem {
                id: CmdId::ResetMixed,
                label: "Reset to selected commit (mixed)".into(),
                detail: "Move HEAD and reset the index, keep working tree".into(),
                shortcut: "",
                enabled: is_git && has_selected,
                context: None,
            },
            PaletteItem {
                id: CmdId::ResetHard,
                label: "Reset to selected commit (hard)".into(),
                detail: "Move HEAD, reset index and working tree (destructive)".into(),
                shortcut: "",
                enabled: is_git && has_selected,
                context: None,
            },
            PaletteItem {
                id: CmdId::StashApply,
                label: "Apply latest stash".into(),
                detail: "Apply stash@{0} without dropping it".into(),
                shortcut: "",
                enabled: is_git && has_stashes,
                context: None,
            },
            PaletteItem {
                id: CmdId::StashClear,
                label: "Clear all stashes".into(),
                detail: "Drop every stash entry".into(),
                shortcut: "",
                enabled: is_git && has_stashes,
                context: None,
            },
            PaletteItem {
                id: CmdId::DuplicateCommit,
                label: "Duplicate selected commit".into(),
                detail: "Create a copy of the selected jj change".into(),
                shortcut: "",
                enabled: is_jj && has_selected,
                context: None,
            },
            PaletteItem {
                id: CmdId::NewChildCommit,
                label: "New child change from selected".into(),
                detail: "Create a new jj change on top of the selected commit".into(),
                shortcut: "",
                enabled: is_jj && has_selected,
                context: None,
            },
            PaletteItem {
                id: CmdId::CloseTab,
                label: "Close current tab".into(),
                detail: "Close the active repository tab".into(),
                shortcut: "Ctrl+W",
                enabled: has_tab,
                context: None,
            },
            PaletteItem {
                id: CmdId::NextTab,
                label: "Next tab".into(),
                detail: "Switch to the next repository tab".into(),
                shortcut: "Ctrl+Tab",
                enabled: self.tabs.len() > 1,
                context: None,
            },
            PaletteItem {
                id: CmdId::PrevTab,
                label: "Previous tab".into(),
                detail: "Switch to the previous repository tab".into(),
                shortcut: "Ctrl+Shift+Tab",
                enabled: self.tabs.len() > 1,
                context: None,
            },
            PaletteItem {
                id: CmdId::Help,
                label: "Keyboard shortcuts".into(),
                detail: "Show the shortcut cheat sheet".into(),
                shortcut: "",
                enabled: true,
                context: None,
            },
            PaletteItem {
                id: CmdId::Quit,
                label: "Quit Katana".into(),
                detail: "Close all tabs and exit".into(),
                shortcut: "Ctrl+Q",
                enabled: true,
                context: None,
            },
        ]
    }

    /// Generated entries: checking out each local branch, and switching
    /// to each other open repository.
    fn dynamic_palette_items(&self, cx: &App) -> Vec<PaletteItem> {
        let mut items = Vec::new();
        if let Some(view) = self.tabs.get(self.active).map(|t| t.view.read(cx)) {
            let jj = view.repo.kind == VcsKind::Jj;
            for (ix, branch) in view.snapshot.branches.iter().enumerate() {
                if branch.is_remote || branch.is_current {
                    continue;
                }
                items.push(PaletteItem {
                    id: CmdId::CheckoutBranchAt(ix),
                    label: if jj {
                        "New Change on Bookmark".into()
                    } else {
                        "Checkout Branch".into()
                    },
                    detail: SharedString::from(branch.summary.clone()),
                    shortcut: "",
                    enabled: true,
                    context: Some(branch.name.clone().into()),
                });
            }
        }
        for (ix, tab) in self.tabs.iter().enumerate() {
            if ix == self.active {
                continue;
            }
            let view = tab.view.read(cx);
            items.push(PaletteItem {
                id: CmdId::SwitchTab(ix),
                label: SharedString::from(format!("Switch to {}", view.repo_name())),
                detail: "Switch to this open repository".into(),
                shortcut: if ix < 9 { TAB_SHORTCUTS[ix] } else { "" },
                enabled: true,
                context: Some(view.repo.path.display().to_string().into()),
            });
        }
        items
    }

    /// The palette's items after the query and category filter, in display
    /// order (grouped by category). Generated branch entries only appear
    /// once there is a query or the Branches filter is on, so a repository
    /// with many branches does not bury the commands.
    pub(crate) fn filtered_palette_items(&self, cx: &App) -> Vec<PaletteItem> {
        let needle = self.palette_input.read(cx).text().trim().to_lowercase();
        let category = self.palette_category;
        let show_branches = !needle.is_empty() || category == Some(PaletteCategory::Branches);
        let mut items: Vec<PaletteItem> = self
            .all_palette_items(cx)
            .into_iter()
            .chain(
                self.dynamic_palette_items(cx)
                    .into_iter()
                    .filter(|item| show_branches || !matches!(item.id, CmdId::CheckoutBranchAt(_))),
            )
            .filter(|item| category.is_none_or(|c| item.category() == c))
            .filter(|item| {
                if needle.is_empty() {
                    return true;
                }
                // "git fetch" matches "Git: Fetch".
                let haystack = format!(
                    "{}: {} {} {} {}",
                    item.category().label(),
                    item.label,
                    item.context.as_deref().unwrap_or(""),
                    item.detail,
                    item.shortcut
                )
                .to_lowercase();
                needle
                    .split_whitespace()
                    .all(|word| haystack.contains(word))
            })
            .collect();
        items.sort_by_key(|item| {
            PaletteCategory::ALL
                .iter()
                .position(|c| *c == item.category())
                .unwrap_or(0)
        });
        items
    }

    pub(crate) fn set_palette_category(
        &mut self,
        category: Option<PaletteCategory>,
        cx: &mut Context<Self>,
    ) {
        self.palette_category = category;
        self.palette_selection = 0;
        cx.notify();
    }

    pub(crate) fn on_palette_next_category(
        &mut self,
        _: &PaletteNextCategory,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Tab moves between the fields of two-field dialogs.
        let fields = match &self.overlay {
            Some(Overlay::AddRemote(d)) => Some((d.name_input.clone(), d.url_input.clone())),
            Some(Overlay::Clone(d)) => Some((d.url_input.clone(), d.dest_input.clone())),
            _ => None,
        };
        if let Some((first, second)) = fields {
            let first_focus = first.read(cx).focus_handle.clone();
            let next = if first_focus.is_focused(_window) {
                second.read(cx).focus_handle.clone()
            } else {
                first_focus
            };
            self.pending_focus = Some(next);
            cx.notify();
            return;
        }
        if !matches!(self.overlay, Some(Overlay::Palette)) {
            cx.propagate();
            return;
        }
        let next = match self.palette_category {
            None => Some(PaletteCategory::ALL[0]),
            Some(current) => {
                let ix = PaletteCategory::ALL
                    .iter()
                    .position(|c| *c == current)
                    .unwrap_or(0);
                PaletteCategory::ALL.get(ix + 1).copied()
            }
        };
        self.set_palette_category(next, cx);
    }

    pub(crate) fn palette_move(&mut self, delta: isize, cx: &mut Context<Self>) {
        let len = self.filtered_palette_items(cx).len();
        if len == 0 {
            return;
        }
        let current = self.palette_selection.min(len - 1) as isize;
        let next = (current + delta).rem_euclid(len as isize) as usize;
        self.palette_selection = next;
        cx.notify();
    }

    pub(crate) fn palette_run_selected(&mut self, cx: &mut Context<Self>) {
        let items = self.filtered_palette_items(cx);
        if items.is_empty() {
            return;
        }
        let index = self.palette_selection.min(items.len() - 1);
        if let Some(item) = items.get(index)
            && item.enabled
        {
            let id = item.id;
            self.run_command(id, cx);
        }
    }

    pub(crate) fn run_command(&mut self, id: CmdId, cx: &mut Context<Self>) {
        self.overlay = None;
        self.invalidate_overlay_request();
        self.execute_cmd(id, cx);
        cx.notify();
    }

    pub(crate) fn execute_cmd(&mut self, id: CmdId, cx: &mut Context<Self>) {
        let active = self.active_view();
        match id {
            CmdId::OpenRepo => self.open_repo_dialog(cx),
            CmdId::Refresh => {
                if let Some(view) = active {
                    view.update(cx, |view, cx| view.refresh(cx));
                }
            }
            CmdId::Fetch => {
                if let Some(view) = active {
                    view.update(cx, |view, cx| view.fetch(cx));
                }
            }
            CmdId::Pull => {
                if let Some(view) = active {
                    view.update(cx, |view, cx| view.pull(cx));
                }
            }
            CmdId::Push => {
                if let Some(view) = active {
                    view.update(cx, |view, cx| view.push(cx));
                }
            }
            CmdId::Commit => {
                if let Some(view) = active {
                    view.update(cx, |view, cx| view.commit_current(cx));
                }
            }
            CmdId::ToggleAmend => {
                if let Some(view) = active {
                    view.update(cx, |view, cx| {
                        view.amend = !view.amend;
                        cx.notify();
                    });
                }
            }
            CmdId::StageAll => {
                if let Some(view) = active {
                    view.update(cx, |view, cx| view.stage_all(cx));
                }
            }
            CmdId::UnstageAll => {
                if let Some(view) = active {
                    view.update(cx, |view, cx| view.unstage_all(cx));
                }
            }
            CmdId::StashPush => {
                if let Some(view) = active {
                    view.update(cx, |view, cx| view.prompt_stash_push(cx));
                }
            }
            CmdId::StashPop => {
                if let Some(view) = active {
                    view.update(cx, |view, cx| view.stash_pop(0, cx));
                }
            }
            CmdId::NewBranch => {
                if let Some(view) = active {
                    view.update(cx, |view, cx| view.prompt_new_branch(cx));
                }
            }
            CmdId::NewBookmark => {
                if let Some(view) = active {
                    view.update(cx, |view, cx| view.prompt_new_bookmark(cx));
                }
            }
            CmdId::Describe => {
                if let Some(view) = active {
                    view.update(cx, |view, cx| view.jj_describe(cx));
                }
            }
            CmdId::JjNew => {
                if let Some(view) = active {
                    view.update(cx, |view, cx| view.jj_new(cx));
                }
            }
            CmdId::JjSquash => {
                if let Some(view) = active {
                    view.update(cx, |view, cx| view.jj_squash(cx));
                }
            }
            CmdId::JjUndo => {
                if let Some(view) = active {
                    view.update(cx, |view, cx| view.jj_undo(cx));
                }
            }
            CmdId::EditSelected => {
                if let Some(view) = active {
                    let selected = view.read(cx).selected_rev();
                    if let Some(id) = selected {
                        view.update(cx, |view, cx| view.jj_edit(id, cx));
                    }
                }
            }
            CmdId::AbandonSelected => {
                if let Some(view) = active {
                    let selected = view
                        .read(cx)
                        .snapshot
                        .commits
                        .iter()
                        .find(|c| Some(&c.id) == view.read(cx).selected_commit.as_ref())
                        .map(|c| (c.id.clone(), c.short_id.clone()));
                    if let Some((id, short)) = selected {
                        view.update(cx, |view, cx| view.request_abandon(id, short, cx));
                    }
                }
            }
            CmdId::DescribeSelected => {
                if let Some((view, id)) = selected_commit(&active, cx) {
                    view.update(cx, |view, cx| view.request_describe(id, cx));
                }
            }
            CmdId::GoHistory => {
                if let Some(view) = active {
                    view.update(cx, |view, cx| {
                        view.set_section(crate::repo_view::Section::History, cx)
                    });
                }
            }
            CmdId::GoChanges => {
                if let Some(view) = active {
                    view.update(cx, |view, cx| {
                        view.set_section(crate::repo_view::Section::Changes, cx)
                    });
                }
            }
            CmdId::GoStashes => {
                if let Some(view) = active {
                    view.update(cx, |view, cx| {
                        view.set_section(crate::repo_view::Section::Stashes, cx)
                    });
                }
            }
            CmdId::Clone => self.open_clone_dialog(cx),
            CmdId::InitGit => self.open_init_prompt(VcsKind::Git, cx),
            CmdId::InitJj => self.open_init_prompt(VcsKind::Jj, cx),
            CmdId::CommandLog => self.open_command_log(cx),
            CmdId::DockDetailsRight | CmdId::DockDetailsBottom => {
                let position = if id == CmdId::DockDetailsRight {
                    DetailPosition::Right
                } else {
                    DetailPosition::Bottom
                };
                cx.global_mut::<Settings>().set_detail_position(position);
                if let Some(view) = &active {
                    view.update(cx, |_, cx| cx.notify());
                }
            }
            CmdId::Blame => self.show_blame(cx),
            CmdId::FileHistory => self.show_file_history(cx),
            CmdId::UpdateSubmodules => {
                if let Some(view) = active {
                    view.update(cx, |view, cx| {
                        if view.snapshot.submodules.is_empty() {
                            view.emit_toast(
                                "This repository has no submodules".to_string(),
                                true,
                                cx,
                            );
                        } else {
                            view.update_submodules(Vec::new(), true, cx);
                        }
                    });
                }
            }
            CmdId::GoSettings => {
                if let Some(view) = active {
                    view.update(cx, |view, cx| {
                        view.set_section(crate::repo_view::Section::Settings, cx)
                    });
                }
            }
            CmdId::GoRemotes => {
                if let Some(view) = active {
                    view.update(cx, |view, cx| {
                        view.set_section(crate::repo_view::Section::Remotes, cx)
                    });
                }
            }
            CmdId::PushOptions => {
                if let Some(view) = active {
                    view.update(cx, |view, cx| view.open_push_dialog(cx));
                }
            }
            CmdId::PullOptions => {
                if let Some(view) = active {
                    view.update(cx, |view, cx| view.open_pull_dialog(cx));
                }
            }
            CmdId::AddRemote => {
                if let Some(view) = active {
                    view.update(cx, |view, cx| view.prompt_add_remote(cx));
                }
            }
            CmdId::CherryPick => {
                if let Some((view, id)) = selected_commit(&active, cx) {
                    view.update(cx, |view, cx| view.cherry_pick(id, cx));
                }
            }
            CmdId::Revert => {
                if let Some((view, id)) = selected_commit(&active, cx) {
                    view.update(cx, |view, cx| view.revert_commit(id, cx));
                }
            }
            CmdId::ResetSoft => {
                if let Some((view, id, short)) = selected_commit_full(&active, cx) {
                    view.update(cx, |view, cx| {
                        view.request_reset(id, ResetMode::Soft, short, cx)
                    });
                }
            }
            CmdId::ResetMixed => {
                if let Some((view, id, short)) = selected_commit_full(&active, cx) {
                    view.update(cx, |view, cx| {
                        view.request_reset(id, ResetMode::Mixed, short, cx)
                    });
                }
            }
            CmdId::ResetHard => {
                if let Some((view, id, short)) = selected_commit_full(&active, cx) {
                    view.update(cx, |view, cx| {
                        view.request_reset(id, ResetMode::Hard, short, cx)
                    });
                }
            }
            CmdId::CheckoutDetached => {
                if let Some((view, id)) = selected_commit(&active, cx) {
                    view.update(cx, |view, cx| view.checkout_detached(id, cx));
                }
            }
            CmdId::MergeCommit => {
                if let Some((view, id)) = selected_commit(&active, cx) {
                    view.update(cx, |view, cx| view.merge_commit(id, cx));
                }
            }
            CmdId::RebaseOnto => {
                if let Some((view, id, short)) = selected_commit_full(&active, cx) {
                    view.update(cx, |view, cx| view.request_rebase(id, short, cx));
                }
            }
            CmdId::InteractiveRebase => {
                if let Some((view, id)) = selected_commit(&active, cx) {
                    view.update(cx, |view, cx| view.open_interactive_rebase(id, None, cx));
                }
            }
            CmdId::BranchAt => {
                if let Some((view, id)) = selected_commit(&active, cx) {
                    view.update(cx, |view, cx| view.prompt_branch_at(id, cx));
                }
            }
            CmdId::TagAt => {
                if let Some((view, id)) = selected_commit(&active, cx) {
                    view.update(cx, |view, cx| view.prompt_new_tag(id, cx));
                }
            }
            CmdId::Compare => {
                if let Some(view) = active {
                    view.update(cx, |view, cx| {
                        // Start from the selected commit.
                        let text = view
                            .selected_rev()
                            .and_then(|id| view.find_commit(&id).cloned())
                            .map(|c| format!("{}..{}", view.compare_rev(&c), view.current_rev()))
                            .unwrap_or_default();
                        view.prompt_compare(text, cx)
                    });
                }
            }
            CmdId::SavePatch => {
                if let Some((view, id)) = selected_commit(&active, cx) {
                    view.update(cx, |view, cx| view.prompt_save_patch(id, cx));
                }
            }
            CmdId::StashApply => {
                if let Some(view) = active {
                    view.update(cx, |view, cx| view.stash_apply(0, cx));
                }
            }
            CmdId::StashClear => {
                if let Some(view) = active {
                    view.update(cx, |view, cx| view.request_clear_stashes(cx));
                }
            }
            CmdId::DuplicateCommit => {
                if let Some((view, id)) = selected_commit(&active, cx) {
                    view.update(cx, |view, cx| view.duplicate_commit(id, cx));
                }
            }
            CmdId::NewChildCommit => {
                if let Some((view, id)) = selected_commit(&active, cx) {
                    view.update(cx, |view, cx| view.new_child_commit(id, cx));
                }
            }
            CmdId::CloseTab => self.close_tab(self.active, cx),
            CmdId::NextTab => self.next_tab(cx),
            CmdId::PrevTab => self.prev_tab(cx),
            CmdId::Help => {
                self.overlay = Some(Overlay::Help);
            }
            CmdId::CheckoutBranchAt(ix) => {
                if let Some(view) = active {
                    let name = view
                        .read(cx)
                        .snapshot
                        .branches
                        .get(ix)
                        .map(|b| b.name.clone());
                    if let Some(name) = name {
                        view.update(cx, |view, cx| view.checkout_branch(name, cx));
                    }
                }
            }
            CmdId::SwitchTab(ix) => self.switch_tab(ix, cx),
            CmdId::Quit => {
                if self.confirm_quit_if_busy(cx) {
                    cx.quit();
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // Action handlers (bound to keys)
    // ------------------------------------------------------------------
    pub(crate) fn on_quit(&mut self, _: &Quit, _window: &mut Window, cx: &mut Context<Self>) {
        if self.confirm_quit_if_busy(cx) {
            cx.quit();
        }
    }

    pub(crate) fn on_refresh(&mut self, _: &Refresh, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(view) = self.active_view() {
            view.update(cx, |view, cx| view.refresh(cx));
        }
    }

    pub(crate) fn on_new_tab(&mut self, _: &NewTab, _window: &mut Window, cx: &mut Context<Self>) {
        self.open_repo_dialog(cx);
    }

    pub(crate) fn on_close_tab(
        &mut self,
        _: &CloseTab,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_tab(self.active, cx);
    }

    pub(crate) fn on_next_tab(
        &mut self,
        _: &NextTab,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.next_tab(cx);
    }

    pub(crate) fn on_prev_tab(
        &mut self,
        _: &PrevTab,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prev_tab(cx);
    }

    pub(crate) fn on_palette(&mut self, _: &Palette, _window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_palette(cx);
    }

    pub(crate) fn on_prev_commit(
        &mut self,
        _: &PrevCommit,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(view) = self.active_view() {
            view.update(cx, |view, cx| view.move_commit_selection(-1, cx));
        }
    }

    pub(crate) fn on_next_commit(
        &mut self,
        _: &NextCommit,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(view) = self.active_view() {
            view.update(cx, |view, cx| view.move_commit_selection(1, cx));
        }
    }

    pub(crate) fn on_dismiss(
        &mut self,
        _: &DismissOverlay,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.credentials.is_empty() {
            self.answer_credential(false, cx);
        } else if let Some(Overlay::Pull(dialog)) = &mut self.overlay
            && dialog.menu.is_some()
        {
            // Escape closes an open drop-down list first.
            dialog.menu = None;
            cx.notify();
        } else if self.overlay.is_some() {
            self.overlay = None;
            self.invalidate_overlay_request();
            cx.notify();
        } else if let Some(view) = self.active_view() {
            let focus = view.read(cx).focus_handle();
            self.pending_focus = Some(focus);
            cx.notify();
        }
    }

    pub(crate) fn on_commit_changes(
        &mut self,
        _: &CommitChanges,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(self.overlay, Some(Overlay::Describe(_))) {
            self.submit_describe(cx);
            return;
        }
        if let Some(view) = self.active_view() {
            view.update(cx, |view, cx| view.commit_current(cx));
        }
    }

    pub(crate) fn on_enter(&mut self, _: &Enter, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.credentials.is_empty() {
            self.answer_credential(true, cx);
            return;
        }
        match &self.overlay {
            Some(Overlay::Palette) => self.palette_run_selected(cx),
            Some(Overlay::OpenRepo(_)) => self.submit_open_dialog(cx),
            Some(Overlay::Prompt(_)) => self.submit_prompt(cx),
            Some(Overlay::Confirm(_)) => self.accept_confirm(cx),
            Some(Overlay::Clone(_)) => self.submit_clone(cx),
            Some(Overlay::AddRemote(_)) => self.submit_add_remote(cx),
            // Enter adds a line; Ctrl+Enter (or Save) submits.
            Some(Overlay::Describe(_)) => {}
            Some(Overlay::Files(_)) => self.submit_files(true, cx),
            Some(Overlay::Push(_)) => self.submit_push(cx),
            Some(Overlay::Pull(_)) => self.submit_pull(cx),
            // Enter types a new line in a message; the button starts it.
            Some(Overlay::InteractiveRebase(_)) => {}
            Some(Overlay::Help)
            | Some(Overlay::Blame(_))
            | Some(Overlay::FileHistory(_))
            | Some(Overlay::CommandLog) => {
                self.overlay = None;
                cx.notify();
            }
            // Enter in the history filter searches the whole history.
            None => {
                if let Some(view) = self.active_view() {
                    let filter = view.read(cx).filter.read(cx).focus_handle.clone();
                    if filter.is_focused(_window) {
                        view.update(cx, |view, cx| view.start_search(cx));
                    }
                }
            }
        }
    }

    pub(crate) fn on_editor_up(&mut self, _: &Up, _window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.overlay, Some(Overlay::Palette)) {
            self.palette_move(-1, cx);
        } else if let Some(view) = self.active_view() {
            view.update(cx, |view, cx| view.move_commit_selection(-1, cx));
        }
    }

    pub(crate) fn on_editor_down(
        &mut self,
        _: &Down,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(self.overlay, Some(Overlay::Palette)) {
            self.palette_move(1, cx);
        } else if let Some(view) = self.active_view() {
            view.update(cx, |view, cx| view.move_commit_selection(1, cx));
        }
    }

    pub(crate) fn on_select_tab(
        &mut self,
        index: usize,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.switch_tab(index, cx);
    }
}

fn overlay_targets_view(overlay: &Overlay, view: &Entity<RepoView>) -> bool {
    match overlay {
        Overlay::Prompt(dialog) => match &dialog.kind {
            PromptKind::NewBranch { tab }
            | PromptKind::NewBookmark { tab, .. }
            | PromptKind::StashPush { tab }
            | PromptKind::BranchAt { tab, .. }
            | PromptKind::NewTag { tab, .. }
            | PromptKind::SavePatch { tab, .. }
            | PromptKind::PushUpstream { tab, .. }
            | PromptKind::PushBookmark { tab, .. }
            | PromptKind::MoveBookmark { tab, .. }
            | PromptKind::RenameBookmark { tab, .. }
            | PromptKind::JjRebase { tab, .. }
            | PromptKind::SquashInto { tab, .. }
            | PromptKind::RenameBranch { tab, .. }
            | PromptKind::SetUpstream { tab, .. }
            | PromptKind::Compare { tab } => tab == view,
            PromptKind::Init { .. } => false,
        },
        Overlay::AddRemote(dialog) => &dialog.tab == view,
        Overlay::Describe(dialog) => &dialog.tab == view,
        Overlay::Files(dialog) => &dialog.tab == view,
        Overlay::Push(dialog) => &dialog.tab == view,
        Overlay::Pull(dialog) => &dialog.tab == view,
        Overlay::InteractiveRebase(dialog) => &dialog.tab == view,
        Overlay::Confirm(dialog) => match &dialog.kind {
            ConfirmKind::DiscardFile { tab, .. }
            | ConfirmKind::RestoreJjFile { tab, .. }
            | ConfirmKind::DiscardHunk { tab, .. }
            | ConfirmKind::DeleteBranch { tab, .. }
            | ConfirmKind::DeleteBookmark { tab, .. }
            | ConfirmKind::AbandonCommit { tab, .. }
            | ConfirmKind::DropStash { tab, .. }
            | ConfirmKind::DeleteTag { tab, .. }
            | ConfirmKind::RemoveRemote { tab, .. }
            | ConfirmKind::ClearStashes { tab }
            | ConfirmKind::Reset { tab, .. }
            | ConfirmKind::Rebase { tab, .. }
            | ConfirmKind::AbortOperation { tab, .. }
            | ConfirmKind::ResetSubmodule { tab, .. }
            | ConfirmKind::JjOpRestore { tab, .. }
            | ConfirmKind::JjOpRevert { tab, .. }
            | ConfirmKind::DeleteRemoteBranch { tab, .. }
            | ConfirmKind::ForcePush { tab, .. }
            | ConfirmKind::CloseRepo { tab } => tab == view,
            ConfirmKind::Quit => false,
        },
        _ => false,
    }
}

fn selected_commit(
    active: &Option<Entity<RepoView>>,
    cx: &App,
) -> Option<(Entity<RepoView>, String)> {
    let view = active.as_ref()?;
    let id = view.read(cx).selected_rev()?;
    Some((view.clone(), id))
}

fn selected_commit_full(
    active: &Option<Entity<RepoView>>,
    cx: &App,
) -> Option<(Entity<RepoView>, String, String)> {
    let view = active.as_ref()?;
    let state = view.read(cx);
    let id = state.selected_rev()?;
    let short = state
        .snapshot
        .commits
        .iter()
        .find(|c| c.id == id)
        .map(|c| c.short_id.clone())
        .unwrap_or_else(|| id.chars().take(8).collect());
    Some((view.clone(), id, short))
}

fn derive_dest_from_url(url: &str) -> String {
    let trimmed = url.trim_end_matches('/');
    let last = trimmed
        .rsplit(['/', ':'])
        .next()
        .unwrap_or(trimmed)
        .trim_end_matches(".git");
    last.to_string()
}

/// The clickable segments of `path`, root first: each label with the
/// directory it leads to. The root keeps its full form (`/`, `C:\`).
pub(crate) fn breadcrumbs(path: &Path) -> Vec<(String, PathBuf)> {
    let mut crumbs: Vec<(String, PathBuf)> = path
        .ancestors()
        .map(|ancestor| {
            let label = match ancestor.file_name() {
                Some(name) => name.to_string_lossy().to_string(),
                None => ancestor.display().to_string(),
            };
            (label, ancestor.to_path_buf())
        })
        .filter(|(label, _)| !label.is_empty())
        .collect();
    crumbs.reverse();
    crumbs
}

fn load_dirs(dir: &Path) -> Result<Vec<DirEntryInfo>, String> {
    let read = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut entries = Vec::new();
    for entry in read.flatten() {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let kind = vcs::repo_kind_in_dir(&path);
        entries.push(DirEntryInfo { name, path, kind });
    }
    entries.sort_by_key(|a| a.name.to_lowercase());
    entries.truncate(400);
    Ok(entries)
}

fn expand_tilde(input: &str) -> PathBuf {
    if input == "~" {
        if let Some(home) = home_dir() {
            return home;
        }
    } else if let Some(rest) = input
        .strip_prefix("~/")
        .or_else(|| input.strip_prefix("~\\"))
        && let Some(home) = home_dir()
    {
        return home.join(rest);
    }
    PathBuf::from(input)
}

fn home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE").map(PathBuf::from)
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME").map(PathBuf::from)
    }
}

#[cfg(test)]
mod breadcrumb_tests {
    // Not `super::*`: that brings in gpui's `test` macro, shadowing `#[test]`.
    use super::{branches_of, breadcrumbs, default_pull_branch, default_pull_remote, remote_of};
    use std::path::{Path, PathBuf};

    #[test]
    fn splits_paths_into_clickable_ancestors() {
        let crumbs = breadcrumbs(Path::new("/home/src/katana"));
        let labels: Vec<&str> = crumbs.iter().map(|(l, _)| l.as_str()).collect();
        assert_eq!(labels, ["/", "home", "src", "katana"]);
        assert_eq!(crumbs[2].1, PathBuf::from("/home/src"));
        assert_eq!(crumbs[0].1, PathBuf::from("/"));
        assert_eq!(breadcrumbs(Path::new("/")).len(), 1);
    }

    #[cfg(windows)]
    #[test]
    fn keeps_windows_drive_roots_whole() {
        let crumbs = breadcrumbs(Path::new(r"C:\src\katana"));
        let labels: Vec<&str> = crumbs.iter().map(|(l, _)| l.as_str()).collect();
        assert_eq!(labels, [r"C:\", "src", "katana"]);
    }

    #[test]
    fn pull_dialog_defaults_follow_upstream_then_same_name() {
        let remotes = vec!["origin".to_string(), "team/fork".to_string()];
        let branches: Vec<String> = [
            "origin/main",
            "origin/feature",
            "team/fork/feature",
            "team/fork/other",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        // Remote names may contain '/': the longest match wins.
        assert_eq!(
            remote_of("team/fork/feature", &remotes).as_deref(),
            Some("team/fork")
        );
        assert_eq!(remote_of("origin", &remotes), None);
        assert_eq!(
            branches_of("origin", &branches, &remotes),
            ["origin/main", "origin/feature"]
        );
        assert_eq!(
            default_pull_remote(&remotes, Some("team/fork/other")),
            "team/fork"
        );
        assert_eq!(default_pull_remote(&remotes, None), "origin");
        assert_eq!(default_pull_remote(&[], None), "");

        let fork = branches_of("team/fork", &branches, &remotes);
        // The upstream, then the branch named like the local one, then the first.
        assert_eq!(
            default_pull_branch(&fork, "team/fork", "feature", Some("team/fork/other")),
            "team/fork/other"
        );
        assert_eq!(
            default_pull_branch(&fork, "team/fork", "feature", Some("origin/feature")),
            "team/fork/feature"
        );
        assert_eq!(
            default_pull_branch(&fork, "team/fork", "nope", None),
            "team/fork/feature"
        );
        assert_eq!(default_pull_branch(&[], "origin", "main", None), "");
    }
}
