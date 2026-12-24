//! History and working-changes views.

use gpui::prelude::*;
use gpui::*;

use crate::avatar::avatar;
use crate::diff::DiffLine;
use crate::repo_render::{graph_width, paint_graph_row, ref_badge};
use crate::repo_view::{
    COMPARE_ROW, ChangeSide, DetailSplitDrag, FileDiff, RepoView, SplitDragGhost,
};
use crate::settings::{DetailPosition, DiffView, Settings, SplitId};
use crate::theme;
use crate::ui;
use crate::vcs::{ChangedFile, FileStatus, VcsKind};

/// Height of one History row; the graph is drawn to fill it exactly.
const COMMIT_ROW_HEIGHT: f32 = 28.;

impl RepoView {
    pub(crate) fn render_history(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let view = cx.entity();
        let focus = self.focus_handle.clone();
        let commits = self.visible_commits.clone();
        let graphs = self.visible_graph.clone();
        let selected = self.selected_commit.clone();

        let show_graph = self.filter.read(cx).text().trim().is_empty()
            || (self.compare.is_none()
                && self.search.as_ref().is_some_and(|s| s.results.is_some()));
        // What the header says about a comparison.
        let compare_note: Option<(String, u32)> = self.compare.as_ref().map(|c| {
            if let Some(err) = &c.error {
                (
                    format!(
                        "Comparing {} failed: {}",
                        c.label,
                        err.lines().next().unwrap_or("")
                    ),
                    theme::RED,
                )
            } else if let Some(result) = c.result.as_ref().filter(|_| !c.loading) {
                let n = result.commit_count();
                let more = if n >= 600 { " (the newest 600)" } else { "" };
                (
                    format!(
                        "Comparing {}: {n} commit{}{more}, {} file{}",
                        c.label,
                        if n == 1 { "" } else { "s" },
                        result.files.len(),
                        if result.files.len() == 1 { "" } else { "s" },
                    ),
                    theme::ACCENT_BRIGHT,
                )
            } else {
                (format!("Comparing {}...", c.label), theme::TEXT_MUTED)
            }
        });
        // What the header says about a whole-history search.
        let search_note: Option<(String, u32)> = self.search.as_ref().map(|s| {
            if s.loading {
                ("Searching all history...".to_string(), theme::TEXT_MUTED)
            } else if let Some(err) = &s.error {
                (
                    format!("Search failed: {}", err.lines().next().unwrap_or("")),
                    theme::RED,
                )
            } else {
                let count = s.results.as_ref().map_or(0, |r| r.len());
                let more = if count >= 600 {
                    " (the newest 600)"
                } else {
                    ""
                };
                (
                    format!("{count} found in all history{more}"),
                    theme::ACCENT_BRIGHT,
                )
            }
        });
        let filter_hint = !self.filter.read(cx).text().trim().is_empty()
            && self.search.is_none()
            && self.compare.is_none();
        let comparing = compare_note.is_some();
        let search_note = compare_note.or(search_note);

        let total_count = self.snapshot.commits.len();
        let visible_count = commits.len();
        let position = cx.global::<Settings>().detail_position;
        let filter_input = ui::input_view(self.filter.clone(), window, cx, Some(px(210.)), px(28.));

        let scroll = self.commit_scroll.clone();
        // The columns that fit depend on the list's width (the details panel
        // can take much of it), so build the rows once that is known.
        let list = container_query(move |size, _window, _cx| {
            let width = f32::from(size.width);
            let show_author = width >= 720.;
            let show_date = width >= 560.;
            // Without room for names, authors are still shown as avatars.
            let show_avatar = !show_author && width >= 420.;
            let rows = uniform_list("commit-list", commits.len(), move |range, _window, cx| {
                let mut items = Vec::new();
                for ix in range {
                    let Some(commit) = commits.get(ix) else {
                        continue;
                    };
                    let graph = graphs.get(ix).cloned().unwrap_or_default();
                    let is_selected = selected.as_deref() == Some(commit.id.as_str());
                    let commit_id = commit.id.clone();
                    let menu_id = commit.id.clone();
                    let click_view = view.clone();
                    let menu_view = view.clone();
                    let click_focus = focus.clone();
                    let menu_focus = focus.clone();

                    // One line per commit, as in SourceTree: graph, refs and
                    // title, then author, date and hash in dim columns.
                    let mut title = div()
                        .flex_1()
                        .min_w(px(0.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(5.))
                        .overflow_hidden();
                    let all_changes = commit.id == COMPARE_ROW;
                    if all_changes {
                        title = title.child(
                            div()
                                .flex_none()
                                .px(px(4.))
                                .rounded(px(3.))
                                .bg(rgb(theme::ACCENT).opacity(0.22))
                                .text_color(rgb(theme::ACCENT_BRIGHT))
                                .text_size(px(10.))
                                .font_weight(gpui::FontWeight::BOLD)
                                .child("diff"),
                        );
                    }
                    if commit.is_working_copy {
                        title = title.child(
                            div()
                                .flex_none()
                                .px(px(4.))
                                .rounded(px(3.))
                                .bg(rgb(theme::YELLOW).opacity(0.22))
                                .text_color(rgb(theme::YELLOW))
                                .text_size(px(10.))
                                .font_weight(gpui::FontWeight::BOLD)
                                .child("@"),
                        );
                    }
                    if commit.conflicted {
                        title = title.child(
                            div()
                                .flex_none()
                                .px(px(4.))
                                .rounded(px(3.))
                                .bg(rgb(theme::RED).opacity(0.2))
                                .text_color(rgb(theme::RED))
                                .text_size(px(9.5))
                                .font_weight(gpui::FontWeight::BOLD)
                                .child("conflict"),
                        );
                    }
                    for (rix, r) in commit.refs.iter().enumerate() {
                        title = title.child(ref_badge(r, ("ref", rix), Some(px(220.))));
                    }
                    let summary = if commit.summary.is_empty() {
                        "(no description set)".to_string()
                    } else {
                        commit.summary.clone()
                    };
                    title = title.child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(13.))
                            .text_color(rgb(theme::TEXT))
                            .child(summary),
                    );

                    let meta = |width: f32, text: String| {
                        div()
                            .flex_none()
                            .w(px(width))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(text)
                    };
                    let id_text = commit
                        .short_change_id()
                        .map(|cid| cid.chars().take(8).collect::<String>())
                        .unwrap_or_else(|| commit.short_id.clone());
                    let details = div()
                        .when(all_changes, |el| el.invisible())
                        .flex_none()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(10.))
                        .text_size(px(11.5))
                        .text_color(rgb(theme::TEXT_MUTED))
                        .when(show_author, |el| {
                            el.child(
                                div()
                                    .flex_none()
                                    .w(px(140.))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(avatar(
                                        &commit.author,
                                        &commit.author_email,
                                        px(18.),
                                        cx,
                                    ))
                                    .child(meta(0., commit.author.clone()).flex_1().min_w(px(0.))),
                            )
                        })
                        .when(show_avatar, |el| {
                            el.child(avatar(&commit.author, &commit.author_email, px(18.), cx))
                        })
                        .when(show_date, |el| el.child(meta(104., commit.date.clone())))
                        .child(
                            meta(62., id_text)
                                .font_family(theme::MONO_FONT)
                                .text_color(rgb(if commit.change_id.is_some() {
                                    theme::PURPLE
                                } else {
                                    theme::HASH
                                })),
                        );

                    let row_graph_width = graph_width(&graph);
                    let graph_canvas = canvas(
                        move |_, _, _| {},
                        move |bounds, _, window, _| paint_graph_row(&graph, bounds, window),
                    )
                    .w(row_graph_width)
                    .h_full()
                    .flex_none();

                    let mut row = div()
                        .id(("commit-row", ix))
                        .h(px(COMMIT_ROW_HEIGHT))
                        .w_full()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(4.))
                        .pr(px(12.))
                        .cursor_pointer()
                        .when(is_selected, |el| el.bg(rgb(theme::BG_SELECTED)))
                        .when(!is_selected, |el| el.hover(|s| s.bg(rgb(theme::BG_HOVER))));
                    // Filtered commit lists do not have valid lane positions, so
                    // hide the graph while a filter is active.
                    if show_graph {
                        row = row.child(graph_canvas);
                    } else {
                        row = row.pl(px(12.));
                    }
                    row = row
                        .child(title)
                        .child(details)
                        .on_click(move |_: &ClickEvent, window, cx| {
                            window.focus(&click_focus, cx);
                            click_view
                                .update(cx, |this, cx| this.select_commit(commit_id.clone(), cx));
                        })
                        .on_mouse_down(
                            MouseButton::Right,
                            move |event: &MouseDownEvent, window, cx| {
                                window.focus(&menu_focus, cx);
                                menu_view.update(cx, |this, cx| {
                                    this.open_commit_menu(menu_id.clone(), event.position, cx)
                                });
                            },
                        );
                    items.push(row.into_any_element());
                }
                items
            })
            .track_scroll(&scroll)
            .h_full();

