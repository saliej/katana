//! A small text editor entity used by Katana's inputs and commit-message box.
//!
//! Adapted from GPUI's `view_example` editor (Apache-2.0) and simplified to a
//! close-cursor editor with IME support, keyboard navigation, placeholder text,
//! and single/multi-line modes.

use std::ops::Range;

use gpui::{
    App, Bounds, Context, Element, ElementInputHandler, Entity, EntityInputHandler, FocusHandle,
    Focusable, GlobalElementId, InspectorElementId, LayoutId, PaintQuad, Pixels, Render,
    ShapedLine, SharedString, Style, TextRun, UTF16Selection, Window, fill, point, prelude::*, px,
    relative, rgb, size,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::theme;

pub struct Editor {
    pub focus_handle: FocusHandle,
    pub content: String,
    pub cursor: usize,
    pub anchor: Option<usize>,
    pub marked_range: Option<Range<usize>>,
    pub placeholder: SharedString,
    pub multiline: bool,
    pub text_color: u32,
    pub placeholder_color: u32,
    /// Show `*` per character and refuse to copy (passwords, tokens).
    pub masked: bool,
}

impl Editor {
    pub fn new(
        placeholder: impl Into<SharedString>,
        multiline: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            content: String::new(),
            cursor: 0,
            anchor: None,
            marked_range: None,
            placeholder: placeholder.into(),
            multiline,
            text_color: theme::TEXT,
            placeholder_color: theme::TEXT_DIM,
            masked: false,
        }
    }

    pub fn set_text(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.content = text.into();
        self.cursor = self.content.len();
        self.anchor = None;
        self.marked_range = None;
        cx.notify();
    }

    pub fn selection(&self) -> Range<usize> {
        match self.anchor {
            Some(anchor) if anchor != self.cursor => {
                anchor.min(self.cursor)..anchor.max(self.cursor)
            }
            _ => self.cursor..self.cursor,
        }
    }

    pub fn selected_or_all_text(&self) -> String {
        if self.masked {
            return String::new();
        }
        let selection = self.selection();
        if selection.is_empty() {
            self.content.clone()
        } else {
            self.content[selection].to_string()
        }
    }

    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        self.anchor = Some(0);
        self.cursor = self.content.len();
        cx.notify();
    }

    pub fn delete_selection(&mut self, cx: &mut Context<Self>) -> bool {
        let selection = self.selection();
        if selection.is_empty() {
            return false;
        }
        self.content.replace_range(selection.clone(), "");
        self.cursor = selection.start;
        self.anchor = None;
        self.marked_range = None;
        cx.notify();
        true
    }

    fn collapse_or_move(&mut self, target: usize, cx: &mut Context<Self>) {
        self.anchor = None;
        self.cursor = target;
        self.marked_range = None;
        cx.notify();
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    pub fn left(&mut self, cx: &mut Context<Self>) {
        let selection = self.selection();
        let target = if !selection.is_empty() {
            selection.start
        } else {
            previous_boundary(&self.content, self.cursor)
        };
        self.collapse_or_move(target, cx);
    }

    pub fn right(&mut self, cx: &mut Context<Self>) {
        let selection = self.selection();
        let target = if !selection.is_empty() {
            selection.end
        } else {
            next_boundary(&self.content, self.cursor)
        };
        self.collapse_or_move(target, cx);
    }

    pub fn home(&mut self, cx: &mut Context<Self>) {
        let target = line_start(&self.content, self.cursor);
        self.collapse_or_move(target, cx);
    }

    pub fn end(&mut self, cx: &mut Context<Self>) {
        let target = line_end(&self.content, self.cursor);
        self.collapse_or_move(target, cx);
    }

    pub fn up(&mut self, cx: &mut Context<Self>) {
        if self.multiline {
            let target = move_vertical(&self.content, self.cursor, -1);
            self.collapse_or_move(target, cx);
        }
    }

    pub fn down(&mut self, cx: &mut Context<Self>) {
        if self.multiline {
            let target = move_vertical(&self.content, self.cursor, 1);
            self.collapse_or_move(target, cx);
        }
    }

    pub fn select_left(&mut self, cx: &mut Context<Self>) {
        if self.anchor.is_none() {
            self.anchor = Some(self.cursor);
        }
        self.cursor = previous_boundary(&self.content, self.cursor);
        cx.notify();
    }

    pub fn select_right(&mut self, cx: &mut Context<Self>) {
        if self.anchor.is_none() {
            self.anchor = Some(self.cursor);
        }
        self.cursor = next_boundary(&self.content, self.cursor);
        cx.notify();
    }

    pub fn select_up(&mut self, cx: &mut Context<Self>) {
        if self.multiline {
            if self.anchor.is_none() {
                self.anchor = Some(self.cursor);
            }
            self.cursor = move_vertical(&self.content, self.cursor, -1);
            cx.notify();
        }
    }

    pub fn select_down(&mut self, cx: &mut Context<Self>) {
        if self.multiline {
            if self.anchor.is_none() {
                self.anchor = Some(self.cursor);
            }
            self.cursor = move_vertical(&self.content, self.cursor, 1);
            cx.notify();
        }
    }

    pub fn backspace(&mut self, cx: &mut Context<Self>) {
        if self.delete_selection(cx) {
            return;
        }
        if self.cursor > 0 {
            let prev = previous_boundary(&self.content, self.cursor);
            self.content.drain(prev..self.cursor);
            self.cursor = prev;
            self.marked_range = None;
            cx.notify();
        }
    }

    pub fn delete(&mut self, cx: &mut Context<Self>) {
        if self.delete_selection(cx) {
            return;
        }
        if self.cursor < self.content.len() {
            let next = next_boundary(&self.content, self.cursor);
            self.content.drain(self.cursor..next);
            self.marked_range = None;
            cx.notify();
        }
    }

    pub fn insert_newline(&mut self, cx: &mut Context<Self>) {
        if self.multiline {
            self.insert_text("\n", cx);
        }
    }

    pub fn insert_text(&mut self, text: &str, cx: &mut Context<Self>) {
        let sanitized: String = if self.multiline {
            text.to_string()
        } else {
            text.replace(['\r', '\n'], " ")
        };
        if sanitized.is_empty() {
            return;
        }
        let selection = self.selection();
        self.content.replace_range(selection.clone(), &sanitized);
        self.cursor = selection.start + sanitized.len();
        self.anchor = None;
        self.marked_range = None;
        cx.notify();
    }
}

