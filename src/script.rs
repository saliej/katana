//! Scriptable / deterministic control of the UI.
//!
//! Two modes are supported:
//!
//! * `--script <file>` — run newline-separated commands from a file.
//! * `--control` — read commands from stdin (one per line).
//!
//! Every command prints exactly one JSON line on stdout:
//! `{"ok": true, "result": ...}` or `{"ok": false, "error": "..."}`.
//! `state` returns a complete snapshot of the UI state (tabs, selections,
//! diffs, overlays, toasts, palette items, ...), which makes it possible to
//! drive and test the interface deterministically without synthetic input.
//!
//! Commands:
//!   open <path>                 open a repository in a new tab
//!   open-dialog                 open the repository picker
//!   close-tab [index]           close a tab
//!   tab <index> | tab-next | tab-prev
//!   section <history|changes|branches|tags|stashes>
//!   context-menu [index|id]     open a commit's right-click menu
//!   menu-run <label> [> <sub>]  run a menu item by its label path
//!   menu-close                  close the context menu
//!   rebase-i <rev>              open the interactive rebase dialog
//!   rebase-action <row> <action> | rebase-move <row> <up|down> |
//!   rebase-message <row> <text> edit it (rows newest first)
//!   conflict-choose <n> <ours|theirs|side k|both|both-reversed|base|edit text>
//!   conflict-save | conflict-take <ours|theirs>  resolve the selected file
//!   sidebar-click <key> [n]     click a sidebar row (n=2: double-click)
//!   sidebar-menu <key>          open a sidebar row's right-click menu
//!   sidebar-filter <text>       filter the sidebar tree
//!   diff-view <unified|side-by-side>    lay diffs out unified or side by side
//!   stage-hunk | unstage-hunk | discard-hunk <n>  act on the selected file's nth hunk
//!   detail-tab <details|changes|files>  switch the details panel tab
//!   select-change <index|path>  show a changed file (Changes tab)
//!   tree-toggle <folder>        expand or collapse a folder (Files tab)
//!   tree-select <file>          view a file at the commit (Files tab)
//!   select-commit <index|id>    select a commit in the filtered history
//!   select-next | select-prev   move commit selection
//!   select-file <index|path>    select a working-tree file
//!   filter <text>               set the history filter
//!   search [text] | search-clear  search the whole history (Enter in the filter)
//!   compare <a..b|a...b> | compare-clear  compare two revisions
//!   message <text>              set the commit message / description
//!   amend <on|off>              toggle Git amend
//!   commit | describe | jj-new | jj-squash | jj-undo | refresh
//!   stage <path> | unstage <path> | stage-all | unstage-all
//!   discard <path> | restore <path>
//!   checkout <branch> | edit <rev> | abandon <rev>
//!   create-branch <name> | create-bookmark <name> [rev]
//!   stash-push [message] | stash-pop <index> | stash-drop <index>
//!   fetch | pull | push
//!   palette-open | palette-query <text> | palette-select <index> | palette-run
//!   dialog-submit [text] | dialog-confirm | dialog-cancel
//!   wait                        wait until async work in the active tab settles
//!   state                       print the full UI state
//!   quit                        print a response and exit
use std::collections::VecDeque;

use crate::app::{CmdId, KatanaApp, Overlay};
use crate::repo_view::{RepoView, Section};
use crate::vcs::{self, VcsKind};
use gpui::prelude::*;
use gpui::*;
use serde_json::{Value, json};
use std::io::Write;
use std::path::PathBuf;
use std::sync::mpsc::Receiver;

pub enum ScriptSource {
    File(PathBuf),
    Stdin,
}

#[derive(Default)]
pub struct ScriptConfig {
    pub source: Option<ScriptSource>,
    pub quit_on_end: bool,
}

pub struct ScriptState {
    pub enabled: bool,
    pub rx: Option<Receiver<String>>,
    pub queue: VecDeque<String>,
    pub waiting: bool,
    pub quit_on_end: bool,
    pub quit_issued: bool,
}

impl ScriptState {
    pub fn from_config(config: ScriptConfig) -> Self {
        let mut enabled = false;
        let mut rx = None;
        let mut queue = VecDeque::new();

        match config.source {
            Some(ScriptSource::File(path)) => {
                enabled = true;
                match std::fs::read_to_string(&path) {
                    Ok(text) => {
                        for line in text.lines() {
                            let trimmed = line.trim();
                            if trimmed.is_empty() || trimmed.starts_with('#') {
                                continue;
                            }
                            queue.push_back(trimmed.to_string());
                        }
                    }
                    Err(err) => {
                        emit(&json!({
                            "ok": false,
                            "error": format!("failed to read script {}: {err}", path.display())
                        }));
                    }
                }
            }
            Some(ScriptSource::Stdin) => {
                enabled = true;
                let (tx, r) = std::sync::mpsc::channel::<String>();
                std::thread::spawn(move || {
                    let stdin = std::io::stdin();
                    let mut line = String::new();
                    loop {
                        line.clear();
                        match std::io::BufRead::read_line(&mut stdin.lock(), &mut line) {
                            Ok(0) | Err(_) => break,
                            Ok(_) => {
                                let trimmed = line.trim();
                                if trimmed.is_empty() || trimmed.starts_with('#') {
                                    continue;
                                }
                                if tx.send(trimmed.to_string()).is_err() {
                                    break;
                                }
                            }
                        }
                    }
                });
                rx = Some(r);
            }
            None => {}
        }

        Self {
            enabled,
            rx,
            queue,
            waiting: false,
            quit_on_end: config.quit_on_end,
            quit_issued: false,
        }
    }
}

pub fn emit(value: &Value) {
    let text = serde_json::to_string(value).unwrap_or_else(|_| "{\"ok\":false}".to_string());
    println!("{text}");
    let _ = std::io::stdout().flush();
}

fn ok(result: Value) -> Value {
    json!({ "ok": true, "result": result })
}

fn err(message: impl Into<String>) -> Value {
    json!({ "ok": false, "error": message.into() })
}

fn parse_stash_index(rest: &str, command: &str) -> Result<usize, String> {
    let trimmed = rest.trim();
    if trimmed.is_empty() {
        return Err(format!("usage: {command} <index>"));
    }
    trimmed
        .parse::<usize>()
        .map_err(|_| format!("usage: {command} <index> (index must be a number)"))
}

fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.peek() {
                Some('n') => {
                    chars.next();
                    out.push('\n');
                }
                Some('t') => {
                    chars.next();
                    out.push('\t');
                }
                Some('\\') => {
                    chars.next();
                    out.push('\\');
                }
                _ => out.push(c),
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn parse_section(text: &str) -> Option<Section> {
    match text.trim().to_lowercase().as_str() {
        "history" | "log" | "commits" => Some(Section::History),
        "changes" | "working-tree" | "worktree" => Some(Section::Changes),
        "remotes" | "remote" => Some(Section::Remotes),
        "stashes" | "stash" | "operations" | "ops" => Some(Section::Stashes),
        "settings" | "repository-settings" => Some(Section::Settings),
        _ => None,
    }
}

fn section_name(section: Section) -> &'static str {
    match section {
        Section::History => "history",
        Section::Changes => "changes",
        Section::Remotes => "remotes",
        Section::Stashes => "stashes",
        Section::Settings => "settings",
    }
}

pub fn is_idle(app: &KatanaApp, cx: &App) -> bool {
    // Git is waiting for the user: let the script answer.
    if !app.credentials.is_empty() {
        return true;
    }
    if app.clone_busy || app.overlay_loading {
        return false;
    }
    if matches!(&app.overlay, Some(Overlay::Clone(dialog)) if dialog.busy) {
        return false;
    }
    match app.active_view() {
        Some(view) => {
            let view = view.read(cx);
            view.loaded
                && !view.loading
                && view.operation.is_none()
                && !view.detail_loading
                && !view.stats_loading
                && !view.file_diff_loading
                && !view.file_diff_checking
                && !view.resolving_push
                && !view.stash_loading
                && view.pending_lookups == 0
                && view.search.as_ref().is_none_or(|s| !s.loading)
                && view.compare.as_ref().is_none_or(|c| !c.loading)
                && !view.rebase_loading
                && view.conflict.as_ref().is_none_or(|c| !c.loading)
                && view
                    .settings_page
                    .as_ref()
                    .is_none_or(|p| !p.loading && !p.saving)
                && !view
                    .remote_tests
                    .values()
                    .any(|t| *t == crate::repo_settings::RemoteTest::Testing)
                && view
                    .commit_files
                    .as_ref()
                    .is_none_or(|f| (f.tree.is_some() || f.error.is_some()) && !f.content_loading)
        }
        None => true,
    }
}

