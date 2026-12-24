//! The commit details panel: Details, Changes and Files tabs for the commit
//! selected in History. The Changes and Files tabs are split into a list and
//! a viewer; the panes sit side by side when the panel is docked at the
//! bottom and stack when it is docked on the right, and both splits are
//! resizable (see `split_view.rs`).

use std::rc::Rc;

use gpui::prelude::*;
use gpui::*;

use crate::avatar::avatar;
use crate::diff::{DiffFile, DiffLine};
use crate::file_tree::{FileContent, TreeRow};
use crate::repo_render::ref_badge;
use crate::repo_sections::wrapped_diff_list;
use crate::repo_view::{COMPARE_ROW, RepoView};
use crate::settings::{DetailPosition, DetailTab, Settings, SplitId};
use crate::theme;
use crate::vcs::Commit;

const TAB_BAR_HEIGHT: f32 = 34.;
const LIST_ROW_HEIGHT: f32 = 24.;
const TREE_INDENT: f32 = 14.;

impl RepoView {
    pub(crate) fn render_commit_detail(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(selected_id) = self.selected_commit.clone() else {
            return placeholder("Select a commit to inspect it");
        };
        let Some(commit) = self.find_commit(&selected_id).cloned() else {
            return placeholder("Commit not found");
        };
        let settings = cx.global::<Settings>();
        let tab = settings.detail_tab;
        // Docked at the bottom the panel is wide and short: put a tab's two
        // panes side by side. Docked on the right, stack them.
        let wide = settings.detail_position == DetailPosition::Bottom;
        let change_count = self
            .commit_detail
            .as_ref()
            .filter(|d| d.commit_id == commit.id)
            .map(|d| d.files.len());

        let all_changes = commit.id == COMPARE_ROW;
        let body = match tab {
            DetailTab::Details if all_changes => self.render_compare_details(&commit, cx),
            DetailTab::Files if all_changes => placeholder("Select a commit to browse its files"),
            DetailTab::Details => self.render_details_tab(&commit, cx),
            DetailTab::Changes => self.render_changes_tab(&commit, wide, cx),
            DetailTab::Files => self.render_files_tab(wide, cx),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(self.render_detail_tab_bar(tab, change_count, &commit, cx))
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(body),
            )
            .into_any_element()
    }