fn previous_boundary(content: &str, offset: usize) -> usize {
    content
        .grapheme_indices(true)
        .rev()
        .find_map(|(idx, _)| (idx < offset).then_some(idx))
        .unwrap_or(0)
}

fn next_boundary(content: &str, offset: usize) -> usize {
    content
        .grapheme_indices(true)
        .find_map(|(idx, _)| (idx > offset).then_some(idx))
        .unwrap_or(content.len())
}

fn line_start(content: &str, offset: usize) -> usize {
    content[..offset.min(content.len())]
        .rfind('\n')
        .map(|i| i + 1)
        .unwrap_or(0)
}

fn line_end(content: &str, offset: usize) -> usize {
    let from = offset.min(content.len());
    content[from..]
        .find('\n')
        .map(|i| from + i)
        .unwrap_or(content.len())
}

fn move_vertical(content: &str, cursor: usize, delta: isize) -> usize {
    let cursor = cursor.min(content.len());
    let mut lines: Vec<(usize, usize)> = Vec::new();
    let mut start = 0usize;
    for (i, ch) in content.char_indices() {
        if ch == '\n' {
            lines.push((start, i));
            start = i + 1;
        }
    }
    lines.push((start, content.len()));
    let current_line = content[..cursor].matches('\n').count().min(lines.len() - 1);
    let target = (current_line as isize + delta).clamp(0, lines.len() as isize - 1) as usize;
    let (target_start, target_end) = lines[target];
    let column = cursor.saturating_sub(lines[current_line].0);
    let mut offset = (target_start + column).min(target_end);
    while offset > target_start && !content.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

fn offset_from_utf16(content: &str, offset: usize) -> usize {
    let mut utf8_offset = 0;
    let mut utf16_count = 0;
    for ch in content.chars() {
        if utf16_count >= offset {
            break;
        }
        utf16_count += ch.len_utf16();
        utf8_offset += ch.len_utf8();
    }
    utf8_offset
}

fn offset_to_utf16(content: &str, offset: usize) -> usize {
    let mut utf16_offset = 0;
    let mut utf8_count = 0;
    for ch in content.chars() {
        if utf8_count >= offset {
            break;
        }
        utf8_count += ch.len_utf8();
        utf16_offset += ch.len_utf16();
    }
    utf16_offset
}

fn range_to_utf16(content: &str, range: &Range<usize>) -> Range<usize> {
    offset_to_utf16(content, range.start)..offset_to_utf16(content, range.end)
}

fn range_from_utf16(content: &str, range_utf16: &Range<usize>) -> Range<usize> {
    offset_from_utf16(content, range_utf16.start)..offset_from_utf16(content, range_utf16.end)
}

impl Focusable for Editor {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EntityInputHandler for Editor {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = range_from_utf16(&self.content, &range_utf16);
        actual_range.replace(range_to_utf16(&self.content, &range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let selection = self.selection();
        let reversed = self.anchor.is_some_and(|anchor| anchor > self.cursor);
        Some(UTF16Selection {
            range: range_to_utf16(&self.content, &selection),
            reversed,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| range_to_utf16(&self.content, range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|r| range_from_utf16(&self.content, r))
            .or_else(|| self.marked_range.clone())
            .unwrap_or_else(|| {
                let selection = self.selection();
                if selection.is_empty() {
                    self.cursor..self.cursor
                } else {
                    selection
                }
            });
        let new_text = if self.multiline {
            new_text.to_string()
        } else {
            new_text.replace(['\r', '\n'], " ")
        };
        self.content.replace_range(range.clone(), &new_text);
        self.cursor = range.start + new_text.len();
        self.anchor = None;
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|r| range_from_utf16(&self.content, r))
            .or_else(|| self.marked_range.clone())
            .unwrap_or_else(|| {
                let selection = self.selection();
                if selection.is_empty() {
                    self.cursor..self.cursor
                } else {
                    selection
                }
            });
        let new_text = if self.multiline {
            new_text.to_string()
        } else {
            new_text.replace(['\r', '\n'], " ")
        };
        self.content.replace_range(range.clone(), &new_text);
        let inserted_end = range.start + new_text.len();
        if new_text.is_empty() {
            self.marked_range = None;
        } else {
            self.marked_range = Some(range.start..inserted_end);
        }
        let inserted_utf16_len = new_text.encode_utf16().count();
        let selected = new_selected_range_utf16.map(|selected| {
            let start_utf16 = selected.start.min(inserted_utf16_len);
            let end_utf16 = selected.end.min(inserted_utf16_len);
            let start = range.start + offset_from_utf16(&new_text, start_utf16);
            let end = range.start + offset_from_utf16(&new_text, end_utf16);
            start..end
        });
        match selected {
            Some(selection) if !selection.is_empty() => {
                self.anchor = Some(selection.start);
                self.cursor = selection.end;
            }
            _ => {
                self.cursor = inserted_end;
                self.anchor = None;
            }
        }
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        _bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        None
    }

    fn character_index_for_point(
        &mut self,
        _point: gpui::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

impl Render for Editor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        EditorText {
            editor: cx.entity(),
        }
    }
}

struct EditorText {
    editor: Entity<Editor>,
}

struct EditorTextPrepaint {
    lines: Vec<ShapedLine>,
    selections: Vec<PaintQuad>,
    cursor: Option<PaintQuad>,
}

impl Element for EditorText {
    type RequestLayoutState = ();
    type PrepaintState = EditorTextPrepaint;

    fn id(&self) -> Option<gpui::ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let editor = self.editor.read(cx);
        let content = if editor.content.is_empty() {
            editor.placeholder.as_ref()
        } else {
            editor.content.as_str()
        };
        let line_count = if editor.multiline {
            content.split('\n').count().max(1)
        } else {
            1
        };
        let line_height = window.line_height();
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = (line_height * line_count as f32).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let editor = self.editor.read(cx);
        // A masked field draws one `*` per character; offsets into the
        // content map to character counts.
        let masked = editor.masked;
        let display_offset = |offset: usize| -> usize {
            if masked {
                editor.content[..offset.min(editor.content.len())]
                    .chars()
                    .count()
            } else {
                offset
            }
        };
        let content = if masked {
            "*".repeat(editor.content.chars().count())
        } else {
            editor.content.clone()
        };
        let cursor_offset = display_offset(editor.cursor);
        let text_color = editor.text_color;
        let placeholder_color = editor.placeholder_color;
        let placeholder = editor.placeholder.clone();
        let multiline = editor.multiline;
        let focus_handle = editor.focus_handle.clone();
        let is_focused = focus_handle.is_focused(window);
        let is_placeholder = content.is_empty();
        let selection = if is_placeholder {
            0..0
        } else {
            let anchor = editor.anchor.map(display_offset);
            let cursor = display_offset(editor.cursor);
            match anchor {
                Some(a) if a != cursor => a.min(cursor)..a.max(cursor),
                _ => cursor..cursor,
            }
        };

        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line_height = window.line_height();
        let font = style.font();

        let lines: Vec<ShapedLine> = if is_placeholder {
            let text: SharedString = if multiline {
                SharedString::from(placeholder.to_string())
            } else {
                placeholder.clone()
            };
            let run = TextRun {
                len: text.len(),
                font,
                color: rgb(placeholder_color).into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            vec![
                window
                    .text_system()
                    .shape_line(text, font_size, &[run], None),
            ]
        } else {
            content
                .split('\n')
                .map(|line_str| {
                    let text: SharedString = SharedString::from(line_str.to_string());
                    let run = TextRun {
                        len: text.len(),
                        font: font.clone(),
                        color: rgb(text_color).into(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    window
                        .text_system()
                        .shape_line(text, font_size, &[run], None)
                })
                .collect()
        };

        let cursor = if is_focused {
            let (cursor_line, offset_in_line) = if is_placeholder {
                (0usize, 0usize)
            } else {
                cursor_line_and_offset(&content, cursor_offset)
            };
            let cursor_line = cursor_line.min(lines.len().saturating_sub(1));
            let cursor_x = lines
                .get(cursor_line)
                .map(|line| line.x_for_index(offset_in_line.min(line.text.len())))
                .unwrap_or(px(0.));
            Some(fill(
                Bounds::new(
                    point(
                        bounds.left() + cursor_x,
                        bounds.top() + line_height * cursor_line as f32,
                    ),
                    size(px(1.5), line_height),
                ),
                rgb(text_color),
            ))
        } else {
            None
        };

        let mut selections = Vec::new();
        if !selection.is_empty() {
            let mut line_start = 0usize;
            for (i, line) in lines.iter().enumerate() {
                let line_len = line.text.len();
                let line_end = line_start + line_len;
                let sel_start = selection.start.max(line_start);
                let sel_end = selection.end.min(line_end);
                if sel_start < sel_end {
                    let x1 = bounds.left() + line.x_for_index(sel_start - line_start);
                    let x2 = bounds.left() + line.x_for_index(sel_end - line_start);
                    let top = bounds.top() + line_height * i as f32;
                    selections.push(fill(
                        Bounds::from_corners(point(x1, top), point(x2, top + line_height)),
                        rgb(theme::ACCENT).opacity(0.28),
                    ));
                }
                line_start = line_end + 1;
            }
        }

        EditorTextPrepaint {
            lines,
            selections,
            cursor,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.editor.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.editor.clone()),
            cx,
        );

        let line_height = window.line_height();
        for selection in prepaint.selections.drain(..) {
            window.paint_quad(selection);
        }
        for (i, line) in prepaint.lines.iter().enumerate() {
            let origin = point(bounds.left(), bounds.top() + line_height * i as f32);
            line.paint(origin, line_height, gpui::TextAlign::Left, None, window, cx)
                .unwrap();
        }

        if let Some(cursor) = prepaint.cursor.take() {
            window.paint_quad(cursor);
        }
    }
}

fn cursor_line_and_offset(content: &str, cursor: usize) -> (usize, usize) {
    let cursor = cursor.min(content.len());
    let mut line_index = 0;
    let mut line_start = 0;
    for (i, ch) in content.char_indices() {
        if i >= cursor {
            break;
        }
        if ch == '\n' {
            line_index += 1;
            line_start = i + 1;
        }
    }
    (line_index, cursor - line_start)
}