            // Column headers, with the same widths as the rows' columns.
            let column =
                |width: f32, label: &'static str| div().flex_none().w(px(width)).child(label);
            let header = div()
                .flex_none()
                .h(px(24.))
                .w_full()
                .pl(px(12.))
                .pr(px(12.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .bg(rgb(theme::BG_PANEL))
                .border_b_1()
                .border_color(rgb(theme::BORDER))
                .text_size(px(11.))
                .text_color(rgb(theme::TEXT_DIM))
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_row()
                        .when(show_graph, |el| el.child(column(56., "Graph")))
                        .child("Commit & Refs"),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .flex_row()
                        .gap(px(10.))
                        .when(show_author, |el| el.child(column(140., "Author")))
                        .when(show_avatar, |el| el.child(column(18., "")))
                        .when(show_date, |el| el.child(column(104., "Date")))
                        .child(column(62., "SHA")),
                );
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(header)
                .child(div().flex_1().min_h(px(0.)).child(rows))
        });

        let left = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .overflow_hidden()
            .child(
                div()
                    .flex_none()
                    .h(px(38.))
                    .px(px(12.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .bg(rgb(theme::BG_PANEL))
                    .border_b_1()
                    .border_color(rgb(theme::BORDER))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(gpui::FontWeight::BOLD)
                            .child("History"),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(theme::TEXT_DIM))
                            .child(match &search_note {
                                Some(_) => format!("{visible_count}"),
                                None => format!("{visible_count} / {total_count}"),
                            }),
                    )
                    .when_some(search_note, |el, (note, color)| {
                        el.child(div().text_size(px(11.5)).text_color(rgb(color)).child(note))
                            .child(
                                ui::pill_button("search-clear", "Clear", false, false).on_click(
                                    cx.listener(move |this, _: &ClickEvent, _window, cx| {
                                        if comparing {
                                            this.clear_compare(cx)
                                        } else {
                                            this.clear_search(cx)
                                        }
                                    }),
                                ),
                            )
                    })
                    .when(filter_hint, |el| {
                        el.child(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(theme::TEXT_DIM))
                                .child("Enter: search all history (author:, path:, content:)"),
                        )
                    })
                    .child(div().flex_1())
                    .child(Self::render_dock_control(position, cx))
                    .child(filter_input),
            )
            .child(div().flex_1().min_h(px(0.)).child(list));

        let detail = self.render_commit_detail(window, cx);
        let size = px(cx.global::<Settings>().detail_size());
        let right = position == DetailPosition::Right;

        // A 5 px hit area around a 1 px rule; drag to resize, double-click
        // to restore the default size.
        let splitter = div()
            .id("detail-splitter")
            .group("detail-splitter")
            .flex_none()
            .flex()
            .justify_center()
            .items_center()
            .when(right, |el| {
                el.w(px(5.)).h_full().cursor(CursorStyle::ResizeLeftRight)
            })
            .when(!right, |el| {
                el.h(px(5.))
                    .w_full()
                    .flex_col()
                    .cursor(CursorStyle::ResizeUpDown)
            })
            .child(
                div()
                    .when(right, |el| el.w(px(1.)).h_full())
                    .when(!right, |el| el.h(px(1.)).w_full())
                    .bg(rgb(theme::BORDER))
                    .group_hover("detail-splitter", |s| s.bg(rgb(theme::ACCENT))),
            )
            .on_drag(DetailSplitDrag, |_, _, _, cx| cx.new(|_| SplitDragGhost))
            // Elements that start drags get no click events, so detect the
            // double-click on mouse up.
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|_, event: &MouseUpEvent, _window, cx| {
                    if event.click_count == 2 {
                        cx.global_mut::<Settings>().reset_detail_size();
                        cx.notify();
                    }
                }),
            );

        let panel = div()
            .flex_none()
            .overflow_hidden()
            .bg(rgb(theme::BG_PANEL_ALT))
            .when(right, |el| el.w(size).h_full())
            .when(!right, |el| el.h(size).w_full())
            .child(detail);

        div()
            .flex()
            .when(right, |el| el.flex_row())
            .when(!right, |el| el.flex_col())
            .flex_1()
            .min_h(px(0.))
            .overflow_hidden()
            .on_drag_move(
                cx.listener(|_, event: &DragMoveEvent<DetailSplitDrag>, _window, cx| {
                    let bounds = event.bounds;
                    let pointer = event.event.position;
                    let settings = cx.global_mut::<Settings>();
                    match settings.detail_position {
                        DetailPosition::Right => settings.set_detail_size(
                            f32::from(bounds.right() - pointer.x),
                            f32::from(bounds.size.width),
                        ),
                        DetailPosition::Bottom => settings.set_detail_size(
                            f32::from(bounds.bottom() - pointer.y),
                            f32::from(bounds.size.height),
                        ),
                    }
                    cx.notify();
                }),
            )
            .on_drop(cx.listener(|_, _: &DetailSplitDrag, _window, cx| {
                cx.global_mut::<Settings>().save_if_dirty();
            }))
            .child(left)
            .child(splitter)
            .child(panel)
            .into_any_element()
    }

    /// "Unified | Side-by-side" toggle for diffs (saved in the settings).
    pub(crate) fn render_diff_view_toggle(&self, cx: &mut Context<Self>) -> AnyElement {
        let current = cx.global::<Settings>().diff_view;
        let option = |id: &'static str, label: &'static str, value: DiffView| {
            let active = current == value;
            div()
                .id(id)
                .px(px(7.))
                .rounded(px(4.))
                .text_size(px(11.5))
                .when(active, |el| {
                    el.bg(rgb(theme::BG_SELECTED)).text_color(rgb(theme::TEXT))
                })
                .when(!active, |el| {
                    el.text_color(rgb(theme::TEXT_MUTED))
                        .cursor_pointer()
                        .hover(|s| s.text_color(rgb(theme::TEXT)))
                })
                .child(label)
                .on_click(cx.listener(move |_, _: &ClickEvent, _window, cx| {
                    cx.global_mut::<Settings>().set_diff_view(value);
                    cx.notify();
                }))
        };
        div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.))
            .p(px(2.))
            .rounded(px(6.))
            .border_1()
            .border_color(rgb(theme::BORDER_STRONG))
            .child(option("diff-view-unified", "Unified", DiffView::Unified))
            .child(option(
                "diff-view-split",
                "Side-by-side",
                DiffView::SideBySide,
            ))
            .into_any_element()
    }

    /// "Details: Right | Bottom" toggle in the History header.
    fn render_dock_control(position: DetailPosition, cx: &mut Context<Self>) -> AnyElement {
        let option = |id: &'static str, label: &'static str, value: DetailPosition| {
            let active = position == value;
            div()
                .id(id)
                .px(px(7.))
                .py(px(2.))
                .rounded(px(4.))
                .text_size(px(11.))
                .border_1()
                .when(active, |el| {
                    let (bg, border, fg) = theme::badge_colors(theme::ACCENT);
                    el.bg(bg).border_color(rgb(border)).text_color(rgb(fg))
                })
                .when(!active, |el| el.border_color(transparent_black()))
                .when(!active, |el| {
                    el.text_color(rgb(theme::TEXT_MUTED))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(theme::BG_HOVER)).text_color(rgb(theme::TEXT)))
                })
                .child(label)
                .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                    this.set_detail_position(value, cx);
                }))
        };
        div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.))
            .p(px(2.))
            .rounded(px(6.))
            .border_1()
            .border_color(rgb(theme::BORDER))
            .child(
                div()
                    .px(px(5.))
                    .text_size(px(11.))
                    .text_color(rgb(theme::TEXT_DIM))
                    .child("Details"),
            )
            .child(option("dock-right", "Right", DetailPosition::Right))
            .child(option("dock-bottom", "Bottom", DetailPosition::Bottom))
            .into_any_element()
    }

    pub(crate) fn render_changes(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let view = cx.entity();
        let kind = self.repo.kind;
        let files: Vec<ChangedFile> = self.snapshot.files.clone();
        let selected_file = self.selected_file.clone();
        let file_diff: Option<FileDiff> = self.file_diff.clone();
        let diff_loading = self.file_diff_loading;

        // One list with a section per side: Staged then Unstaged (Git), or
        // the working-copy changes (jj). A file with both kinds of change
        // appears in both sections.
        let mut rows: Vec<ChangesRow> = Vec::new();
        match kind {
            VcsKind::Git => {
                let staged: Vec<&ChangedFile> = files.iter().filter(|f| f.staged).collect();
                let unstaged: Vec<&ChangedFile> = files
                    .iter()
                    .filter(|f| f.unstaged || f.status == FileStatus::Untracked)
                    .collect();
                rows.push(ChangesRow::Header(ChangeSide::Staged, staged.len()));
                rows.extend(
                    staged
                        .into_iter()
                        .map(|f| ChangesRow::File(f.clone(), ChangeSide::Staged)),
                );
                rows.push(ChangesRow::Header(ChangeSide::Unstaged, unstaged.len()));
                rows.extend(
                    unstaged
                        .into_iter()
                        .map(|f| ChangesRow::File(f.clone(), ChangeSide::Unstaged)),
                );
            }
            VcsKind::Jj => {
                rows.push(ChangesRow::Header(ChangeSide::Unstaged, files.len()));
                rows.extend(
                    files
                        .iter()
                        .map(|f| ChangesRow::File(f.clone(), ChangeSide::Unstaged)),
                );
            }
        }
        let rows = std::rc::Rc::new(rows);
        let staged_stats = std::rc::Rc::new(self.snapshot.staged_stats.clone());
        let unstaged_stats = std::rc::Rc::new(self.snapshot.unstaged_stats.clone());
        let submodule_paths: std::rc::Rc<std::collections::HashSet<String>> = std::rc::Rc::new(
            self.snapshot
                .submodules
                .iter()
                .map(|s| s.path.clone())
                .collect(),
        );
        let selected_side = self.selected_side;
        let list_view = view.clone();
        let list_rows = rows.clone();
        let list_selected = selected_file.clone();
        let file_list = uniform_list("file-list", rows.len(), move |range, _window, _cx| {
            range
                .filter_map(|ix| {
                    let row = list_rows.get(ix)?;
                    let element = match row {
                        ChangesRow::Header(side, count) => {
                            changes_header(kind, *side, *count, list_view.clone())
                                .into_any_element()
                        }
                        ChangesRow::File(file, side) => {
                            let stats = match side {
                                ChangeSide::Staged => staged_stats.get(&file.path),
                                ChangeSide::Unstaged => unstaged_stats.get(&file.path),
                            }
                            .copied();
                            let selected = list_selected.as_deref() == Some(file.path.as_str())
                                && (kind == VcsKind::Jj || selected_side == *side);
                            let path = file.path.clone();
                            let side = *side;
                            let staged = file.staged;
                            let click_view = list_view.clone();
                            let submodule = submodule_paths.contains(&file.path);
                            changed_file_row(file, stats, selected, submodule)
                                .id(("file-row", ix))
                                .on_click(move |event: &ClickEvent, _window, cx| {
                                    let path = path.clone();
                                    // Double-click moves the file to the other list.
                                    let toggle = event.click_count() == 2 && kind == VcsKind::Git;
                                    click_view.update(cx, |this, cx| {
                                        if toggle && side == ChangeSide::Unstaged {
                                            this.stage_file(path, cx)
                                        } else if toggle && staged {
                                            this.unstage_file(path, cx)
                                        } else {
                                            this.select_file_side(path, side, cx)
                                        }
                                    });
                                })
                                .into_any_element()
                        }
                    };
                    Some(element)
                })
                .collect()
        })
        .track_scroll(&self.files_scroll)
        .size_full();

        let file_area: AnyElement = if files.is_empty() {
            centered_text("Working tree clean".to_string(), theme::TEXT_DIM)
        } else {
            file_list.into_any_element()
        };
        let composer = self.render_composer(window, cx);
        let left = self.split_panes(SplitId::Composer, false, file_area, composer, cx);

        // Right-hand diff pane.
        let selected_file_info = selected_file
            .as_ref()
            .and_then(|p| files.iter().find(|f| &f.path == p).cloned());

        let mut diff_header = div()
            .flex_none()
            .h(px(38.))
            .px(px(10.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .bg(rgb(theme::BG_PANEL))
            .border_b_1()
            .border_color(rgb(theme::BORDER));

        if let Some(info) = &selected_file_info {
            let side = if kind == VcsKind::Jj {
                ChangeSide::Unstaged
            } else {
                self.selected_side
            };
            let stats = match side {
                ChangeSide::Staged => self.snapshot.staged_stats.get(&info.path),
                ChangeSide::Unstaged => self.snapshot.unstaged_stats.get(&info.path),
            }
            .copied();
            diff_header = diff_header
                .child(status_letter(info.status))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(12.))
                        .text_color(rgb(theme::TEXT))
                        .child(info.display_path()),
                )
                .when_some(stats, |el, stats| el.child(line_stats(stats)))
                .child(self.render_diff_view_toggle(cx));
            let path = info.path.clone();
            match (kind, side) {
                (VcsKind::Git, ChangeSide::Unstaged) => {
                    diff_header = diff_header.child(
                        ui::pill_button("diff-stage-file", "Stage File", false, false).on_click(
                            cx.listener(move |this, _: &ClickEvent, _window, cx| {
                                this.stage_file(path.clone(), cx)
                            }),
                        ),
                    );
                }
                (VcsKind::Git, ChangeSide::Staged) => {
                    diff_header = diff_header.child(
                        ui::pill_button("diff-unstage-file", "Unstage File", false, false)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                                this.unstage_file(path.clone(), cx)
                            })),
                    );
                }
                (VcsKind::Jj, _) => {}
            }
            let file = info.clone();
            let discard = if kind == VcsKind::Jj {
                "Restore"
            } else {
                "Discard"
            };
            diff_header = diff_header.child(
                div()
                    .id("diff-discard")
                    .flex_none()
                    .px(px(10.))
                    .py(px(4.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(rgb(theme::RED).opacity(0.5))
                    .text_size(px(12.))
                    .text_color(rgb(theme::RED))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(theme::RED).opacity(0.12)))
                    .child(discard)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                        this.request_discard_file(&file, cx)
                    })),
            );
        } else {
            diff_header = diff_header.child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(theme::TEXT_MUTED))
                    .child("Diff"),
            );
        }

        let diff_body: AnyElement = if self.selected_conflict().is_some() {
            self.render_conflict_editor(window, cx)
        } else if let Some(diff) = file_diff {
            let lines = diff.lines.clone();
            let line_count = lines.len();
            // Per-hunk buttons where the file's hunks can be applied.
            let actions = self.hunk_patch(0).map(|_| HunkActions {
                view: view.clone(),
                side: self.selected_side,
            });
            let list = wrapped_diff_list(
                &diff.list,
                lines,
                cx.global::<Settings>().diff_view,
                actions,
            );
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h(px(0.))
                .overflow_hidden()
                .child(
                    div()
                        .flex_none()
                        .h(px(26.))
                        .px(px(10.))
                        .flex()
                        .items_center()
                        .text_size(px(11.))
                        .text_color(rgb(theme::TEXT_DIM))
                        .child(if line_count == 0 {
                            "No textual diff".to_string()
                        } else {
                            format!("{line_count} lines")
                        }),
                )
                .child(div().flex_1().min_h(px(0.)).child(list))
                .into_any_element()
        } else if diff_loading {
            centered_text("Loading diff…".to_string(), theme::CYAN)
        } else {
            centered_text(
                "Select a changed file to view its diff".to_string(),
                theme::TEXT_DIM,
            )
        };

        let right = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .h_full()
            .overflow_hidden()
            .bg(rgb(theme::BG_PANEL_ALT))
            .child(diff_header)
            .child(diff_body);

        let main = self.split_panes(
            SplitId::WorkingFiles,
            true,
            left.into_any_element(),
            right.into_any_element(),
            cx,
        );
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .overflow_hidden()
            .child(main)
            .into_any_element()
    }

    fn render_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let kind = self.repo.kind;
        let message_empty = self.composed_message(cx).is_empty();
        let staged = self.snapshot.staged_count();
        let amend = self.amend;
        let message_editor = self.commit_message.clone();

        let hint = match kind {
            VcsKind::Git => "Ctrl+Enter to commit",
            VcsKind::Jj => "jj commit starts a new working-copy change",
        };
        let label = "Commit summary";

        // The message box grows with the (resizable) composer pane; the label
        // row above it and the button row below take the rest.
        let composer_height = cx.global::<Settings>().split(SplitId::Composer);
        let summary = ui::input_view(self.commit_summary.clone(), window, cx, None, px(28.));
        let text_area = ui::text_area_view(
            message_editor,
            window,
            cx,
            None,
            px((composer_height - 128.).max(36.)),
        );

        let label_row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(label),
            )
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(rgb(theme::TEXT_DIM))
                    .child(hint),
            );

        let commit_label = match kind {
            VcsKind::Git if amend => "Amend commit".to_string(),
            VcsKind::Git if staged > 0 => format!("Commit {staged} staged"),
            _ => "Commit".to_string(),
        };
        let commit_button = ui::icon_pill_button(
            "composer-commit",
            ui::Icon::Commit,
            commit_label,
            true,
            message_empty,
        )
        .on_click(cx.listener(|this, _: &ClickEvent, _window, cx| this.commit_current(cx)));

        // Buttons under the message box, on the left where the pointer
        // already is: Commit first, then "Amend last commit" (Git) or jj's
        // other actions.
        let mut buttons = div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.));
        match kind {
            VcsKind::Git => {
                buttons = buttons.child(commit_button).child(
                    div()
                        .id("amend-toggle")
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(7.))
                        .px(px(6.))
                        .py(px(3.))
                        .rounded(px(5.))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(theme::BG_HOVER)))
                        .on_click(cx.listener(|this, _: &ClickEvent, _window, cx| {
                            this.amend = !this.amend;
                            cx.notify();
                        }))
                        .child(
                            div()
                                .flex_none()
                                .w(px(15.))
                                .h(px(15.))
                                .rounded(px(3.))
                                .border_1()
                                .border_color(rgb(if amend {
                                    theme::ACCENT
                                } else {
                                    theme::BORDER_STRONG
                                }))
                                .bg(rgb(if amend {
                                    theme::ACCENT
                                } else {
                                    theme::BG_INPUT
                                }))
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(amend, |el| el.child(ui::check_mark(theme::TEXT_ON_ACCENT))),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(rgb(if amend {
                                    theme::TEXT
                                } else {
                                    theme::TEXT_MUTED
                                }))
                                .child("Amend last commit"),
                        ),
                );
            }
            VcsKind::Jj => {
                buttons = buttons
                    .child(commit_button)
                    .child(
                        ui::pill_button("composer-describe", "Describe", false, message_empty)
                            .on_click(cx.listener(|this, _: &ClickEvent, _window, cx| {
                                this.jj_describe(cx)
                            })),
                    )
                    .child(
                        ui::pill_button("composer-new", "New", false, false).on_click(
                            cx.listener(|this, _: &ClickEvent, _window, cx| this.jj_new(cx)),
                        ),
                    )
                    .child(
                        ui::pill_button("composer-squash", "Squash", false, false).on_click(
                            cx.listener(|this, _: &ClickEvent, _window, cx| this.jj_squash(cx)),
                        ),
                    )
                    .child(
                        ui::pill_button("composer-undo", "Undo", false, false).on_click(
                            cx.listener(|this, _: &ClickEvent, _window, cx| this.jj_undo(cx)),
                        ),
                    );
            }
        }

        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(6.))
            .px(px(12.))
            .py(px(10.))
            .bg(rgb(theme::BG_PANEL))
            .child(label_row)
            .child(summary)
            .child(text_area)
            .child(buttons)
            .into_any_element()
    }
}

