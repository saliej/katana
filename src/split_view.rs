//! Resizable two-pane layouts. Every split inside a repository view (the
//! sidebar, the Changes section, the details panel tabs) uses this, so they
//! all behave alike: drag the divider to resize, double-click it to restore
//! the default, and the size is saved in the settings file.

use gpui::prelude::*;
use gpui::*;

use crate::repo_view::{RepoView, SplitDragGhost};
use crate::settings::{Settings, SizedPane, SplitId, SplitUnit};
use crate::theme;

/// Drag payload of a split divider.
pub(crate) struct PaneSplitDrag(pub SplitId);

/// Width (or height) of a divider's hit area around its 1 px rule.
const DIVIDER_HIT: f32 = 5.;

impl RepoView {
    /// Lay out `first` and `second` side by side (`horizontal`) or stacked,
    /// with a divider between them. The pane named by the split's
    /// [`SizedPane`] takes the stored size; the other fills the rest.
    pub(crate) fn split_panes(
        &self,
        id: SplitId,
        horizontal: bool,
        first: AnyElement,
        second: AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let size = cx.global::<Settings>().split(id);
        let length: DefiniteLength = match id.unit() {
            SplitUnit::Ratio => relative(size),
            SplitUnit::Pixels => px(size).into(),
        };
        let pane = |child: AnyElement, sized: bool| {
            let el = div().overflow_hidden().flex().flex_col();
            let el = if sized {
                el.flex_none()
            } else {
                el.flex_1().min_w(px(0.)).min_h(px(0.))
            };
            if horizontal {
                let el = el.h_full();
                if sized { el.w(length) } else { el }
            } else {
                let el = el.w_full();
                if sized { el.h(length) } else { el }
            }
            .child(child)
        };
        let first_sized = id.sized_pane() == SizedPane::First;

        let divider = div()
            .id(("split-divider", id as usize))
            .group("split-divider")
            .flex_none()
            .flex()
            .justify_center()
            .items_center()
            .when(horizontal, |el| {
                el.w(px(DIVIDER_HIT))
                    .h_full()
                    .cursor(CursorStyle::ResizeLeftRight)
            })
            .when(!horizontal, |el| {
                el.h(px(DIVIDER_HIT))
                    .w_full()
                    .flex_col()
                    .cursor(CursorStyle::ResizeUpDown)
            })
            .child(
                div()
                    .when(horizontal, |el| el.w(px(1.)).h_full())
                    .when(!horizontal, |el| el.h(px(1.)).w_full())
                    .bg(rgb(theme::BORDER))
                    .group_hover("split-divider", |s| s.bg(rgb(theme::ACCENT))),
            )
            .on_drag(PaneSplitDrag(id), |_, _, _, cx| cx.new(|_| SplitDragGhost))
            // Elements that start drags get no click events, so detect the
            // double-click on mouse up.
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |_, event: &MouseUpEvent, _window, cx| {
                    if event.click_count == 2 {
                        cx.global_mut::<Settings>().reset_split(id);
                        cx.notify();
                    }
                }),
            );

        div()
            .size_full()
            .flex()
            .when(horizontal, |el| el.flex_row())
            .when(!horizontal, |el| el.flex_col())
            .overflow_hidden()
            .on_drag_move(cx.listener(
                move |_, event: &DragMoveEvent<PaneSplitDrag>, _window, cx| {
                    // Nested splits all see the drag; only the owner reacts.
                    if event.drag(cx).0 != id {
                        return;
                    }
                    let bounds = event.bounds;
                    let pointer = event.event.position;
                    let (offset, length) = if horizontal {
                        (pointer.x - bounds.left(), bounds.size.width)
                    } else {
                        (pointer.y - bounds.top(), bounds.size.height)
                    };
                    let (offset, length) = (f32::from(offset), f32::from(length));
                    if length <= 0. {
                        return;
                    }
                    let sized_extent = match id.sized_pane() {
                        SizedPane::First => offset,
                        SizedPane::Second => length - offset,
                    };
                    let value = match id.unit() {
                        SplitUnit::Ratio => sized_extent / length,
                        SplitUnit::Pixels => sized_extent,
                    };
                    cx.global_mut::<Settings>().set_split(id, value);
                    cx.notify();
                },
            ))
            .on_drop(cx.listener(|_, _: &PaneSplitDrag, _window, cx| {
                cx.global_mut::<Settings>().save_if_dirty();
            }))
            .child(pane(first, first_sized))
            .child(divider)
            .child(pane(second, !first_sized))
            .into_any_element()
    }
}
