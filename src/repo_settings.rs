//! The Repository Settings page: the repository's author identity and
//! commit signing, its remotes (with a connection test), fetch/pull
//! behavior, background fetching, and maintenance.
//!
//! Identity, signing and fetch/pull settings live in the repository's own
//! config (`.git/config`, or jj's per-repository config); the form edits a
//! copy and Save writes only what changed. Background fetching is a Katana
//! setting kept per repository path.

use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::*;

use crate::repo_render::TextTooltip;
use crate::repo_view::{ConfirmDialog, ConfirmKind, RepoEvent, RepoView};
use crate::settings::Settings;
use crate::theme;
use crate::ui::{self, Editor};
use crate::vcs::config::{self as repo_config, RepoConfig, RepoConfigEdit};
use crate::vcs::{self, GitOp, JjOp, Op, VcsKind};

/// How often repositories with background fetching enabled are fetched.
pub const AUTO_FETCH_INTERVAL: Duration = Duration::from_secs(5 * 60);

pub(crate) struct SettingsPage {
    /// The settings as last loaded (None until the first load finishes).
    pub config: Option<RepoConfig>,
    pub loading: bool,
    pub saving: bool,
    pub error: Option<String>,
    pub name: Entity<Editor>,
    pub email: Entity<Editor>,
    pub signing_key: Entity<Editor>,
    pub sign: bool,
    pub prune_on_fetch: bool,
    pub rebase_on_pull: bool,
    pub auto_fetch: bool,
    request: u64,
    _subscriptions: Vec<Subscription>,
}

/// A remote connection test.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RemoteTest {
    Testing,
    Connected(String),
    Failed(String),
}

/// The page's switches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SettingsToggle {
    Sign,
    PruneOnFetch,
    RebaseOnPull,
    AutoFetch,
}

impl SettingsToggle {
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim() {
            "sign" => Some(Self::Sign),
            "prune" | "prune-on-fetch" => Some(Self::PruneOnFetch),
            "rebase" | "rebase-on-pull" => Some(Self::RebaseOnPull),
            "auto-fetch" => Some(Self::AutoFetch),
            _ => None,
        }
    }
}

impl RepoView {
    /// Show the settings page, loading the repository's settings (kept
    /// edits survive switching away and back).
    pub(crate) fn open_settings_page(&mut self, cx: &mut Context<Self>) {
        if self.settings_page.is_none() {
            let name = cx.new(|cx| Editor::new("Name", false, cx));
            let email = cx.new(|cx| Editor::new("Email", false, cx));
            let signing_key = cx.new(|cx| Editor::new("Signing key", false, cx));
            let subscriptions = [&name, &email, &signing_key]
                .into_iter()
                .map(|editor| cx.observe(editor, |_, _, cx| cx.notify()))
                .collect();
            self.settings_page = Some(SettingsPage {
                config: None,
                loading: false,
                saving: false,
                error: None,
                name,
                email,
                signing_key,
                sign: false,
                prune_on_fetch: true,
                rebase_on_pull: false,
                auto_fetch: cx.global::<Settings>().auto_fetch(&self.repo.path),
                request: 0,
                _subscriptions: subscriptions,
            });
        }
        if !self.settings_dirty(cx) {
            self.load_settings(cx);
        }
    }