pub(crate) fn centered_text(text: String, color: u32) -> AnyElement {
    div()
        .flex_1()
        .flex()
        .items_center()
        .justify_center()
        .p(px(24.))
        .text_size(px(12.))
        .text_color(rgb(color))
        .child(text)
        .into_any_element()
}

/// A diff whose long lines wrap instead of being clipped at the panel edge.
/// Per-hunk buttons for a diff: Local Changes' staged or unstaged side.
#[derive(Clone)]
pub(crate) struct HunkActions {
    pub view: Entity<RepoView>,
    pub side: ChangeSide,
}

pub(crate) fn wrapped_diff_list(
    lists: &crate::repo_view::DiffLists,
    lines: std::rc::Rc<Vec<DiffLine>>,
    view: crate::settings::DiffView,
    actions: Option<HunkActions>,
) -> gpui::List {
    match view {
        crate::settings::DiffView::Unified => {
            let hunks = lists.unified_hunks.clone();
            list(lists.unified.clone(), move |ix, _window, _cx| {
                match lines.get(ix) {
                    Some(line) => {
                        with_hunk_actions(RepoView::diff_line_row(line), hunks.get(ix), &actions)
                    }
                    None => div().into_any_element(),
                }
            })
        }
        crate::settings::DiffView::SideBySide => {
            let rows = lists.split_rows.clone();
            let hunks = lists.split_hunks.clone();
            list(lists.split.clone(), move |ix, _window, _cx| {
                match rows.get(ix) {
                    Some(row) => {
                        with_hunk_actions(RepoView::split_diff_row(row), hunks.get(ix), &actions)
                    }
                    None => div().into_any_element(),
                }
            })
        }
    }
    .size_full()
}

