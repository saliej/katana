//! Branches/bookmarks, tags, and stashes/operation-log panels.

use gpui::prelude::*;
use gpui::*;

use crate::repo_sections::centered_text;
use crate::repo_view::RepoView;
use crate::settings::SplitId;
use crate::theme;
use crate::ui;
use crate::vcs::VcsKind;

impl RepoView {
    pub(crate) fn render_remotes(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let remotes = self.snapshot.remotes.clone();
        let kind = self.repo.kind;
        let count = remotes.len();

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
                    .font_weight(gpui::FontWeight::BOLD)
                    .child("Remotes"),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(theme::TEXT_DIM))
                    .child(count.to_string()),
            )
            .child(div().flex_1())
            .child(
                ui::icon_pill_button("remotes-add", ui::Icon::Remote, "Add remote", true, false)
                    .on_click(
                        cx.listener(|this, _: &ClickEvent, _window, cx| this.prompt_add_remote(cx)),
                    ),
            );

        let mut list = div()
            .id("remote-list")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll();

        if remotes.is_empty() {
            list = list.child(centered_text(
                "No remotes configured".to_string(),
                theme::TEXT_DIM,
            ));
        }

        for (ix, remote) in remotes.iter().enumerate() {
            let name_copy = remote.name.clone();
            let url_copy = remote.fetch_url.clone();
            let name_fetch = remote.name.clone();
            let name_prune = remote.name.clone();
            let name_remove = remote.name.clone();
            let mut urls = div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.))
                .gap(px(2.))
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(theme::TEXT_DIM))
                        .child("fetch"),
                )
                .child(
                    div()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(11.5))
                        .text_color(rgb(theme::TEXT))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(remote.shown_fetch_url()),
                );
            if remote.push_url != remote.fetch_url {
                urls = urls
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(theme::TEXT_DIM))
                            .child("push"),
                    )
                    .child(
                        div()
                            .font_family(theme::MONO_FONT)
                            .text_size(px(11.5))
                            .text_color(rgb(theme::TEXT_MUTED))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(remote.shown_push_url()),
                    );
            }

            let mut row = div()
                .id(("remote-row", ix))
                .flex_none()
                .px(px(14.))
                .py(px(8.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.))
                .border_b_1()
                .border_color(rgb(theme::BORDER))
                .hover(|s| s.bg(rgb(theme::BG_HOVER)))
                .child(
                    div()
                        .flex_none()
                        .px(px(5.))
                        .py(px(1.))
                        .rounded(px(4.))
                        .bg(rgb(theme::GREEN).opacity(0.16))
                        .text_color(rgb(theme::GREEN))
                        .text_size(px(9.5))
                        .font_weight(gpui::FontWeight::BOLD)
                        .child("remote"),
                )
                .child(
                    div()
                        .flex_none()
                        .w(px(110.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(px(13.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgb(theme::TEXT))
                        .child(remote.name.clone()),
                )
                .child(urls)
                .child(
                    ui::pill_button(("remote-copy", ix), "Copy", false, false).on_click(
                        cx.listener(move |this, _: &ClickEvent, _window, cx| {
                            this.copy_text("remote URL", format!("{} {}", name_copy, url_copy), cx);
                        }),
                    ),
                )
                .child(
                    ui::pill_button(("remote-fetch", ix), "Fetch", false, false).on_click(
                        cx.listener(move |this, _: &ClickEvent, _window, cx| {
                            this.fetch_remote(name_fetch.clone(), cx);
                        }),
                    ),
                );
            if kind == VcsKind::Git {
                row = row.child(
                    ui::pill_button(("remote-prune", ix), "Prune", false, false).on_click(
                        cx.listener(move |this, _: &ClickEvent, _window, cx| {
                            this.prune_remote(name_prune.clone(), cx);
                        }),
                    ),
                );
            }
            row = row.child(
                ui::pill_button(("remote-remove", ix), "Remove", false, false).on_click(
                    cx.listener(move |this, _: &ClickEvent, _window, cx| {
                        this.request_remove_remote(name_remove.clone(), cx);
                    }),
                ),
            );
            list = list.child(row);
        }

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .overflow_hidden()
            .child(header)
            .child(list)
            .into_any_element()
    }

    pub(crate) fn render_stashes(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match self.repo.kind {
            VcsKind::Git => self.render_stashes_git(cx),
            VcsKind::Jj => self.render_operations_jj(cx),
        }
    }

    /// The selected stash: its message and actions, and its changes in a
    /// file list beside the diff. Stashes are picked in the sidebar.
    fn render_stashes_git(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(stash) = self.snapshot.stashes.get(self.selected_stash).cloned() else {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.))
                .text_color(rgb(theme::TEXT_DIM))
                .child("No stashes. Right-click Stashes in the sidebar to stash your changes.")
                .into_any_element();
        };
        let index = self.selected_stash;
        let header = div()
            .flex_none()
            .h(px(42.))
            .px(px(14.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.))
            .bg(rgb(theme::BG_PANEL))
            .border_b_1()
            .border_color(rgb(theme::BORDER))
            .child(ui::icon(ui::Icon::Stash, px(16.), theme::PURPLE))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(px(13.5))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(stash.message.clone()),
            )
            .child(
                div()
                    .flex_none()
                    .font_family(theme::MONO_FONT)
                    .text_size(px(11.))
                    .text_color(rgb(theme::TEXT_DIM))
                    .child(stash.id.clone()),
            )
            .child(
                ui::pill_button("stash-apply", "Apply", false, false).on_click(cx.listener(
                    move |this, _: &ClickEvent, _window, cx| this.stash_apply(index, cx),
                )),
            )
            .child(ui::pill_button("stash-pop", "Pop", true, false).on_click(
                cx.listener(move |this, _: &ClickEvent, _window, cx| this.stash_pop(index, cx)),
            ))
            .child(
                ui::pill_button("stash-drop", "Drop", false, false).on_click(cx.listener(
                    move |this, _: &ClickEvent, _window, cx| this.request_drop_stash(index, cx),
                )),
            );

        let body: AnyElement = match self.stash_detail.as_ref() {
            Some(detail) if detail.commit == stash.commit => {
                if detail.files.is_empty() {
                    centered_text(
                        "This stash has no textual changes".to_string(),
                        theme::TEXT_DIM,
                    )
                } else {
                    let files = detail.files.clone();
                    let stale = self
                        .stash_change
                        .as_ref()
                        .is_none_or(|c| c.commit_id != stash.commit);
                    if stale {
                        self.select_stash_change(0, cx);
                    }
                    let view = self
                        .stash_change
                        .as_ref()
                        .map(|c| (c.index, c.lines.clone(), c.list.clone()));
                    self.render_diff_browser(
                        SplitId::StashFiles,
                        "stash-files",
                        true,
                        files,
                        view,
                        RepoView::select_stash_change,
                        cx,
                    )
                }
            }
            _ => centered_text("Loading stash...".to_string(), theme::CYAN),
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .overflow_hidden()
            .child(header)
            .child(div().flex_1().min_h(px(0.)).flex().flex_col().child(body))
            .into_any_element()
    }

    fn render_operations_jj(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let operations = self.snapshot.operations.clone();
        let count = operations.len();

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
                    .font_weight(gpui::FontWeight::BOLD)
                    .child("Operation log"),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(theme::TEXT_DIM))
                    .child(count.to_string()),
            )
            .child(div().flex_1())
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(theme::TEXT_DIM))
                    .child("Every jj operation is undoable"),
            )
            .child(
                ui::pill_button("op-undo", "Undo last operation", true, false)
                    .on_click(cx.listener(|this, _: &ClickEvent, _window, cx| this.jj_undo(cx))),
            );

        let mut list = div()
            .id("op-list")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll();

        if operations.is_empty() {
            list = list.child(centered_text(
                "No recorded operations".to_string(),
                theme::TEXT_DIM,
            ));
        }

        for (ix, op) in operations.iter().enumerate() {
            let row = div()
                .id(("op-row", ix))
                .flex_none()
                .h(px(38.))
                .px(px(14.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(9.))
                .border_b_1()
                .border_color(rgb(theme::BORDER))
                .when(ix == 0, |el| el.bg(rgb(theme::BG_SELECTED).opacity(0.5)))
                .hover(|s| s.bg(rgb(theme::BG_HOVER)))
                .child(
                    div()
                        .flex_none()
                        .w(px(96.))
                        .font_family(theme::MONO_FONT)
                        .text_size(px(11.))
                        .text_color(rgb(theme::PURPLE))
                        .child(op.id.chars().take(12).collect::<String>()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(px(12.))
                        .text_color(rgb(theme::TEXT_MUTED))
                        .child(op.description.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(px(11.))
                        .text_color(rgb(theme::TEXT_DIM))
                        .child(op.ago.clone()),
                );
            // By id: a refresh between drawing and clicking can shift rows.
            // The newest operation is the current state: restoring to it
            // would change nothing.
            let revert = op.id.clone();
            let row = row.child(
                ui::pill_button(("op-revert", ix), "Revert", false, false).on_click(cx.listener(
                    move |this, _: &ClickEvent, _window, cx| {
                        this.request_op_revert(revert.clone(), cx)
                    },
                )),
            );
            let row = if ix > 0 {
                let restore = op.id.clone();
                row.child(
                    ui::pill_button(("op-restore", ix), "Restore to Here", false, false).on_click(
                        cx.listener(move |this, _: &ClickEvent, _window, cx| {
                            this.request_op_restore(restore.clone(), cx)
                        }),
                    ),
                )
            } else {
                row
            };
            list = list.child(row);
        }

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .overflow_hidden()
            .child(header)
            .child(list)
            .into_any_element()
    }
}
