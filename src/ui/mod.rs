//! Reusable UI building blocks.

pub mod editor;
pub mod icon;

pub use editor::Editor;
pub use icon::{Icon, icon};

use gpui::{
    AnyElement, App, ClipboardItem, CursorStyle, Entity, InteractiveElement, IntoElement,
    ParentElement, Pixels, StyleRefinement, Styled, Window, actions, div, prelude::*, px, rgb,
};

use crate::theme;

actions!(
    editor_ui,
    [
        Backspace,
        Delete,
        Left,
        Right,
        Up,
        Down,
        Home,
        End,
        Enter,
        Paste,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        SelectAll,
        Copy,
        Cut
    ]
);

fn editor_handlers<E: InteractiveElement>(
    editor: Entity<Editor>,
    multiline: bool,
) -> impl FnOnce(E) -> E {
    move |element| {
        let element = element
            .on_action({
                let editor = editor.clone();
                move |_: &Backspace, _window, cx| {
                    editor.update(cx, |ed, cx| ed.backspace(cx));
                }
            })
            .on_action({
                let editor = editor.clone();
                move |_: &Delete, _window, cx| {
                    editor.update(cx, |ed, cx| ed.delete(cx));
                }
            })
            .on_action({
                let editor = editor.clone();
                move |_: &Left, _window, cx| {
                    editor.update(cx, |ed, cx| ed.left(cx));
                }
            })
            .on_action({
                let editor = editor.clone();
                move |_: &Right, _window, cx| {
                    editor.update(cx, |ed, cx| ed.right(cx));
                }
            })
            .on_action({
                let editor = editor.clone();
                move |_: &Home, _window, cx| {
                    editor.update(cx, |ed, cx| ed.home(cx));
                }
            })
            .on_action({
                let editor = editor.clone();
                move |_: &End, _window, cx| {
                    editor.update(cx, |ed, cx| ed.end(cx));
                }
            })
            .on_action({
                let editor = editor.clone();
                move |_: &Paste, _window, cx| {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        editor.update(cx, |ed, cx| ed.insert_text(&text, cx));
                    }
                }
            })
            .on_action({
                let editor = editor.clone();
                move |_: &SelectLeft, _window, cx| {
                    editor.update(cx, |ed, cx| ed.select_left(cx));
                }
            })
            .on_action({
                let editor = editor.clone();
                move |_: &SelectRight, _window, cx| {
                    editor.update(cx, |ed, cx| ed.select_right(cx));
                }
            })
            .on_action({
                let editor = editor.clone();
                move |_: &SelectUp, _window, cx| {
                    editor.update(cx, |ed, cx| ed.select_up(cx));
                }
            })
            .on_action({
                let editor = editor.clone();
                move |_: &SelectDown, _window, cx| {
                    editor.update(cx, |ed, cx| ed.select_down(cx));
                }
            })
            .on_action({
                let editor = editor.clone();
                move |_: &SelectAll, _window, cx| {
                    editor.update(cx, |ed, cx| ed.select_all(cx));
                }
            })
            .on_action({
                let editor = editor.clone();
                move |_: &Copy, _window, cx| {
                    let text = editor.read(cx).selected_or_all_text();
                    if !text.is_empty() {
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                    }
                }
            })
            .on_action({
                let editor = editor.clone();
                move |_: &Cut, _window, cx| {
                    let has_selection = !editor.read(cx).selection().is_empty();
                    if has_selection {
                        let text = editor.read(cx).selected_or_all_text();
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                        editor.update(cx, |ed, cx| {
                            ed.delete_selection(cx);
                        });
                    }
                }
            })
            .on_action({
                let editor = editor.clone();
                move |_: &Up, _window, cx| {
                    let is_multiline = editor.read(cx).multiline;
                    if is_multiline {
                        editor.update(cx, |ed, cx| ed.up(cx));
                    } else {
                        cx.propagate();
                    }
                }
            })
            .on_action({
                let editor = editor.clone();
                move |_: &Down, _window, cx| {
                    let is_multiline = editor.read(cx).multiline;
                    if is_multiline {
                        editor.update(cx, |ed, cx| ed.down(cx));
                    } else {
                        cx.propagate();
                    }
                }
            });
        if multiline {
            element.on_action({
                let editor = editor.clone();
                move |_: &Enter, _window, cx| {
                    editor.update(cx, |ed, cx| ed.insert_newline(cx));
                }
            })
        } else {
            element
        }
    }
}