    fn render_detail_tab_bar(
        &mut self,
        active: DetailTab,
        change_count: Option<usize>,
        commit: &Commit,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut bar = div()
            .flex_none()
            .h(px(TAB_BAR_HEIGHT))
            .px(px(8.))
            .flex()
            .flex_row()
            .items_end()
            .gap(px(2.))
            .bg(rgb(theme::BG_PANEL))
            .border_b_1()
            .border_color(rgb(theme::BORDER));
        for tab in DetailTab::ALL {
            let is_active = tab == active;
            let label = match (tab, change_count) {
                (DetailTab::Changes, Some(n)) => format!("{} {n}", tab.label()),
                _ => tab.label().to_string(),
            };
            bar = bar.child(
                div()
                    .id(("detail-tab", tab as usize))
                    .h_full()
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .text_size(px(12.5))
                    .border_b_2()
                    .when(is_active, |el| {
                        el.border_color(rgb(theme::ACCENT))
                            .text_color(rgb(theme::TEXT))
                            .font_weight(FontWeight::MEDIUM)
                    })
                    .when(!is_active, |el| {
                        el.border_color(transparent_black())
                            .text_color(rgb(theme::TEXT_MUTED))
                            .cursor_pointer()
                            .hover(|s| s.text_color(rgb(theme::TEXT)))
                    })
                    .child(label)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                        this.set_detail_tab(tab, cx)
                    })),
            );
        }
        // The short SHA as a chip; clicking copies the full hash.
        let hash = commit.id.clone();
        bar.child(div().flex_1())
            .child(
                div()
                    .flex_none()
                    .h_full()
                    .flex()
                    .items_center()
                    .pr(px(2.))
                    .child(
                        div()
                            .id("detail-sha-chip")
                            .h(px(22.))
                            .px(px(7.))
                            .rounded(px(5.))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.))
                            .bg(rgb(theme::BG_ELEVATED))
                            .border_1()
                            .border_color(rgb(theme::BORDER_STRONG))
                            .cursor_pointer()
                            .hover(|s| s.border_color(rgb(theme::ACCENT)))
                            .font_family(theme::MONO_FONT)
                            .text_size(px(11.5))
                            .text_color(rgb(theme::TEXT))
                            .child(commit.short_id.clone())
                            .child(
                                div()
                                    .font_family(theme::UI_FONT)
                                    .text_size(px(10.5))
                                    .text_color(rgb(theme::TEXT_DIM))
                                    .child("Copy"),
                            )
                            .tooltip(|_window, cx| {
                                cx.new(|_| {
                                    crate::repo_render::TextTooltip(
                                        "Copy the full commit hash".into(),
                                    )
                                })
                                .into()
                            })
                            .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                                this.copy_text("commit hash", hash.clone(), cx)
                            })),
                    ),
            )
            .into_any_element()
    }

    // ------------------------------------------------------------------
    // Details tab
    // ------------------------------------------------------------------

    /// The Details tab of a comparison's All Changes row.
    fn render_compare_details(&mut self, commit: &Commit, cx: &mut Context<Self>) -> AnyElement {
        let Some((compare, result)) = self
            .compare
            .as_ref()
            .and_then(|c| Some((c, c.result.as_ref()?)))
        else {
            return placeholder("Comparing...");
        };
        let rev = |id: &str, name: &str, key: &'static str, cx: &mut Context<Self>| {
            let short: String = id.chars().take(8).collect();
            let target = id.to_string();
            let known = self.find_commit(id).is_some();
            div()
                .id(key)
                .flex()
                .flex_row()
                .gap(px(8.))
                .child(div().text_color(rgb(theme::TEXT)).child(name.to_string()))
                .child(
                    div()
                        .font_family(theme::MONO_FONT)
                        .text_color(rgb(theme::HASH))
                        .child(short),
                )
                .when(known, |el| {
                    el.cursor_pointer()
                        .hover(|s| s.text_color(rgb(theme::ACCENT_BRIGHT)))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                            this.select_commit(target.clone(), cx)
                        }))
                })
                .into_any_element()
        };
        let spec = &compare.spec;
        let mut fields = div().flex().flex_col().gap(px(7.));
        fields = fields.child(field(
            "Base",
            rev(&result.base_id, &spec.base, "compare-base", cx),
        ));
        fields = fields.child(field(
            "Target",
            rev(&result.target_id, &spec.target, "compare-target", cx),
        ));
        if spec.branch_point {
            fields = fields.child(field(
                "Since",
                rev(&result.from_id, "branch point", "compare-from", cx),
            ));
        }
        let count =
            |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
        let lines_of = |kind| result.lines.iter().filter(|l| l.kind == kind).count();
        let added = lines_of(crate::diff::DiffKind::Add);
        let removed = lines_of(crate::diff::DiffKind::Del);
        fields = fields.child(field(
            "Changes",
            div()
                .child(format!(
                    "{}, {} (+{added} -{removed})",
                    count(result.commit_count(), "commit", "commits"),
                    count(result.files.len(), "file", "files"),
                ))
                .into_any_element(),
        ));
        let note = if spec.branch_point {
            "What the target changed since it branched off the base."
        } else {
            "Every difference between the base and the target."
        };
        div()
            .id("details-tab")
            .size_full()
            .overflow_y_scroll()
            .px(px(14.))
            .py(px(12.))
            .flex()
            .flex_col()
            .gap(px(14.))
            .text_size(px(12.))
            .child(
                div()
                    .text_size(px(15.))
                    .line_height(px(21.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(theme::TEXT))
                    .child(commit.summary.clone()),
            )
            .child(fields)
            .child(div().text_color(rgb(theme::TEXT_DIM)).child(note))
            .into_any_element()
    }

    fn render_details_tab(&mut self, commit: &Commit, cx: &mut Context<Self>) -> AnyElement {
        let detail = self
            .commit_detail
            .as_ref()
            .filter(|d| d.commit_id == commit.id);
        let message_body = detail
            .and_then(|d| d.message.split_once('\n'))
            .map(|(_, body)| body.trim().to_string())
            .filter(|body| !body.is_empty());
        let message_loading = detail.is_none() && self.detail_loading;
        let summary = if commit.summary.is_empty() {
            "(no description set)".to_string()
        } else {
            commit.summary.clone()
        };

        let hash = commit.id.clone();
        let mut fields = div().flex().flex_col().gap(px(7.));
        fields = fields.child(field(
            "Author",
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .child(avatar(&commit.author, &commit.author_email, px(28.), cx))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .child(format!("{} <{}>", commit.author, commit.author_email)),
                )
                .into_any_element(),
        ));
        fields = fields.child(field(
            "Date",
            div().child(commit.date.clone()).into_any_element(),
        ));
        fields = fields.child(field(
            "SHA",
            div()
                .id("detail-sha")
                .cursor_pointer()
                .font_family(theme::MONO_FONT)
                .text_color(rgb(theme::HASH))
                .hover(|s| s.text_color(rgb(theme::TEXT)))
                .child(commit.id.clone())
                .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                    this.copy_text("commit hash", hash.clone(), cx)
                }))
                .into_any_element(),
        ));
        if let Some(change_id) = commit.change_id.clone() {
            let copy = change_id.clone();
            fields = fields.child(field(
                "Change ID",
                div()
                    .id("detail-change-id")
                    .cursor_pointer()
                    .font_family(theme::MONO_FONT)
                    .text_color(rgb(theme::PURPLE))
                    .child(change_id)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                        this.copy_text("change id", copy.clone(), cx)
                    }))
                    .into_any_element(),
            ));
        }

        // Parents: each links to that commit when it is in the loaded history.
        let mut parents = div().flex().flex_col().gap(px(3.));
        if commit.parents.is_empty() {
            parents = parents.child(
                div()
                    .text_color(rgb(theme::TEXT_DIM))
                    .child("None (root commit)"),
            );
        }
        for (ix, parent) in commit.parents.iter().enumerate() {
            let known = self.find_commit(parent);
            let short: String = parent.chars().take(8).collect();
            let target = parent.clone();
            let mut row = div()
                .id(("detail-parent", ix))
                .flex()
                .flex_row()
                .gap(px(8.))
                .child(
                    div()
                        .flex_none()
                        .font_family(theme::MONO_FONT)
                        .text_color(rgb(theme::HASH))
                        .child(short),
                )
                .child(
                    div()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_color(rgb(theme::TEXT_MUTED))
                        .child(known.map(|c| c.summary.clone()).unwrap_or_default()),
                );
            if known.is_some() {
                row = row
                    .cursor_pointer()
                    .hover(|s| s.text_color(rgb(theme::ACCENT_BRIGHT)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                        this.select_commit(target.clone(), cx)
                    }));
            }
            parents = parents.child(row);
        }
        fields = fields.child(field("Parents", parents.into_any_element()));

        if !commit.refs.is_empty() {
            let mut refs = div().flex().flex_row().flex_wrap().gap(px(4.));
            for (ix, r) in commit.refs.iter().enumerate() {
                refs = refs.child(ref_badge(r, ("detail-ref", ix), None));
            }
            fields = fields.child(field("Refs", refs.into_any_element()));
        }
        let mut flags = Vec::new();
        if commit.is_working_copy {
            flags.push("working copy (@)");
        }
        if commit.conflicted {
            flags.push("has conflicts");
        }
        if !flags.is_empty() {
            fields = fields.child(field(
                "Status",
                div()
                    .text_color(rgb(theme::YELLOW))
                    .child(flags.join(", "))
                    .into_any_element(),
            ));
        }

        let render_markdown = cx.global::<Settings>().render_markdown;
        let markdown = detail.map(|d| d.body_markdown.clone());
        let message: AnyElement = match (message_body, message_loading) {
            (Some(_), _) if render_markdown && markdown.as_ref().is_some_and(|m| !m.is_empty()) => {
                let blocks = markdown.clone().unwrap_or_default();
                crate::markdown::render(&blocks, "commit-message")
            }
            (Some(body), _) => div()
                .text_size(px(12.5))
                .line_height(px(19.))
                .text_color(rgb(theme::TEXT))
                .child(body)
                .into_any_element(),
            (None, true) => div()
                .text_color(rgb(theme::TEXT_DIM))
                .child("Loading message...")
                .into_any_element(),
            (None, false) => div()
                .text_color(rgb(theme::TEXT_DIM))
                .child("No further description.")
                .into_any_element(),
        };

        let menu_commit = commit.id.clone();
        div()
            .id("details-tab")
            .size_full()
            .overflow_y_scroll()
            .px(px(14.))
            .py(px(12.))
            .flex()
            .flex_col()
            .gap(px(14.))
            .text_size(px(12.))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                    this.open_commit_menu(menu_commit.clone(), event.position, cx)
                }),
            )
            .child(
                div()
                    .text_size(px(15.))
                    .line_height(px(21.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(theme::TEXT))
                    .child(summary),
            )
            .child(fields)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(rgb(theme::BORDER))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .child(div().flex_1().child(section_label("Message")))
                            .child(self.render_markdown_toggle(render_markdown, cx)),
                    )
                    .child(message),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(theme::TEXT_DIM))
                    .child("Right-click a commit for actions"),
            )
            .into_any_element()
    }

    /// "Rendered | Plain" for the commit message (saved in the settings).
    fn render_markdown_toggle(&self, rendered: bool, cx: &mut Context<Self>) -> AnyElement {
        let option = |id: &'static str, label: &'static str, value: bool| {
            let active = rendered == value;
            div()
                .id(id)
                .px(px(6.))
                .rounded(px(4.))
                .text_size(px(11.))
                .when(active, |el| {
                    el.bg(rgb(theme::BG_SELECTED)).text_color(rgb(theme::TEXT))
                })
                .when(!active, |el| {
                    el.text_color(rgb(theme::TEXT_DIM))
                        .cursor_pointer()
                        .hover(|s| s.text_color(rgb(theme::TEXT)))
                })
                .child(label)
                .on_click(cx.listener(move |_, _: &ClickEvent, _window, cx| {
                    cx.global_mut::<Settings>().set_render_markdown(value);
                    cx.notify();
                }))
        };
        div()
            .flex_none()
            .flex()
            .flex_row()
            .gap(px(2.))
            .p(px(2.))
            .rounded(px(5.))
            .border_1()
            .border_color(rgb(theme::BORDER))
            .child(option("message-rendered", "Rendered", true))
            .child(option("message-plain", "Plain", false))
            .into_any_element()
    }

    // ------------------------------------------------------------------
    // Changes tab
    // ------------------------------------------------------------------

    fn render_changes_tab(
        &mut self,
        commit: &Commit,
        wide: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(detail) = self
            .commit_detail
            .clone()
            .filter(|d| d.commit_id == commit.id)
        else {
            return placeholder(if self.detail_loading {
                "Loading changes..."
            } else {
                "No changes loaded"
            });
        };
        if detail.files.is_empty() {
            return placeholder("This commit changes no files");
        }
        let (selected, view_lines, view_list) = match self.current_change_view(cx) {
            Some(view) => (view.index, view.lines.clone(), Some(view.list.clone())),
            None => (0, Rc::new(Vec::<DiffLine>::new()), None),
        };

        self.render_diff_browser(
            SplitId::CommitChanges,
            "commit-change-files",
            wide,
            detail.files.clone(),
            view_list.map(|list| (selected, view_lines, list)),
            RepoView::select_change,
            cx,
        )
    }

    /// A list of a diff's files beside (or above) the selected file's diff;
    /// `select` is called with the clicked file's index.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_diff_browser(
        &mut self,
        split: SplitId,
        list_id: &'static str,
        wide: bool,
        files: Rc<Vec<DiffFile>>,
        view: Option<(usize, Rc<Vec<DiffLine>>, crate::repo_view::DiffLists)>,
        select: fn(&mut RepoView, usize, &mut Context<RepoView>),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = view.as_ref().map(|(ix, _, _)| *ix).unwrap_or(0);
        let entity = cx.entity();
        let rows = files.clone();
        let file_list = uniform_list(list_id, rows.len(), move |range, _, _| {
            range
                .filter_map(|ix| {
                    let file = rows.get(ix)?;
                    let entity = entity.clone();
                    Some(
                        change_file_row(file, ix == selected)
                            .id(("diff-browser-file", ix))
                            .on_click(move |_: &ClickEvent, _window, cx| {
                                entity.update(cx, |this, cx| select(this, ix, cx));
                            })
                            .into_any_element(),
                    )
                })
                .collect()
        })
        .size_full();

        let path = files
            .get(selected)
            .map(|f| f.path.clone())
            .unwrap_or_default();
        let (info, diff): (String, AnyElement) = match view {
            Some((_, lines, list)) => (
                format!("{} lines", lines.len()),
                wrapped_diff_list(&list, lines, cx.global::<Settings>().diff_view, None)
                    .into_any_element(),
            ),
            None => (String::new(), placeholder("Select a file")),
        };
        let toggle = self.render_diff_view_toggle(cx);
        let viewer = pane_with_header_actions(path, info, Some(toggle), diff);
        let files_pane = pane_with_header(
            "Changed files".to_string(),
            files.len().to_string(),
            file_list.into_any_element(),
        );
        self.split_panes(split, wide, files_pane, viewer, cx)
    }

    // ------------------------------------------------------------------
    // Files tab
    // ------------------------------------------------------------------

    fn render_files_tab(&mut self, wide: bool, cx: &mut Context<Self>) -> AnyElement {
        let Some(state) = self.commit_files.as_ref() else {
            return placeholder("Loading files...");
        };
        if let Some(err) = &state.error {
            return placeholder_text(err.clone(), theme::RED);
        }
        let Some(tree) = state.tree.clone() else {
            return placeholder("Loading files...");
        };
        let rows = state.rows.clone();
        let selected = state.selected.clone();
        let view = cx.entity();
        let tree_list = uniform_list("commit-file-tree", rows.len(), move |range, _, _| {
            range
                .filter_map(|ix| {
                    let row = rows.get(ix)?.clone();
                    let is_selected = selected.as_deref() == Some(row.path.as_str());
                    let view = view.clone();
                    let path = row.path.clone();
                    let is_dir = row.is_dir;
                    Some(
                        tree_row(&row, is_selected)
                            .id(("commit-tree-row", ix))
                            .on_click(move |_: &ClickEvent, _window, cx| {
                                view.update(cx, |this, cx| {
                                    if is_dir {
                                        this.toggle_tree_folder(path.clone(), cx)
                                    } else {
                                        this.select_tree_file(path.clone(), cx)
                                    }
                                });
                            })
                            .into_any_element(),
                    )
                })
                .collect()
        })
        .size_full();

        let (title, info, body): (String, String, AnyElement) = match &state.content {
            _ if state.content_loading => (
                state.selected.clone().unwrap_or_default(),
                String::new(),
                placeholder("Loading..."),
            ),
            Some(file) => {
                let (info, body) = match file.content.as_ref() {
                    FileContent::Binary => (
                        "binary".to_string(),
                        placeholder_text("<Binary Data>".to_string(), theme::TEXT_MUTED),
                    ),
                    FileContent::TooLarge(bytes) => (
                        format!("{:.1} MB", *bytes as f64 / (1024. * 1024.)),
                        placeholder_text(
                            format!(
                                "File is too large to display ({:.1} MB)",
                                *bytes as f64 / (1024. * 1024.)
                            ),
                            theme::TEXT_MUTED,
                        ),
                    ),
                    FileContent::Text(lines) => {
                        let lines = Rc::new(lines.clone());
                        let count = lines.len();
                        let body = list(file.list.clone(), move |ix, _, _| match lines.get(ix) {
                            Some(text) => content_row(ix + 1, text),
                            None => div().into_any_element(),
                        })
                        .size_full()
                        .into_any_element();
                        (format!("{count} lines"), body)
                    }
                };
                (file.path.clone(), info, body)
            }
            None => (
                String::new(),
                String::new(),
                placeholder("Select a file to view its contents"),
            ),
        };
        let viewer = pane_with_header(title, info, body);
        let tree_pane = pane_with_header(
            "Files".to_string(),
            tree.file_count.to_string(),
            tree_list.into_any_element(),
        );
        self.split_panes(SplitId::CommitFiles, wide, tree_pane, viewer, cx)
    }
}

