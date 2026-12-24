//! Rendering for `RepoView`: toolbar, sidebar, status bar and shared helpers.

use gpui::prelude::*;
use gpui::*;

use crate::app::DismissOverlay;
use crate::context_menu::MenuEntry;
use crate::diff::{DiffKind, DiffLine, GraphRow, SplitRow};
use crate::repo_view::{RepoView, Section};
use crate::settings::SplitId;
use crate::theme;
use crate::ui;
use crate::vcs::{RefKind, RefLabel, VcsKind};

impl Render for RepoView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let sidebar = self.render_sidebar(window, cx);
        let body = match self.section {
            Section::History => self.render_history(window, cx),
            Section::Changes => self.render_changes(window, cx),
            Section::Remotes => self.render_remotes(window, cx),
            Section::Stashes => self.render_stashes(window, cx),
            Section::Settings => self.render_settings(window, cx),
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(theme::BG))
            .text_color(rgb(theme::TEXT))
            .font_family(theme::UI_FONT)
            .track_focus(&self.focus_handle)
            .key_context("RepoView")
            .on_action(cx.listener(|this, _: &DismissOverlay, _window, cx| {
                if this.context_menu.is_some() {
                    this.close_context_menu(cx);
                } else {
                    cx.propagate();
                }
            }))
            .child(self.render_toolbar(window, cx))
            .child(self.render_in_progress_banner(cx))
            .child(
                div().flex().flex_1().min_h(px(0.)).overflow_hidden().child(
                    self.split_panes(
                        SplitId::Sidebar,
                        true,
                        sidebar,
                        div()
                            .size_full()
                            .flex()
                            .flex_col()
                            .overflow_hidden()
                            .child(body)
                            .into_any_element(),
                        cx,
                    ),
                ),
            )
            .child(self.render_status_bar())
            .when_some(self.render_context_menu(window, cx), |el, menu| {
                el.child(menu)
            })
    }
}

const MENU_WIDTH: f32 = 300.;
const MENU_ITEM_HEIGHT: f32 = 26.;
const MENU_HEADER_HEIGHT: f32 = 24.;
const MENU_SEPARATOR_HEIGHT: f32 = 9.;
const MENU_PADDING: f32 = 4.;
const MENU_MARGIN: f32 = 8.;

fn menu_height(entries: &[MenuEntry]) -> f32 {
    let rows: f32 = entries
        .iter()
        .map(|e| match e {
            MenuEntry::Item(_) => MENU_ITEM_HEIGHT,
            MenuEntry::Header(_) => MENU_HEADER_HEIGHT,
            MenuEntry::Separator => MENU_SEPARATOR_HEIGHT,
        })
        .sum();
    rows + 2. * MENU_PADDING + 2.
}

/// Keep a box of `size` starting at `start` inside `0..limit`.
fn clamp_into(start: f32, size: f32, limit: f32) -> f32 {
    start.min(limit - size - MENU_MARGIN).max(MENU_MARGIN)
}

impl RepoView {
    /// The open context menu over a full-window backdrop: a click outside
    /// closes it, Escape too (see the DismissOverlay handler). Item heights
    /// are fixed, so the menu is placed inside the window without measuring.
    fn render_context_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let menu = self.context_menu.as_ref()?;
        let viewport = window.viewport_size();
        let (vw, vh) = (f32::from(viewport.width), f32::from(viewport.height));
        let height = menu_height(&menu.entries);
        let left = clamp_into(f32::from(menu.position.x), MENU_WIDTH, vw);
        let top = clamp_into(f32::from(menu.position.y), height, vh);
        // Sub-menus open to the right unless that would leave the window.
        let submenu_left = left + 2. * MENU_WIDTH + MENU_MARGIN <= vw;

