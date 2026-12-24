//! Top-level rendering for `KatanaApp`: tab bar, welcome screen, overlays, toasts.
use std::path::Path;

use crate::app::{
    KatanaApp, Overlay, SelectTab1, SelectTab2, SelectTab3, SelectTab4, SelectTab5, SelectTab6,
    SelectTab7, SelectTab8, SelectTab9,
};
use crate::theme;
use crate::ui;
use crate::vcs::{self, Commit, VcsKind};
use gpui::prelude::*;
use gpui::*;

impl Render for KatanaApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(handle) = self.pending_focus.take() {
            window.focus(&handle, cx);
        }

        let content: AnyElement = match self.active_view() {
            Some(view) => div().size_full().child(view).into_any_element(),
            None => self.render_welcome(cx),
        };

        let overlay = self
            .overlay
            .clone()
            .map(|overlay| self.render_overlay(overlay, window, cx));

        let tab_bar = self.render_tab_bar(cx);

        let mut root = div()
            .id("katana-root")
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(theme::BG))
            .text_color(rgb(theme::TEXT))
            .font_family(theme::UI_FONT)
            .on_action(cx.listener(Self::on_quit))
            .on_action(cx.listener(Self::on_refresh))
            .on_action(cx.listener(Self::on_new_tab))
            .on_action(cx.listener(Self::on_close_tab))
            .on_action(cx.listener(Self::on_next_tab))
            .on_action(cx.listener(Self::on_prev_tab))
            .on_action(cx.listener(Self::on_palette))
            .on_action(cx.listener(Self::on_prev_commit))
            .on_action(cx.listener(Self::on_next_commit))
            .on_action(cx.listener(Self::on_dismiss))
            .on_action(cx.listener(Self::on_palette_next_category))
            .on_action(cx.listener(Self::on_commit_changes))
            .on_action(cx.listener(Self::on_enter))
            .on_action(cx.listener(Self::on_editor_up))
            .on_action(cx.listener(Self::on_editor_down))
            .on_action(cx.listener(Self::on_select_tab1))
            .on_action(cx.listener(Self::on_select_tab2))
            .on_action(cx.listener(Self::on_select_tab3))
            .on_action(cx.listener(Self::on_select_tab4))
            .on_action(cx.listener(Self::on_select_tab5))
            .on_action(cx.listener(Self::on_select_tab6))
            .on_action(cx.listener(Self::on_select_tab7))
            .on_action(cx.listener(Self::on_select_tab8))
            .on_action(cx.listener(Self::on_select_tab9))
            .child(tab_bar)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_hidden()
                    .child(content),
            );

        if let Some(overlay) = overlay {
            root = root.child(overlay);
        }
        // Credential prompts go above everything: git is waiting.
        if !self.credentials.is_empty() {
            root = root.child(self.render_credential(window, cx));
        }

        let toasts = self.render_toasts();
        if !toasts.is_empty() {
            root = root.child(
                div()
                    .absolute()
                    .bottom(px(34.))
                    .right(px(14.))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .children(toasts),
            );
        }

        root.into_any_element()
    }
}

impl KatanaApp {
    fn render_tab_bar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        struct TabInfo {
            index: usize,
            name: String,
            kind: VcsKind,
            busy: bool,
        }