/// Execute one script command against the app. Called on the UI thread.
pub fn execute(app: &mut KatanaApp, line: &str, cx: &mut Context<KatanaApp>) -> Value {
    let line = line.trim();
    let (cmd, rest) = match line.split_once(char::is_whitespace) {
        Some((cmd, rest)) => (cmd, rest.trim()),
        None => (line, ""),
    };

    let active = app.active_view();

    match cmd {
        "open" => {
            if rest.is_empty() {
                return err("usage: open <path>");
            }
            match vcs::detect(&PathBuf::from(unescape(rest))) {
                Ok(repo) => {
                    let name = repo
                        .path
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_default();
                    let kind = repo.kind.short_label();
                    app.open_repo(repo, cx);
                    ok(json!({ "opened": name, "kind": kind }))
                }
                Err(e) => err(e),
            }
        }
        "open-dialog" => {
            app.open_repo_dialog(cx);
            ok(json!("open-dialog"))
        }
        "close-tab" => {
            let index = if rest.is_empty() {
                app.active
            } else {
                match rest.parse::<usize>() {
                    Ok(i) => i,
                    Err(_) => return err("invalid tab index"),
                }
            };
            app.close_tab(index, cx);
            ok(json!(index))
        }
        "tab" => match rest.parse::<usize>() {
            Ok(index) => {
                app.switch_tab(index, cx);
                ok(json!(index))
            }
            Err(_) => err("usage: tab <index>"),
        },
        "tab-next" => {
            app.next_tab(cx);
            ok(json!(app.active))
        }
        "tab-prev" => {
            app.prev_tab(cx);
            ok(json!(app.active))
        }
        "detail-position" => {
            let Some(position) = crate::settings::DetailPosition::parse(rest.trim()) else {
                return err("usage: detail-position <right|bottom>");
            };
            cx.global_mut::<crate::settings::Settings>()
                .set_detail_position(position);
            if let Some(view) = active {
                view.update(cx, |_, cx| cx.notify());
            }
            ok(json!(position.as_str()))
        }
        "detail-size" => {
            let Some(size) = rest.trim().parse::<f32>().ok().filter(|s| s.is_finite()) else {
                return err("usage: detail-size <pixels>");
            };
            let settings = cx.global_mut::<crate::settings::Settings>();
            settings.set_detail_size(size, f32::MAX);
            settings.save();
            let size = settings.detail_size();
            if let Some(view) = active {
                view.update(cx, |_, cx| cx.notify());
            }
            ok(json!(size))
        }
        "section" => {
            let Some(section) = parse_section(rest) else {
                return err("usage: section <history|changes|branches|tags|stashes>");
            };
            if let Some(view) = active {
                view.update(cx, |view, cx| view.set_section(section, cx));
                ok(json!(section_name(section)))
            } else {
                err("no active repository")
            }
        }
        "sidebar-click" | "sidebar-menu" => {
            // `sidebar-click <key> [clicks]`, `sidebar-menu <key>`.
            let Some(view) = active else {
                return err("no active repository");
            };
            let (key, clicks) = match rest.rsplit_once(' ') {
                Some((key, n)) if n.parse::<usize>().is_ok() => (key, n.parse().unwrap_or(1)),
                _ => (rest, 1),
            };
            let row = view.update(cx, |v, cx| {
                v.sidebar_rows(cx).iter().find(|r| r.key == key).cloned()
            });
            let Some(row) = row else {
                return err(format!("no visible sidebar row: {key}"));
            };
            if cmd == "sidebar-menu" {
                view.update(cx, |v, cx| {
                    v.open_sidebar_menu(&row, gpui::point(gpui::px(120.), gpui::px(200.)), cx)
                });
                return ok(menu_json(view.read(cx)));
            }
            view.update(cx, |v, cx| v.activate_sidebar_row(&row, clicks, cx));
            ok(json!(key))
        }
        "settings-set" | "settings-toggle" | "settings-save" | "settings-reset"
        | "settings-remove" | "remote-test" => {
            // Repository Settings: `settings-set <name|email|key> [text]`,
            // `settings-toggle <sign|prune|rebase|auto-fetch>`,
            // `settings-save`, `settings-reset`, `settings-remove` (asks to
            // close the tab), `remote-test <remote>`.
            let Some(view) = active else {
                return err("no active repository");
            };
            if view.read(cx).settings_page.is_none() && cmd != "remote-test" {
                return err("open the settings first: section settings");
            }
            match cmd {
                "settings-set" => {
                    let (field, text) = rest.split_once(' ').unwrap_or((rest, ""));
                    let page = view.read(cx).settings_page.as_ref().expect("settings page");
                    let editor = match field {
                        "name" => page.name.clone(),
                        "email" => page.email.clone(),
                        "key" | "signing-key" => page.signing_key.clone(),
                        _ => return err("usage: settings-set <name|email|key> [text]"),
                    };
                    let text = unescape(text);
                    editor.update(cx, |ed, cx| ed.set_text(text, cx));
                }
                "settings-toggle" => {
                    let Some(toggle) = crate::repo_settings::SettingsToggle::parse(rest) else {
                        return err("usage: settings-toggle <sign|prune|rebase|auto-fetch>");
                    };
                    view.update(cx, |v, cx| v.toggle_setting(toggle, cx));
                }
                "settings-save" => view.update(cx, |v, cx| v.save_settings(cx)),
                "settings-reset" => view.update(cx, |v, cx| v.reset_settings_form(cx)),
                "settings-remove" => view.update(cx, |v, cx| v.request_close_repo(cx)),
                _ => {
                    let name = rest.trim().to_string();
                    if !view
                        .read(cx)
                        .snapshot
                        .remotes
                        .iter()
                        .any(|r| r.name == name)
                    {
                        return err(format!("no remote named {name}"));
                    }
                    view.update(cx, |v, cx| v.test_remote(name, cx));
                }
            }
            ok(json!(rest))
        }
        "op-restore" | "op-revert" => {
            // jj operation log: `op-restore <id|index>` / `op-revert
            // <id|index>` (index 0 = newest) ask for confirmation, like the
            // buttons.
            let Some(view) = active else {
                return err("no active repository");
            };
            let ops = &view.read(cx).snapshot.operations;
            let rest = rest.trim();
            let id = match rest.parse::<usize>() {
                Ok(index) if rest.len() < 6 => ops.get(index).map(|op| op.id.clone()),
                _ => ops
                    .iter()
                    .find(|op| op.id.starts_with(rest))
                    .map(|op| op.id.clone()),
            };
            let Some(id) = id else {
                return err(format!("no operation {rest}"));
            };
            view.update(cx, |v, cx| {
                if cmd == "op-restore" {
                    v.request_op_restore(id.clone(), cx)
                } else {
                    v.request_op_revert(id.clone(), cx)
                }
            });
            ok(json!(id))
        }
        "files-toggle" | "files-split" | "files-squash" => {
            // The jj split/squash file dialog: `files-toggle <path>`,
            // `files-split [description]`, `files-squash`.
            let Some(Overlay::Files(dialog)) = app.overlay.clone() else {
                return err("no file dialog is open");
            };
            match cmd {
                "files-toggle" => {
                    let Some(index) = dialog.files.iter().position(|f| f.label == rest.trim())
                    else {
                        return err(format!("no file {rest} in the dialog"));
                    };
                    app.toggle_file_choice(index, cx);
                }
                "files-split" => {
                    if !rest.is_empty() {
                        let text = unescape(rest);
                        dialog.message.update(cx, |ed, cx| ed.set_text(text, cx));
                    }
                    app.submit_files(true, cx);
                }
                _ => app.submit_files(false, cx),
            }
            ok(json!(rest))
        }
        "push-dialog" => {
            // Open the Push... dialog; `push-option <force|tags|upstream>`
            // toggles its switches.
            let Some(view) = active else {
                return err("no active repository");
            };
            view.update(cx, |v, cx| v.open_push_dialog(cx));
            ok(json!("push-dialog"))
        }
        "push-option" => {
            let option = match rest.trim() {
                "force" => crate::app::PushOption::Force,
                "tags" => crate::app::PushOption::Tags,
                "upstream" => crate::app::PushOption::SetUpstream,
                _ => return err("usage: push-option <force|tags|upstream>"),
            };
            app.toggle_push_option(option, cx);
            ok(json!(rest))
        }
        "pull-dialog" => {
            // Open the Pull... dialog; `pull-remote <name>`,
            // `pull-branch <remote/branch>` and `pull-option <rebase|stash>`
            // change it, `dialog-submit` pulls.
            let Some(view) = active else {
                return err("no active repository");
            };
            view.update(cx, |v, cx| v.open_pull_dialog(cx));
            ok(json!("pull-dialog"))
        }
        "pull-option" => {
            let option = match rest.trim() {
                "rebase" => crate::app::PullOption::Rebase,
                "stash" => crate::app::PullOption::Autostash,
                _ => return err("usage: pull-option <rebase|stash>"),
            };
            app.toggle_pull_option(option, cx);
            ok(json!(rest))
        }
        "pull-menu" => {
            let menu = match rest.trim() {
                "remote" => Some(crate::app::PullMenu::Remote),
                "branch" => Some(crate::app::PullMenu::Branch),
                "close" => None,
                _ => return err("usage: pull-menu <remote|branch|close>"),
            };
            if !matches!(app.overlay, Some(Overlay::Pull(_))) {
                return err("the Pull dialog is not open");
            }
            app.toggle_pull_menu(menu, cx);
            ok(json!(rest))
        }
        "pull-remote" => {
            if !matches!(app.overlay, Some(Overlay::Pull(_))) {
                return err("the Pull dialog is not open");
            }
            if !app.select_pull_remote(rest.trim(), cx) {
                return err(format!("no remote `{}`", rest.trim()));
            }
            ok(json!(rest))
        }
        "pull-branch" => {
            if !matches!(app.overlay, Some(Overlay::Pull(_))) {
                return err("the Pull dialog is not open");
            }
            if !app.select_pull_branch(rest.trim(), cx) {
                return err(format!("the chosen remote has no branch `{}`", rest.trim()));
            }
            ok(json!(rest))
        }
        "search" | "search-clear" => {
            // `search [text]`: search the whole history (Enter in the filter
            // box); `search-clear` ends it.
            let Some(view) = active else {
                return err("no active repository");
            };
            if cmd == "search-clear" {
                view.update(cx, |v, cx| v.clear_search(cx));
                return ok(json!("cleared"));
            }
            if !rest.is_empty() {
                let text = unescape(rest);
                let filter = view.read(cx).filter.clone();
                filter.update(cx, |ed, cx| ed.set_text(text, cx));
            }
            view.update(cx, |v, cx| v.start_search(cx));
            ok(json!(rest))
        }
        "compare" | "compare-clear" => {
            // `compare <base..target|base...target>`; `compare-clear` ends it.
            let Some(view) = active else {
                return err("no active repository");
            };
            if cmd == "compare-clear" {
                view.update(cx, |v, cx| v.clear_compare(cx));
                return ok(json!("cleared"));
            }
            let text = unescape(rest);
            if view.update(cx, |v, cx| v.compare_text(&text, cx)) {
                ok(json!(rest))
            } else {
                err("not a comparison")
            }
        }
        "conflict-choose" | "conflict-save" | "conflict-take" => {
            // `conflict-choose <n> <ours|theirs|side <k>|both|both-reversed|
            // base|edit [text]>` resolves the selected file's nth conflict;
            // `conflict-save` writes it; `conflict-take <ours|theirs>`
            // resolves the whole file with one side.
            let Some(view) = active else {
                return err("no active repository");
            };
            match cmd {
                "conflict-save" => {
                    view.update(cx, |v, cx| v.save_conflict(cx));
                    return ok(json!("saved"));
                }
                "conflict-take" => {
                    let Some(path) = view.read(cx).selected_conflict() else {
                        return err("the selected file is not conflicted");
                    };
                    let ours = match rest.trim() {
                        "ours" => true,
                        "theirs" => false,
                        _ => return err("usage: conflict-take <ours|theirs>"),
                    };
                    view.update(cx, |v, cx| v.take_conflict_side(path, ours, cx));
                    return ok(json!(rest));
                }
                _ => {}
            }
            let mut words = rest.splitn(2, char::is_whitespace);
            let Some(index) = words.next().and_then(|n| n.parse::<usize>().ok()) else {
                return err("usage: conflict-choose <n> <choice>");
            };
            let value = words.next().unwrap_or("").trim();
            let (name, arg) = value.split_once(char::is_whitespace).unwrap_or((value, ""));
            use crate::conflict::Choice;
            let choice = match name {
                "ours" => Choice::Side(0),
                "theirs" => Choice::Side(1),
                "side" => match arg.trim().parse::<usize>() {
                    Ok(k) if k >= 1 => Choice::Side(k - 1),
                    _ => return err("usage: conflict-choose <n> side <k>"),
                },
                "both" => Choice::All,
                "both-reversed" => Choice::AllReversed,
                "base" => Choice::Base,
                "edit" => Choice::Custom(unescape(arg)),
                _ => {
                    return err(
                        "choice: ours, theirs, side <k>, both, both-reversed, base or edit",
                    );
                }
            };
            let count = view
                .read(cx)
                .conflict
                .as_ref()
                .map_or(0, |c| c.choices.len());
            if index >= count {
                return err("no such conflict");
            }
            view.update(cx, |v, cx| v.choose_conflict(index, choice.clone(), cx));
            let chosen = view
                .read(cx)
                .conflict
                .as_ref()
                .and_then(|c| c.choices.get(index).cloned().flatten());
            if chosen.map(|c| c.name()) != Some(choice.name()) {
                return err("that choice is not available for this conflict");
            }
            ok(json!(rest))
        }
        "sidebar-filter" => {
            let Some(view) = active else {
                return err("no active repository");
            };
            let text = rest.to_string();
            let filter = view.read(cx).sidebar_filter.clone();
            filter.update(cx, |ed, cx| ed.set_text(text, cx));
            ok(json!(rest))
        }
        "stage-hunk" | "unstage-hunk" | "discard-hunk" => {
            // Local Changes: act on the selected file's `n`th hunk.
            let Some(view) = active else {
                return err("no active repository");
            };
            let Ok(hunk) = rest.trim().parse::<usize>() else {
                return err(format!("usage: {cmd} <hunk index>"));
            };
            if view.read(cx).hunk_patch(hunk).is_none() {
                return err(format!("no hunk {hunk} in the selected file's diff"));
            }
            view.update(cx, |v, cx| match cmd {
                "stage-hunk" => v.stage_hunk(hunk, cx),
                "unstage-hunk" => v.unstage_hunk(hunk, cx),
                _ => v.request_discard_hunk(hunk, cx),
            });
            ok(json!(hunk))
        }
        "diff-view" => {
            let Some(view) = crate::settings::DiffView::parse(rest.trim()) else {
                return err("usage: diff-view <unified|side-by-side>");
            };
            cx.global_mut::<crate::settings::Settings>()
                .set_diff_view(view);
            if let Some(active) = active {
                active.update(cx, |_, cx| cx.notify());
            }
            ok(json!(view.as_str()))
        }
        "detail-tab" => {
            let Some(tab) = crate::settings::DetailTab::parse(rest.trim()) else {
                return err("usage: detail-tab <details|changes|files>");
            };
            match active {
                Some(view) => {
                    view.update(cx, |v, cx| v.set_detail_tab(tab, cx));
                    ok(json!(tab.as_str()))
                }
                None => err("no active repository"),
            }
        }
        "select-change" => {
            // Changes tab: `select-change <index|path>`.
            let Some(view) = active else {
                return err("no active repository");
            };
            let index = {
                let v = view.read(cx);
                let files = v.commit_detail.as_ref().map(|d| d.files.clone());
                files.and_then(|files| {
                    rest.parse::<usize>()
                        .ok()
                        .filter(|ix| *ix < files.len())
                        .or_else(|| files.iter().position(|f| f.path == rest))
                })
            };
            let Some(index) = index else {
                return err(format!("no such changed file: {rest}"));
            };
            view.update(cx, |v, cx| v.select_change(index, cx));
            ok(json!(index))
        }
        "tree-toggle" | "tree-select" => {
            // Files tab: expand/collapse a folder, or view a file.
            let Some(view) = active else {
                return err("no active repository");
            };
            let known = view
                .read(cx)
                .commit_files
                .as_ref()
                .and_then(|f| f.rows.iter().find(|r| r.path == rest).map(|r| r.is_dir));
            match (cmd, known) {
                ("tree-toggle", Some(true)) => {
                    view.update(cx, |v, cx| v.toggle_tree_folder(rest.to_string(), cx));
                    ok(json!(rest))
                }
                ("tree-select", Some(false)) => {
                    view.update(cx, |v, cx| v.select_tree_file(rest.to_string(), cx));
                    ok(json!(rest))
                }
                (_, None) => err(format!("no visible tree entry: {rest}")),
                _ => err(format!("wrong kind of tree entry for {cmd}: {rest}")),
            }
        }
        "context-menu" => {
            // Open the commit context menu: `context-menu [index|id]`
            // (default: the selected commit).
            let Some(view) = active else {
                return err("no active repository");
            };
            let target = {
                let v = view.read(cx);
                if rest.is_empty() {
                    v.selected_commit.clone()
                } else if let Ok(index) = rest.parse::<usize>() {
                    v.visible_commits.get(index).map(|c| c.id.clone())
                } else {
                    v.snapshot
                        .commits
                        .iter()
                        .find(|c| c.id.starts_with(rest))
                        .map(|c| c.id.clone())
                }
            };
            let Some(id) = target else {
                return err(format!("no such commit: {rest}"));
            };
            view.update(cx, |v, cx| {
                v.open_commit_menu(id, gpui::point(gpui::px(400.), gpui::px(200.)), cx)
            });
            ok(menu_json(view.read(cx)))
        }
        "menu-run" => {
            // Run a menu item by label path: `menu-run Reset 'main' to Here > Hard...`
            let Some(view) = active else {
                return err("no active repository");
            };
            let path: Vec<&str> = rest.split(" > ").map(str::trim).collect();
            let action = {
                let v = view.read(cx);
                let Some(menu) = &v.context_menu else {
                    return err("no context menu is open");
                };
                match crate::context_menu::find_action(&menu.entries, &path) {
                    Some(item) if item.enabled => item.action.clone(),
                    Some(_) => return err(format!("menu item is disabled: {rest}")),
                    None => return err(format!("no such menu item: {rest}")),
                }
            };
            let Some(action) = action else {
                return err(format!("menu item opens a sub-menu: {rest}"));
            };
            view.update(cx, |v, cx| v.run_menu_action(action, cx));
            ok(json!(rest))
        }
        "menu-close" => {
            if let Some(view) = active {
                view.update(cx, |v, cx| v.close_context_menu(cx));
            }
            ok(json!("closed"))
        }
        "select-commit" => {
            let Some(view) = active else {
                return err("no active repository");
            };
            if rest.is_empty() {
                return err("usage: select-commit <index|id>");
            }
            let selected = {
                let v = view.read(cx);
                if let Ok(index) = rest.parse::<usize>() {
                    v.visible_commits.get(index).map(|c| c.id.clone())
                } else if let Some(commit) = v.snapshot.commits.iter().find(|c| c.id == rest) {
                    Some(commit.id.clone())
                } else {
                    v.snapshot
                        .commits
                        .iter()
                        .find(|c| c.id.starts_with(rest))
                        .or_else(|| {
                            v.snapshot
                                .commits
                                .iter()
                                .find(|c| c.change_id.as_deref() == Some(rest))
                        })
                        .map(|c| c.id.clone())
                }
            };
            match selected {
                Some(id) => {
                    view.update(cx, |view, cx| view.select_commit(id.clone(), cx));
                    ok(json!(id))
                }
                None => err("commit not found"),
            }
        }
        "select-next" => {
            if let Some(view) = active {
                view.update(cx, |view, cx| view.move_commit_selection(1, cx));
                ok(json!("next"))
            } else {
                err("no active repository")
            }
        }
        "select-prev" => {
            if let Some(view) = active {
                view.update(cx, |view, cx| view.move_commit_selection(-1, cx));
                ok(json!("prev"))
            } else {
                err("no active repository")
            }
        }
        "select-file" => {
            let Some(view) = active else {
                return err("no active repository");
            };
            if rest.is_empty() {
                return err("usage: select-file <index|path> [staged|unstaged]");
            }
            // An optional trailing side picks the Staged or Unstaged list.
            let (rest, side) = match rest.rsplit_once(' ') {
                Some((path, "staged")) => (path, Some(crate::repo_view::ChangeSide::Staged)),
                Some((path, "unstaged")) => (path, Some(crate::repo_view::ChangeSide::Unstaged)),
                _ => (rest, None),
            };
            let path = {
                let v = view.read(cx);
                if let Ok(index) = rest.parse::<usize>() {
                    v.snapshot.files.get(index).map(|f| f.path.clone())
                } else {
                    v.snapshot
                        .files
                        .iter()
                        .find(|f| f.path == rest)
                        .map(|f| f.path.clone())
                }
            };
            match path {
                Some(path) => {
                    view.update(cx, |view, cx| match side {
                        Some(side) => view.select_file_side(path.clone(), side, cx),
                        None => view.select_file(path.clone(), cx),
                    });
                    ok(json!(path))
                }
                None => err("file not found"),
            }
        }
        "filter" => {
            let Some(view) = active else {
                return err("no active repository");
            };
            let text = unescape(rest);
            view.update(cx, |view, cx| {
                view.filter
                    .update(cx, |ed, cx| ed.set_text(text.clone(), cx));
                cx.notify();
            });
            ok(json!(rest))
        }
        "message" => {
            let Some(view) = active else {
                return err("no active repository");
            };
            let text = unescape(rest);
            view.update(cx, |view, cx| {
                view.set_composed_message(&text, cx);
                cx.notify();
            });
            ok(json!(unescape(rest)))
        }
        "amend" => {
            let Some(view) = active else {
                return err("no active repository");
            };
            let value = match rest.to_lowercase().as_str() {
                "on" | "true" | "1" | "yes" => true,
                "off" | "false" | "0" | "no" | "" => false,
                _ => return err("usage: amend <on|off>"),
            };
            view.update(cx, |view, cx| {
                view.amend = value;
                cx.notify();
            });
            ok(json!(value))
        }
        "commit" => {
            if active.is_some() {
                app.execute_cmd(CmdId::Commit, cx);
                ok(json!("commit"))
            } else {
                err("no active repository")
            }
        }
        "describe" => {
            if active.is_some() {
                app.execute_cmd(CmdId::Describe, cx);
                ok(json!("describe"))
            } else {
                err("no active repository")
            }
        }
        "jj-new" => {
            if active.is_some() {
                app.execute_cmd(CmdId::JjNew, cx);
                ok(json!("jj-new"))
            } else {
                err("no active repository")
            }
        }
        "jj-squash" => {
            if active.is_some() {
                app.execute_cmd(CmdId::JjSquash, cx);
                ok(json!("jj-squash"))
            } else {
                err("no active repository")
            }
        }
        "jj-undo" => {
            if active.is_some() {
                app.execute_cmd(CmdId::JjUndo, cx);
                ok(json!("jj-undo"))
            } else {
                err("no active repository")
            }
        }
        "refresh" => {
            if active.is_some() {
                app.execute_cmd(CmdId::Refresh, cx);
                ok(json!("refresh"))
            } else {
                err("no active repository")
            }
        }
        "stage" => {
            let Some(view) = active else {
                return err("no active repository");
            };
            if rest.is_empty() {
                return err("usage: stage <path>");
            }
            let path = unescape(rest);
            view.update(cx, |view, cx| view.stage_file(path.clone(), cx));
            ok(json!(rest))
        }
        "unstage" => {
            let Some(view) = active else {
                return err("no active repository");
            };
            if rest.is_empty() {
                return err("usage: unstage <path>");
            }
            let path = unescape(rest);
            view.update(cx, |view, cx| view.unstage_file(path.clone(), cx));
            ok(json!(rest))
        }
        "stage-all" => {
            if active.is_some() {
                app.execute_cmd(CmdId::StageAll, cx);
                ok(json!("stage-all"))
            } else {
                err("no active repository")
            }
        }
        "unstage-all" => {
            if active.is_some() {
                app.execute_cmd(CmdId::UnstageAll, cx);
                ok(json!("unstage-all"))
            } else {
                err("no active repository")
            }
        }
        "discard" => {
            let Some(view) = active else {
                return err("no active repository");
            };
            if rest.is_empty() {
                return err("usage: discard <path>");
            }
            let path = unescape(rest);
            let file = {
                let v = view.read(cx);
                v.snapshot.files.iter().find(|f| f.path == path).cloned()
            };
            let Some(file) = file else {
                return err("file not found");
            };
            let kind = view.read(cx).repo.kind;
            view.update(cx, |view, cx| {
                view.request_discard_file(&file, cx);
            });
            ok(json!({ "confirm": kind.short_label(), "path": path }))
        }
        "restore" => {
            let Some(view) = active else {
                return err("no active repository");
            };
            if rest.is_empty() {
                return err("usage: restore <path>");
            }
            let path = unescape(rest);
            let file = {
                let v = view.read(cx);
                v.snapshot.files.iter().find(|f| f.path == path).cloned()
            };
            let Some(file) = file else {
                return err("file not found");
            };
            let kind = view.read(cx).repo.kind;
            view.update(cx, |view, cx| {
                view.request_discard_file(&file, cx);
            });
            ok(json!({ "confirm": kind.short_label(), "path": path }))
        }
        "checkout" => {
            let Some(view) = active else {
                return err("no active repository");
            };
            if rest.is_empty() {
                return err("usage: checkout <branch>");
            }
            let name = rest.to_string();
            view.update(cx, |view, cx| view.checkout_branch(name, cx));
            ok(json!(rest))
        }
        "edit" => {
            let Some(view) = active else {
                return err("no active repository");
            };
            if rest.is_empty() {
                return err("usage: edit <rev>");
            }
            let rev = rest.to_string();
            view.update(cx, |view, cx| view.jj_edit(rev, cx));
            ok(json!(rest))
        }
        "abandon" => {
            let Some(view) = active else {
                return err("no active repository");
            };
            if rest.is_empty() {
                return err("usage: abandon <rev>");
            }
            let rev = rest.to_string();
            view.update(cx, |view, cx| {
                view.request_abandon(rev, rest.to_string(), cx)
            });
            ok(json!(rest))
        }
        "create-branch" => {
            let Some(view) = active else {
                return err("no active repository");
            };
            if rest.is_empty() {
                return err("usage: create-branch <name>");
            }
            let name = rest.to_string();
            view.update(cx, |view, cx| view.create_branch(name, cx));
            ok(json!(rest))
        }
        "create-bookmark" => {
            let Some(view) = active else {
                return err("no active repository");
            };
            let mut parts = rest.splitn(2, char::is_whitespace);
            let name = parts.next().unwrap_or("").trim().to_string();
            if name.is_empty() {
                return err("usage: create-bookmark <name> [rev]");
            }
            let rev = parts
                .next()
                .map(str::trim)
                .filter(|r| !r.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| "@".to_string());
            view.update(cx, |view, cx| {
                view.create_bookmark(name.clone(), rev.clone(), cx)
            });
            ok(json!(rest))
        }
        "stash-push" => {
            let Some(view) = active else {
                return err("no active repository");
            };
            let message = unescape(rest);
            view.update(cx, |view, cx| view.stash_push(message.clone(), cx));
            ok(json!(rest))
        }
        "stash-pop" => {
            let Some(view) = active else {
                return err("no active repository");
            };
            let index = match parse_stash_index(rest, "stash-pop") {
                Ok(index) => index,
                Err(e) => return err(e),
            };
            if index >= view.read(cx).snapshot.stashes.len() {
                return err(format!("Stash #{index} not found"));
            }
            view.update(cx, |view, cx| view.stash_pop(index, cx));
            ok(json!(index))
        }
        "stash-drop" => {
            let Some(view) = active else {
                return err("no active repository");
            };
            let index = match parse_stash_index(rest, "stash-drop") {
                Ok(index) => index,
                Err(e) => return err(e),
            };
            if index >= view.read(cx).snapshot.stashes.len() {
                return err(format!("Stash #{index} not found"));
            }
            view.update(cx, |view, cx| view.stash_drop(index, cx));
            ok(json!(index))
        }
        "fetch" => {
            if active.is_some() {
                app.execute_cmd(CmdId::Fetch, cx);
                ok(json!("fetch"))
            } else {
                err("no active repository")
            }
        }
        "pull" => {
            if active.is_some() {
                app.execute_cmd(CmdId::Pull, cx);
                ok(json!("pull"))
            } else {
                err("no active repository")
            }
        }
        "push" => {
            if active.is_some() {
                app.execute_cmd(CmdId::Push, cx);
                ok(json!("push"))
            } else {
                err("no active repository")
            }
        }
        "clone" => {
            let mut parts = rest.splitn(2, char::is_whitespace);
            let url = parts.next().unwrap_or("").to_string();
            let dest = parts.next().unwrap_or("").trim().to_string();
            if url.is_empty() {
                return err("usage: clone <url> [destination]");
            }
            app.start_clone(url, dest, cx);
            ok(json!("clone"))
        }
        "init" => {
            let mut parts = rest.splitn(2, char::is_whitespace);
            let path_arg = parts.next().unwrap_or("").trim();
            if path_arg.is_empty() {
                return err("usage: init <path> [git|jj]");
            }
            let kind = match parts.next().unwrap_or("git").trim().to_lowercase().as_str() {
                "jj" | "jujutsu" => VcsKind::Jj,
                _ => VcsKind::Git,
            };
            let path = PathBuf::from(unescape(path_arg));
            match vcs::init_repo(kind, &path) {
                Ok(repo) => {
                    let name = repo
                        .path
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_default();
                    app.open_repo(repo, cx);
                    ok(json!({ "initialized": name, "kind": kind.short_label() }))
                }
                Err(e) => err(e),
            }
        }
        "add-remote" => {
            let Some(view) = active else {
                return err("no active repository");
            };
            let mut parts = rest.splitn(2, char::is_whitespace);
            let name = parts.next().unwrap_or("").to_string();
            let url = parts.next().unwrap_or("").trim().to_string();
            if name.is_empty() || url.is_empty() {
                return err("usage: add-remote <name> <url>");
            }
            view.update(cx, |view, cx| {
                view.add_remote(name.clone(), url.clone(), cx)
            });
            ok(json!(rest))
        }
        "remove-remote" => {
            let Some(view) = active else {
                return err("no active repository");
            };
            if rest.is_empty() {
                return err("usage: remove-remote <name>");
            }
            let name = rest.to_string();
            view.update(cx, |view, cx| view.remove_remote(name, cx));
            ok(json!(rest))
        }
        "fetch-remote" => {
            let Some(view) = active else {
                return err("no active repository");
            };
            if rest.is_empty() {
                return err("usage: fetch-remote <name>");
            }
            let name = rest.to_string();
            view.update(cx, |view, cx| view.fetch_remote(name, cx));
            ok(json!(rest))
        }
        "prune-remote" => {
            let Some(view) = active else {
                return err("no active repository");
            };
            if rest.is_empty() {
                return err("usage: prune-remote <name>");
            }
            let name = rest.to_string();
            view.update(cx, |view, cx| view.prune_remote(name, cx));
            ok(json!(rest))
        }
        "create-branch-at" => {
            let Some(view) = active else {
                return err("no active repository");
            };
            let mut parts = rest.splitn(2, char::is_whitespace);
            let name = parts.next().unwrap_or("").to_string();
            let rev = parts.next().unwrap_or("").trim().to_string();
            if name.is_empty() || rev.is_empty() {
                return err("usage: create-branch-at <name> <rev>");
            }
            view.update(cx, |view, cx| view.create_branch_at(name, rev, cx));
            ok(json!(rest))
        }
        "create-tag" => {
            let Some(view) = active else {
                return err("no active repository");
            };
            let mut parts = rest.splitn(2, char::is_whitespace);
            let name = parts.next().unwrap_or("").to_string();
            let rev = parts
                .next()
                .map(str::trim)
                .filter(|r| !r.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| {
                    view.read(cx)
                        .selected_rev()
                        .unwrap_or_else(|| "@".to_string())
                });
            if name.is_empty() {
                return err("usage: create-tag <name> [rev]");
            }
            view.update(cx, |view, cx| view.create_tag(name, rev, cx));
            ok(json!(rest))
        }
        "delete-tag" => {
            let Some(view) = active else {
                return err("no active repository");
            };
            if rest.is_empty() {
                return err("usage: delete-tag <name>");
            }
            let name = rest.to_string();
            view.update(cx, |view, cx| view.delete_tag(name, cx));
            ok(json!(rest))
        }
        "checkout-detached" => {
            let Some(view) = active else {
                return err("no active repository");
            };
            if rest.is_empty() {
                return err("usage: checkout-detached <rev>");
            }
            let rev = rest.to_string();
            view.update(cx, |view, cx| view.checkout_detached(rev, cx));
            ok(json!(rest))
        }
        "cherry-pick" => {
            let Some(view) = active else {
                return err("no active repository");
            };
            if rest.is_empty() {
                return err("usage: cherry-pick <rev>");
            }
            let rev = rest.to_string();
            view.update(cx, |view, cx| view.cherry_pick(rev, cx));
            ok(json!(rest))
        }
        "revert" => {
            let Some(view) = active else {
                return err("no active repository");
            };
            if rest.is_empty() {
                return err("usage: revert <rev>");
            }
            let rev = rest.to_string();
            view.update(cx, |view, cx| view.revert_commit(rev, cx));
            ok(json!(rest))
        }
        "reset" => {
            let Some(view) = active else {
                return err("no active repository");
            };
            let mut parts = rest.splitn(2, char::is_whitespace);
            let rev = parts.next().unwrap_or("").to_string();
            let mode = match parts
                .next()
                .unwrap_or("mixed")
                .trim()
                .to_lowercase()
                .as_str()
            {
                "soft" => crate::vcs::ResetMode::Soft,
                "mixed" => crate::vcs::ResetMode::Mixed,
                "hard" => crate::vcs::ResetMode::Hard,
                _ => return err("usage: reset <rev> [soft|mixed|hard]"),
            };
            if rev.is_empty() {
                return err("usage: reset <rev> [soft|mixed|hard]");
            }
            let label: String = rev.chars().take(8).collect();
            let mode_name = match mode {
                crate::vcs::ResetMode::Soft => "soft",
                crate::vcs::ResetMode::Mixed => "mixed",
                crate::vcs::ResetMode::Hard => "hard",
            };
            view.update(cx, |view, cx| {
                view.request_reset(rev.clone(), mode, label, cx)
            });
            ok(json!({ "confirm": "reset", "rev": rev, "mode": mode_name }))
        }
        "merge" => {
            let Some(view) = active else {
                return err("no active repository");
            };
            if rest.is_empty() {
                return err("usage: merge <rev>");
            }
            let rev = rest.to_string();
            view.update(cx, |view, cx| view.merge_commit(rev, cx));
            ok(json!(rest))
        }
        "rebase" => {
            let Some(view) = active else {
                return err("no active repository");
            };
            if rest.is_empty() {
                return err("usage: rebase <rev>");
            }
            let rev = rest.to_string();
            let label: String = rev.chars().take(8).collect();
            view.update(cx, |view, cx| view.request_rebase(rev.clone(), label, cx));
            ok(json!({ "confirm": "rebase", "rev": rev }))
        }
        "duplicate" => {
            let Some(view) = active else {
                return err("no active repository");
            };
            if rest.is_empty() {
                return err("usage: duplicate <rev>");
            }
            let rev = rest.to_string();
            view.update(cx, |view, cx| view.duplicate_commit(rev, cx));
            ok(json!(rest))
        }
        "new-child" => {
            let Some(view) = active else {
                return err("no active repository");
            };
            if rest.is_empty() {
                return err("usage: new-child <rev>");
            }
            let rev = rest.to_string();
            view.update(cx, |view, cx| view.new_child_commit(rev, cx));
            ok(json!(rest))
        }
        "stash-apply" => {
            let Some(view) = active else {
                return err("no active repository");
            };
            let index = match parse_stash_index(rest, "stash-apply") {
                Ok(index) => index,
                Err(e) => return err(e),
            };
            if index >= view.read(cx).snapshot.stashes.len() {
                return err(format!("Stash #{index} not found"));
            }
            view.update(cx, |view, cx| view.stash_apply(index, cx));
            ok(json!(index))
        }
        "stash-clear" => {
            let Some(view) = active else {
                return err("no active repository");
            };
            view.update(cx, |view, cx| view.stash_clear(cx));
            ok(json!("stash-clear"))
        }
        "blame" => {
            let Some(view) = active else {
                return err("no active repository");
            };
            let path = {
                let v = view.read(cx);
                if rest.is_empty() {
                    v.selected_file.clone()
                } else {
                    Some(unescape(rest))
                }
            };
            let Some(path) = path else {
                return err("usage: blame <path> (or select a file in Changes first)");
            };
            app.show_blame_for(path.clone(), cx);
            ok(json!({ "started": true, "path": path }))
        }
        "file-history" => {
            let Some(view) = active else {
                return err("no active repository");
            };
            let path = {
                let v = view.read(cx);
                if rest.is_empty() {
                    v.selected_file.clone()
                } else {
                    Some(unescape(rest))
                }
            };
            let Some(path) = path else {
                return err("usage: file-history <path> (or select a file in Changes first)");
            };
            app.show_file_history_for(path.clone(), cx);
            ok(json!({ "started": true, "path": path }))
        }
        "continue-op" => {
            let Some(view) = active else {
                return err("no active repository");
            };
            let kind = view.read(cx).snapshot.in_progress;
            let Some(kind) = kind else {
                return err("no operation is in progress");
            };
            view.update(cx, |view, cx| view.continue_operation(cx));
            ok(json!(kind.name()))
        }
        "abort-op" => {
            let Some(view) = active else {
                return err("no active repository");
            };
            let kind = view.read(cx).snapshot.in_progress;
            let Some(kind) = kind else {
                return err("no operation is in progress");
            };
            view.update(cx, |view, cx| view.request_abort_operation(cx));
            ok(json!({ "confirm": "abort", "operation": kind.name() }))
        }
        "skip-op" => {
            let Some(view) = active else {
                return err("no active repository");
            };
            let kind = view.read(cx).snapshot.in_progress;
            let Some(kind) = kind else {
                return err("no operation is in progress");
            };
            if kind == crate::vcs::InProgressKind::Merge {
                return err("skip is not supported for a merge in progress");
            }
            view.update(cx, |view, cx| view.skip_operation(cx));
            ok(json!(kind.name()))
        }
        "command-log" => {
            app.open_command_log(cx);
            ok(json!("command-log"))
        }
        "palette-open" => {
            app.open_palette(cx);
            ok(json!("palette"))
        }
        "palette-close" => {
            app.overlay = None;
            cx.notify();
            ok(json!("closed"))
        }
        "palette-query" => {
            let text = unescape(rest);
            app.palette_input
                .update(cx, |ed, cx| ed.set_text(text.clone(), cx));
            ok(json!(rest))
        }
        "palette-select" => match rest.parse::<usize>() {
            Ok(index) => {
                app.palette_selection = index;
                cx.notify();
                ok(json!(index))
            }
            Err(_) => err("usage: palette-select <index>"),
        },
        "palette-run" => {
            app.palette_run_selected(cx);
            ok(json!("ran"))
        }
        "dialog-submit" if !app.credentials.is_empty() => {
            // A credential prompt is answered before any other dialog.
            if let Some(prompt) = app.credentials.front() {
                let text = unescape(rest);
                prompt.input.update(cx, |ed, cx| ed.set_text(text, cx));
            }
            app.answer_credential(true, cx);
            ok(json!("answered"))
        }
        "dialog-remember" => {
            if app.credentials.is_empty() {
                return err("no credential prompt is open");
            }
            app.toggle_credential_remember(cx);
            ok(json!(app.credentials.front().map(|p| p.remember)))
        }
        "dialog-submit" => {
            match app.overlay.clone() {
                Some(Overlay::Palette) => app.palette_run_selected(cx),
                Some(Overlay::Files(_)) => app.submit_files(true, cx),
                Some(Overlay::Push(dialog)) => {
                    // `dialog-submit [remote/branch]`.
                    if !rest.is_empty() {
                        let text = unescape(rest);
                        dialog.target.update(cx, |ed, cx| ed.set_text(text, cx));
                    }
                    app.submit_push(cx);
                }
                Some(Overlay::Pull(_)) => app.submit_pull(cx),
                Some(Overlay::OpenRepo(dialog)) => {
                    if !rest.is_empty() {
                        let text = unescape(rest);
                        dialog.path_input.update(cx, |ed, cx| ed.set_text(text, cx));
                    }
                    app.submit_open_dialog(cx);
                }
                Some(Overlay::Prompt(dialog)) => {
                    if !rest.is_empty() {
                        let text = unescape(rest);
                        dialog.input.update(cx, |ed, cx| ed.set_text(text, cx));
                    }
                    app.submit_prompt(cx);
                }
                Some(Overlay::Confirm(_)) => app.accept_confirm(cx),
                Some(Overlay::Describe(dialog)) => {
                    // `dialog-submit [text]` (`\n` for new lines); without
                    // text the editor's content is saved.
                    if !rest.is_empty() {
                        let text = unescape(rest);
                        dialog.input.update(cx, |ed, cx| ed.set_text(text, cx));
                    }
                    app.submit_describe(cx);
                }
                Some(Overlay::InteractiveRebase(_)) => app.submit_rebase(cx),
                Some(Overlay::AddRemote(dialog)) => {
                    // `dialog-submit [url]` or `dialog-submit <name> <url>`;
                    // `dialog-submit` alone submits the fields as they are.
                    let parts: Vec<&str> = rest.split_whitespace().collect();
                    if let [name, url] = parts.as_slice() {
                        let (name, url) = (unescape(name), unescape(url));
                        dialog.name_input.update(cx, |ed, cx| ed.set_text(name, cx));
                        dialog.url_input.update(cx, |ed, cx| ed.set_text(url, cx));
                    } else if !rest.is_empty() {
                        let url = unescape(rest);
                        dialog.url_input.update(cx, |ed, cx| ed.set_text(url, cx));
                    }
                    app.submit_add_remote(cx);
                }
                Some(Overlay::Clone(dialog)) => {
                    if !rest.is_empty() {
                        let mut parts = rest.splitn(2, char::is_whitespace);
                        let url = parts.next().unwrap_or("").to_string();
                        let dest = parts.next().unwrap_or("").trim().to_string();
                        dialog.url_input.update(cx, |ed, cx| ed.set_text(url, cx));
                        if !dest.is_empty() {
                            dialog.dest_input.update(cx, |ed, cx| ed.set_text(dest, cx));
                        }
                    }
                    app.submit_clone(cx);
                }
                Some(Overlay::Blame(_))
                | Some(Overlay::FileHistory(_))
                | Some(Overlay::CommandLog)
                | Some(Overlay::Help) => {
                    app.overlay = None;
                    cx.notify();
                }
                None => return err("no dialog is open"),
            }
            ok(json!("submitted"))
        }
        "dialog-confirm" => {
            if matches!(app.overlay, Some(Overlay::Confirm(_))) {
                app.accept_confirm(cx);
                ok(json!("confirmed"))
            } else {
                err("no confirm dialog is open")
            }
        }
        "dialog-cancel" if !app.credentials.is_empty() => {
            app.answer_credential(false, cx);
            ok(json!("cancelled"))
        }
        "rebase-i" | "rebase-action" | "rebase-move" | "rebase-message" => {
            // `rebase-i <rev>` opens the dialog; `rebase-action <row> <pick|
            // reword|squash|fixup|drop>`, `rebase-move <row> <up|down>` and
            // `rebase-message <row> <text>` edit it (rows newest first);
            // `dialog-submit` starts it.
            if cmd == "rebase-i" {
                let Some(view) = active else {
                    return err("no active repository");
                };
                if rest.is_empty() {
                    return err("usage: rebase-i <rev>");
                }
                let rev = rest.to_string();
                view.update(cx, |v, cx| v.open_interactive_rebase(rev, None, cx));
                return ok(json!(rest));
            }
            let Some(Overlay::InteractiveRebase(dialog)) = app.overlay.clone() else {
                return err("no interactive rebase dialog is open");
            };
            let (index, value) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
            let Some(index) = index
                .parse::<usize>()
                .ok()
                .filter(|&i| i < dialog.rows.len())
            else {
                return err("no such row");
            };
            match cmd {
                "rebase-action" => match vcs::RebaseAction::from_name(value) {
                    Some(action) => app.set_rebase_action(index, action, cx),
                    None => return err("action: pick, reword, squash, fixup or drop"),
                },
                "rebase-move" => app.move_rebase_row(index, value.trim() == "up", cx),
                _ => {
                    let text = unescape(value.trim_start());
                    dialog.rows[index]
                        .message
                        .update(cx, |ed, cx| ed.set_text(text, cx));
                }
            }
            ok(json!(rest))
        }
        "dialog-cancel" => {
            app.overlay = None;
            cx.notify();
            ok(json!("cancelled"))
        }
        "wait" => {
            // `wait` is handled by the script loop (it pauses processing).
            ok(json!("idle"))
        }
        "state" => ok(state_json(app, cx)),
        "quit" => {
            if app.confirm_quit_if_busy(cx) {
                cx.quit();
                ok(json!("quit"))
            } else {
                ok(json!({ "confirm": "quit" }))
            }
        }
        _ => err(format!("unknown command: {cmd}")),
    }
}

