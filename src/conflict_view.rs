//! The conflict editor: shown in Local Changes for a conflicted file, it
//! lists each conflict's sides and resolves them one by one (a side, all
//! sides, the base, or text typed in), or the whole file with one side.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::*;

use crate::conflict::{self, Choice, Part};
use crate::repo_sections::centered_text;
use crate::repo_view::RepoView;
use crate::theme;
use crate::ui::{self, Editor};
use crate::vcs::{FileStatus, Op, ResolveWith, SharedOp, VcsKind};

/// A conflicted file being resolved.
pub(crate) struct ConflictEditor {
    pub path: String,
    /// None: no conflict markers (a binary file, or one a side deleted).
    pub parts: Option<Rc<Vec<Part>>>,
    /// One per conflict.
    pub choices: Vec<Option<Choice>>,
    /// The text typed for a conflict resolved by hand.
    pub editors: Vec<Option<Entity<Editor>>>,
    pub loading: bool,
    pub error: Option<String>,
    pub request: u64,
    /// Why there are no markers to show (a binary or deleted file).
    pub note: Option<String>,
    /// The file's size and time when it was read.
    pub stamp: Option<(u64, std::time::SystemTime)>,
    /// The file changed since it was read, with choices already made.
    pub stale: bool,
}

/// What says whether a file changed: its size and modification time.
fn file_stamp(path: &std::path::Path) -> Option<(u64, std::time::SystemTime)> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

/// What the editor shows for a conflicted file.
enum Loaded {
    Parts(Vec<Part>),
    Note(String),
}

impl ConflictEditor {
    pub fn open_count(&self) -> usize {
        self.choices.iter().filter(|c| c.is_none()).count()
    }
}

/// Unchanged lines shown around a conflict; longer runs are folded.
const CONTEXT_LINES: usize = 3;

impl RepoView {
    /// The selected file, when it is conflicted.
    pub(crate) fn selected_conflict(&self) -> Option<String> {
        let path = self.selected_file.as_ref()?;
        self.snapshot
            .files
            .iter()
            .find(|f| &f.path == path && f.status == FileStatus::Conflicted)
            .map(|f| f.path.clone())
    }

    /// Load the selected conflicted file into the editor. A file that
    /// changed since it was read is read again, unless choices were made
    /// (then saving is refused until it is reloaded).
    pub(crate) fn ensure_conflict_editor(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.selected_conflict() else {
            self.conflict = None;
            return;
        };
        let file = crate::vcs::checked_conflict_path(&self.repo.path, &path);
        let stamp = file.as_ref().ok().and_then(|f| file_stamp(f));
        if let Some(editor) = self.conflict.as_mut().filter(|c| c.path == path) {
            if editor.loading || editor.stamp == stamp {
                return;
            }
            if editor.choices.iter().any(Option::is_some) {
                editor.stale = true;
                return;
            }
        }
        self.reload_conflict(cx);
    }