        let infos: Vec<TabInfo> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(index, tab)| {
                let view = tab.view.clone();
                let repo = view.read(cx);
                let _ = view;
                TabInfo {
                    index,
                    name: repo.repo_name(),
                    kind: repo.repo.kind,
                    busy: repo.is_busy(),
                }
            })
            .collect();

        let active = self.active;
        let mut tabs_row = div()
            .id("tab-strip")
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .flex_1()
            .min_w(px(0.))
            .overflow_x_scroll();

        for info in infos {
            let color = match info.kind {
                VcsKind::Git => theme::ACCENT,
                VcsKind::Jj => theme::PURPLE,
            };
            let is_active = info.index == active;
            let index = info.index;
            let close_index = info.index;
            let tab = div()
                .id(("tab", index))
                .flex_none()
                .h(px(30.))
                .px(px(8.))
                .rounded(px(6.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .border_1()
                .cursor_pointer()
                .text_size(px(12.))
                .when(is_active, |el| {
                    el.bg(rgb(theme::TAB_ACTIVE_BG))
                        .border_color(rgb(theme::BORDER_STRONG))
                        .text_color(rgb(theme::TEXT))
                })
                .when(!is_active, |el| {
                    el.bg(rgb(theme::BG_PANEL))
                        .border_color(rgb(theme::BG_PANEL))
                        .text_color(rgb(theme::TEXT_MUTED))
                        .hover(|s| s.bg(rgb(theme::BG_HOVER)).text_color(rgb(theme::TEXT)))
                })
                .child(ui::icon(ui::Icon::Repository, px(14.), color))
                .child(
                    div()
                        .max_w(px(160.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(info.name.clone()),
                )
                .when(info.busy, |el| {
                    el.child(
                        div()
                            .text_size(px(10.))
                            .text_color(rgb(theme::CYAN))
                            .child("●"),
                    )
                })
                .child(
                    div()
                        .id(("tab-close", index))
                        .flex_none()
                        .w(px(18.))
                        .h(px(18.))
                        .rounded(px(4.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(12.))
                        .text_color(rgb(theme::TEXT_DIM))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(theme::BG_HOVER)).text_color(rgb(theme::RED)))
                        .child("×")
                        .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                            cx.stop_propagation();
                            this.close_tab(close_index, cx);
                        })),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                    this.switch_tab(index, cx);
                }));
            tabs_row = tabs_row.child(tab);
        }

        tabs_row = tabs_row.child(
            div()
                .id("tab-add")
                .flex_none()
                .w(px(26.))
                .h(px(26.))
                .rounded(px(6.))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(16.))
                .text_color(rgb(theme::TEXT_MUTED))
                .cursor_pointer()
                .hover(|s| s.bg(rgb(theme::BG_HOVER)).text_color(rgb(theme::TEXT)))
                .child("+")
                .on_click(
                    cx.listener(|this, _: &ClickEvent, _window, cx| this.open_repo_dialog(cx)),
                ),
        );

        div()
            .flex_none()
            .h(px(40.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .px(px(8.))
            .bg(rgb(theme::BG_PANEL))
            .border_b_1()
            .border_color(rgb(theme::BORDER))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .px(px(4.))
                    .child(ui::icon::brand_mark(px(20.)))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(theme::TEXT))
                            .child("KATANA"),
                    )
                    .child(
                        div()
                            .id("app-version")
                            .text_size(px(11.))
                            .text_color(rgb(theme::TEXT_DIM))
                            .child(crate::version::display()),
                    )
                    .child(div().w(px(1.)).h(px(16.)).bg(rgb(theme::BORDER))),
            )
            .child(tabs_row)
            .child(
                ui::pill_button("tab-palette", "Commands · Ctrl+P", false, false).on_click(
                    cx.listener(|this, _: &ClickEvent, _window, cx| this.toggle_palette(cx)),
                ),
            )
            .child(
                ui::pill_button("tab-help", "?", false, false).on_click(cx.listener(
                    |this, _: &ClickEvent, _window, cx| {
                        this.overlay = Some(Overlay::Help);
                        cx.notify();
                    },
                )),
            )
            .into_any_element()
    }

    fn render_welcome(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let mut col = div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(10.))
            .bg(rgb(theme::BG))
            .child(ui::icon::app_icon(px(128.)))
            .child(div().h(px(8.)))
            // The vermilion rule over the wordmark, as on the brand sheet.
            .child(div().w(px(28.)).h(px(3.)).bg(rgb(theme::ACCENT)))
            .child(
                div()
                    .text_size(px(44.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(theme::TEXT))
                    .child("KATANA"),
            )
            .child(
                div()
                    .text_size(px(15.))
                    .text_color(rgb(theme::TEXT_MUTED))
                    .child("A fast Git & Jujutsu client with tabbed repositories"),
            )
            .child(div().h(px(12.)))
            .child(
                ui::icon_pill_button(
                    "welcome-open",
                    ui::Icon::Repository,
                    "Open Repository…",
                    true,
                    false,
                )
                .on_click(
                    cx.listener(|this, _: &ClickEvent, _window, cx| this.open_repo_dialog(cx)),
                ),
            )
            .child(
                ui::pill_button("welcome-cwd", "Use Current Directory", false, false).on_click(
                    cx.listener(|this, _: &ClickEvent, _window, cx| this.open_current_dir(cx)),
                ),
            );

        if let Some(err) = self.welcome_error.clone() {
            col = col.child(
                div()
                    .mt(px(8.))
                    .max_w(px(560.))
                    .text_size(px(12.))
                    .text_color(rgb(theme::RED))
                    .child(err),
            );
        }

        col.child(
            div()
                .mt(px(20.))
                .text_size(px(11.))
                .text_color(rgb(theme::TEXT_DIM))
                .child("Tip: pass one or more repository paths on the command line to open tabs."),
        )
        .into_any_element()
    }

    fn render_overlay(
        &mut self,
        overlay: Overlay,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match overlay {
            Overlay::Palette => self.render_palette_overlay(window, cx),
            Overlay::OpenRepo(dialog) => self.render_open_overlay(
                dialog.path_input,
                dialog.current_dir,
                dialog.dirs,
                dialog.error,
                window,
                cx,
            ),
            Overlay::AddRemote(dialog) => self.render_add_remote_overlay(dialog, window, cx),
            Overlay::Clone(dialog) => self.render_clone_overlay(dialog, window, cx),
            Overlay::Describe(dialog) => self.render_describe_overlay(dialog, window, cx),
            Overlay::Files(dialog) => self.render_files_overlay(dialog, window, cx),
            Overlay::Push(dialog) => self.render_push_overlay(dialog, window, cx),
            Overlay::Pull(dialog) => self.render_pull_overlay(dialog, cx),
            Overlay::InteractiveRebase(dialog) => self.render_rebase_overlay(dialog, window, cx),
            Overlay::Blame(dialog) => {
                let dialog = crate::app::BlameDialog {
                    path: dialog.path,
                    lines: dialog.lines,
                };
                self.render_blame_overlay(dialog, window, cx)
            }
            Overlay::FileHistory(dialog) => {
                self.render_file_history_overlay(dialog.path, dialog.commits, window, cx)
            }
            Overlay::CommandLog => self.render_command_log_overlay(window, cx),
            Overlay::Prompt(dialog) => {
                let input = ui::input_view(dialog.input.clone(), window, cx, None, px(34.));
                let panel = div()
                    .w(px(480.))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .p(px(16.))
                    .rounded(px(12.))
                    .bg(rgb(theme::BG_ELEVATED))
                    .border_1()
                    .border_color(rgb(theme::BORDER_STRONG))
                    .shadow_lg()
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(gpui::FontWeight::BOLD)
                            .child(dialog.title),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(theme::TEXT_MUTED))
                            .child(dialog.description),
                    )
                    .child(input)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                ui::pill_button("prompt-cancel", "Cancel", false, false).on_click(
                                    cx.listener(|this, _: &ClickEvent, _window, cx| {
                                        this.overlay = None;
                                        cx.notify();
                                    }),
                                ),
                            )
                            .child(
                                ui::pill_button(
                                    "prompt-confirm",
                                    dialog.confirm_label,
                                    true,
                                    false,
                                )
                                .on_click(cx.listener(
                                    |this, _: &ClickEvent, _window, cx| this.submit_prompt(cx),
                                )),
                            ),
                    );
                modal_backdrop(panel.into_any_element())
            }
            Overlay::Confirm(dialog) => {
                let dialog_focus = self.dialog_focus.clone();
                let panel = div()
                    .id("confirm-modal")
                    .key_context("Modal")
                    .track_focus(&dialog_focus)
                    .w(px(460.))
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .p(px(18.))
                    .rounded(px(12.))
                    .bg(rgb(theme::BG_ELEVATED))
                    .border_1()
                    .border_color(rgb(theme::BORDER_STRONG))
                    .shadow_lg()
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(gpui::FontWeight::BOLD)
                            .child(dialog.title),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(rgb(theme::TEXT_MUTED))
                            .child(dialog.message),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                ui::pill_button("confirm-cancel", "Cancel", false, false).on_click(
                                    cx.listener(|this, _: &ClickEvent, _window, cx| {
                                        this.overlay = None;
                                        cx.notify();
                                    }),
                                ),
                            )
                            .child(
                                div()
                                    .id("confirm-accept")
                                    .px(px(10.))
                                    .py(px(4.))
                                    .rounded(px(6.))
                                    .bg(rgb(theme::RED))
                                    .text_color(rgb(theme::BG))
                                    .text_size(px(12.))
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(rgb(theme::RED).opacity(0.85)))
                                    .child(dialog.confirm_label)
                                    .on_click(cx.listener(|this, _: &ClickEvent, _window, cx| {
                                        this.accept_confirm(cx)
                                    })),
                            ),
                    );
                modal_backdrop(panel.into_any_element())
            }
            Overlay::Help => self.render_help_overlay(cx),
        }
    }

    fn render_palette_overlay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use crate::app::PaletteCategory;
        let items = self.filtered_palette_items(cx);
        let len = items.len();
        let selection = if len == 0 {
            0
        } else {
            self.palette_selection.min(len - 1)
        };
        let active_category = self.palette_category;

        // Category filter tabs.
        let tab = |id: &'static str, label: &'static str, category: Option<PaletteCategory>| {
            let active = active_category == category;
            div()
                .id(id)
                .px(px(8.))
                .py(px(2.))
                .rounded(px(4.))
                .text_size(px(12.))
                .when(active, |el| {
                    el.bg(rgb(theme::BG_SELECTED)).text_color(rgb(theme::TEXT))
                })
                .when(!active, |el| {
                    el.text_color(rgb(theme::TEXT_MUTED))
                        .cursor_pointer()
                        .hover(|s| s.text_color(rgb(theme::TEXT)))
                })
                .child(label)
                .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                    this.set_palette_category(category, cx)
                }))
        };
        let mut tabs = div()
            .flex_none()
            .h(px(30.))
            .px(px(12.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .border_b_1()
            .border_color(rgb(theme::BORDER))
            .child(tab("palette-cat-all", "All", None));
        for category in PaletteCategory::ALL {
            tabs = tabs.child(tab(
                match category {
                    PaletteCategory::Git => "palette-cat-git",
                    PaletteCategory::Branches => "palette-cat-branches",
                    PaletteCategory::Views => "palette-cat-views",
                    PaletteCategory::Repos => "palette-cat-repos",
                },
                category.label(),
                Some(category),
            ));
        }
        tabs = tabs.child(div().flex_1()).child(
            div()
                .font_family(theme::MONO_FONT)
                .text_size(px(11.))
                .text_color(rgb(theme::TEXT_DIM))
                .child(format!("{len} commands")),
        );

        let mut rows = div()
            .id("palette-list")
            .flex()
            .flex_col()
            .max_h(px(400.))
            .overflow_y_scroll();

        if items.is_empty() {
            rows = rows.child(
                div()
                    .p(px(16.))
                    .text_size(px(12.))
                    .text_color(rgb(theme::TEXT_DIM))
                    .child("No matching commands"),
            );
        }

        let mut section = None;
        for (ix, item) in items.iter().enumerate() {
            let category = item.category();
            if section != Some(category) {
                section = Some(category);
                rows = rows.child(
                    div()
                        .flex_none()
                        .h(px(28.))
                        .px(px(14.))
                        .flex()
                        .items_center()
                        .bg(rgb(theme::BG_PANEL))
                        .border_b_1()
                        .border_color(rgb(theme::BORDER))
                        .text_size(px(11.5))
                        .text_color(rgb(theme::TEXT_MUTED))
                        .child(category.heading()),
                );
            }
            let id = item.id;
            let enabled = item.enabled;
            let shortcut = item.shortcut;
            let selected = ix == selection;
            let glyph = match category {
                PaletteCategory::Git => ui::Icon::Commit,
                PaletteCategory::Branches => ui::Icon::Branch,
                PaletteCategory::Views => ui::Icon::History,
                PaletteCategory::Repos => ui::Icon::Repository,
            };
            let row = div()
                .id(("palette-item", ix))
                .flex_none()
                .min_h(px(36.))
                .px(px(14.))
                .py(px(6.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.))
                .cursor_pointer()
                .border_b_1()
                .border_color(rgb(theme::BORDER))
                .when(selected, |el| el.bg(rgb(theme::BG_SELECTED)))
                .when(!selected, |el| el.hover(|s| s.bg(rgb(theme::BG_HOVER))))
                .when(!enabled, |el| el.opacity(0.4))
                .child(ui::icon(
                    glyph,
                    px(14.),
                    if selected {
                        theme::ACCENT
                    } else {
                        theme::TEXT_DIM
                    },
                ))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w(px(0.))
                        .gap(px(1.))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.))
                                .overflow_hidden()
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(px(13.))
                                        .text_color(rgb(theme::TEXT))
                                        .child(format!("{}: {}", category.label(), item.label)),
                                )
                                .when_some(item.context.clone(), |el, context| {
                                    el.child(
                                        div()
                                            .min_w(px(0.))
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .font_family(theme::MONO_FONT)
                                            .text_size(px(12.))
                                            .text_color(rgb(theme::ACCENT_BRIGHT))
                                            .child(context),
                                    )
                                }),
                        )
                        .when(selected, |el| {
                            el.child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(theme::TEXT_DIM))
                                    .child(item.detail.clone()),
                            )
                        }),
                )
                .when(!shortcut.is_empty(), |el| el.child(key_chip(shortcut)))
                .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                    if enabled {
                        this.run_command(id, cx);
                    }
                }));
            rows = rows.child(row);
        }

        let input = ui::input_view(self.palette_input.clone(), window, cx, None, px(32.));
        let hint = |key: &'static str, label: &'static str| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(5.))
                .child(key_chip(key))
                .child(label)
        };
        let panel = div()
            .w(px(680.))
            .max_h(px(560.))
            .flex()
            .flex_col()
            .rounded(px(10.))
            .bg(rgb(theme::BG_PANEL_ALT))
            .border_1()
            .border_color(rgb(theme::BORDER_STRONG))
            .shadow_lg()
            .overflow_hidden()
            .child(
                div()
                    .flex_none()
                    .p(px(8.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .border_b_1()
                    .border_color(rgb(theme::BORDER))
                    .child(div().flex_1().child(input))
                    .child(key_chip("Esc")),
            )
            .child(tabs)
            .child(rows)
            .child(
                div()
                    .flex_none()
                    .px(px(14.))
                    .py(px(7.))
                    .border_t_1()
                    .border_color(rgb(theme::BORDER))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(14.))
                    .text_size(px(11.))
                    .text_color(rgb(theme::TEXT_DIM))
                    .child(hint("Up/Down", "navigate"))
                    .child(hint("Enter", "run"))
                    .child(hint("Tab", "filter"))
                    .child(div().flex_1())
                    .child(hint("Esc", "close")),
            );

        div()
            .id("palette-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .bg(rgba(0x000000a8))
            .flex()
            .justify_center()
            .items_start()
            .pt(px(80.))
            .child(panel)
            .into_any_element()
    }

    /// The browsed folder as clickable path segments: each ancestor opens
    /// that folder; the current folder is shown last, highlighted.
    fn render_breadcrumbs(current_dir: &Path, cx: &mut Context<Self>) -> AnyElement {
        let crumbs = crate::app::breadcrumbs(current_dir);
        let last = crumbs.len().saturating_sub(1);
        let mut row = div()
            .id("open-breadcrumbs")
            .flex_none()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .px(px(10.))
            .py(px(4.))
            .text_size(px(12.));
        for (ix, (label, target)) in crumbs.into_iter().enumerate() {
            // The root label is already a separator ("/" or "C:\").
            if ix > 1 {
                row = row.child(
                    div()
                        .px(px(1.))
                        .text_color(rgb(theme::TEXT_DIM))
                        .child(std::path::MAIN_SEPARATOR_STR),
                );
            }
            let segment = div()
                .id(("crumb", ix))
                .px(px(4.))
                .py(px(1.))
                .rounded(px(4.))
                .child(label);
            row = row.child(if ix == last {
                segment
                    .text_color(rgb(theme::TEXT))
                    .font_weight(gpui::FontWeight::MEDIUM)
            } else {
                segment
                    .text_color(rgb(theme::TEXT_MUTED))
                    .cursor_pointer()
                    .hover(|s| {
                        s.bg(rgb(theme::BG_HOVER))
                            .text_color(rgb(theme::ACCENT_BRIGHT))
                    })
                    .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                        this.navigate_dialog(target.clone(), cx)
                    }))
            });
        }
        row.into_any_element()
    }

    fn render_open_overlay(
        &mut self,
        path_input: Entity<ui::Editor>,
        current_dir: std::path::PathBuf,
        dirs: Vec<crate::app::DirEntryInfo>,
        error: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let input = ui::input_view(path_input, window, cx, None, px(32.));

        let mut list = div()
            .id("open-list")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll();

        if let Some(parent) = current_dir.parent().map(Path::to_path_buf) {
            let parent_for_click = parent.clone();
            list = list.child(
                div()
                    .id("dir-parent")
                    .flex_none()
                    .h(px(32.))
                    .px(px(14.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(theme::BG_HOVER)))
                    .text_size(px(12.))
                    .text_color(rgb(theme::TEXT_MUTED))
                    .child("..")
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(theme::TEXT_DIM))
                            .child("Parent folder"),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                        this.navigate_dialog(parent_for_click.clone(), cx)
                    })),
            );
        }

        if dirs.is_empty() {
            list = list.child(
                div()
                    .p(px(20.))
                    .text_size(px(12.))
                    .text_color(rgb(theme::TEXT_DIM))
                    .child("No subfolders here"),
            );
        }

        for (ix, entry) in dirs.iter().enumerate() {
            let path_for_row = entry.path.clone();
            let mut row = div()
                .id(("dir-row", ix))
                .flex_none()
                .h(px(34.))
                .px(px(14.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .cursor_pointer()
                .hover(|s| s.bg(rgb(theme::BG_HOVER)))
                .child(
                    div()
                        .flex_none()
                        .text_size(px(11.))
                        .text_color(rgb(theme::TEXT_DIM))
                        .child("▸"),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(px(13.))
                        .text_color(rgb(theme::TEXT))
                        .child(entry.name.clone()),
                );

            if let Some(kind) = entry.kind {
                let color = match kind {
                    VcsKind::Git => theme::ACCENT,
                    VcsKind::Jj => theme::PURPLE,
                };
                let open_path = entry.path.clone();
                row = row.child(ui::vcs_badge(kind.short_label(), color)).child(
                    ui::pill_button(("dir-open", ix), "Open", true, false).on_click(cx.listener(
                        move |this, _: &ClickEvent, _window, cx| {
                            cx.stop_propagation();
                            this.open_repo(
                                vcs::Repo {
                                    path: open_path.clone(),
                                    kind,
                                },
                                cx,
                            );
                        },
                    )),
                );
            }

            row = row.on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                this.navigate_dialog(path_for_row.clone(), cx)
            }));
            list = list.child(row);
        }

        let mut panel = div()
            .w(px(680.))
            .h(px(540.))
            .flex()
            .flex_col()
            .rounded(px(12.))
            .bg(rgb(theme::BG_ELEVATED))
            .border_1()
            .border_color(rgb(theme::BORDER_STRONG))
            .shadow_lg()
            .overflow_hidden()
            .child(
                div()
                    .flex_none()
                    .px(px(14.))
                    .py(px(10.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .border_b_1()
                    .border_color(rgb(theme::BORDER))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .child(
                                div()
                                    .text_size(px(15.))
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .child("Open Repository"),
                            )
                            .child(div().flex_1())
                            .child(
                                ui::pill_button("open-cancel", "Cancel", false, false).on_click(
                                    cx.listener(|this, _: &ClickEvent, _window, cx| {
                                        this.overlay = None;
                                        cx.notify();
                                    }),
                                ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.))
                            .child(div().flex_1().min_w(px(0.)).child(input))
                            .child(ui::pill_button("open-go", "Go", false, false).on_click(
                                cx.listener(|this, _: &ClickEvent, _window, cx| {
                                    this.submit_open_dialog(cx)
                                }),
                            ))
                            .child(
                                ui::pill_button("open-here", "Open This Folder", true, false)
                                    .on_click(cx.listener(|this, _: &ClickEvent, _window, cx| {
                                        this.open_dialog_current(cx)
                                    })),
                            ),
                    ),
            );

        if let Some(err) = error {
            panel = panel.child(
                div()
                    .flex_none()
                    .px(px(14.))
                    .py(px(6.))
                    .text_size(px(12.))
                    .text_color(rgb(theme::RED))
                    .child(err),
            );
        }

        panel = panel
            .child(Self::render_breadcrumbs(&current_dir, cx))
            .child(list)
            .child(
                div()
                    .flex_none()
                    .px(px(14.))
                    .py(px(6.))
                    .border_t_1()
                    .border_color(rgb(theme::BORDER))
                    .text_size(px(10.5))
                    .text_color(rgb(theme::TEXT_DIM))
                    .child("Click a folder to enter it · GIT/JJ badges mark repositories"),
            );

        modal_backdrop(panel.into_any_element())
    }

    fn render_help_overlay(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let shortcuts = [
            ("Ctrl+P", "Command palette"),
            ("Ctrl+R", "Refresh active repository"),
            ("Ctrl+T", "Open repository in a new tab"),
            ("Ctrl+W", "Close current tab"),
            ("Ctrl+Tab / Ctrl+Shift+Tab", "Cycle through tabs"),
            ("Ctrl+1 … Ctrl+9", "Jump to tab"),
            ("Up / Down", "Navigate commits"),
            ("Ctrl+Enter", "Commit"),
            ("Esc", "Close palette / dialog"),
            ("Ctrl+Q", "Quit"),
        ];
        let mut rows = div().flex().flex_col().gap(px(6.));
        for (key, desc) in shortcuts {
            rows = rows.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_none()
                            .w(px(190.))
                            .text_size(px(11.5))
                            .text_color(rgb(theme::ACCENT))
                            .child(key),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(theme::TEXT_MUTED))
                            .child(desc),
                    ),
            );
        }

        let panel = div()
            .w(px(520.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(18.))
            .rounded(px(12.))
            .bg(rgb(theme::BG_ELEVATED))
            .border_1()
            .border_color(rgb(theme::BORDER_STRONG))
            .shadow_lg()
            .child(
                div()
                    .text_size(px(15.))
                    .font_weight(gpui::FontWeight::BOLD)
                    .child("Keyboard shortcuts"),
            )
            .child(rows)
            .child(div().flex().flex_row().justify_end().child(
                ui::pill_button("help-close", "Close", true, false).on_click(cx.listener(
                    |this, _: &ClickEvent, _window, cx| {
                        this.overlay = None;
                        cx.notify();
                    },
                )),
            ));

        modal_backdrop(panel.into_any_element())
    }

    fn render_toasts(&self) -> Vec<AnyElement> {
        self.toasts
            .iter()
            .map(|toast| {
                let bg = if toast.is_error {
                    theme::TOAST_ERROR_BG
                } else {
                    theme::TOAST_OK_BG
                };
                let border = if toast.is_error {
                    theme::TOAST_ERROR_BORDER
                } else {
                    theme::TOAST_OK_BORDER
                };
                let fg = if toast.is_error {
                    theme::RED
                } else {
                    theme::GREEN
                };
                div()
                    .max_w(px(460.))
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(rgb(bg))
                    .border_1()
                    .border_color(rgb(border))
                    .text_color(rgb(fg))
                    .text_size(px(12.))
                    .whitespace_normal()
                    .shadow_lg()
                    .child(toast.message.clone())
                    .into_any_element()
            })
            .collect()
    }

    pub(crate) fn on_select_tab1(
        &mut self,
        _: &SelectTab1,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.on_select_tab(0, window, cx);
    }

    pub(crate) fn on_select_tab2(
        &mut self,
        _: &SelectTab2,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.on_select_tab(1, window, cx);
    }

    pub(crate) fn on_select_tab3(
        &mut self,
        _: &SelectTab3,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.on_select_tab(2, window, cx);
    }

    pub(crate) fn on_select_tab4(
        &mut self,
        _: &SelectTab4,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.on_select_tab(3, window, cx);
    }

    pub(crate) fn on_select_tab5(
        &mut self,
        _: &SelectTab5,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.on_select_tab(4, window, cx);
    }

    pub(crate) fn on_select_tab6(
        &mut self,
        _: &SelectTab6,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.on_select_tab(5, window, cx);
    }

    pub(crate) fn on_select_tab7(
        &mut self,
        _: &SelectTab7,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.on_select_tab(6, window, cx);
    }

    pub(crate) fn on_select_tab8(
        &mut self,
        _: &SelectTab8,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.on_select_tab(7, window, cx);
    }

    pub(crate) fn on_select_tab9(
        &mut self,
        _: &SelectTab9,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.on_select_tab(8, window, cx);
    }
}