        let mut panel = menu_panel("context-menu").left(px(left)).top(px(top));
        let mut submenu: Option<AnyElement> = None;
        let mut row_top = top + MENU_PADDING + 1.;
        for (ix, entry) in menu.entries.iter().enumerate() {
            match entry {
                MenuEntry::Separator => {
                    panel = panel.child(menu_separator());
                    row_top += MENU_SEPARATOR_HEIGHT;
                }
                MenuEntry::Header(text) => {
                    panel = panel.child(menu_header(text));
                    row_top += MENU_HEADER_HEIGHT;
                }
                MenuEntry::Item(item) => {
                    let has_submenu = !item.submenu.is_empty();
                    let open = has_submenu && menu.open_submenu == Some(ix);
                    let mut row = menu_row(("menu-item", ix), &item.label, item.enabled)
                        .when(open, |el| el.bg(rgb(theme::ACCENT_SOFT)))
                        .on_hover(cx.listener(move |this, hovered: &bool, _window, cx| {
                            if *hovered {
                                this.set_open_submenu(has_submenu.then_some(ix), cx);
                            }
                        }));
                    if has_submenu {
                        row = row.child(
                            div()
                                .text_color(rgb(theme::TEXT_DIM))
                                .text_size(px(11.))
                                .child(">"),
                        );
                    } else if let Some(action) = item.action.clone().filter(|_| item.enabled) {
                        row =
                            row.on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                                this.run_menu_action(action.clone(), cx)
                            }));
                    }
                    if open {
                        // Positioned relative to the backdrop so it can sit
                        // outside the parent menu's bounds.
                        let sub_height = menu_height(&item.submenu);
                        let sub_top = clamp_into(row_top - MENU_PADDING - 1., sub_height, vh);
                        let sub_left = if submenu_left {
                            left + MENU_WIDTH - 4.
                        } else {
                            left - MENU_WIDTH + 4.
                        };
                        let mut sub = menu_panel("context-submenu")
                            .left(px(sub_left))
                            .top(px(sub_top));
                        for (six, sub_entry) in item.submenu.iter().enumerate() {
                            sub = sub.child(match sub_entry {
                                MenuEntry::Separator => menu_separator().into_any_element(),
                                MenuEntry::Header(text) => menu_header(text).into_any_element(),
                                MenuEntry::Item(sub_item) => {
                                    let mut sub_row = menu_row(
                                        ("submenu-item", six),
                                        &sub_item.label,
                                        sub_item.enabled,
                                    );
                                    if let Some(action) =
                                        sub_item.action.clone().filter(|_| sub_item.enabled)
                                    {
                                        sub_row = sub_row.on_click(cx.listener(
                                            move |this, _: &ClickEvent, _window, cx| {
                                                this.run_menu_action(action.clone(), cx)
                                            },
                                        ));
                                    }
                                    sub_row.into_any_element()
                                }
                            });
                        }
                        submenu = Some(sub.into_any_element());
                    }
                    panel = panel.child(row);
                    row_top += MENU_ITEM_HEIGHT;
                }
            }
        }

        let backdrop = div()
            .id("context-menu-backdrop")
            .w(viewport.width)
            .h(viewport.height)
            .relative()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, _window, cx| this.close_context_menu(cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _: &MouseDownEvent, _window, cx| this.close_context_menu(cx)),
            )
            .child(panel)
            .when_some(submenu, |el, sub| el.child(sub));
        Some(
            deferred(anchored().position(point(px(0.), px(0.))).child(backdrop))
                .with_priority(10)
                .into_any_element(),
        )
    }

    fn render_in_progress_banner(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(kind) = self.snapshot.in_progress else {
            return div().into_any_element();
        };
        let mut banner = div()
            .flex_none()
            .h(px(36.))
            .px(px(12.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.))
            .bg(rgb(theme::ORANGE).opacity(0.14))
            .border_b_1()
            .border_color(rgb(theme::ORANGE).opacity(0.4))
            .child(ui::icon(ui::Icon::Conflict, px(16.), theme::ORANGE))
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(theme::ORANGE))
                    .child(kind.label()),
            )
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(rgb(theme::TEXT_MUTED))
                    .child("Resolve conflicts, stage the files, then continue or abort."),
            )
            .child(div().flex_1());
        if kind != crate::vcs::InProgressKind::Merge {
            banner = banner.child(
                ui::pill_button("inprogress-skip", "Skip", false, false).on_click(
                    cx.listener(|this, _: &ClickEvent, _window, cx| this.skip_operation(cx)),
                ),
            );
        }
        banner
            .child(
                ui::pill_button("inprogress-continue", "Continue", true, false).on_click(
                    cx.listener(|this, _: &ClickEvent, _window, cx| this.continue_operation(cx)),
                ),
            )
            .child(
                ui::pill_button("inprogress-abort", "Abort", false, false).on_click(cx.listener(
                    |this, _: &ClickEvent, _window, cx| this.request_abort_operation(cx),
                )),
            )
            .into_any_element()
    }

    fn render_toolbar(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let kind = self.repo.kind;
        let badge_color = match kind {
            VcsKind::Git => theme::ACCENT,
            VcsKind::Jj => theme::PURPLE,
        };
        let head_label = self.snapshot.head_label.clone();
        let upstream = self.snapshot.upstream.clone();
        let ahead = self.snapshot.ahead;
        let behind = self.snapshot.behind;
        let note = self.snapshot.status_note.clone();
        // Quiet (automatic) refreshes do not disable the toolbar.
        let busy = self.operation.is_some() || (self.loading && self.loading_visible);
        let operation = self.operation.clone();

        let changed = self.snapshot.files.len();
        let mut row = div()
            .flex_none()
            .h(px(42.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .px(px(10.))
            .bg(rgb(theme::BG_PANEL))
            .border_b_1()
            .border_color(rgb(theme::BORDER))
            .child(ui::vcs_badge(kind.short_label(), badge_color))
            // Current branch and its upstream, e.g. "main -> origin/main".
            .child(
                div()
                    .flex_none()
                    .max_w(px(380.))
                    .h(px(26.))
                    .px(px(8.))
                    .rounded(px(6.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .bg(rgb(theme::BG_ELEVATED))
                    .border_1()
                    .border_color(rgb(theme::BORDER_STRONG))
                    .text_size(px(12.))
                    .font_family(theme::MONO_FONT)
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(ui::icon(ui::Icon::Branch, px(13.), theme::ACCENT))
                    .child(
                        div()
                            .text_color(rgb(theme::TEXT))
                            .child(if head_label.is_empty() {
                                "...".to_string()
                            } else {
                                head_label
                            }),
                    )
                    .when_some(upstream.filter(|u| !u.is_empty()), |el, upstream| {
                        el.child(div().text_color(rgb(theme::TEXT_DIM)).child("->"))
                            .child(div().text_color(rgb(theme::TEXT_MUTED)).child(upstream))
                    }),
            );

        // One status pill: local changes first, then divergence from the
        // upstream, else "Up to date".
        let (status_color, status_text) = match kind {
            _ if changed > 0 => (
                theme::YELLOW,
                format!(
                    "{changed} {}",
                    if kind == VcsKind::Jj {
                        "changed"
                    } else {
                        "modified"
                    }
                ),
            ),
            VcsKind::Git if ahead > 0 || behind > 0 => {
                let mut parts = Vec::new();
                if ahead > 0 {
                    parts.push(format!("{ahead} ahead"));
                }
                if behind > 0 {
                    parts.push(format!("{behind} behind"));
                }
                (theme::ACCENT, parts.join(", "))
            }
            VcsKind::Git if self.snapshot.upstream.as_deref().unwrap_or("").is_empty() => {
                (theme::TEXT_DIM, "No upstream".to_string())
            }
            VcsKind::Git => (theme::GREEN, "Up to date".to_string()),
            VcsKind::Jj => (theme::GREEN, "Clean".to_string()),
        };
        if self.loaded {
            row = row.child(status_pill(status_color, status_text));
        }
        if let Some(note) = note {
            row = row.child(status_pill(theme::ORANGE, note));
        }

        row = row.child(div().flex_1());

        if let Some(op) = operation {
            row = row.child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_size(px(12.))
                    .text_color(rgb(theme::CYAN))
                    .child(dot(theme::CYAN))
                    .child(format!("{op}...")),
            );
        } else if self.loading && self.loading_visible {
            row = row.child(
                div()
                    .flex_none()
                    .text_size(px(12.))
                    .text_color(rgb(theme::CYAN))
                    .child("Loading..."),
            );
        }

        row = row
            .child(
                ui::icon_pill_button("tb-fetch", ui::Icon::Remote, "Fetch", false, busy)
                    .on_click(cx.listener(|this, _: &ClickEvent, _window, cx| this.fetch(cx))),
            )
            .child({
                let label = if kind == VcsKind::Git { "Pull" } else { "Sync" };
                if kind == VcsKind::Git {
                    ui::icon_pill_button("tb-pull", ui::Icon::Pull, label, false, busy)
                        .on_click(cx.listener(|this, _: &ClickEvent, _window, cx| this.pull(cx)))
                } else {
                    ui::icon_pill_button("tb-pull", ui::Icon::Commit, "New", false, busy)
                        .on_click(cx.listener(|this, _: &ClickEvent, _window, cx| this.jj_new(cx)))
                }
            })
            .when(kind == VcsKind::Git, |row| {
                // Pull a chosen branch: merge or rebase, autostash.
                row.child(
                    ui::pill_button("tb-pull-options", "Pull...", false, busy).on_click(
                        cx.listener(|this, _: &ClickEvent, _window, cx| this.open_pull_dialog(cx)),
                    ),
                )
            })
            .child(
                ui::icon_pill_button("tb-push", ui::Icon::Push, "Push", true, busy)
                    .on_click(cx.listener(|this, _: &ClickEvent, _window, cx| this.push(cx))),
            )
            .when(kind == VcsKind::Git, |row| {
                // Push with options (target, force with lease, tags).
                row.child(
                    ui::pill_button("tb-push-options", "Push...", false, busy).on_click(
                        cx.listener(|this, _: &ClickEvent, _window, cx| this.open_push_dialog(cx)),
                    ),
                )
            })
            .child(
                ui::pill_button(
                    "tb-refresh",
                    "Refresh",
                    false,
                    self.loading && self.loading_visible,
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _window, cx| this.refresh(cx))),
            );

        row.into_any_element()
    }

    pub(crate) fn render_status_bar(&self) -> AnyElement {
        let kind = self.repo.kind;
        let head = self.snapshot.head_label.clone();
        let staged = self.snapshot.staged_count();
        let unstaged = self.snapshot.unstaged_count();
        let conflicts = self.snapshot.conflict_count();

        let mut bar = div()
            .flex_none()
            .h(px(26.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(12.))
            .px(px(10.))
            .bg(rgb(theme::BG_PANEL))
            .border_t_1()
            .border_color(rgb(theme::BORDER))
            .text_size(px(11.))
            .text_color(rgb(theme::TEXT_MUTED))
            .child(format!("{} · {head}", kind.label()));

        if conflicts > 0 {
            bar = bar.child(
                div()
                    .text_color(rgb(theme::ORANGE))
                    .child(format!("{conflicts} conflicts")),
            );
        }
        if kind == VcsKind::Git {
            bar = bar.child(format!("{staged} staged"));
            bar = bar.child(format!("{unstaged} unstaged"));
        } else {
            bar = bar.child(format!("{} changed", staged.max(unstaged)));
        }

        if let Some(err) = &self.error {
            // One line: the bar is one line tall.
            let first = err.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
            let text: String = first.trim().chars().take(160).collect();
            bar = bar.child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_color(rgb(theme::RED))
                    .child(text),
            );
        } else {
            bar = bar.child(div().flex_1());
        }

        bar.child("Ctrl+P commands · Ctrl+Tab tabs")
            .into_any_element()
    }

    // ------------------------------------------------------------------
    // Shared diff/list helpers
    // ------------------------------------------------------------------

    /// A side-by-side row: headers span both columns, other rows show the
    /// old line on the left and the new line on the right. Both halves take
    /// the taller one's height when a line wraps.
    pub(crate) fn split_diff_row(row: &SplitRow) -> AnyElement {
        match row {
            SplitRow::Full(line) => Self::diff_line_row(line),
            SplitRow::Pair { left, right } => div()
                .w_full()
                .min_h(px(19.))
                .flex()
                .flex_row()
                .child(split_cell(left.as_ref(), true))
                .child(div().flex_none().w(px(1.)).bg(rgb(theme::BORDER)))
                .child(split_cell(right.as_ref(), false))
                .into_any_element(),
        }
    }

    pub(crate) fn diff_line_row(line: &DiffLine) -> AnyElement {
        let (bg, fg) = match line.kind {
            DiffKind::Add => (Some(theme::DIFF_ADD_BG), theme::DIFF_ADD_TEXT),
            DiffKind::Del => (Some(theme::DIFF_DEL_BG), theme::DIFF_DEL_TEXT),
            DiffKind::Hunk => (Some(theme::DIFF_HUNK_BG), theme::DIFF_HUNK_TEXT),
            DiffKind::FileHeader => (Some(theme::DIFF_META_BG), theme::TEXT),
            DiffKind::Meta => (Some(theme::DIFF_META_BG), theme::DIFF_META_TEXT),
            DiffKind::Context => (None, theme::TEXT_MUTED),
        };

        let old_text = line.old_no.map(|n| n.to_string()).unwrap_or_default();
        let new_text = line.new_no.map(|n| n.to_string()).unwrap_or_default();

        // Rows grow with wrapped text; the line numbers stay on the first line.
        let mut row = div()
            .min_h(px(19.))
            .w_full()
            .flex()
            .flex_row()
            .items_start()
            .line_height(px(19.));

        if let Some(bg) = bg {
            row = row.bg(rgb(bg));
        }

        row.child(
            div()
                .flex_none()
                .w(px(40.))
                .pr(px(4.))
                .flex()
                .justify_end()
                .font_family(theme::MONO_FONT)
                .text_size(px(10.5))
                .text_color(rgb(theme::TEXT_DIM))
                .child(old_text),
        )
        .child(
            div()
                .flex_none()
                .w(px(40.))
                .pr(px(8.))
                .flex()
                .justify_end()
                .font_family(theme::MONO_FONT)
                .text_size(px(10.5))
                .text_color(rgb(theme::TEXT_DIM))
                .child(new_text),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .pr(px(8.))
                .font_family(theme::MONO_FONT)
                .text_size(px(12.))
                .text_color(rgb(fg))
                .child(line.text.clone()),
        )
        .into_any_element()
    }
}

/// Horizontal distance between graph lanes.
pub(crate) const LANE_WIDTH: f32 = 14.;
/// Space left of the first lane and right of the last.
const GRAPH_PAD: f32 = 6.;
/// Lanes beyond this are not drawn (and do not push the title further right).
const MAX_DRAWN_LANES: usize = 32;

/// Width of the graph cell for one row: just the lanes active in that row,
/// so the commit title starts right after them, as in SourceTree.
pub(crate) fn graph_width(row: &GraphRow) -> Pixels {
    let lanes = row.lane_count.clamp(1, MAX_DRAWN_LANES);
    px(GRAPH_PAD * 2. + lanes as f32 * LANE_WIDTH)
}

pub(crate) fn paint_graph_row(row: &GraphRow, bounds: Bounds<Pixels>, window: &mut Window) {
    if row.lane_count == 0 {
        return;
    }
    let drawn = |lane: usize| lane < MAX_DRAWN_LANES;
    let lane_x = |lane: usize| {
        (bounds.left() + px(GRAPH_PAD + LANE_WIDTH / 2. + lane as f32 * LANE_WIDTH)).round()
    };
    let top = bounds.top();
    let bottom = bounds.bottom();
    let center_y = (top + (bottom - top) / 2.).round();
    let node_x = lane_x(row.node_lane);

    // Straight segments are pixel-aligned quads, so they stay crisp.
    let vertical = |x: Pixels, y0: Pixels, y1: Pixels, color: u32, window: &mut Window| {
        if y1 <= y0 {
            return;
        }
        window.paint_quad(fill(
            Bounds::new(point(x - px(1.), y0), size(px(2.), y1 - y0)),
            rgb(color),
        ));
    };

    // Lanes passing straight through this row.
    for (lane, occupied) in row.before.iter().enumerate() {
        if *occupied && lane != row.node_lane && drawn(lane) {
            vertical(lane_x(lane), top, bottom, theme::graph_color(lane), window);
        }
    }

    if row.incoming && drawn(row.node_lane) {
        vertical(
            node_x,
            top,
            center_y,
            theme::graph_color(row.color_lane),
            window,
        );
    }

    for &target in &row.edges {
        if !drawn(target) {
            continue;
        }
        if target == row.node_lane {
            vertical(node_x, center_y, bottom, theme::graph_color(target), window);
            continue;
        }
        // A lane change leaves the node horizontally and turns down into the
        // target lane with a rounded corner. It takes the colour of the
        // branch side (the right-hand lane), like SourceTree.
        let color = theme::graph_color(target.max(row.node_lane));
        let x2 = lane_x(target);
        let dir = if x2 > node_x { 1. } else { -1. };
        let radius = (x2 - node_x).abs().min(bottom - center_y);
        // Cubic approximation of a quarter circle.
        let k = radius * 0.5523;
        let mut path = PathBuilder::stroke(px(2.));
        path.move_to(point(node_x, center_y));
        let corner_start = point(x2 - radius * dir, center_y);
        path.line_to(corner_start);
        path.cubic_bezier_to(
            point(x2, center_y + radius),
            point(corner_start.x + k * dir, center_y),
            point(x2, center_y + radius - k),
        );
        path.line_to(point(x2, bottom));
        if let Ok(path) = path.build() {
            window.paint_path(path, rgb(color));
        }
    }

    if !drawn(row.node_lane) {
        return;
    }
    // Node: a filled dot with a background-coloured ring separating it from
    // the lines.
    let node_color = theme::graph_color(row.color_lane);
    let radius = px(5.);
    window.paint_quad(quad(
        Bounds::new(
            point(node_x - radius, center_y - radius),
            size(radius * 2., radius * 2.),
        ),
        radius,
        rgb(node_color),
        px(1.5),
        rgb(theme::BG),
        Default::default(),
    ));
}

/// Text size of ref labels (branches, tags, HEAD).
const BADGE_TEXT: f32 = 12.;

/// A ref label. With `max_width` (the History list), long names end in an
/// ellipsis and show in full in a tooltip; without it (the Details tab) the
/// label is as wide as its name.
pub(crate) fn ref_badge(
    label: &RefLabel,
    id: impl Into<ElementId>,
    max_width: Option<Pixels>,
) -> Stateful<Div> {
    let color = match label.kind {
        RefKind::Head => theme::BRAND,
        RefKind::Branch => theme::GREEN,
        RefKind::RemoteBranch => theme::CYAN,
        RefKind::Tag => theme::YELLOW,
        RefKind::Bookmark => theme::PURPLE,
        RefKind::Other => theme::TEXT_MUTED,
    };
    let text = if label.is_head {
        format!("HEAD -> {}", label.name)
    } else {
        label.name.clone()
    };
    // HEAD is the one solid label, in the brand crimson; the rest are
    // outlined so they stay readable on any row.
    let (bg, border, fg): (Hsla, u32, u32) = if label.is_head {
        (rgb(theme::BRAND).into(), theme::BRAND, 0xffffff)
    } else {
        theme::badge_colors(color)
    };
    let badge = div()
        .id(id)
        .flex_none()
        .px(px(6.))
        .rounded(px(4.))
        .bg(bg)
        .border_1()
        .border_color(rgb(border))
        .text_color(rgb(fg))
        .text_size(px(BADGE_TEXT))
        .line_height(px(BADGE_TEXT + 6.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .whitespace_nowrap();
    match max_width {
        Some(max) => {
            // Roughly where the ellipsis starts; only then is a tooltip useful.
            let long = text.chars().count() as f32 * BADGE_TEXT * 0.55 > f32::from(max);
            badge
                .max_w(max)
                .overflow_hidden()
                .text_ellipsis()
                .when(long, |el| {
                    let full = text.clone();
                    el.tooltip(move |_window, cx| {
                        cx.new(|_| TextTooltip(full.clone().into())).into()
                    })
                })
                .child(text)
        }
        None => badge.child(text),
    }
}

/// A plain text tooltip.
pub(crate) struct TextTooltip(pub SharedString);

impl Render for TextTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(8.))
            .py(px(4.))
            .rounded(px(5.))
            .bg(rgb(theme::BG_ELEVATED))
            .border_1()
            .border_color(rgb(theme::BORDER_STRONG))
            .shadow_md()
            .text_size(px(12.))
            .text_color(rgb(theme::TEXT))
            .font_family(theme::UI_FONT)
            .child(self.0.clone())
    }
}