/// Add the hunk buttons to a hunk header row.
fn with_hunk_actions(
    row: AnyElement,
    hunk: Option<&Option<usize>>,
    actions: &Option<HunkActions>,
) -> AnyElement {
    let (Some(Some(hunk)), Some(actions)) = (hunk, actions) else {
        return row;
    };
    let hunk = *hunk;
    let button = |id: &'static str, label: &'static str, danger: bool| {
        div()
            .id((id, hunk))
            .flex_none()
            .px(px(8.))
            .h(px(18.))
            .flex()
            .items_center()
            .rounded(px(4.))
            .bg(rgb(theme::BG_ELEVATED))
            .border_1()
            .border_color(rgb(if danger {
                theme::RED
            } else {
                theme::BORDER_STRONG
            }))
            .text_size(px(11.))
            .text_color(rgb(if danger { theme::RED } else { theme::TEXT }))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(theme::BG_HOVER)))
            .child(label)
    };
    let mut buttons = div()
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .px(px(8.))
        .bg(rgb(theme::DIFF_HUNK_BG));
    match actions.side {
        ChangeSide::Unstaged => {
            let stage = actions.view.clone();
            let discard = actions.view.clone();
            buttons = buttons
                .child(button("hunk-stage", "Stage Hunk", false).on_click(
                    move |_: &ClickEvent, _window, cx| {
                        stage.update(cx, |this, cx| this.stage_hunk(hunk, cx));
                    },
                ))
                .child(button("hunk-discard", "Discard Hunk", true).on_click(
                    move |_: &ClickEvent, _window, cx| {
                        discard.update(cx, |this, cx| this.request_discard_hunk(hunk, cx));
                    },
                ));
        }
        ChangeSide::Staged => {
            let unstage = actions.view.clone();
            buttons = buttons.child(button("hunk-unstage", "Unstage Hunk", false).on_click(
                move |_: &ClickEvent, _window, cx| {
                    unstage.update(cx, |this, cx| this.unstage_hunk(hunk, cx));
                },
            ));
        }
    }
    div()
        .w_full()
        .flex()
        .flex_row()
        .items_center()
        .bg(rgb(theme::DIFF_HUNK_BG))
        .child(div().flex_1().min_w(px(0.)).child(row))
        .child(buttons)
        .into_any_element()
}

