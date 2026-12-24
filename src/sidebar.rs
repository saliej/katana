//! The repository sidebar, modelled on Fork: the repository name, the two
//! main views (Local Changes / All Commits), a filter, and a collapsible
//! tree of branches, remotes, tags and stashes (see `sidebar_tree.rs`).
//! Selecting an entry changes what the main panel shows.

use gpui::prelude::*;
use gpui::*;

use crate::repo_view::{RepoView, SIDEBAR_CHANGES, SIDEBAR_HISTORY, SIDEBAR_SETTINGS, Section};
use crate::sidebar_tree::{SidebarItem, SidebarRow};
use crate::theme;
use crate::ui;

const ROW_HEIGHT: f32 = 24.;
const INDENT: f32 = 14.;

impl RepoView {
    pub(crate) fn render_sidebar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let kind = self.repo.kind;
        let selected = self.sidebar_selected.clone();
        let rows = self.sidebar_rows(cx);
        let commits = self.snapshot.commits.len();

        let header = div()
            .flex_none()
            .px(px(12.))
            .pt(px(10.))
            .pb(px(6.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_size(px(14.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(theme::TEXT))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(self.repo_name()),
                    )
                    .when(commits > 0, |el| {
                        el.child(
                            div()
                                .flex_none()
                                .px(px(5.))
                                .rounded(px(4.))
                                .bg(rgb(theme::BG_SELECTED))
                                .font_family(theme::MONO_FONT)
                                .text_size(px(11.))
                                .text_color(rgb(theme::TEXT_MUTED))
                                .child(commits.to_string()),
                        )
                    }),
            )
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(rgb(theme::TEXT_DIM))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .font_family(theme::MONO_FONT)
                    .child(self.repo.path.display().to_string()),
            );

        // The two main views.
        let changes = self.snapshot.files.len();
        let view_entry = |key: &'static str, section: Section, count: usize, count_color: u32| {
            let active = selected.as_deref() == Some(key);
            let mut row = div()
                .id(key)
                .h(px(28.))
                .mx(px(6.))
                .px(px(8.))
                .rounded(px(5.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .cursor_pointer()
                .text_size(px(13.))
                .when(active, |el| {
                    el.bg(rgb(theme::BG_SELECTED))
                        .text_color(rgb(theme::TEXT))
                        .font_weight(FontWeight::MEDIUM)
                })
                .when(!active, |el| {
                    el.text_color(rgb(theme::TEXT_MUTED))
                        .hover(|s| s.bg(rgb(theme::BG_HOVER)).text_color(rgb(theme::TEXT)))
                })
                .child(ui::icon(
                    section.icon(kind),
                    px(15.),
                    if active {
                        theme::ACCENT
                    } else {
                        theme::TEXT_MUTED
                    },
                ))
                .child(div().flex_1().child(section.label(kind)));
            if count > 0 {
                row = row.child(
                    div()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(11.))
                        .text_color(rgb(count_color))
                        .child(count.to_string()),
                );
            }
            row.on_click(
                cx.listener(move |this, _: &ClickEvent, _window, cx| this.set_section(section, cx)),
            )
        };
        let views = div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(1.))
            .child(view_entry(
                SIDEBAR_CHANGES,
                Section::Changes,
                changes,
                theme::YELLOW,
            ))
            .child(view_entry(
                SIDEBAR_HISTORY,
                Section::History,
                commits,
                theme::TEXT_DIM,
            ))
            .child(view_entry(
                SIDEBAR_SETTINGS,
                Section::Settings,
                0,
                theme::TEXT_DIM,
            ));

        let filter = div()
            .flex_none()
            .px(px(8.))
            .pt(px(8.))
            .pb(px(4.))
            .child(ui::input_view(
                self.sidebar_filter.clone(),
                window,
                cx,
                None,
                px(26.),
            ));

        let view = cx.entity();
        let tree_rows = rows.clone();
        let tree = uniform_list("sidebar-tree", rows.len(), move |range, _, _| {
            range
                .filter_map(|ix| {
                    let row = tree_rows.get(ix)?.clone();
                    let is_selected = selected.as_deref() == Some(row.key.as_str());
                    let click_view = view.clone();
                    let menu_view = view.clone();
                    let click_row = row.clone();
                    let menu_row = row.clone();
                    Some(
                        sidebar_row(&row, is_selected)
                            .id(("sidebar-row", ix))
                            .on_click(move |event: &ClickEvent, _window, cx| {
                                let count = event.click_count();
                                click_view.update(cx, |this, cx| {
                                    this.activate_sidebar_row(&click_row, count, cx)
                                });
                            })
                            .on_mouse_down(
                                MouseButton::Right,
                                move |event: &MouseDownEvent, _window, cx| {
                                    menu_view.update(cx, |this, cx| {
                                        this.open_sidebar_menu(&menu_row, event.position, cx)
                                    });
                                },
                            )
                            .into_any_element(),
                    )
                })
                .collect()
        })
        .flex_1()
        .min_h(px(0.));

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(theme::BG_PANEL))
            .child(header)
            .child(views)
            .child(filter)
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .flex_col()
                    .pb(px(6.))
                    .child(tree),
            )
            .into_any_element()
    }
}