fn menu_panel(id: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .absolute()
        .w(px(MENU_WIDTH))
        .py(px(MENU_PADDING))
        .flex()
        .flex_col()
        .bg(rgb(theme::BG_ELEVATED))
        .border_1()
        .border_color(rgb(theme::BORDER_STRONG))
        .rounded(px(8.))
        .shadow_lg()
        .text_size(px(12.5))
        .text_color(rgb(theme::TEXT))
        // Clicks inside the menu must not reach the closing backdrop.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
}

fn menu_row(id: impl Into<ElementId>, label: &str, enabled: bool) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(MENU_ITEM_HEIGHT))
        .mx(px(4.))
        .px(px(10.))
        .rounded(px(5.))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .whitespace_nowrap()
        .overflow_hidden()
        .child(label.to_string())
        .when(enabled, |el| {
            el.cursor_pointer()
                .hover(|s| s.bg(rgb(theme::ACCENT_SOFT)).text_color(rgb(theme::TEXT)))
        })
        .when(!enabled, |el| el.text_color(rgb(theme::TEXT_DIM)))
}

fn menu_header(text: &str) -> Div {
    div()
        .h(px(MENU_HEADER_HEIGHT))
        .px(px(14.))
        .flex()
        .items_center()
        .whitespace_nowrap()
        .overflow_hidden()
        .text_size(px(11.5))
        .text_color(rgb(theme::TEXT_MUTED))
        .child(text.to_string())
}

