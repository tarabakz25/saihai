//! The panes to the right of a screen. Their left edge can be dragged, and
//! they stay as wide as they were left.

use super::theme::LINE;
use crate::state::State;
use gpui_kit::base::HandleEdge;
use gpui_kit::component::resize_handle;
use gpui_kit::*;

/// What a pane leaves of the screen for the rest.
const REST: f32 = 440.;

#[derive(Clone, Copy, Debug)]
pub struct Side {
    /// What its width is saved under.
    pub name: &'static str,
    /// How wide it is until somebody drags it.
    pub usual: f32,
    pub least: f32,
}

/// Nothing follows the pointer while an edge is dragged.
impl Render for Side {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

impl Side {
    /// How wide it is on a screen of the width `room`.
    pub fn width(self, room: f32, cx: &App) -> f32 {
        let saved = State::get(cx).widths.get(self.name).copied();
        self.fit(saved.unwrap_or(self.usual), room)
    }

    fn fit(self, width: f32, room: f32) -> f32 {
        width.min(room - REST).max(self.least)
    }

    pub fn frame(self, room: f32, content: impl IntoElement, cx: &App) -> Div {
        let handle = resize_handle(self.name, Axis::Horizontal)
            .inside(HandleEdge::Leading)
            .on_drag(self, |side: &Side, _, _, cx| cx.new(|_| *side))
            .on_click(move |event: &ClickEvent, _, cx| {
                if event.click_count() == 2 {
                    State::set_width(self.name, None, cx);
                }
            });
        div()
            .relative()
            .flex_none()
            .w(px(self.width(room, cx)))
            .h_full()
            .border_l_1()
            .border_color(LINE)
            .on_drag_move(move |event: &DragMoveEvent<Side>, window, cx| {
                if event.drag(cx).name != self.name {
                    return;
                }
                cx.set_active_drag_cursor_style(CursorStyle::ResizeLeftRight, window);
                let width = f32::from(event.bounds.right() - event.event.position.x);
                State::set_width(self.name, Some(self.fit(width.round(), room)), cx);
            })
            .child(content)
            .child(handle)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // Not the attribute of the same name from GPUI.
    use core::prelude::v1::test;

    #[test]
    fn a_pane_leaves_room_for_the_rest() {
        let side = Side {
            name: "a",
            usual: 420.,
            least: 300.,
        };
        assert_eq!(side.fit(420., 1200.), 420.);
        assert_eq!(side.fit(2000., 1200.), 1200. - REST);
        assert_eq!(side.fit(10., 1200.), 300.);
        assert_eq!(side.fit(420., 500.), 300.);
    }
}