fn menu_entries_json(entries: &[crate::context_menu::MenuEntry]) -> Value {
    use crate::context_menu::MenuEntry;
    Value::Array(
        entries
            .iter()
            .map(|entry| match entry {
                MenuEntry::Item(item) => json!({
                    "label": item.label,
                    "enabled": item.enabled,
                    "submenu": menu_entries_json(&item.submenu),
                }),
                MenuEntry::Header(text) => json!({ "header": text }),
                MenuEntry::Separator => json!({ "separator": true }),
            })
            .collect(),
    )
}

fn menu_json(view: &RepoView) -> Value {
    match &view.context_menu {
        Some(menu) => json!({
            "commit": menu.commit_id,
            "items": menu_entries_json(&menu.entries),
        }),
        None => Value::Null,
    }
}

fn state_json(app: &KatanaApp, cx: &App) -> Value {
    let tabs: Vec<Value> = app
        .tabs
        .iter()
        .map(|tab| {
            let view = tab.view.read(cx);
            let commits: Vec<Value> = view
                .visible_commits
                .iter()
                .take(100)
                .map(|commit| {
                    json!({
                        "id": commit.id,
                        "short_id": commit.short_id,
                        "change_id": commit.change_id,
                        "summary": commit.summary,
                        "author": commit.author,
                        "date": commit.date,
                        "is_working_copy": commit.is_working_copy,
                        "conflicted": commit.conflicted,
                        "parents": commit.parents,
                        "refs": commit.refs.iter().map(|r| r.name.clone()).collect::<Vec<_>>(),
                    })
                })
                .collect();
            let files: Vec<Value> = view
                .snapshot
                .files
                .iter()
                .map(|file| {
                    json!({
                        "path": file.path,
                        "orig_path": file.orig_path,
                        "status": file.status.code(),
                        "staged": file.staged,
                        "unstaged": file.unstaged,
                    })
                })
                .collect();
            let branches: Vec<Value> = view
                .snapshot
                .branches
                .iter()
                .map(|b| {
                    json!({
                        "name": b.name,
                        "is_current": b.is_current,
                        "is_remote": b.is_remote,
                        "target": b.target,
                        "summary": b.summary,
                        "tracked": b.tracked,
                    })
                })
                .collect();
            let stashes: Vec<Value> = view
                .snapshot
                .stashes
                .iter()
                .map(|s| json!({ "id": s.id, "commit": s.commit, "message": s.message }))
                .collect();
            let operations: Vec<Value> = view
                .snapshot
                .operations
                .iter()
                .map(|o| json!({ "id": o.id, "description": o.description, "ago": o.ago }))
                .collect();
            let remotes: Vec<Value> = view
                .snapshot
                .remotes
                .iter()
                .map(|r| {
                    json!({
                        "name": r.name,
                        "fetch_url": r.shown_fetch_url(),
                        "push_url": r.shown_push_url(),
                    })
                })
                .collect();

            let diff_text = view.file_diff.as_ref().map(|d| {
                d.lines
                    .iter()
                    .map(|l| l.text.clone())
                    .collect::<Vec<_>>()
                    .join("\n")
            });
            let selected_side = match view.selected_side {
                crate::repo_view::ChangeSide::Staged => "staged",
                crate::repo_view::ChangeSide::Unstaged => "unstaged",
            };
            let detail_files = view.commit_detail.as_ref().map(|d| {
                d.files
                    .iter()
                    .map(|f| {
                        json!({
                            "path": f.path,
                            "status": f.status.to_string(),
                        })
                    })
                    .collect::<Vec<_>>()
            });
            let change_view = view.change_view.as_ref().map(|c| {
                json!({
                    "index": c.index,
                    "lines": c.lines.len(),
                })
            });
            let files_tab = view.commit_files.as_ref().map(|f| {
                json!({
                    "commit": f.commit_id,
                    "loaded": f.tree.is_some(),
                    "error": f.error,
                    "rows": f.rows.iter().take(200).map(|r| json!({
                        "path": r.path,
                        "dir": r.is_dir,
                        "depth": r.depth,
                    })).collect::<Vec<_>>(),
                    "selected": f.selected,
                    "loading": f.content_loading,
                    "content": f.content.as_ref().map(|c| match c.content.as_ref() {
                        crate::file_tree::FileContent::Text(lines) => json!({
                            "path": c.path, "kind": "text", "lines": lines.len(),
                            "first": lines.first(),
                        }),
                        crate::file_tree::FileContent::Binary => json!({
                            "path": c.path, "kind": "binary",
                        }),
                        crate::file_tree::FileContent::TooLarge(n) => json!({
                            "path": c.path, "kind": "too_large", "bytes": n,
                        }),
                    }),
                })
            });
            let stash_view = view.stash_detail.as_ref().map(|d| {
                json!({
                    "commit": d.commit,
                    "files": d.files.iter().map(|f| f.path.clone()).collect::<Vec<_>>(),
                })
            });
            let sidebar = view
                .current_sidebar_rows(cx)
                .iter()
                .map(|r| {
                    json!({
                        "key": r.key,
                        "label": r.label,
                        "depth": r.depth,
                        "expanded": r.expanded,
                        "note": r.note,
                    })
                })
                .collect::<Vec<_>>();
            let settings_page = view.settings_page.as_ref().map(|page| {
                let placeholder =
                    |e: &gpui::Entity<crate::ui::Editor>| e.read(cx).placeholder.to_string();
                json!({
                    "loaded": page.config.is_some(),
                    "loading": page.loading,
                    "saving": page.saving,
                    "error": page.error,
                    "dirty": view.settings_dirty(cx),
                    "name": page.name.read(cx).text(),
                    "email": page.email.read(cx).text(),
                    "signing_key": page.signing_key.read(cx).text(),
                    "name_hint": placeholder(&page.name),
                    "email_hint": placeholder(&page.email),
                    "sign": page.sign,
                    "prune_on_fetch": page.prune_on_fetch,
                    "rebase_on_pull": page.rebase_on_pull,
                    "auto_fetch": page.auto_fetch,
                })
            });
            let remote_tests: serde_json::Map<String, Value> = view
                .remote_tests
                .iter()
                .map(|(name, test)| {
                    let value = match test {
                        crate::repo_settings::RemoteTest::Testing => json!({"state": "testing"}),
                        crate::repo_settings::RemoteTest::Connected(m) => {
                            json!({"state": "connected", "message": m})
                        }
                        crate::repo_settings::RemoteTest::Failed(m) => {
                            json!({"state": "failed", "message": m})
                        }
                    };
                    (name.clone(), value)
                })
                .collect();
            // Built in two halves: one json! with every key exceeds the
            // macro recursion limit.
            let mut tab = json!({
                "name": view.repo_name(),
                "path": view.repo.path.display().to_string(),
                "kind": view.repo.kind.short_label(),
                "loaded": view.loaded,
                "loading": view.loading,
                "busy": view.is_busy(),
                "operation": view.operation,
                "section": section_name(view.section),
                "amend": view.amend,
                "head_label": view.snapshot.head_label,
                "head_id": view.snapshot.head_id,
                "head_change_id": view.snapshot.head_change_id,
                "upstream": view.snapshot.upstream,
                "ahead": view.snapshot.ahead,
                "behind": view.snapshot.behind,
                "status_note": view.snapshot.status_note,
                "error": view.error,
                "selected_commit": view.selected_commit,
                "selected_file": view.selected_file,
                "detail_loading": view.detail_loading,
                "detail_lines": view.commit_detail.as_ref().map(|d| d.lines.len()),
            });
            let rest = json!({
                "detail_message": view.commit_detail.as_ref().map(|d| d.message.clone()),
                "context_menu": menu_json(view),
                "detail_files": detail_files,
                "change_view": change_view,
                "files_tab": files_tab,
                "stash_view": stash_view,
                "sidebar": sidebar,
                "sidebar_selected": view.sidebar_selected,
                "refresh_count": view.refresh_count,
                "watching": view.watching(),
                "file_diff_loading": view.file_diff_loading,
                "diff_lines": view.file_diff.as_ref().map(|d| d.lines.len()),
                "diff_text": diff_text,
                "selected_side": selected_side,
                "filter": view.filter.read(cx).text(),
                "message": view.composed_message(cx),
                "commits": commits,
                "files": files,
                "branches": branches,
                "tags": view.snapshot.tags,
                "stashes": stashes,
                "operations": operations,
                "remotes": remotes,
                "in_progress": view.snapshot.in_progress.map(|kind| kind.name()),
                "upstreams": view.snapshot.upstreams,
                "compare": view.compare.as_ref().map(|c| json!({
                    "label": c.label,
                    "loading": c.loading,
                    "error": c.error,
                    "base_id": c.result.as_ref().map(|r| r.base_id.clone()),
                    "target_id": c.result.as_ref().map(|r| r.target_id.clone()),
                    "from_id": c.result.as_ref().map(|r| r.from_id.clone()),
                    "ids": c.result.as_ref().map(|r| r.rows[1..].iter().map(|c| c.id.clone()).collect::<Vec<_>>()),
                    "files": c.result.as_ref().map(|r| r.files.iter().map(|f| f.path.clone()).collect::<Vec<_>>()),
                })),
                "search": view.search.as_ref().map(|s| json!({
                    "text": s.text,
                    "loading": s.loading,
                    "count": s.results.as_ref().map(|r| r.len()),
                    "ids": s.results.as_ref().map(|r| r.iter().map(|c| c.id.clone()).collect::<Vec<_>>()),
                    "error": s.error,
                })),
                "conflict": view.conflict.as_ref().map(|c| json!({
                    "path": c.path,
                    "loading": c.loading,
                    "markers": c.parts.is_some(),
                    "open": c.open_count(),
                    "error": c.error,
                    "hunks": c.parts.as_ref().map(|parts| parts.iter().filter_map(|p| match p {
                        crate::conflict::Part::Conflict(h) => Some(h),
                        crate::conflict::Part::Clean(_) => None,
                    }).zip(&c.choices).map(|(h, choice)| json!({
                        "sides": h.sides.iter().map(|s| s.label.clone()).collect::<Vec<_>>(),
                        "base": h.base.is_some(),
                        "choice": choice.as_ref().map(|c| c.name()),
                    })).collect::<Vec<_>>()),
                })),
                "settings_page": settings_page,
                "remote_tests": remote_tests,
                "submodules": view.snapshot.submodules.iter().map(|s| json!({
                    "path": s.path,
                    "name": s.name,
                    "url": s.url,
                    "state": s.state_label(),
                    "recorded": s.recorded,
                    "checked_out": s.checked_out,
                })).collect::<Vec<_>>(),
            });
            if let (Value::Object(tab), Value::Object(rest)) = (&mut tab, rest) {
                tab.extend(rest);
            }
            tab
        })
        .collect();

    let overlay = match &app.overlay {
        None => json!({ "type": "none" }),
        Some(Overlay::Palette) => {
            let items = app.filtered_palette_items(cx);
            json!({
                "type": "palette",
                "query": app.palette_input.read(cx).text(),
                "selection": app.palette_selection,
                "items": items.iter().enumerate().map(|(ix, item)| json!({
                    "index": ix,
                    "label": item.label,
                    "detail": item.detail,
                    "shortcut": item.shortcut,
                    "enabled": item.enabled,
                })).collect::<Vec<_>>(),
            })
        }
        Some(Overlay::OpenRepo(dialog)) => json!({
            "type": "open",
            "current_dir": dialog.current_dir.display().to_string(),
            "path": dialog.path_input.read(cx).text(),
            "error": dialog.error,
            "dirs": dialog.dirs.iter().map(|d| json!({
                "name": d.name,
                "path": d.path.display().to_string(),
                "kind": d.kind.map(VcsKind::short_label),
            })).collect::<Vec<_>>(),
        }),
        Some(Overlay::Prompt(dialog)) => json!({
            "type": "prompt",
            "title": dialog.title,
            "description": dialog.description,
            "value": dialog.input.read(cx).text(),
        }),
        Some(Overlay::Confirm(dialog)) => json!({
            "type": "confirm",
            "title": dialog.title,
            "message": dialog.message,
            "confirm_label": dialog.confirm_label,
        }),
        Some(Overlay::Help) => json!({ "type": "help" }),
        Some(Overlay::Describe(dialog)) => json!({
            "type": "describe",
            "rev": dialog.rev,
            "label": dialog.label,
            "text": dialog.input.read(cx).text(),
        }),
        Some(Overlay::Files(dialog)) => json!({
            "type": "files",
            "rev": dialog.rev,
            "files": dialog.files.iter().map(|f| f.label.clone()).collect::<Vec<_>>(),
            "checked": dialog.checked,
        }),
        Some(Overlay::Push(dialog)) => json!({
            "type": "push",
            "branch": dialog.branch,
            "target": dialog.target.read(cx).text(),
            "force": dialog.force,
            "tags": dialog.tags,
            "set_upstream": dialog.set_upstream,
        }),
        Some(Overlay::Pull(dialog)) => json!({
            "type": "pull",
            "into": dialog.into,
            "remote": dialog.remote,
            "branch": dialog.branch,
            "branches": dialog.remote_branches(),
            "rebase": dialog.rebase,
            "autostash": dialog.autostash,
            "menu": match dialog.menu {
                Some(crate::app::PullMenu::Remote) => "remote",
                Some(crate::app::PullMenu::Branch) => "branch",
                None => "none",
            },
        }),
        Some(Overlay::InteractiveRebase(dialog)) => json!({
            "type": "interactive_rebase",
            "base": dialog.base,
            "branch": dialog.branch,
            "pushed": dialog.pushed,
            "error": dialog.error,
            "rows": dialog.rows.iter().map(|row| json!({
                "id": row.commit.id,
                "summary": row.commit.summary(),
                "action": row.action.name(),
                "message": row.message.read(cx).text(),
            })).collect::<Vec<_>>(),
        }),
        Some(Overlay::AddRemote(dialog)) => json!({
            "type": "add_remote",
            "name": dialog.name_input.read(cx).text(),
            "url": dialog.url_input.read(cx).text(),
            "error": dialog.error,
        }),
        Some(Overlay::Clone(dialog)) => json!({
            "type": "clone",
            "url": dialog.url_input.read(cx).text(),
            "dest": dialog.dest_input.read(cx).text(),
            "error": dialog.error,
            "busy": dialog.busy,
        }),
        Some(Overlay::Blame(dialog)) => json!({
            "type": "blame",
            "path": dialog.path,
            "lines": dialog.lines.len(),
            "first": dialog.lines.first().map(|l| json!({
                "line": l.line_no,
                "commit": l.commit,
                "author": l.author,
                "content": l.content,
            })),
        }),
        Some(Overlay::FileHistory(dialog)) => json!({
            "type": "file_history",
            "path": dialog.path,
            "commits": dialog.commits.len(),
            "summaries": dialog.commits.iter().take(50).map(|c| json!({
                "short_id": c.short_id,
                "summary": c.summary,
                "date": c.date,
                "author": c.author,
            })).collect::<Vec<_>>(),
        }),
        Some(Overlay::CommandLog) => {
            let cwd = app
                .tabs
                .get(app.active)
                .map(|t| t.view.read(cx).repo.path.clone());
            let entries = vcs::recent_commands(cwd.as_deref(), 200);
            json!({
                "type": "command_log",
                "count": entries.len(),
                "commands": entries.iter().take(20).map(|e| json!({
                    "time": e.time,
                    "command": e.command_line(),
                    "ok": e.ok,
                })).collect::<Vec<_>>(),
            })
        }
    };

    let settings = cx.global::<crate::settings::Settings>();
    let settings = json!({
        "detail_position": settings.detail_position.as_str(),
        "detail_width": settings.detail_width,
        "detail_height": settings.detail_height,
        "detail_tab": settings.detail_tab.as_str(),
        "diff_view": settings.diff_view.as_str(),
        "path": settings.path().map(|p| p.display().to_string()),
    });
    json!({
        "version": crate::version::long(),
        "settings": settings,
        // The window title as last set on the window.
        "title": app.last_title,
        "active": app.active,
        "tabs": tabs,
        "overlay": overlay,
        // Pending git/ssh credential prompts (never their answers).
        "credentials": app.credentials.iter().map(|p| json!({
            "prompt": p.request.prompt,
            "secret": p.request.is_secret(),
            "masked": p.input.read(cx).masked,
            "helper": p.request.helper,
            "remember": p.remember,
            "cwd": p.request.cwd.as_ref().map(|d| d.display().to_string()),
        })).collect::<Vec<_>>(),
        "toasts": app.toasts.iter().map(|t| json!({
            "message": t.message,
            "error": t.is_error,
        })).collect::<Vec<_>>(),
    })
}