fn menu_separator() -> Div {
    div()
        .h(px(MENU_SEPARATOR_HEIGHT))
        .flex()
        .items_center()
        .child(div().h(px(1.)).w_full().bg(rgb(theme::BORDER)))
}

/// One side of a side-by-side diff row (`old`: the left side).
fn split_cell(line: Option<&DiffLine>, old: bool) -> Div {
    let cell = div()
        .flex_1()
        .min_w(px(0.))
        .flex()
        .flex_row()
        .items_start()
        .line_height(px(19.));
    let Some(line) = line else {
        // Padding where the other side has more lines.
        return cell.bg(rgb(theme::BG_PANEL));
    };
    let (bg, fg) = match line.kind {
        DiffKind::Add => (Some(theme::DIFF_ADD_BG), theme::DIFF_ADD_TEXT),
        DiffKind::Del => (Some(theme::DIFF_DEL_BG), theme::DIFF_DEL_TEXT),
        _ => (None, theme::TEXT_MUTED),
    };
    let number = if old { line.old_no } else { line.new_no };
    cell.when_some(bg, |el, bg| el.bg(rgb(bg)))
        .child(
            div()
                .flex_none()
                .w(px(44.))
                .pr(px(8.))
                .flex()
                .justify_end()
                .font_family(theme::MONO_FONT)
                .text_size(px(10.5))
                .text_color(rgb(theme::TEXT_DIM))
                .child(number.map(|n| n.to_string()).unwrap_or_default()),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .pr(px(8.))
                .font_family(theme::MONO_FONT)
                .text_size(px(12.))
                .text_color(rgb(fg))
                .child(line.text.clone()),
        )
}

/// A small filled status dot.
pub(crate) fn dot(color: u32) -> Div {
    div()
        .flex_none()
        .w(px(7.))
        .h(px(7.))
        .rounded(px(4.))
        .bg(rgb(color))
}

/// A tinted pill with a status dot, e.g. "Up to date" or "5 modified".
fn status_pill(color: u32, text: String) -> Div {
    div()
        .flex_none()
        .h(px(22.))
        .px(px(8.))
        .rounded(px(5.))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .bg(rgb(color).opacity(0.1))
        .text_size(px(11.5))
        .text_color(rgb(color))
        .child(dot(color))
        .child(text)
}

#[cfg(test)]
mod graph_tests {
    use super::{GraphRow, LANE_WIDTH, graph_width};
    use gpui::px;

    #[test]
    fn graph_width_follows_the_rows_lanes() {
        let row = |lane_count| GraphRow {
            lane_count,
            ..GraphRow::default()
        };
        assert_eq!(graph_width(&row(2)) - graph_width(&row(1)), px(LANE_WIDTH));
        // Pathological graphs stop pushing the title further right.
        assert_eq!(graph_width(&row(500)), graph_width(&row(32)));
        assert_eq!(graph_width(&row(0)), graph_width(&row(1)));
    }
}