/// A row of the Local Changes list.
enum ChangesRow {
    Header(ChangeSide, usize),
    File(ChangedFile, ChangeSide),
}

/// "Staged Changes 2 [Unstage All]" / "Unstaged Changes 3 [Stage All]".
fn changes_header(
    kind: VcsKind,
    side: ChangeSide,
    count: usize,
    view: Entity<RepoView>,
) -> Stateful<Div> {
    let (label, action, color) = match (kind, side) {
        (VcsKind::Jj, _) => ("Working Copy Changes", None, theme::YELLOW),
        (VcsKind::Git, ChangeSide::Staged) => ("Staged Changes", Some("Unstage All"), theme::GREEN),
        (VcsKind::Git, ChangeSide::Unstaged) => {
            ("Unstaged Changes", Some("Stage All"), theme::YELLOW)
        }
    };
    let mut row = div()
        .id(match side {
            ChangeSide::Staged => "changes-header-staged",
            ChangeSide::Unstaged => "changes-header-unstaged",
        })
        .h(px(FILE_ROW_HEIGHT))
        .w_full()
        .px(px(12.))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .bg(rgb(theme::BG_PANEL))
        .border_b_1()
        .border_color(rgb(theme::BORDER))
        .child(
            div()
                .text_size(px(12.5))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(rgb(theme::TEXT))
                .child(label),
        )
        .child(
            div()
                .font_family(theme::MONO_FONT)
                .text_size(px(11.5))
                .text_color(rgb(color))
                .child(count.to_string()),
        )
        .child(div().flex_1());
    if let Some(action) = action.filter(|_| count > 0) {
        row = row.child(
            div()
                .id(("changes-header-action", side as usize))
                .px(px(6.))
                .rounded(px(4.))
                .text_size(px(11.5))
                .text_color(rgb(theme::ACCENT))
                .cursor_pointer()
                .hover(|s| s.bg(rgb(theme::BG_HOVER)))
                .child(action)
                .on_click(move |_: &ClickEvent, _window, cx| {
                    view.update(cx, |this, cx| match side {
                        ChangeSide::Staged => this.unstage_all(cx),
                        ChangeSide::Unstaged => this.stage_all(cx),
                    });
                }),
        );
    }
    row
}