/// Runs one tick of the script loop: feeds queued lines, handles `wait`, and
/// executes at most one command per tick so observers run between commands.
pub fn tick(app: &mut KatanaApp, cx: &mut Context<KatanaApp>) {
    if !app.script.enabled {
        return;
    }

    let mut disconnected = false;
    if let Some(rx) = &app.script.rx {
        loop {
            match rx.try_recv() {
                Ok(line) => {
                    let trimmed = line.trim();
                    if trimmed.is_empty() || trimmed.starts_with('#') {
                        continue;
                    }
                    app.script.queue.push_back(trimmed.to_string());
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }
    }
    if disconnected {
        app.script.rx = None;
    }

    if app.script.waiting {
        if is_idle(app, cx) {
            app.script.waiting = false;
            emit(&ok(json!("idle")));
            cx.notify();
        }
        return;
    }

    if let Some(line) = app.script.queue.pop_front() {
        if line.trim() == "wait" {
            if is_idle(app, cx) {
                emit(&ok(json!("idle")));
            } else {
                app.script.waiting = true;
            }
        } else {
            let response = execute(app, &line, cx);
            emit(&response);
        }
        cx.notify();
        return;
    }

    if app.script.quit_on_end
        && !app.script.quit_issued
        && app.script.rx.is_none()
        && is_idle(app, cx)
    {
        app.script.quit_issued = true;
        emit(&ok(json!("script-complete")));
        cx.quit();
    }
}