/// A single-line input box backed by an [`Editor`] entity.
pub fn input_view(
    editor: Entity<Editor>,
    window: &Window,
    cx: &App,
    width: Option<Pixels>,
    height: Pixels,
) -> AnyElement {
    let focus_handle = editor.read(cx).focus_handle.clone();
    let is_focused = focus_handle.is_focused(window);
    let mut wrapper = div()
        .key_context("TextInput")
        .track_focus(&focus_handle)
        .cursor(CursorStyle::IBeam)
        .map(editor_handlers(editor.clone(), false))
        .h(height)
        .px(px(8.))
        .bg(rgb(theme::BG_INPUT))
        .border_1()
        .rounded(px(6.))
        .border_color(rgb(if is_focused {
            theme::ACCENT
        } else {
            theme::BORDER_STRONG
        }))
        .overflow_hidden()
        .flex()
        .items_center()
        .line_height(height - px(6.))
        .text_size(px(13.))
        .text_color(rgb(theme::TEXT));
    wrapper = match width {
        Some(w) => wrapper.w(w).flex_none(),
        None => wrapper.w_full(),
    };
    wrapper
        .child(editor.cached(StyleRefinement::default().size_full()))
        .into_any_element()
}

/// A multi-line text box (used for commit messages).
pub fn text_area_view(
    editor: Entity<Editor>,
    window: &Window,
    cx: &App,
    width: Option<Pixels>,
    height: Pixels,
) -> AnyElement {
    let focus_handle = editor.read(cx).focus_handle.clone();
    let is_focused = focus_handle.is_focused(window);
    let mut wrapper = div()
        .key_context("TextInput")
        .track_focus(&focus_handle)
        .cursor(CursorStyle::IBeam)
        .map(editor_handlers(editor.clone(), true))
        .h(height)
        .px(px(8.))
        .py(px(6.))
        .bg(rgb(theme::BG_INPUT))
        .border_1()
        .rounded(px(6.))
        .border_color(rgb(if is_focused {
            theme::ACCENT
        } else {
            theme::BORDER_STRONG
        }))
        .overflow_hidden()
        .flex()
        .items_start()
        .line_height(px(19.))
        .text_size(px(13.))
        .text_color(rgb(theme::TEXT));
    wrapper = match width {
        Some(w) => wrapper.w(w).flex_none(),
        None => wrapper.w_full(),
    };
    wrapper
        .child(editor.cached(StyleRefinement::default().size_full()))
        .into_any_element()
}

/// A pill button element whose `.on_click(...)` handler is ignored while the
/// button is disabled.
pub struct PillButton {
    element: gpui::Stateful<gpui::Div>,
    disabled: bool,
}

impl PillButton {
    pub fn on_click(
        mut self,
        listener: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        if !self.disabled {
            self.element = self.element.on_click(listener);
        }
        self
    }
}

impl IntoElement for PillButton {
    type Element = gpui::Stateful<gpui::Div>;

    fn into_element(self) -> Self::Element {
        self.element
    }
}

/// Small pill button used throughout the chrome.
pub fn pill_button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<gpui::SharedString>,
    accent: bool,
    disabled: bool,
) -> PillButton {
    pill_button_inner(id, None, label.into(), accent, disabled)
}

/// A pill button with a leading icon from the Katana set.
pub fn icon_pill_button(
    id: impl Into<gpui::ElementId>,
    glyph: Icon,
    label: impl Into<gpui::SharedString>,
    accent: bool,
    disabled: bool,
) -> PillButton {
    pill_button_inner(id, Some(glyph), label.into(), accent, disabled)
}