    /// Read the selected conflicted file again, dropping any choices.
    pub fn reload_conflict(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.selected_conflict() else {
            self.conflict = None;
            return;
        };
        let file = crate::vcs::checked_conflict_path(&self.repo.path, &path);
        let stamp = file.as_ref().ok().and_then(|f| file_stamp(f));
        self.conflict_request += 1;
        let request = self.conflict_request;
        // Keep showing the file while it is read again.
        let previous = self.conflict.take().filter(|c| c.path == path);
        self.conflict = Some(ConflictEditor {
            path: path.clone(),
            parts: previous.as_ref().and_then(|c| c.parts.clone()),
            choices: previous
                .as_ref()
                .map(|c| vec![None; c.choices.len()])
                .unwrap_or_default(),
            editors: previous
                .as_ref()
                .map(|c| vec![None; c.editors.len()])
                .unwrap_or_default(),
            loading: true,
            error: None,
            request,
            note: None,
            stamp,
            stale: false,
        });
        cx.spawn(async move |this, cx| {
            let loaded = cx
                .background_spawn(async move {
                    let file = file?;
                    let meta = std::fs::symlink_metadata(&file);
                    if meta.as_ref().is_ok_and(|m| m.file_type().is_symlink()) {
                        return Ok(Loaded::Note(
                            "A symbolic link: choose a side for the whole file".to_string(),
                        ));
                    }
                    if meta.as_ref().is_ok_and(|m| m.is_dir()) {
                        return Ok(Loaded::Note(
                            "A submodule: choose a side for the whole file".to_string(),
                        ));
                    }
                    let Ok(bytes) = std::fs::read(&file) else {
                        return Ok(Loaded::Note(
                            "Deleted on one side: choose a side for the whole file".to_string(),
                        ));
                    };
                    let Ok(text) = String::from_utf8(bytes) else {
                        return Ok(Loaded::Note(
                            "Not UTF-8 text: choose a side for the whole file".to_string(),
                        ));
                    };
                    Ok::<_, String>(match conflict::parse(&text) {
                        Some(parts) => Loaded::Parts(parts),
                        None => Loaded::Note(
                            "No conflict markers: choose a side for the whole file".to_string(),
                        ),
                    })
                })
                .await;
            this.update(cx, |this, cx| {
                let Some(editor) = this.conflict.as_mut().filter(|c| c.request == request) else {
                    return;
                };
                editor.loading = false;
                match loaded {
                    Ok(Loaded::Parts(parts)) => {
                        let count = conflict::conflict_count(&parts);
                        editor.choices = vec![None; count];
                        editor.editors = vec![None; count];
                        editor.parts = Some(Rc::new(parts));
                    }
                    Ok(Loaded::Note(note)) => {
                        editor.parts = None;
                        editor.choices.clear();
                        editor.editors.clear();
                        editor.note = Some(note);
                    }
                    Err(err) => {
                        editor.parts = None;
                        editor.note = Some(err);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Resolve conflict `index` with `choice`.
    pub fn choose_conflict(&mut self, index: usize, choice: Choice, cx: &mut Context<Self>) {
        let Some(editor) = self.conflict.as_mut() else {
            return;
        };
        let Some(hunk) = editor.parts.as_ref().and_then(|parts| {
            parts
                .iter()
                .filter_map(|p| match p {
                    Part::Conflict(hunk) => Some(hunk),
                    Part::Clean(_) => None,
                })
                .nth(index)
                .cloned()
        }) else {
            return;
        };
        let valid = match &choice {
            Choice::Side(ix) => *ix < hunk.sides.len(),
            Choice::Base => hunk.base.is_some(),
            _ => true,
        };
        if !valid {
            return;
        }
        if let Choice::Custom(text) = &choice
            && editor.editors[index].is_none()
        {
            // Start from every side's lines.
            let start = if text.is_empty() {
                conflict::resolved_text(&hunk, &Choice::All)
            } else {
                text.clone()
            };
            editor.editors[index] = Some(cx.new(|cx| {
                let mut ed = Editor::new("Resolved text", true, cx);
                ed.set_text(start, cx);
                ed
            }));
        } else if let Choice::Custom(text) = &choice
            && !text.is_empty()
            && let Some(ed) = &editor.editors[index]
        {
            let text = text.clone();
            ed.update(cx, |ed, cx| ed.set_text(text, cx));
        }
        editor.choices[index] = Some(choice);
        editor.error = None;
        cx.notify();
    }

    /// Write the resolved file and mark it resolved.
    pub fn save_conflict(&mut self, cx: &mut Context<Self>) {
        if self.conflict.as_ref().is_some_and(|c| c.stale) {
            if let Some(editor) = self.conflict.as_mut() {
                editor.error =
                    Some("The file changed outside Katana: reload it before saving".to_string());
            }
            cx.notify();
            return;
        }
        if self.busy(cx) {
            return;
        }
        let Some(editor) = self.conflict.as_ref() else {
            return;
        };
        let Some(parts) = editor.parts.clone() else {
            return;
        };
        let choices: Vec<Option<Choice>> = editor
            .choices
            .iter()
            .zip(&editor.editors)
            .map(|(choice, ed)| match (choice, ed) {
                (Some(Choice::Custom(_)), Some(ed)) => {
                    Some(Choice::Custom(ed.read(cx).text().to_string()))
                }
                (choice, _) => choice.clone(),
            })
            .collect();
        match conflict::resolve(&parts, &choices) {
            Ok(text) => {
                let path = editor.path.clone();
                self.conflict = None;
                self.run_op(
                    "Resolve conflict",
                    Op::Shared(SharedOp::ResolveConflict {
                        path,
                        with: ResolveWith::Text(text),
                    }),
                    false,
                    cx,
                );
            }
            Err(open) => {
                if let Some(editor) = self.conflict.as_mut() {
                    editor.error = Some(format!(
                        "{open} conflict{} still to resolve",
                        if open == 1 { "" } else { "s" }
                    ));
                }
                cx.notify();
            }
        }
    }

    /// Resolve the whole file with one side.
    pub fn take_conflict_side(&mut self, path: String, ours: bool, cx: &mut Context<Self>) {
        if self.busy(cx) {
            return;
        }
        self.conflict = None;
        let with = if ours {
            ResolveWith::Ours
        } else {
            ResolveWith::Theirs
        };
        self.run_op(
            "Resolve conflict",
            Op::Shared(SharedOp::ResolveConflict { path, with }),
            false,
            cx,
        );
    }

    pub(crate) fn render_conflict_editor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let kind = self.repo.kind;
        let Some(editor) = self.conflict.as_ref() else {
            return centered_text("Loading conflict...".to_string(), theme::CYAN);
        };
        if editor.loading && editor.parts.is_none() {
            return centered_text("Loading conflict...".to_string(), theme::CYAN);
        }
        let path = editor.path.clone();
        // jj takes a whole side only for two-sided conflicts.
        let whole_file = kind == VcsKind::Git
            || editor.parts.as_ref().is_none_or(|parts| {
                parts.iter().all(|p| match p {
                    Part::Conflict(hunk) => hunk.sides.len() <= 2,
                    Part::Clean(_) => true,
                })
            });
        let side_name = |ix: usize| match (kind, ix) {
            (VcsKind::Git, 0) => "Ours".to_string(),
            (VcsKind::Git, 1) => "Theirs".to_string(),
            (_, ix) => format!("Side {}", ix + 1),
        };
        let (first, second) = (side_name(0), side_name(1));
        let take_ours = path.clone();
        let take_theirs = path.clone();
        let mut toolbar = div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .px(px(10.))
            .py(px(6.))
            .border_b_1()
            .border_color(rgb(theme::BORDER))
            .child(
                div()
                    .flex_1()
                    .text_size(px(12.))
                    .text_color(rgb(theme::ORANGE))
                    .child(match &editor.parts {
                        Some(_) => {
                            let total = editor.choices.len();
                            let open = editor.open_count();
                            format!(
                                "{total} conflict{}, {open} to resolve",
                                if total == 1 { "" } else { "s" }
                            )
                        }
                        None => editor.note.clone().unwrap_or_default(),
                    }),
            )
            .when(editor.stale, |el| {
                el.child(
                    ui::pill_button("conflict-reload", "Reload File", false, false).on_click(
                        cx.listener(|this, _: &ClickEvent, _window, cx| this.reload_conflict(cx)),
                    ),
                )
            })
            .when(whole_file, |el| {
                el.child(
                    ui::pill_button(
                        "conflict-take-ours",
                        format!("Use {first} for File"),
                        false,
                        false,
                    )
                    .on_click(cx.listener(
                        move |this, _: &ClickEvent, _window, cx| {
                            this.take_conflict_side(take_ours.clone(), true, cx)
                        },
                    )),
                )
            })
            .when(whole_file, |el| {
                el.child(
                    ui::pill_button(
                        "conflict-take-theirs",
                        format!("Use {second} for File"),
                        false,
                        false,
                    )
                    .on_click(cx.listener(
                        move |this, _: &ClickEvent, _window, cx| {
                            this.take_conflict_side(take_theirs.clone(), false, cx)
                        },
                    )),
                )
            });
        if editor.parts.is_some() {
            let open = editor.open_count();
            toolbar = toolbar.child(
                ui::pill_button("conflict-save", "Save Resolution", true, open > 0).on_click(
                    cx.listener(|this, _: &ClickEvent, _window, cx| this.save_conflict(cx)),
                ),
            );
        }
        let mut body = div()
            .id("conflict-body")
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(10.));
        if let Some(err) = &editor.error {
            body = body.child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(theme::RED))
                    .child(err.clone()),
            );
        }
        let parts = editor.parts.clone().unwrap_or_default();
        let total = editor.choices.len();
        let mut index = 0;
        for (part_ix, part) in parts.iter().enumerate() {
            match part {
                Part::Clean(lines) => {
                    // Fold the middle of a long unchanged run.
                    let first = part_ix == 0;
                    let last = part_ix + 1 == parts.len();
                    let head = if first { 0 } else { CONTEXT_LINES };
                    let tail = if last { 0 } else { CONTEXT_LINES };
                    if lines.len() > head + tail + 1 {
                        if head > 0 {
                            body = body.child(code_lines(&lines[..head], theme::TEXT_DIM, None));
                        }
                        body = body.child(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(theme::TEXT_DIM))
                                .child(format!("{} unchanged lines", lines.len() - head - tail)),
                        );
                        if tail > 0 {
                            body = body.child(code_lines(
                                &lines[lines.len() - tail..],
                                theme::TEXT_DIM,
                                None,
                            ));
                        }
                    } else {
                        body = body.child(code_lines(lines, theme::TEXT_DIM, None));
                    }
                }
                Part::Conflict(hunk) => {
                    let ix = index;
                    index += 1;
                    let choice = editor.choices.get(ix).cloned().flatten();
                    let mut buttons = div().flex().flex_row().flex_wrap().gap(px(4.));
                    let mut options: Vec<(String, Choice)> = (0..hunk.sides.len())
                        .map(|s| (side_name(s), Choice::Side(s)))
                        .collect();
                    options.push(("Both".to_string(), Choice::All));
                    options.push(("Both, Reversed".to_string(), Choice::AllReversed));
                    if hunk.base.is_some() {
                        options.push(("Base".to_string(), Choice::Base));
                    }
                    options.push(("Edit".to_string(), Choice::Custom(String::new())));
                    for (label, option) in options {
                        let active = match (&choice, &option) {
                            (Some(Choice::Custom(_)), Choice::Custom(_)) => true,
                            (Some(c), o) => c == o,
                            _ => false,
                        };
                        let id = SharedString::from(format!("conflict-{ix}-{}", option.name()));
                        buttons =
                            buttons.child(ui::pill_button(id, label, active, false).on_click(
                                cx.listener(move |this, _: &ClickEvent, _window, cx| {
                                    this.choose_conflict(ix, option.clone(), cx)
                                }),
                            ));
                    }
                    let mut card = div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .p(px(8.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(rgb(if choice.is_some() {
                            theme::BORDER
                        } else {
                            theme::ORANGE
                        }))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(px(12.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(format!("Conflict {} of {total}", ix + 1)),
                                )
                                .child(buttons),
                        );
                    let colors = [theme::GREEN, theme::CYAN, theme::PURPLE, theme::YELLOW];
                    for (s, side) in hunk.sides.iter().enumerate() {
                        let color = colors[s % colors.len()];
                        card = card.child(side_header(&side_name(s), &side.label, color));
                        card = card.child(code_lines(&side.lines, theme::TEXT, Some(color)));
                    }
                    if let Some(base) = &hunk.base {
                        card = card.child(side_header("Base", "", theme::TEXT_DIM));
                        card = card.child(code_lines(base, theme::TEXT_MUTED, None));
                    }
                    if matches!(choice, Some(Choice::Custom(_)))
                        && let Some(Some(ed)) = editor.editors.get(ix)
                    {
                        card = card
                            .child(side_header("Resolved", "", theme::ACCENT_BRIGHT))
                            .child(ui::text_area_view(ed.clone(), window, cx, None, px(120.)));
                    }
                    body = body.child(card);
                }
            }
        }
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .overflow_hidden()
            .child(toolbar)
            .child(body)
            .into_any_element()
    }
}

fn side_header(name: &str, label: &str, color: u32) -> Div {
    div()
        .flex()
        .flex_row()
        .gap(px(8.))
        .text_size(px(11.))
        .child(div().text_color(rgb(color)).child(name.to_string()))
        .child(
            div()
                .min_w(px(0.))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_color(rgb(theme::TEXT_DIM))
                .child(label.to_string()),
        )
}

/// Lines in the code font; `bar` marks them with a side's color.
fn code_lines(lines: &[String], color: u32, bar: Option<u32>) -> Div {
    let mut block = div()
        .flex()
        .flex_col()
        .font_family(theme::MONO_FONT)
        .text_size(px(12.))
        .text_color(rgb(color));
    if let Some(bar) = bar {
        block = block
            .pl(px(8.))
            .border_l_2()
            .border_color(rgb(bar))
            .bg(rgb(bar).opacity(0.06));
    }
    if lines.is_empty() {
        return block.child(div().text_color(rgb(theme::TEXT_DIM)).child("(no lines)"));
    }
    for line in lines {
        let text = line.trim_end_matches(['\n', '\r']).replace('\t', "    ");
        block = block.child(div().whitespace_nowrap().child(if text.is_empty() {
            " ".to_string()
        } else {
            text
        }));
    }
    block
}
