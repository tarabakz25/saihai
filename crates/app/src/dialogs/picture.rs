//! One image, as large as the window allows.

use crate::state::State;
use crate::ui::glyph::*;
use crate::ui::parts::*;
use crate::ui::picture::Picture;
use crate::ui::theme::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::sync::Arc;

/// What stays free around it, with room for its name above.
const BESIDE: f32 = 120.;
const ABOVE: f32 = 160.;
/// Room for the name and the button, however small the image is.
const LEAST: f32 = 240.;

pub struct Preview {
    name: SharedString,
    /// `None` while it is read.
    image: Option<Result<Arc<RenderImage>, SharedString>>,
    focus: FocusHandle,
    _reading: Task<()>,
    _closed: Subscription,
}

/// The size of something that is shown whole, and never enlarged.
fn fit(size: Size<f32>, room: Size<f32>) -> Size<f32> {
    let scale = (room.width / size.width)
        .min(room.height / size.height)
        .min(1.);
    size.map(|side| (side * scale).max(1.))
}

impl Preview {
    pub fn new(picture: Picture, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let name = picture.name();
        let renderer = cx.svg_renderer();
        let read = cx.background_spawn(async move { picture.decode(renderer) });
        Self {
            name,
            image: None,
            focus,
            _reading: cx.spawn(async move |this, cx| {
                let image = read.await;
                let _ = this.update(cx, |this, cx| {
                    this.image = Some(image.map_err(|error| format!("{error:#}").into()));
                    cx.notify();
                });
            }),
            // Kept for as long as it is looked at: in full size it is large.
            _closed: cx.on_release(|this, cx| {
                if let Some(Ok(image)) = this.image.take() {
                    cx.drop_image(image, None);
                }
            }),
        }
    }
}

impl Render for Preview {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let window = window.viewport_size().map(f32::from);
        let room = size(window.width - BESIDE, window.height - ABOVE);
        let shown = match &self.image {
            Some(Ok(image)) => fit(image.size(0).map(|side| side.0.max(1) as f32), room),
            _ => size(LEAST, 0.),
        };
        div()
            .id("picture")
            .track_focus(&self.focus)
            .role(Role::Dialog)
            .aria_label(self.name.clone())
            .w(px(shown.width.max(LEAST)))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(div().flex_1().min_w_0().truncate().child(self.name.clone()))
                    .child(
                        icon_button("close-picture", Glyph::Close, "Close")
                            .on_click(|_, _, cx| State::show(None, cx)),
                    ),
            )
            .map(|view| match &self.image {
                Some(Ok(image)) => view.child(
                    div().flex().justify_center().child(
                        img(image.clone())
                            .id("full")
                            .w(px(shown.width))
                            .h(px(shown.height))
                            .rounded(px(8.)),
                    ),
                ),
                Some(Err(error)) => view.child(
                    div()
                        .text_color(TEXT_SUB)
                        .child(format!("This image cannot be shown: {error}")),
                ),
                None => view,
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn images_are_shown_whole_and_never_enlarged() {
        let room = size(1000., 500.);
        assert_eq!(fit(size(300., 200.), room), size(300., 200.));
        assert_eq!(fit(size(4000., 1000.), room), size(1000., 250.));
        assert_eq!(fit(size(1000., 2000.), room), size(250., 500.));
        assert_eq!(fit(size(9000., 2.), room), size(1000., 1.));
    }
}