fn pill_button_inner(
    id: impl Into<gpui::ElementId>,
    glyph: Option<Icon>,
    label: gpui::SharedString,
    accent: bool,
    disabled: bool,
) -> PillButton {
    let bg = if accent {
        theme::ACCENT
    } else {
        theme::BG_ELEVATED
    };
    let fg = if accent {
        theme::TEXT_ON_ACCENT
    } else {
        theme::TEXT
    };
    let element = div()
        .id(id)
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .px(px(10.))
        .py(px(4.))
        .rounded(px(6.))
        .bg(rgb(bg))
        .text_color(rgb(fg))
        .text_size(px(12.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .when(!disabled, |el| {
            el.cursor_pointer().hover(|s| {
                s.bg(rgb(if accent {
                    theme::ACCENT_BRIGHT
                } else {
                    theme::BG_HOVER
                }))
            })
        })
        .when(disabled, |el| el.opacity(0.45))
        .when_some(glyph, |el, glyph| {
            el.pl(px(8.)).child(icon(
                glyph,
                px(14.),
                if accent { fg } else { theme::TEXT_MUTED },
            ))
        })
        .child(label);
    PillButton { element, disabled }
}

/// A colored status chip, e.g. the GIT / JJ repository badge.
pub fn vcs_badge(label: impl Into<gpui::SharedString>, color: u32) -> gpui::Div {
    let label: gpui::SharedString = label.into();
    div()
        .flex_none()
        .px(px(5.))
        .py(px(1.))
        .rounded(px(4.))
        .bg(rgb(color).opacity(0.16))
        .border_1()
        .border_color(rgb(color).opacity(0.45))
        .text_color(rgb(color))
        .text_size(px(9.5))
        .font_weight(gpui::FontWeight::BOLD)
        .child(label)
}

/// A disclosure triangle for expandable tree rows: pointing right when
/// collapsed, down when expanded. Rows without children get the same space.
pub fn disclosure(expandable: bool, expanded: bool) -> impl IntoElement {
    gpui::canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            if !expandable {
                return;
            }
            let c = bounds.center();
            let mut path = gpui::PathBuilder::fill();
            if expanded {
                path.move_to(gpui::point(c.x - px(4.), c.y - px(2.)));
                path.line_to(gpui::point(c.x + px(4.), c.y - px(2.)));
                path.line_to(gpui::point(c.x, c.y + px(3.)));
            } else {
                path.move_to(gpui::point(c.x - px(2.), c.y - px(4.)));
                path.line_to(gpui::point(c.x + px(3.), c.y));
                path.line_to(gpui::point(c.x - px(2.), c.y + px(4.)));
            }
            path.close();
            if let Ok(path) = path.build() {
                window.paint_path(path, rgb(theme::TEXT_DIM));
            }
        },
    )
    .flex_none()
    .w(px(12.))
    .h(px(12.))
}

/// A check mark (the current branch in the sidebar).
pub fn check_mark(color: u32) -> impl IntoElement {
    gpui::canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let o = bounds.origin;
            let mut path = gpui::PathBuilder::stroke(px(2.));
            path.move_to(gpui::point(o.x + px(2.), o.y + px(7.)));
            path.line_to(gpui::point(o.x + px(5.), o.y + px(10.)));
            path.line_to(gpui::point(o.x + px(11.), o.y + px(3.)));
            if let Ok(path) = path.build() {
                window.paint_path(path, rgb(color));
            }
        },
    )
    .flex_none()
    .w(px(13.))
    .h(px(13.))
}

/// An on/off switch; attach the toggle with `.on_click(...)`.
pub fn switch(id: impl Into<gpui::ElementId>, on: bool) -> gpui::Stateful<gpui::Div> {
    let knob = div()
        .absolute()
        .top(px(2.))
        .left(if on { px(18.) } else { px(2.) })
        .size(px(16.))
        .rounded_full()
        .bg(rgb(if on {
            theme::TEXT_ON_ACCENT
        } else {
            theme::TEXT_MUTED
        }));
    div()
        .id(id)
        .flex_none()
        .relative()
        .w(px(36.))
        .h(px(20.))
        .rounded_full()
        .cursor_pointer()
        .bg(rgb(if on {
            theme::ACCENT
        } else {
            theme::BG_SELECTED
        }))
        .border_1()
        .border_color(rgb(if on {
            theme::ACCENT
        } else {
            theme::BORDER_STRONG
        }))
        .child(knob)
}