fn placeholder(text: &'static str) -> AnyElement {
    placeholder_text(text.to_string(), theme::TEXT_DIM)
}

fn placeholder_text(text: String, color: u32) -> AnyElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .p(px(12.))
        .text_size(px(12.))
        .text_color(rgb(color))
        .child(text)
        .into_any_element()
}

fn section_label(text: &'static str) -> Div {
    div()
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(theme::TEXT_DIM))
        .child(text)
}

/// A label column and a value, for the Details tab.
fn field(label: &'static str, value: AnyElement) -> Div {
    div()
        .flex()
        .flex_row()
        .items_start()
        .gap(px(10.))
        .child(
            div()
                .flex_none()
                .w(px(72.))
                .text_color(rgb(theme::TEXT_DIM))
                .child(label),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .text_color(rgb(theme::TEXT))
                .child(value),
        )
}

/// A pane with a one-line header (title on the left, info on the right).
fn pane_with_header(title: String, info: String, body: AnyElement) -> AnyElement {
    pane_with_header_actions(title, info, None, body)
}

/// [`pane_with_header`] with controls at the right end of the header.
fn pane_with_header_actions(
    title: String,
    info: String,
    actions: Option<AnyElement>,
    body: AnyElement,
) -> AnyElement {
    div()
        .size_full()
        .flex()
        .flex_col()
        .overflow_hidden()
        .child(
            div()
                .flex_none()
                .h(px(28.))
                .px(px(10.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .bg(rgb(theme::BG_PANEL))
                .border_b_1()
                .border_color(rgb(theme::BORDER))
                .text_size(px(11.5))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_color(rgb(theme::TEXT))
                        .child(title),
                )
                .child(
                    div()
                        .flex_none()
                        .text_color(rgb(theme::TEXT_DIM))
                        .child(info),
                )
                .when_some(actions, |el, actions| el.child(actions)),
        )
        .child(div().flex_1().min_h(px(0.)).child(body))
        .into_any_element()
}

fn status_color(status: char) -> u32 {
    match status {
        'A' => theme::GREEN,
        'D' => theme::RED,
        'R' => theme::CYAN,
        'C' => theme::PURPLE,
        _ => theme::YELLOW,
    }
}

/// A changed file: status letter, file name, and its folder dimmed.
fn change_file_row(file: &DiffFile, selected: bool) -> Div {
    let (dir, name) = match file.path.rsplit_once('/') {
        Some((dir, name)) => (dir.to_string(), name.to_string()),
        None => (String::new(), file.path.clone()),
    };
    div()
        .h(px(LIST_ROW_HEIGHT))
        .w_full()
        .px(px(10.))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .cursor_pointer()
        .text_size(px(12.))
        .when(selected, |el| el.bg(rgb(theme::BG_SELECTED)))
        .when(!selected, |el| el.hover(|s| s.bg(rgb(theme::BG_HOVER))))
        .child(
            div()
                .flex_none()
                .w(px(12.))
                .font_family(theme::MONO_FONT)
                .font_weight(FontWeight::BOLD)
                .text_color(rgb(status_color(file.status)))
                .child(file.status.to_string()),
        )
        .child(
            div()
                .flex_none()
                .max_w(relative(0.7))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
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
                .text_color(rgb(theme::TEXT_DIM))
                .child(dir),
        )
}

/// A file tree row, indented by depth, with a disclosure triangle for folders.
fn tree_row(row: &TreeRow, selected: bool) -> Div {
    let expanded = row.expanded;
    let is_dir = row.is_dir;
    let disclosure = crate::ui::disclosure(is_dir, expanded);
    div()
        .h(px(LIST_ROW_HEIGHT - 2.))
        .w_full()
        .pl(px(8. + row.depth as f32 * TREE_INDENT))
        .pr(px(10.))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(5.))
        .cursor_pointer()
        .text_size(px(12.))
        .when(selected, |el| el.bg(rgb(theme::BG_SELECTED)))
        .when(!selected, |el| el.hover(|s| s.bg(rgb(theme::BG_HOVER))))
        .child(disclosure)
        .child(
            div()
                .min_w(px(0.))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_color(rgb(if row.is_dir {
                    theme::TEXT
                } else {
                    theme::TEXT_MUTED
                }))
                .when(row.is_dir, |el| el.font_weight(FontWeight::MEDIUM))
                .child(row.name.clone()),
        )
}

/// One line of a file viewed at a commit: line number and wrapped text.
fn content_row(number: usize, text: &str) -> AnyElement {
    div()
        .min_h(px(19.))
        .w_full()
        .flex()
        .flex_row()
        .items_start()
        .line_height(px(19.))
        .child(
            div()
                .flex_none()
                .w(px(48.))
                .pr(px(10.))
                .flex()
                .justify_end()
                .font_family(theme::MONO_FONT)
                .text_size(px(10.5))
                .text_color(rgb(theme::TEXT_DIM))
                .child(number.to_string()),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .pr(px(8.))
                .font_family(theme::MONO_FONT)
                .text_size(px(12.))
                .text_color(rgb(theme::TEXT))
                .child(text.to_string()),
        )
        .into_any_element()
}