impl KatanaApp {
    fn render_push_overlay(
        &mut self,
        dialog: crate::app::PushDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use crate::app::PushOption;
        let check = |id: &'static str,
                     label: &'static str,
                     detail: &'static str,
                     on: bool,
                     option: PushOption,
                     cx: &mut Context<Self>| {
            div()
                .id(id)
                .flex()
                .flex_row()
                .items_start()
                .gap(px(8.))
                .cursor_pointer()
                .child(
                    div()
                        .mt(px(2.))
                        .size(px(14.))
                        .flex_none()
                        .rounded(px(3.))
                        .border_1()
                        .border_color(rgb(if on {
                            theme::ACCENT
                        } else {
                            theme::BORDER_STRONG
                        }))
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(on, |el| el.child(ui::check_mark(theme::ACCENT))),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .child(div().text_size(px(12.5)).child(label))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(rgb(theme::TEXT_DIM))
                                .child(detail),
                        ),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                    this.toggle_push_option(option, cx)
                }))
        };
        let force = dialog.force;
        let panel = div()
            .w(px(520.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(16.))
            .rounded(px(12.))
            .bg(rgb(theme::BG_ELEVATED))
            .border_1()
            .border_color(rgb(theme::BORDER_STRONG))
            .shadow_lg()
            .child(
                div()
                    .text_size(px(15.))
                    .font_weight(gpui::FontWeight::BOLD)
                    .child(format!("Push '{}'", dialog.branch)),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(theme::TEXT_DIM))
                    .child("To (remote/branch)"),
            )
            .child(ui::input_view(dialog.target, window, cx, None, px(34.)))
            .child(check(
                "push-force",
                "Force (with lease)",
                "Replace the remote branch, but only if nobody pushed since your last fetch.",
                dialog.force,
                PushOption::Force,
                cx,
            ))
            .child(check(
                "push-tags",
                "Include tags",
                "Also push annotated tags on the pushed commits (--follow-tags).",
                dialog.tags,
                PushOption::Tags,
                cx,
            ))
            .child(check(
                "push-upstream",
                "Set as upstream",
                "Track this remote branch from now on.",
                dialog.set_upstream,
                PushOption::SetUpstream,
                cx,
            ))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        ui::pill_button("push-cancel", "Cancel", false, false).on_click(
                            cx.listener(|this, _: &ClickEvent, _window, cx| {
                                this.overlay = None;
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        ui::icon_pill_button(
                            "push-submit",
                            ui::Icon::Push,
                            if force { "Force Push" } else { "Push" },
                            true,
                            false,
                        )
                        .on_click(
                            cx.listener(|this, _: &ClickEvent, _window, cx| this.submit_push(cx)),
                        ),
                    ),
            );
        modal_backdrop(panel.into_any_element())
    }

    fn render_pull_overlay(
        &mut self,
        dialog: crate::app::PullDialog,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use crate::app::{PullMenu, PullOption};
        const LABEL_W: f32 = 64.;
        const FIELD_W: f32 = 404.;
        let label = |text: &'static str| {
            div()
                .w(px(LABEL_W))
                .flex_none()
                .flex()
                .justify_end()
                .text_size(px(12.5))
                .text_color(rgb(theme::TEXT_MUTED))
                .child(text)
        };
        let row = |name: &'static str, content: AnyElement| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.))
                .child(label(name))
                .child(content)
        };
        // A field that opens a list of choices below it.
        let dropdown = |id: &'static str,
                        icon: ui::Icon,
                        value: String,
                        placeholder: &'static str,
                        menu: PullMenu,
                        choices: Vec<String>,
                        cx: &mut Context<Self>| {
            let open = dialog.menu == Some(menu);
            let empty = value.is_empty();
            let field = div()
                .id(id)
                .w(px(FIELD_W))
                .h(px(30.))
                .px(px(10.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .rounded(px(6.))
                .bg(rgb(theme::BG_INPUT))
                .border_1()
                .border_color(rgb(if open {
                    theme::ACCENT
                } else {
                    theme::BORDER_STRONG
                }))
                .cursor_pointer()
                .child(ui::icon(icon, px(14.), theme::TEXT_MUTED))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .text_size(px(12.5))
                        .text_color(rgb(if empty { theme::TEXT_DIM } else { theme::TEXT }))
                        .child(if empty {
                            placeholder.to_string()
                        } else {
                            value.clone()
                        }),
                )
                .child(ui::disclosure(true, true))
                .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                    // Not the dialog's click-away handler too.
                    cx.stop_propagation();
                    this.toggle_pull_menu(Some(menu), cx)
                }));
            let list = open.then(|| {
                let mut list = div()
                    .id(("pull-menu", menu as usize))
                    .occlude()
                    .w(px(FIELD_W))
                    .max_h(px(240.))
                    .overflow_y_scroll()
                    .py(px(4.))
                    .flex()
                    .flex_col()
                    .rounded(px(6.))
                    .bg(rgb(theme::BG_ELEVATED))
                    .border_1()
                    .border_color(rgb(theme::BORDER_STRONG))
                    .shadow_lg();
                if choices.is_empty() {
                    list = list.child(
                        div()
                            .px(px(10.))
                            .py(px(5.))
                            .text_size(px(12.5))
                            .text_color(rgb(theme::TEXT_DIM))
                            .child("No remote branches; Fetch first"),
                    );
                }
                for (ix, choice) in choices.into_iter().enumerate() {
                    let selected = choice == value;
                    let pick = choice.clone();
                    list = list.child(
                        div()
                            .id((id, ix))
                            .px(px(10.))
                            .py(px(5.))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.))
                            .cursor_pointer()
                            .text_size(px(12.5))
                            .when(selected, |el| el.bg(rgb(theme::BG_SELECTED)))
                            .hover(|s| s.bg(rgb(theme::BG_HOVER)))
                            .child(
                                div()
                                    .w(px(13.))
                                    .flex_none()
                                    .when(selected, |el| el.child(ui::check_mark(theme::ACCENT))),
                            )
                            .child(choice)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                                cx.stop_propagation();
                                match menu {
                                    PullMenu::Remote => this.select_pull_remote(&pick, cx),
                                    PullMenu::Branch => this.select_pull_branch(&pick, cx),
                                };
                            })),
                    );
                }
                // Anchored at the wrapper's top-left: open just below the field.
                deferred(anchored().offset(point(px(0.), px(34.))).child(list)).with_priority(20)
            });
            div()
                .flex()
                .flex_col()
                .child(field)
                .when_some(list, |el, list| el.child(list))
                .into_any_element()
        };
        let check = |id: &'static str,
                     text: &'static str,
                     on: bool,
                     option: PullOption,
                     cx: &mut Context<Self>| {
            div()
                .id(id)
                .ml(px(LABEL_W + 10.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .cursor_pointer()
                .child(
                    div()
                        .size(px(14.))
                        .flex_none()
                        .rounded(px(3.))
                        .border_1()
                        .border_color(rgb(if on {
                            theme::ACCENT
                        } else {
                            theme::BORDER_STRONG
                        }))
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(on, |el| el.child(ui::check_mark(theme::ACCENT))),
                )
                .child(div().text_size(px(12.5)).child(text))
                .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                    this.toggle_pull_option(option, cx)
                }))
        };

        let subtitle = if dialog.rebase {
            "Pull a remote branch and rebase your local branch onto it"
        } else {
            "Pull a remote branch and merge it into your local branch"
        };
        let remote_field = dropdown(
            "pull-remote",
            ui::Icon::Remote,
            dialog.remote.clone(),
            "Choose a remote",
            PullMenu::Remote,
            dialog.remotes.clone(),
            cx,
        );
        let branch_choices: Vec<String> = dialog
            .remote_branches()
            .into_iter()
            .map(str::to_string)
            .collect();
        let branch_field = dropdown(
            "pull-branch",
            ui::Icon::Branch,
            dialog.branch.clone(),
            "No remote branches; Fetch first",
            PullMenu::Branch,
            branch_choices,
            cx,
        );
        let into = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .px(px(10.))
            .child(ui::icon(ui::Icon::Branch, px(14.), theme::TEXT_MUTED))
            .child(div().text_size(px(12.5)).child(dialog.into.clone()))
            .into_any_element();
        let can_pull = !dialog.branch.is_empty();
        let dialog_focus = self.dialog_focus.clone();
        let panel = div()
            .id("pull-modal")
            .key_context("Modal")
            .track_focus(&dialog_focus)
            .w(px(520.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(18.))
            .rounded(px(12.))
            .bg(rgb(theme::BG_ELEVATED))
            .border_1()
            .border_color(rgb(theme::BORDER_STRONG))
            .shadow_lg()
            // A click elsewhere in the dialog closes an open list.
            .on_click(
                cx.listener(|this, _: &ClickEvent, _window, cx| this.toggle_pull_menu(None, cx)),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(14.))
                    .child(
                        div()
                            .size(px(44.))
                            .flex_none()
                            .rounded(px(10.))
                            .bg(rgb(theme::ACCENT_SOFT))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(ui::icon(ui::Icon::Pull, px(24.), theme::ACCENT_BRIGHT)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(15.))
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .child("Pull"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme::TEXT_DIM))
                                    .child(subtitle),
                            ),
                    ),
            )
            .child(row("Remote:", remote_field))
            .child(row("Branch:", branch_field))
            .child(row("Into:", into))
            .child(check(
                "pull-rebase",
                "Rebase instead of merge",
                dialog.rebase,
                PullOption::Rebase,
                cx,
            ))
            .child(check(
                "pull-autostash",
                "Stash and reapply local changes",
                dialog.autostash,
                PullOption::Autostash,
                cx,
            ))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        ui::pill_button("pull-cancel", "Cancel", false, false).on_click(
                            cx.listener(|this, _: &ClickEvent, _window, cx| {
                                this.overlay = None;
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        ui::icon_pill_button(
                            "pull-submit",
                            ui::Icon::Pull,
                            "Pull",
                            true,
                            !can_pull,
                        )
                        .on_click(
                            cx.listener(|this, _: &ClickEvent, _window, cx| this.submit_pull(cx)),
                        ),
                    ),
            );
        modal_backdrop(panel.into_any_element())
    }

    fn render_files_overlay(
        &mut self,
        dialog: crate::app::FilesDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ticked = dialog.checked.iter().filter(|c| **c).count();
        let mut list = div()
            .id("files-choice")
            .max_h(px(280.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .border_1()
            .border_color(rgb(theme::BORDER))
            .rounded(px(6.));
        for (ix, (entry, checked)) in dialog.files.iter().zip(&dialog.checked).enumerate() {
            let checked = *checked;
            list = list.child(
                div()
                    .id(("file-choice", ix))
                    .px(px(10.))
                    .py(px(5.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(theme::BG_HOVER)))
                    .child(
                        div()
                            .size(px(14.))
                            .flex_none()
                            .rounded(px(3.))
                            .border_1()
                            .border_color(rgb(if checked {
                                theme::ACCENT
                            } else {
                                theme::BORDER_STRONG
                            }))
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(checked, |el| el.child(ui::check_mark(theme::ACCENT))),
                    )
                    .child(
                        div()
                            .font_family(theme::MONO_FONT)
                            .text_size(px(12.))
                            .child(entry.label.clone()),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                        this.toggle_file_choice(ix, cx)
                    })),
            );
        }
        let panel = div()
            .w(px(560.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(16.))
            .rounded(px(12.))
            .bg(rgb(theme::BG_ELEVATED))
            .border_1()
            .border_color(rgb(theme::BORDER_STRONG))
            .shadow_lg()
            .child(
                div()
                    .text_size(px(15.))
                    .font_weight(gpui::FontWeight::BOLD)
                    .child(format!("Split or squash files of {}", dialog.rev.chars().take(8).collect::<String>())),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(theme::TEXT_MUTED))
                    .child("Tick files, then Split Off (they stay in this change, which takes the description below; the rest moves to a new change on top, keeping the current description), or Squash them into the parent."),
            )
            .child(list)
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(theme::TEXT_DIM))
                    .child("Description (Split Off only)"),
            )
            .child(ui::input_view(dialog.message, window, cx, None, px(32.)))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(11.5))
                            .text_color(rgb(theme::TEXT_DIM))
                            .child(format!("{ticked} of {} ticked", dialog.files.len())),
                    )
                    .child(
                        ui::pill_button("files-cancel", "Cancel", false, false).on_click(
                            cx.listener(|this, _: &ClickEvent, _window, cx| {
                                this.overlay = None;
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        ui::pill_button("files-squash", "Squash Into Parent", false, ticked == 0)
                            .on_click(cx.listener(|this, _: &ClickEvent, _window, cx| {
                                this.submit_files(false, cx)
                            })),
                    )
                    .child(
                        ui::pill_button("files-split", "Split Off", true, ticked == 0).on_click(
                            cx.listener(|this, _: &ClickEvent, _window, cx| this.submit_files(true, cx)),
                        ),
                    ),
            );
        modal_backdrop(panel.into_any_element())
    }

    fn render_describe_overlay(
        &mut self,
        dialog: crate::app::DescribeDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let panel = div()
            .w(px(600.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(16.))
            .rounded(px(12.))
            .bg(rgb(theme::BG_ELEVATED))
            .border_1()
            .border_color(rgb(theme::BORDER_STRONG))
            .shadow_lg()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(gpui::FontWeight::BOLD)
                            .child("Describe change"),
                    )
                    .child(
                        div()
                            .font_family(theme::MONO_FONT)
                            .text_size(px(12.))
                            .text_color(rgb(theme::PURPLE))
                            .child(dialog.label),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(theme::TEXT_MUTED))
                    .child("The first line is the summary. Ctrl+Enter saves; an empty description clears it."),
            )
            .child(ui::text_area_view(dialog.input, window, cx, None, px(220.)))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        ui::pill_button("describe-cancel", "Cancel", false, false).on_click(
                            cx.listener(|this, _: &ClickEvent, _window, cx| {
                                this.overlay = None;
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        ui::pill_button("describe-save", "Save", true, false).on_click(
                            cx.listener(|this, _: &ClickEvent, _window, cx| this.submit_describe(cx)),
                        ),
                    ),
            );
        modal_backdrop(panel.into_any_element())
    }

    fn render_add_remote_overlay(
        &mut self,
        dialog: crate::app::AddRemoteDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let label = |text: &'static str| {
            div()
                .text_size(px(11.))
                .text_color(rgb(theme::TEXT_DIM))
                .child(text)
        };
        let mut panel = div()
            .w(px(520.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(16.))
            .rounded(px(12.))
            .bg(rgb(theme::BG_ELEVATED))
            .border_1()
            .border_color(rgb(theme::BORDER_STRONG))
            .shadow_lg()
            .child(
                div()
                    .text_size(px(15.))
                    .font_weight(gpui::FontWeight::BOLD)
                    .child("Add Remote"),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(theme::TEXT_MUTED))
                    .child(
                        "Paste the repository's URL; the name is how Katana and git refer to it.",
                    ),
            )
            .child(label("Name"))
            .child(ui::input_view(dialog.name_input, window, cx, None, px(34.)))
            .child(label("URL"))
            .child(ui::input_view(dialog.url_input, window, cx, None, px(34.)));
        if let Some(err) = dialog.error {
            panel = panel.child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(theme::RED))
                    .child(err),
            );
        }
        panel = panel.child(
            div()
                .flex()
                .flex_row()
                .justify_end()
                .gap(px(8.))
                .child(
                    ui::pill_button("add-remote-cancel", "Cancel", false, false).on_click(
                        cx.listener(|this, _: &ClickEvent, _window, cx| {
                            this.overlay = None;
                            cx.notify();
                        }),
                    ),
                )
                .child(
                    ui::icon_pill_button(
                        "add-remote-submit",
                        ui::Icon::Remote,
                        "Add Remote",
                        true,
                        false,
                    )
                    .on_click(
                        cx.listener(|this, _: &ClickEvent, _window, cx| this.submit_add_remote(cx)),
                    ),
                ),
        );
        modal_backdrop(panel.into_any_element())
    }

    fn render_rebase_overlay(
        &mut self,
        dialog: crate::app::RebaseDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use crate::vcs::RebaseAction;
        let count = dialog.rows.len();
        let branch = dialog
            .branch
            .clone()
            .map(|b| format!("'{b}'"))
            .unwrap_or_else(|| "the detached HEAD".to_string());
        let mut rows = div()
            .id("rebase-rows")
            .track_scroll(&dialog.scroll)
            .flex()
            .flex_col()
            .max_h(px(440.))
            .overflow_y_scroll()
            .border_1()
            .border_color(rgb(theme::BORDER))
            .rounded(px(8.));
        for (ix, row) in dialog.rows.iter().enumerate() {
            let dropped = row.action == RebaseAction::Drop;
            let mut actions = div().flex().flex_row().gap(px(3.)).flex_none();
            for action in RebaseAction::ALL {
                actions = actions.child(
                    ui::pill_button(
                        SharedString::from(format!("rebase-{}-{ix}", action.name())),
                        action.label(),
                        row.action == action,
                        false,
                    )
                    .on_click(cx.listener(
                        move |this, _: &ClickEvent, _window, cx| {
                            this.set_rebase_action(ix, action, cx)
                        },
                    )),
                );
            }
            let line = div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .child(
                    ui::pill_button(("rebase-up", ix), "Up", false, ix == 0).on_click(cx.listener(
                        move |this, _: &ClickEvent, _window, cx| this.move_rebase_row(ix, true, cx),
                    )),
                )
                .child(
                    ui::pill_button(("rebase-down", ix), "Down", false, ix + 1 == count).on_click(
                        cx.listener(move |this, _: &ClickEvent, _window, cx| {
                            this.move_rebase_row(ix, false, cx)
                        }),
                    ),
                )
                .child(actions)
                .child(
                    div()
                        .flex_none()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(11.5))
                        .text_color(rgb(theme::HASH))
                        .child(row.commit.short_id.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(px(12.5))
                        .text_color(rgb(if dropped {
                            theme::TEXT_DIM
                        } else {
                            theme::TEXT
                        }))
                        .when(dropped, |el| el.line_through())
                        .child(row.commit.summary().to_string()),
                );
            let mut cell = div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .px(px(10.))
                .py(px(6.))
                .when(ix > 0, |el| {
                    el.border_t_1().border_color(rgb(theme::BORDER))
                })
                .child(line);
            if row.action == RebaseAction::Reword {
                cell = cell.child(ui::text_area_view(
                    row.message.clone(),
                    window,
                    cx,
                    None,
                    px(78.),
                ));
            }
            if row.action.melds() {
                let into = if row.action == RebaseAction::Squash {
                    "Melds into the commit below, keeping both messages."
                } else {
                    "Melds into the commit below, keeping only its message."
                };
                cell = cell.child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(theme::TEXT_DIM))
                        .child(into),
                );
            }
            rows = rows.child(cell);
        }
        let mut panel = div()
            .w(px(820.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(16.))
            .rounded(px(12.))
            .bg(rgb(theme::BG_ELEVATED))
            .border_1()
            .border_color(rgb(theme::BORDER_STRONG))
            .shadow_lg()
            .child(
                div()
                    .text_size(px(15.))
                    .font_weight(gpui::FontWeight::BOLD)
                    .child("Interactive Rebase"),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(theme::TEXT_MUTED))
                    .child(format!(
                        "Rewrite {count} commit{} on {branch}, newest first. Move commits up or down to reorder them.",
                        if count == 1 { "" } else { "s" }
                    )),
            );
        if dialog.pushed > 0 {
            panel = panel.child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(theme::YELLOW))
                    .child(format!(
                        "{} of these commits {} already on a remote branch: pushing the result needs a force push.",
                        dialog.pushed,
                        if dialog.pushed == 1 { "is" } else { "are" }
                    )),
            );
        }
        panel = panel.child(rows);
        if let Some(err) = dialog.error {
            panel = panel.child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(theme::RED))
                    .child(err),
            );
        }
        panel = panel.child(
            div()
                .flex()
                .flex_row()
                .justify_end()
                .gap(px(8.))
                .child(
                    ui::pill_button("rebase-cancel", "Cancel", false, false).on_click(cx.listener(
                        |this, _: &ClickEvent, _window, cx| {
                            this.overlay = None;
                            if let Some(view) = this.active_view() {
                                this.pending_focus = Some(view.read(cx).focus_handle());
                            }
                            cx.notify();
                        },
                    )),
                )
                .child(
                    ui::icon_pill_button(
                        "rebase-submit",
                        ui::Icon::History,
                        "Start Rebase",
                        true,
                        false,
                    )
                    .on_click(
                        cx.listener(|this, _: &ClickEvent, _window, cx| this.submit_rebase(cx)),
                    ),
                ),
        );
        modal_backdrop(panel.into_any_element())
    }

    fn render_clone_overlay(
        &mut self,
        dialog: crate::app::CloneDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let crate::app::CloneDialog {
            url_input,
            dest_input,
            error,
            busy,
            submodules,
        } = dialog;
        let url_view = ui::input_view(url_input, window, cx, None, px(34.));
        let dest_view = ui::input_view(dest_input, window, cx, None, px(34.));
        let mut panel = div()
            .w(px(560.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(16.))
            .rounded(px(12.))
            .bg(rgb(theme::BG_ELEVATED))
            .border_1()
            .border_color(rgb(theme::BORDER_STRONG))
            .shadow_lg()
            .child(
                div()
                    .text_size(px(15.))
                    .font_weight(gpui::FontWeight::BOLD)
                    .child("Clone Repository"),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(theme::TEXT_MUTED))
                    .child("Clone a Git repository with `git clone` and open it in a new tab."),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(theme::TEXT_DIM))
                    .child("Remote URL"),
            )
            .child(url_view)
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(theme::TEXT_DIM))
                    .child("Destination folder (optional — derived from the URL)"),
            )
            .child(dest_view)
            .child(
                div()
                    .id("clone-submodules")
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .text_color(rgb(theme::TEXT_MUTED))
                    .child(
                        div()
                            .size(px(14.))
                            .rounded(px(3.))
                            .border_1()
                            .border_color(rgb(if submodules {
                                theme::ACCENT
                            } else {
                                theme::BORDER_STRONG
                            }))
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(submodules, |el| el.child(ui::check_mark(theme::ACCENT))),
                    )
                    .child("Clone submodules too")
                    .on_click(cx.listener(|this, _: &ClickEvent, _window, cx| {
                        if let Some(Overlay::Clone(dialog)) = &mut this.overlay {
                            dialog.submodules = !dialog.submodules;
                            cx.notify();
                        }
                    })),
            );

        if let Some(err) = error {
            panel = panel.child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(theme::RED))
                    .child(err),
            );
        }
        if busy {
            panel = panel.child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(theme::CYAN))
                    .child("Cloning…"),
            );
        }

        panel = panel.child(
            div()
                .flex()
                .flex_row()
                .justify_end()
                .gap(px(8.))
                .child(
                    ui::pill_button("clone-cancel", "Cancel", false, busy).on_click(cx.listener(
                        move |this, _: &ClickEvent, _window, cx| {
                            this.overlay = None;
                            cx.notify();
                        },
                    )),
                )
                .child(
                    ui::icon_pill_button("clone-submit", ui::Icon::Remote, "Clone", true, busy)
                        .on_click(
                            cx.listener(|this, _: &ClickEvent, _window, cx| this.submit_clone(cx)),
                        ),
                ),
        );
        modal_backdrop(panel.into_any_element())
    }

    fn render_blame_overlay(
        &mut self,
        dialog: crate::app::BlameDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let _ = window;
        let count = dialog.lines.len();
        let mut rows = div()
            .id("blame-list")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll();

        if dialog.lines.is_empty() {
            rows = rows.child(
                div()
                    .p(px(20.))
                    .text_size(px(12.))
                    .text_color(rgb(theme::TEXT_DIM))
                    .child("No blame information available"),
            );
        }

        for (ix, line) in dialog.lines.iter().enumerate().take(5000) {
            let row = div()
                .id(("blame-row", ix))
                .flex_none()
                .h(px(20.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .px(px(10.))
                .when(line.uncommitted, |el| {
                    el.bg(rgb(theme::YELLOW).opacity(0.07))
                })
                .child(
                    div()
                        .flex_none()
                        .w(px(46.))
                        .flex()
                        .justify_end()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(11.))
                        .text_color(rgb(theme::TEXT_DIM))
                        .child(line.line_no.to_string()),
                )
                .child(
                    div()
                        .flex_none()
                        .w(px(72.))
                        .font_family(theme::MONO_FONT)
                        .text_size(px(11.))
                        .text_color(rgb(if line.uncommitted {
                            theme::YELLOW
                        } else {
                            theme::HASH
                        }))
                        .child(line.commit.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .w(px(150.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(px(11.))
                        .text_color(rgb(theme::TEXT_MUTED))
                        .child(line.author.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .w(px(110.))
                        .font_family(theme::MONO_FONT)
                        .text_size(px(10.5))
                        .text_color(rgb(theme::TEXT_DIM))
                        .child(line.date.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(12.))
                        .text_color(rgb(theme::TEXT))
                        .child(line.content.clone()),
                );
            rows = rows.child(row);
        }

        let panel = div()
            .w(px(1140.))
            .h(px(740.))
            .flex()
            .flex_col()
            .rounded(px(12.))
            .bg(rgb(theme::BG_ELEVATED))
            .border_1()
            .border_color(rgb(theme::BORDER_STRONG))
            .shadow_lg()
            .overflow_hidden()
            .child(
                div()
                    .flex_none()
                    .px(px(14.))
                    .py(px(10.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .border_b_1()
                    .border_color(rgb(theme::BORDER))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(gpui::FontWeight::BOLD)
                            .child(format!("Blame — {}", dialog.path)),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(theme::TEXT_DIM))
                            .child(format!("{count} lines")),
                    )
                    .child(div().flex_1())
                    .child(
                        ui::pill_button("blame-close", "Close", false, false).on_click(
                            cx.listener(|this, _: &ClickEvent, _window, cx| {
                                this.overlay = None;
                                cx.notify();
                            }),
                        ),
                    ),
            )
            .child(rows);
        modal_backdrop(panel.into_any_element())
    }

    fn render_file_history_overlay(
        &mut self,
        path: String,
        commits: Vec<Commit>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let _ = window;
        let count = commits.len();
        let active = self.active_view();
        let mut rows = div()
            .id("file-history-list")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll();

        if commits.is_empty() {
            rows = rows.child(
                div()
                    .p(px(20.))
                    .text_size(px(12.))
                    .text_color(rgb(theme::TEXT_DIM))
                    .child("No commits touch this file"),
            );
        }

        for (ix, commit) in commits.into_iter().enumerate() {
            let commit_id = commit.id.clone();
            let row_view = active.clone();
            let row = div()
                .id(("file-history-row", ix))
                .flex_none()
                .h(px(40.))
                .px(px(14.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.))
                .cursor_pointer()
                .border_b_1()
                .border_color(rgb(theme::BORDER))
                .hover(|s| s.bg(rgb(theme::BG_HOVER)))
                .child(
                    div()
                        .flex_none()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(11.5))
                        .text_color(rgb(theme::HASH))
                        .child(commit.short_id.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .w(px(130.))
                        .font_family(theme::MONO_FONT)
                        .text_size(px(11.))
                        .text_color(rgb(theme::TEXT_DIM))
                        .child(commit.date.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .w(px(140.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(px(11.5))
                        .text_color(rgb(theme::TEXT_MUTED))
                        .child(commit.author.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(px(12.5))
                        .text_color(rgb(theme::TEXT))
                        .child(if commit.summary.is_empty() {
                            "(no description set)".to_string()
                        } else {
                            commit.summary.clone()
                        }),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                    if let Some(view) = row_view.clone() {
                        let id = commit_id.clone();
                        view.update(cx, |view, cx| view.select_commit(id, cx));
                    }
                    this.overlay = None;
                    cx.notify();
                }));
            rows = rows.child(row);
        }

        let panel = div()
            .w(px(900.))
            .h(px(600.))
            .flex()
            .flex_col()
            .rounded(px(12.))
            .bg(rgb(theme::BG_ELEVATED))
            .border_1()
            .border_color(rgb(theme::BORDER_STRONG))
            .shadow_lg()
            .overflow_hidden()
            .child(
                div()
                    .flex_none()
                    .px(px(14.))
                    .py(px(10.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .border_b_1()
                    .border_color(rgb(theme::BORDER))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(gpui::FontWeight::BOLD)
                            .child(format!("File history — {path}")),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(theme::TEXT_DIM))
                            .child(format!("{count} commits")),
                    )
                    .child(div().flex_1())
                    .child(
                        ui::pill_button("file-history-close", "Close", false, false).on_click(
                            cx.listener(|this, _: &ClickEvent, _window, cx| {
                                this.overlay = None;
                                cx.notify();
                            }),
                        ),
                    ),
            )
            .child(rows);
        modal_backdrop(panel.into_any_element())
    }

    fn render_command_log_overlay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let _ = window;
        let cwd = self
            .active_view()
            .map(|view| view.read(cx).repo.path.clone());
        let entries = vcs::recent_commands(cwd.as_deref(), 200);
        let scope = cwd
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "all repositories".to_string());
        let count = entries.len();

        let mut rows = div()
            .id("command-log-list")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll();

        if entries.is_empty() {
            rows = rows.child(
                div()
                    .p(px(20.))
                    .text_size(px(12.))
                    .text_color(rgb(theme::TEXT_DIM))
                    .child("No commands recorded yet"),
            );
        }

        for (ix, entry) in entries.iter().enumerate() {
            let mut block = div()
                .id(("command-log-row", ix))
                .flex_none()
                .px(px(14.))
                .py(px(7.))
                .flex()
                .flex_col()
                .gap(px(3.))
                .border_b_1()
                .border_color(rgb(theme::BORDER))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_none()
                                .font_family(theme::MONO_FONT)
                                .text_size(px(10.5))
                                .text_color(rgb(theme::TEXT_DIM))
                                .child(entry.time.clone()),
                        )
                        .child(
                            div()
                                .flex_none()
                                .px(px(4.))
                                .py(px(1.))
                                .rounded(px(3.))
                                .bg(rgb(if entry.ok { theme::GREEN } else { theme::RED })
                                    .opacity(0.18))
                                .text_color(rgb(if entry.ok { theme::GREEN } else { theme::RED }))
                                .text_size(px(9.5))
                                .font_weight(gpui::FontWeight::BOLD)
                                .child(if entry.ok { "OK" } else { "ERR" }),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .font_family(theme::MONO_FONT)
                                .text_size(px(11.5))
                                .text_color(rgb(theme::TEXT))
                                .child(entry.command_line()),
                        )
                        .child(
                            div()
                                .flex_none()
                                .max_w(px(200.))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_size(px(10.))
                                .text_color(rgb(theme::TEXT_DIM))
                                .child(entry.cwd.display().to_string()),
                        ),
                );
            for line in entry.output.lines().take(3) {
                if line.trim().is_empty() {
                    continue;
                }
                block = block.child(
                    div()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(10.5))
                        .text_color(rgb(if entry.ok {
                            theme::TEXT_DIM
                        } else {
                            theme::RED
                        }))
                        .child(line.to_string()),
                );
            }
            rows = rows.child(block);
        }

        let panel = div()
            .w(px(1100.))
            .h(px(720.))
            .flex()
            .flex_col()
            .rounded(px(12.))
            .bg(rgb(theme::BG_ELEVATED))
            .border_1()
            .border_color(rgb(theme::BORDER_STRONG))
            .shadow_lg()
            .overflow_hidden()
            .child(
                div()
                    .flex_none()
                    .px(px(14.))
                    .py(px(10.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .border_b_1()
                    .border_color(rgb(theme::BORDER))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(gpui::FontWeight::BOLD)
                            .child("Command log"),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(theme::TEXT_DIM))
                            .child(format!("{count} commands · {scope}")),
                    )
                    .child(div().flex_1())
                    .child(
                        ui::pill_button("command-log-close", "Close", false, false).on_click(
                            cx.listener(|this, _: &ClickEvent, _window, cx| {
                                this.overlay = None;
                                cx.notify();
                            }),
                        ),
                    ),
            )
            .child(rows);
        modal_backdrop(panel.into_any_element())
    }
}

impl KatanaApp {
    fn render_credential(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        use crate::askpass::PromptKind;
        let Some(prompt) = self.credentials.front() else {
            return div().into_any_element();
        };
        let request = &prompt.request;
        let kind = request.kind();
        let quoted = quoted_part(&request.prompt);
        let title = match (kind, &quoted) {
            (PromptKind::Username | PromptKind::Password, Some(target)) => {
                format!("Sign in to {}", strip_user(target))
            }
            (PromptKind::Username | PromptKind::Password, None) => "Sign in".to_string(),
            (PromptKind::Passphrase, _) => "Unlock SSH key".to_string(),
            (PromptKind::HostKey, _) => "Unknown SSH host".to_string(),
            (PromptKind::Other, _) => "Authentication".to_string(),
        };
        let repo = request
            .cwd
            .as_deref()
            .and_then(|d| d.file_name())
            .map(|n| n.to_string_lossy().to_string());
        let mut notes: Vec<String> = Vec::new();
        if kind == PromptKind::Password {
            notes.push(
                "For GitHub, GitLab, Bitbucket and Azure DevOps, enter a personal access token as the password."
                    .to_string(),
            );
        }
        if matches!(kind, PromptKind::Username | PromptKind::Password) {
            notes.push(match &request.helper {
                Some(helper) => format!(
                    "Git saves it with your credential helper ({helper}) once sign-in succeeds."
                ),
                None => {
                    "No git credential helper is configured, so git will not save it.".to_string()
                }
            });
        }
        if kind == PromptKind::HostKey {
            notes.push("Type yes to trust this host and continue, or cancel.".to_string());
        }
        let waiting = self.credentials.len() - 1;
        let remember = prompt.remember;
        let input = ui::input_view(prompt.input.clone(), window, cx, None, px(34.));
        let panel = div()
            .id("credential-modal")
            .w(px(500.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(18.))
            .rounded(px(12.))
            .bg(rgb(theme::BG_ELEVATED))
            .border_1()
            .border_color(rgb(theme::BORDER_STRONG))
            .shadow_lg()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(ui::icon(ui::Icon::Remote, px(16.), theme::ACCENT))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(15.))
                            .font_weight(FontWeight::BOLD)
                            .child(title),
                    )
                    .when_some(repo, |el, repo| {
                        el.child(
                            div()
                                .text_size(px(11.))
                                .font_family(theme::MONO_FONT)
                                .text_color(rgb(theme::TEXT_DIM))
                                .child(repo),
                        )
                    }),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(rgb(theme::TEXT_MUTED))
                    .child(request.prompt.trim().to_string()),
            )
            .child(input)
            .children(notes.into_iter().map(|note| {
                div()
                    .text_size(px(11.5))
                    .text_color(rgb(theme::TEXT_DIM))
                    .child(note)
            }))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .id("credential-remember")
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.))
                            .cursor_pointer()
                            .text_size(px(12.))
                            .text_color(rgb(theme::TEXT_MUTED))
                            .child(
                                div()
                                    .size(px(14.))
                                    .rounded(px(3.))
                                    .border_1()
                                    .border_color(rgb(if remember {
                                        theme::ACCENT
                                    } else {
                                        theme::BORDER_STRONG
                                    }))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .when(remember, |el| el.child(ui::check_mark(theme::ACCENT))),
                            )
                            .child("Remember until Katana closes")
                            .on_click(cx.listener(|this, _: &ClickEvent, _window, cx| {
                                this.toggle_credential_remember(cx)
                            })),
                    )
                    .child(div().flex_1())
                    .when(waiting > 0, |el| {
                        el.child(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(theme::TEXT_DIM))
                                .child(format!("{waiting} more waiting")),
                        )
                    })
                    .child(
                        ui::pill_button("credential-cancel", "Cancel", false, false).on_click(
                            cx.listener(|this, _: &ClickEvent, _window, cx| {
                                this.answer_credential(false, cx)
                            }),
                        ),
                    )
                    .child(
                        ui::pill_button("credential-submit", "Continue", true, false).on_click(
                            cx.listener(|this, _: &ClickEvent, _window, cx| {
                                this.answer_credential(true, cx)
                            }),
                        ),
                    ),
            );
        modal_backdrop(panel.into_any_element())
    }
}