const FILE_ROW_HEIGHT: f32 = 28.;

/// A changed file: status letter, name with its folder dimmed, +/- counts.
fn changed_file_row(
    file: &ChangedFile,
    stats: Option<crate::vcs::LineStats>,
    selected: bool,
    submodule: bool,
) -> Div {
    let path = file.display_path();
    let (dir, name) = match path.rsplit_once('/') {
        Some((dir, name)) => (dir.to_string(), name.to_string()),
        None => (String::new(), path.clone()),
    };
    div()
        .h(px(FILE_ROW_HEIGHT))
        .w_full()
        .px(px(12.))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .cursor_pointer()
        .when(selected, |el| el.bg(rgb(theme::BG_SELECTED)))
        .when(!selected, |el| el.hover(|s| s.bg(rgb(theme::BG_HOVER))))
        .child(status_letter(file.status))
        .child(
            div()
                .flex_none()
                .max_w(relative(0.6))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .font_family(theme::MONO_FONT)
                .text_size(px(12.))
                .text_color(rgb(theme::TEXT))
                .child(name),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .font_family(theme::MONO_FONT)
                .text_size(px(11.))
                .text_color(rgb(theme::TEXT_DIM))
                .child(dir),
        )
        .when(submodule, |el| {
            el.child(
                div()
                    .flex_none()
                    .px(px(5.))
                    .rounded(px(3.))
                    .border_1()
                    .border_color(rgb(theme::BORDER_STRONG))
                    .text_size(px(10.5))
                    .text_color(rgb(theme::TEXT_MUTED))
                    .child("submodule"),
            )
        })
        .when_some(stats, |el, stats| el.child(line_stats(stats)))
}

/// A file status as a small colored letter box (M, A, D, ...).
fn status_letter(status: FileStatus) -> Div {
    div()
        .flex_none()
        .w(px(18.))
        .h(px(18.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .bg(rgb(status.color()).opacity(0.16))
        .text_color(rgb(status.color()))
        .text_size(px(10.5))
        .font_family(theme::MONO_FONT)
        .font_weight(gpui::FontWeight::BOLD)
        .child(status.code())
}

/// "+12 -7" in green and red ("bin" for binary changes).
fn line_stats(stats: crate::vcs::LineStats) -> Div {
    let el = div()
        .flex_none()
        .flex()
        .flex_row()
        .gap(px(5.))
        .font_family(theme::MONO_FONT)
        .text_size(px(11.5));
    match (stats.added, stats.removed) {
        (Some(added), Some(removed)) => el
            .child(
                div()
                    .text_color(rgb(theme::GREEN))
                    .child(format!("+{added}")),
            )
            .child(
                div()
                    .text_color(rgb(theme::RED))
                    .child(format!("-{removed}")),
            ),
        _ => el.text_color(rgb(theme::TEXT_DIM)).child("bin"),
    }
}