fn sidebar_row(row: &SidebarRow, selected: bool) -> Div {
    let is_header = matches!(row.item, SidebarItem::Header(_) | SidebarItem::Operations);
    let (glyph, current) = match &row.item {
        SidebarItem::LocalBranch { current, .. } => (Some(ui::Icon::Branch), *current),
        SidebarItem::RemoteBranch { .. } => (Some(ui::Icon::Branch), false),
        SidebarItem::Remote(_) => (Some(ui::Icon::Remote), false),
        SidebarItem::Tag(_) => (Some(ui::Icon::Tag), false),
        SidebarItem::Stash { .. } => (Some(ui::Icon::Stash), false),
        SidebarItem::Operations => (Some(ui::Icon::History), false),
        SidebarItem::Submodule(_) => (Some(ui::Icon::Repository), false),
        SidebarItem::Header(_) | SidebarItem::Folder => (None, false),
    };
    let text_color = if is_header || current || selected {
        theme::TEXT
    } else {
        theme::TEXT_MUTED
    };
    let mut el = div()
        .h(px(ROW_HEIGHT))
        .w_full()
        .pl(px(8. + row.depth as f32 * INDENT))
        .pr(px(10.))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(5.))
        .cursor_pointer()
        .text_size(px(12.5))
        .text_color(rgb(text_color))
        .when(is_header || current, |el| {
            el.font_weight(FontWeight::SEMIBOLD)
        })
        .when(selected, |el| el.bg(rgb(theme::BG_SELECTED)))
        .when(!selected, |el| el.hover(|s| s.bg(rgb(theme::BG_HOVER))))
        .child(ui::disclosure(row.expandable, row.expanded));
    if current {
        el = el.child(ui::check_mark(theme::ACCENT));
    } else if let Some(glyph) = glyph {
        el = el.child(ui::icon(glyph, px(13.), theme::TEXT_DIM));
    }
    el = el.child(
        div()
            .flex_1()
            .min_w(px(0.))
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .child(row.label.clone()),
    );
    if let Some(note) = &row.note {
        el = el.child(
            div()
                .flex_none()
                .text_size(px(11.))
                .font_weight(FontWeight::NORMAL)
                .text_color(rgb(if note == "not initialized" {
                    theme::TEXT_DIM
                } else {
                    theme::YELLOW
                }))
                .child(note.clone()),
        );
    }
    if let Some(count) = row.count {
        el = el.child(
            div()
                .flex_none()
                .text_size(px(11.))
                .font_weight(FontWeight::NORMAL)
                .text_color(rgb(theme::TEXT_DIM))
                .child(count.to_string()),
        );
    }
    el
}