/// The first `'...'` part of a prompt (git quotes the URL, ssh the key).
fn quoted_part(prompt: &str) -> Option<String> {
    let start = prompt.find('\'')? + 1;
    let len = prompt[start..].find('\'')?;
    Some(prompt[start..start + len].to_string())
}

/// `https://user@host/path` without the user name.
fn strip_user(url: &str) -> String {
    match url.split_once("://") {
        Some((scheme, rest)) => {
            let rest = rest.split_once('@').map_or(rest, |(_, host)| host);
            format!("{scheme}://{rest}")
        }
        None => url.to_string(),
    }
}

fn modal_backdrop(panel: AnyElement) -> AnyElement {
    // `occlude` keeps clicks inside a dialog from reaching the repository
    // view underneath, which would otherwise take keyboard focus from the
    // dialog's text field on every mouse down.
    div()
        .id("modal-backdrop")
        .absolute()
        .inset_0()
        .occlude()
        .bg(rgba(0x000000a8))
        .flex()
        .justify_center()
        .items_center()
        .child(panel)
        .into_any_element()
}

/// A keyboard key or shortcut, drawn as a small bordered chip.
fn key_chip(text: &'static str) -> Div {
    div()
        .flex_none()
        .px(px(6.))
        .py(px(1.))
        .rounded(px(4.))
        .bg(rgb(theme::BG_ELEVATED))
        .border_1()
        .border_color(rgb(theme::BORDER_STRONG))
        .font_family(theme::MONO_FONT)
        .text_size(px(11.))
        .text_color(rgb(theme::TEXT_MUTED))
        .child(text)
}
