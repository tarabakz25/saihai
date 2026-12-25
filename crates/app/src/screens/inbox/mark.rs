//! The inbox's own icons, which are larger than those of the other screens.

use crate::ui::theme::*;
use gpui_kit::*;
use saihai_core::model::{AttentionBody, ItemKind, Notification};
use std::sync::{Arc, OnceLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Permission,
    Question,
    Plan,
    Failed,
    Report,
    Pull,
    Issue,
    /// Anything else on GitHub.
    Notice,
    Filter,
    /// The same, while something is filtered out.
    Filtering,
}

impl Mark {
    const COUNT: usize = 10;

    pub fn of(body: &AttentionBody) -> Self {
        match body {
            AttentionBody::Permission { .. } => Mark::Permission,
            AttentionBody::Question { .. } => Mark::Question,
            AttentionBody::Plan { .. } => Mark::Plan,
            AttentionBody::CiFailed { .. } => Mark::Failed,
        }
    }

    pub fn about(notification: &Notification) -> Self {
        match notification.kind() {
            Some(ItemKind::PullRequest) => Mark::Pull,
            Some(ItemKind::Issue) => Mark::Issue,
            None => Mark::Notice,
        }
    }

    /// Its size, color and lines.
    fn drawing(self) -> (u32, Color, &'static str) {
        const FILTER: &str = "M2.5 4.5h11M4.5 8h7M6.5 11.5h3";
        match self {
            Mark::Permission => (
                18,
                ORANGE,
                "M11 3.5a3.5 3.5 0 1 1-2.6 5.8L3.5 14.2V16h-1v-2.2l5.2-5.1A3.5 3.5 0 0 1 11 3.5M11.5 6.5v.01",
            ),
            Mark::Question => (
                18,
                BLUE,
                "M9 2.5a6.5 6.5 0 1 0 0 13a6.5 6.5 0 0 0 0-13M7.2 7.2a1.8 1.8 0 1 1 2.7 1.6c-.6.3-.9.7-.9 1.3M9 12.4v.01",
            ),
            Mark::Plan => (18, MAUVE, "M3 4.5h1M3 9h1M3 13.5h1M7 4.5h8M7 9h8M7 13.5h8"),
            Mark::Failed => (
                18,
                RED,
                "M9 2.5a6.5 6.5 0 1 0 0 13a6.5 6.5 0 0 0 0-13M6.8 6.8l4.4 4.4M11.2 6.8l-4.4 4.4",
            ),
            Mark::Report => (
                18,
                GREEN,
                "M9 2.5a6.5 6.5 0 1 0 0 13a6.5 6.5 0 0 0 0-13M6 9.2l2.1 2.1 4-4.4",
            ),
            Mark::Pull => (
                18,
                BLUE,
                "M4.5 6.5v5M4.5 6.5a2 2 0 1 0 0-4a2 2 0 0 0 0 4M4.5 15.5a2 2 0 1 0 0-4a2 2 0 0 0 0 4M13.5 11.5a2 2 0 1 0 0 4a2 2 0 0 0 0-4M13.5 11.5V7a2.5 2.5 0 0 0-2.5-2.5H8.5M10.5 2.2L8.3 4.5l2.2 2.3",
            ),
            Mark::Issue => (
                18,
                GREEN,
                "M9 2.5a6.5 6.5 0 1 0 0 13a6.5 6.5 0 0 0 0-13M9 8.2a.8.8 0 1 0 0 1.6a.8.8 0 0 0 0-1.6",
            ),
            Mark::Notice => (
                18,
                TEXT_SUB,
                "M9 2.5a4.3 4.3 0 0 0-4.3 4.3c0 4-1.7 5.2-1.7 5.2h12s-1.7-1.2-1.7-5.2A4.3 4.3 0 0 0 9 2.5M7.6 14.8a1.6 1.6 0 0 0 2.8 0",
            ),
            Mark::Filter => (16, TEXT_SUB, FILTER),
            Mark::Filtering => (16, ACCENT, FILTER),
        }
    }

    pub fn draw(self) -> Img {
        static IMAGES: [OnceLock<Arc<Image>>; Mark::COUNT] =
            [const { OnceLock::new() }; Mark::COUNT];
        let (size, color, lines) = self.drawing();
        let image = IMAGES[self as usize].get_or_init(|| {
            let drawing = format!(
                "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{size}\" height=\"{size}\" \
                 viewBox=\"0 0 {size} {size}\" fill=\"none\" stroke=\"#{:06x}\" stroke-width=\"1.5\" \
                 stroke-linecap=\"round\" stroke-linejoin=\"round\"><path d=\"{lines}\"/></svg>",
                color.0
            );
            Arc::new(Image::from_bytes(ImageFormat::Svg, drawing.into_bytes()))
        });
        img(image.clone()).size(px(size as f32)).flex_none()
    }
}