    fn load_settings(&mut self, cx: &mut Context<Self>) {
        let Some(page) = self.settings_page.as_mut() else {
            return;
        };
        page.request += 1;
        page.loading = true;
        let request = page.request;
        let repo = self.repo.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { repo_config::load(&repo) })
                .await;
            this.update(cx, |this, cx| {
                let Some(page) = this.settings_page.as_mut() else {
                    return;
                };
                if page.request != request {
                    return;
                }
                page.loading = false;
                match result {
                    Ok(config) => {
                        page.error = None;
                        page.config = Some(config);
                        this.reset_settings_form(cx);
                    }
                    Err(err) => page.error = Some(err),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Put the loaded settings back into the form.
    pub(crate) fn reset_settings_form(&mut self, cx: &mut Context<Self>) {
        let auto_fetch = cx.global::<Settings>().auto_fetch(&self.repo.path);
        let Some(page) = self.settings_page.as_mut() else {
            return;
        };
        page.auto_fetch = auto_fetch;
        let Some(config) = page.config.clone() else {
            return;
        };
        let edit = config.edit();
        page.sign = edit.sign;
        page.prune_on_fetch = edit.prune_on_fetch;
        page.rebase_on_pull = edit.rebase_on_pull;
        let fields = [
            (
                page.name.clone(),
                edit.name,
                config.name.inherited(),
                "Name",
            ),
            (
                page.email.clone(),
                edit.email,
                config.email.inherited(),
                "Email",
            ),
            (
                page.signing_key.clone(),
                edit.signing_key,
                config.signing_key.inherited(),
                "SSH public key file, key, or GPG key id",
            ),
        ];
        for (editor, text, inherited, fallback) in fields {
            // An inherited (user-wide) value shows as the hint.
            let placeholder = match inherited {
                Some(value) => format!("{value} (inherited)"),
                None => fallback.to_string(),
            };
            editor.update(cx, |editor, cx| {
                editor.placeholder = placeholder.into();
                editor.set_text(text, cx);
            });
        }
        cx.notify();
    }

    /// The form's current values.
    pub(crate) fn settings_edit(&self, cx: &App) -> Option<RepoConfigEdit> {
        let page = self.settings_page.as_ref()?;
        Some(RepoConfigEdit {
            name: page.name.read(cx).text().to_string(),
            email: page.email.read(cx).text().to_string(),
            sign: page.sign,
            signing_key: page.signing_key.read(cx).text().to_string(),
            prune_on_fetch: page.prune_on_fetch,
            rebase_on_pull: page.rebase_on_pull,
        })
    }

    /// The form differs from the saved settings.
    pub(crate) fn settings_dirty(&self, cx: &App) -> bool {
        let Some(page) = self.settings_page.as_ref() else {
            return false;
        };
        let Some(config) = &page.config else {
            return false;
        };
        let Some(edit) = self.settings_edit(cx) else {
            return false;
        };
        let trimmed = RepoConfigEdit {
            name: edit.name.trim().to_string(),
            email: edit.email.trim().to_string(),
            signing_key: edit.signing_key.trim().to_string(),
            ..edit
        };
        trimmed != config.edit()
            || page.auto_fetch != cx.global::<Settings>().auto_fetch(&self.repo.path)
    }

    pub(crate) fn toggle_setting(&mut self, toggle: SettingsToggle, cx: &mut Context<Self>) {
        let Some(page) = self.settings_page.as_mut() else {
            return;
        };
        let flag = match toggle {
            SettingsToggle::Sign => &mut page.sign,
            SettingsToggle::PruneOnFetch => &mut page.prune_on_fetch,
            SettingsToggle::RebaseOnPull => &mut page.rebase_on_pull,
            SettingsToggle::AutoFetch => &mut page.auto_fetch,
        };
        *flag = !*flag;
        cx.notify();
    }

    pub(crate) fn save_settings(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.settings_edit(cx) else {
            return;
        };
        let Some(page) = self.settings_page.as_mut() else {
            return;
        };
        if page.saving {
            return;
        }
        let Some(before) = page.config.clone() else {
            return;
        };
        // Report a bad value now instead of after a round trip.
        let config_changed = match repo_config::changes(self.repo.kind, &before, &edit) {
            Ok(changes) => !changes.is_empty(),
            Err(err) => {
                self.emit_toast(err, true, cx);
                return;
            }
        };
        let auto_fetch = page.auto_fetch;
        cx.global_mut::<Settings>()
            .set_auto_fetch(&self.repo.path, auto_fetch);
        if !config_changed {
            self.emit_toast("Repository settings saved".to_string(), false, cx);
            cx.notify();
            return;
        }
        page.saving = true;
        cx.notify();
        let repo = self.repo.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { repo_config::save(&repo, &before, &edit) })
                .await;
            this.update(cx, |this, cx| {
                if let Some(page) = this.settings_page.as_mut() {
                    page.saving = false;
                }
                match result {
                    Ok(_) => this.emit_toast("Repository settings saved".to_string(), false, cx),
                    Err(err) => this.emit_toast(err, true, cx),
                }
                // Show what is stored now (also after a partial failure).
                this.load_settings(cx);
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn test_remote(&mut self, name: String, cx: &mut Context<Self>) {
        if self.remote_tests.get(&name) == Some(&RemoteTest::Testing) {
            return;
        }
        let Some(url) = self
            .snapshot
            .remotes
            .iter()
            .find(|r| r.name == name)
            .map(|r| r.fetch_url.clone())
        else {
            return;
        };
        self.remote_tests.insert(name.clone(), RemoteTest::Testing);
        cx.notify();
        let repo = self.repo.clone();
        cx.spawn(async move |this, cx| {
            let test_name = name.clone();
            let result = cx
                .background_spawn(async move { repo_config::test_remote(&repo, &test_name, &url) })
                .await;
            this.update(cx, |this, cx| {
                let status = match result {
                    Ok(message) => RemoteTest::Connected(message),
                    Err(err) => {
                        crate::askpass::note_failure(&err);
                        RemoteTest::Failed(first_line(&err))
                    }
                };
                this.remote_tests.insert(name, status);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn rebuild_commit_graph(&mut self, cx: &mut Context<Self>) {
        if self.repo.kind == VcsKind::Git {
            self.run_op(
                "Rebuild commit graph",
                Op::Git(GitOp::WriteCommitGraph),
                false,
                cx,
            );
        }
    }

    pub(crate) fn request_close_repo(&mut self, cx: &mut Context<Self>) {
        let tab = cx.entity();
        cx.emit(RepoEvent::Confirm(ConfirmDialog {
            title: "Remove repository from Katana".to_string(),
            message: format!(
                "Close `{}`? Its files and history on disk are not touched; open it again any time.",
                self.repo_name()
            ),
            confirm_label: "Remove".to_string(),
            kind: ConfirmKind::CloseRepo { tab },
        }));
    }

    /// Fetch in the background when the repository asks for it and the
    /// interval has passed. Quiet: no busy state, and only the first of a
    /// run of failures is reported.
    pub(crate) fn maybe_auto_fetch(&mut self, cx: &mut Context<Self>) {
        if !cx.global::<Settings>().auto_fetch(&self.repo.path)
            || self.background_fetch
            || self.operation.is_some()
            || !self.loaded
            || self.snapshot.remotes.is_empty()
            || self.last_auto_fetch.elapsed() < AUTO_FETCH_INTERVAL
        {
            return;
        }
        self.last_auto_fetch = Instant::now();
        self.background_fetch = true;
        let op = match self.repo.kind {
            VcsKind::Git => Op::Git(GitOp::Fetch),
            VcsKind::Jj => Op::Jj(JjOp::GitFetch),
        };
        let repo = self.repo.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    crate::askpass::without_prompts(|| vcs::run_op(&repo, &op))
                })
                .await;
            this.update(cx, |this, cx| {
                this.background_fetch = false;
                this.after_own_activity(cx);
                match result {
                    Ok(_) => this.auto_fetch_failed = false,
                    Err(err) => {
                        crate::askpass::note_failure(&err);
                        if !this.auto_fetch_failed {
                            this.emit_toast(
                                format!("Background fetch failed: {}", first_line(&err)),
                                true,
                                cx,
                            );
                        }
                        this.auto_fetch_failed = true;
                    }
                }
                if this.operation.is_none() {
                    this.refresh_auto(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    // ------------------------------------------------------------------
    // Rendering
    // ------------------------------------------------------------------

    pub(crate) fn render_settings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.settings_page.is_none() {
            self.open_settings_page(cx);
        }
        let dirty = self.settings_dirty(cx);
        let kind = self.repo.kind;
        let repo_name = self.repo_name();
        let Some(page) = self.settings_page.as_ref() else {
            return div().into_any_element();
        };
        let busy = page.saving || page.loading;
        let config_label = match kind {
            VcsKind::Git => ".git/config",
            VcsKind::Jj => "jj repo config",
        };

        let header = div()
            .flex_none()
            .h(px(42.))
            .px(px(14.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .bg(rgb(theme::BG_PANEL))
            .border_b_1()
            .border_color(rgb(theme::BORDER))
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(FontWeight::BOLD)
                    .child("Repository Settings"),
            )
            .child(
                div()
                    .px(px(6.))
                    .py(px(1.))
                    .rounded(px(4.))
                    .bg(rgb(theme::BG_SELECTED))
                    .font_family(theme::MONO_FONT)
                    .text_size(px(11.))
                    .text_color(rgb(theme::TEXT_MUTED))
                    .child(config_label),
            )
            .when(page.saving, |el| {
                el.child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(theme::TEXT_DIM))
                        .child("Saving..."),
                )
            })
            .child(div().flex_1())
            .child(
                ui::pill_button("settings-reset", "Reset", false, !dirty || busy).on_click(
                    cx.listener(|this, _: &ClickEvent, _window, cx| this.reset_settings_form(cx)),
                ),
            )
            .child(
                ui::pill_button("settings-save", "Save Settings", true, !dirty || busy).on_click(
                    cx.listener(|this, _: &ClickEvent, _window, cx| this.save_settings(cx)),
                ),
            );

        let mut body = div()
            .w_full()
            .max_w(px(880.))
            .px(px(24.))
            .py(px(20.))
            .flex()
            .flex_col()
            .gap(px(26.));

        if let Some(err) = &page.error {
            body = body.child(
                div()
                    .p(px(10.))
                    .rounded(px(6.))
                    .bg(rgb(theme::TOAST_ERROR_BG))
                    .border_1()
                    .border_color(rgb(theme::TOAST_ERROR_BORDER))
                    .text_size(px(12.))
                    .child(format!("Could not read the repository settings: {err}")),
            );
        }

        // Author & Signing
        let signing_note = match kind {
            VcsKind::Git => "Sign new commits (commit.gpgsign). An SSH key sets gpg.format to ssh.",
            VcsKind::Jj => "Sign commits you create or rewrite (signing.behavior = \"own\").",
        };
        let identity = card()
            .child(
                div()
                    .p(px(16.))
                    .flex()
                    .flex_row()
                    .gap(px(16.))
                    .child(labeled_input(
                        "Author Name",
                        ui::input_view(page.name.clone(), window, cx, None, px(30.)),
                    ))
                    .child(labeled_input(
                        "Author Email",
                        ui::input_view(page.email.clone(), window, cx, None, px(30.)),
                    )),
            )
            .child(toggle_row(
                "Sign commits",
                signing_note,
                SettingsToggle::Sign,
                page.sign,
                cx,
            ))
            .child(div().px(px(16.)).pb(px(16.)).child(labeled_input(
                "Signing Key",
                ui::input_view(page.signing_key.clone(), window, cx, None, px(30.)),
            )));
        body = body.child(section(
            "Author & Signing",
            format!(
                "The identity and signing used for commits in {repo_name}. Empty fields use your global settings."
            ),
            None,
            identity,
        ));

        // Remotes
        let add_remote = ui::icon_pill_button(
            "settings-add-remote",
            ui::Icon::Remote,
            "Add Remote",
            false,
            false,
        )
        .on_click(cx.listener(|this, _: &ClickEvent, _window, cx| this.prompt_add_remote(cx)))
        .into_any_element();
        body = body.child(section(
            "Remotes",
            "Upstream repositories used by Fetch, Pull and Push.".to_string(),
            Some(add_remote),
            self.render_remote_table(cx),
        ));

        // Workflow & Sync
        let page = self.settings_page.as_ref().expect("settings page");
        let mut workflow = card();
        if kind == VcsKind::Git {
            workflow = workflow
                .child(toggle_row(
                    "Prune stale remote-tracking branches on Fetch",
                    "Removes local copies of branches deleted on the remote (fetch.prune).",
                    SettingsToggle::PruneOnFetch,
                    page.prune_on_fetch,
                    cx,
                ))
                .child(divider())
                .child(toggle_row(
                    "Rebase local commits on Pull",
                    "Keeps history linear (pull.rebase); when off, Pull only fast-forwards.",
                    SettingsToggle::RebaseOnPull,
                    page.rebase_on_pull,
                    cx,
                ))
                .child(divider());
        }
        workflow = workflow.child(toggle_row(
            "Background auto-fetch",
            "Fetches every 5 minutes while Katana is open, without interrupting your work.",
            SettingsToggle::AutoFetch,
            page.auto_fetch,
            cx,
        ));
        body = body.child(section(
            "Workflow & Sync",
            "How Katana fetches and pulls.".to_string(),
            None,
            workflow,
        ));

        // Danger Zone
        let mut danger = card();
        if kind == VcsKind::Git {
            danger = danger
                .child(action_row(
                    "Rebuild Commit Graph",
                    "Rewrites Git's commit-graph file, which speeds up loading history.",
                    ui::pill_button(
                        "settings-commit-graph",
                        "Rebuild Graph",
                        false,
                        self.operation.is_some(),
                    )
                    .on_click(cx.listener(|this, _: &ClickEvent, _window, cx| {
                        this.rebuild_commit_graph(cx)
                    }))
                    .into_any_element(),
                ))
                .child(divider());
        }
        danger = danger.child(action_row(
            "Remove Repository from Katana",
            "Closes this tab. Files on disk are untouched.",
            danger_button("settings-remove-repo", "Remove Repo")
                .on_click(
                    cx.listener(|this, _: &ClickEvent, _window, cx| this.request_close_repo(cx)),
                )
                .into_any_element(),
        ));
        body = body
            .child(div().h(px(1.)).bg(rgb(theme::BORDER)))
            .child(section_with_color(
                "Danger Zone",
                "Maintenance and removal.".to_string(),
                None,
                danger,
                theme::RED,
            ));

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(theme::BG))
            .child(header)
            .child(
                div()
                    .id("settings-scroll")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .child(body),
            )
            .into_any_element()
    }

    fn render_remote_table(&self, cx: &mut Context<Self>) -> Div {
        let mut table = card().child(
            div()
                .px(px(16.))
                .py(px(8.))
                .flex()
                .flex_row()
                .gap(px(12.))
                .bg(rgb(theme::BG_PANEL_ALT))
                .text_size(px(11.5))
                .text_color(rgb(theme::TEXT_MUTED))
                .child(div().w(px(110.)).flex_none().child("Name"))
                .child(div().flex_1().child("Fetch / Push URL"))
                .child(div().w(px(150.)).flex_none().child("Status"))
                .child(div().w(px(130.)).flex_none().child("Action")),
        );
        if self.snapshot.remotes.is_empty() {
            return table.child(
                div()
                    .px(px(16.))
                    .py(px(14.))
                    .text_size(px(12.5))
                    .text_color(rgb(theme::TEXT_DIM))
                    .child("No remotes configured."),
            );
        }
        for (ix, remote) in self.snapshot.remotes.iter().enumerate() {
            let (status, color) = match self.remote_tests.get(&remote.name) {
                None => ("Not tested".to_string(), theme::TEXT_DIM),
                Some(RemoteTest::Testing) => ("Testing...".to_string(), theme::TEXT_MUTED),
                Some(RemoteTest::Connected(message)) => (message.clone(), theme::GREEN),
                Some(RemoteTest::Failed(err)) => (err.clone(), theme::RED),
            };
            let testing = self.remote_tests.get(&remote.name) == Some(&RemoteTest::Testing);
            let mut urls = div()
                .flex_1()
                .min_w(px(0.))
                .flex()
                .flex_col()
                .gap(px(2.))
                .font_family(theme::MONO_FONT)
                .text_size(px(12.))
                .child(truncated(remote.shown_fetch_url(), theme::TEXT));
            if remote.push_url != remote.fetch_url && !remote.push_url.is_empty() {
                urls = urls.child(truncated(
                    format!("push: {}", remote.shown_push_url()),
                    theme::TEXT_MUTED,
                ));
            }
            let test_name = remote.name.clone();
            let remove_name = remote.name.clone();
            table = table.child(
                div()
                    .id(("settings-remote", ix))
                    .px(px(16.))
                    .py(px(10.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.))
                    .border_t_1()
                    .border_color(rgb(theme::BORDER))
                    .child(
                        div()
                            .w(px(110.))
                            .flex_none()
                            .font_family(theme::MONO_FONT)
                            .text_size(px(12.))
                            .text_color(rgb(theme::ACCENT_BRIGHT))
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(remote.name.clone()),
                    )
                    .child(urls)
                    .child(
                        div()
                            .id(("settings-remote-status", ix))
                            .w(px(150.))
                            .flex_none()
                            .text_size(px(12.))
                            .text_color(rgb(color))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .tooltip({
                                let full: SharedString = status.clone().into();
                                move |_window, cx| cx.new(|_| TextTooltip(full.clone())).into()
                            })
                            .child(status),
                    )
                    .child(
                        div()
                            .w(px(130.))
                            .flex_none()
                            .flex()
                            .flex_row()
                            .gap(px(6.))
                            .child(
                                ui::pill_button(("settings-test", ix), "Test", false, testing)
                                    .on_click(cx.listener(
                                        move |this, _: &ClickEvent, _window, cx| {
                                            this.test_remote(test_name.clone(), cx)
                                        },
                                    )),
                            )
                            .child(
                                ui::pill_button(("settings-remove", ix), "Remove", false, false)
                                    .on_click(cx.listener(
                                        move |this, _: &ClickEvent, _window, cx| {
                                            this.request_remove_remote(remove_name.clone(), cx)
                                        },
                                    )),
                            ),
                    ),
            );
        }
        table
    }
}

fn first_line(text: &str) -> String {
    let text = text.trim();
    let line = text
        .lines()
        .rev()
        .find(|l| l.starts_with("fatal:") || l.starts_with("error:") || l.starts_with("Error:"))
        .or_else(|| text.lines().next())
        .unwrap_or(text);
    line.trim().to_string()
}

fn card() -> Div {
    div()
        .flex()
        .flex_col()
        .rounded(px(8.))
        .border_1()
        .border_color(rgb(theme::BORDER))
        .bg(rgb(theme::BG_PANEL))
        .overflow_hidden()
}

fn divider() -> Div {
    div().h(px(1.)).bg(rgb(theme::BORDER))
}

fn section(title: &str, description: String, action: Option<AnyElement>, content: Div) -> Div {
    section_with_color(title, description, action, content, theme::TEXT)
}

fn section_with_color(
    title: &str,
    description: String,
    action: Option<AnyElement>,
    content: Div,
    color: u32,
) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(
            div()
                .flex()
                .flex_row()
                .items_end()
                .gap(px(12.))
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .child(
                            div()
                                .text_size(px(16.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(color))
                                .child(title.to_string()),
                        )
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(rgb(theme::TEXT_MUTED))
                                .child(description),
                        ),
                )
                .children(action),
        )
        .child(content)
}

fn labeled_input(label: &'static str, input: AnyElement) -> Div {
    div()
        .flex_1()
        .min_w(px(0.))
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
            div()
                .text_size(px(12.))
                .text_color(rgb(theme::TEXT_MUTED))
                .child(label),
        )
        .child(input)
}

fn toggle_row(
    title: &'static str,
    description: &'static str,
    toggle: SettingsToggle,
    on: bool,
    cx: &mut Context<RepoView>,
) -> Div {
    let id = match toggle {
        SettingsToggle::Sign => "settings-toggle-sign",
        SettingsToggle::PruneOnFetch => "settings-toggle-prune",
        SettingsToggle::RebaseOnPull => "settings-toggle-rebase",
        SettingsToggle::AutoFetch => "settings-toggle-auto-fetch",
    };
    div()
        .px(px(16.))
        .py(px(12.))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(16.))
        .child(text_block(title, description))
        .child(ui::switch(id, on).on_click(
            cx.listener(move |this, _: &ClickEvent, _window, cx| this.toggle_setting(toggle, cx)),
        ))
}

fn action_row(title: &'static str, description: &'static str, button: AnyElement) -> Div {
    div()
        .px(px(16.))
        .py(px(12.))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(16.))
        .child(text_block(title, description))
        .child(button)
}

fn text_block(title: &'static str, description: &'static str) -> Div {
    div()
        .flex_1()
        .min_w(px(0.))
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(
            div()
                .text_size(px(13.))
                .text_color(rgb(theme::TEXT))
                .child(title),
        )
        .child(
            div()
                .text_size(px(12.))
                .text_color(rgb(theme::TEXT_MUTED))
                .child(description),
        )
}

fn truncated(text: String, color: u32) -> Div {
    div()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .text_color(rgb(color))
        .child(text)
}

fn danger_button(id: &'static str, label: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .px(px(10.))
        .py(px(4.))
        .rounded(px(6.))
        .bg(rgb(theme::TOAST_ERROR_BORDER))
        .text_color(rgb(theme::TEXT))
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .hover(|s| s.bg(rgb(theme::RED)).text_color(rgb(theme::BG)))
        .child(label)
}

#[cfg(test)]
mod tests {
    use super::{SettingsToggle, first_line};

    #[test]
    fn reports_the_fatal_line() {
        let err = "Warning: Permanently added 'host'\nfatal: Could not read from remote repository.\n\nPlease make sure you have the correct access rights";
        assert_eq!(
            first_line(err),
            "fatal: Could not read from remote repository."
        );
        assert_eq!(first_line("  plain message \nmore"), "plain message");
    }

    #[test]
    fn parses_toggle_names() {
        assert_eq!(SettingsToggle::parse("sign"), Some(SettingsToggle::Sign));
        assert_eq!(
            SettingsToggle::parse("prune"),
            Some(SettingsToggle::PruneOnFetch)
        );
        assert_eq!(
            SettingsToggle::parse("rebase-on-pull"),
            Some(SettingsToggle::RebaseOnPull)
        );
        assert_eq!(
            SettingsToggle::parse("auto-fetch"),
            Some(SettingsToggle::AutoFetch)
        );
        assert_eq!(SettingsToggle::parse("x"), None);
    }
}
