//! The design's line icons, served to GPUI as if they were files.

use super::theme::{ACCENT, Color, GREEN, TEXT_SUB};
use gpui_kit::*;
use saihai_core::model::{AgentKind, Millis, now};
use std::borrow::Cow;

macro_rules! glyphs {
    ($($name:ident $size:literal $stroke:literal $path:literal;)+) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Glyph { $($name),+ }

        impl Glyph {
            const ALL: &'static [Glyph] = &[$(Glyph::$name),+];

            fn asset(self) -> &'static str {
                match self { $(Glyph::$name => concat!("saihai/", stringify!($name), ".svg")),+ }
            }

            /// The box it was drawn in, its line width, and its lines.
            fn drawing(self) -> (u32, f32, &'static str) {
                match self { $(Glyph::$name => ($size, $stroke, $path)),+ }
            }
        }
    };
}

glyphs! {
    Inbox 16 1.4 "M2 9l1.8-5.2A1.2 1.2 0 0 1 5 3h6a1.2 1.2 0 0 1 1.2.8L14 9v3a1 1 0 0 1-1 1H3a1 1 0 0 1-1-1zM2 9h3.5l1 1.7h3l1-1.7H14";
    Reviews 16 1.4 "M9.5 2H4a1 1 0 0 0-1 1v10a1 1 0 0 0 1 1h8a1 1 0 0 0 1-1V5.5zM5.5 9l1.7 1.7L10.5 7";
    Agents 16 1.4 "M5.5 2.5h5v3.4h-5zM2 10.1h4.4v3.4H2zM9.6 10.1H14v3.4H9.6zM8 5.9V8M4.2 10.1V8h7.6v2.1";
    Channel 16 1.4 "M2.5 4.5a1.5 1.5 0 0 1 1.5-1.5h8a1.5 1.5 0 0 1 1.5 1.5v5a1.5 1.5 0 0 1-1.5 1.5H7l-3 2.5V11a1.5 1.5 0 0 1-1.5-1.5z";
    Issue 16 1.4 "M8 2a6 6 0 1 0 0 12A6 6 0 0 0 8 2M8 7.2a.8.8 0 1 0 0 1.6a.8.8 0 0 0 0-1.6";
    IssueClosed 16 1.4 "M8 2a6 6 0 1 0 0 12A6 6 0 0 0 8 2M5.6 8.2l1.7 1.7 3.1-3.6";
    Pull 16 1.4 "M4 5.5v5M4 5.5a1.7 1.7 0 1 0 0-3.4a1.7 1.7 0 0 0 0 3.4M4 13.9a1.7 1.7 0 1 0 0-3.4a1.7 1.7 0 0 0 0 3.4M12 10.5a1.7 1.7 0 1 0 0 3.4a1.7 1.7 0 0 0 0-3.4M12 10.5V6a2 2 0 0 0-2-2H7.5M9.3 2L7.3 4l2 2";
    Merged 16 1.4 "M4 5.5v5M4 5.5a1.7 1.7 0 1 0 0-3.4a1.7 1.7 0 0 0 0 3.4M4 13.9a1.7 1.7 0 1 0 0-3.4a1.7 1.7 0 0 0 0 3.4M12 6.3a1.7 1.7 0 1 0 0 3.4a1.7 1.7 0 0 0 0-3.4M4 5.5A5 5 0 0 0 9 8h1.3";
    Search 16 1.5 "M7 2.5a4.5 4.5 0 1 0 0 9a4.5 4.5 0 0 0 0-9M10.5 10.5L14 14";
    Sidebar 16 1.4 "M3.2 3h9.6A1.2 1.2 0 0 1 14 4.2v7.6a1.2 1.2 0 0 1-1.2 1.2H3.2A1.2 1.2 0 0 1 2 11.8V4.2A1.2 1.2 0 0 1 3.2 3M6.3 3v10";
    Send 16 1.8 "M8 13V3M4 7l4-4 4 4";
    Stop 16 1.4 "M4.5 4.5h7v7h-7z";
    Plus 16 1.5 "M8 3v10M3 8h10";
    Close 16 1.5 "M4 4l8 8M12 4l-8 8";
    Check 16 1.6 "M3.5 8.4l3 3 6-6.8";
    More 16 2.0 "M3.5 8v.01M8 8v.01M12.5 8v.01";
    Settings 16 1.4 "M2.5 5h6M11.5 5h2M2.5 11h2M7.5 11h6M10 3.5v3M6 9.5v3";
    External 16 1.4 "M6.5 3.5h-3v9h9v-3M9 2.5h4.5V7M13.2 2.8L7.5 8.5";
    Folder 16 1.4 "M2 4.2A1.2 1.2 0 0 1 3.2 3h3l1.5 1.7h5.1A1.2 1.2 0 0 1 14 5.9v5.9a1.2 1.2 0 0 1-1.2 1.2H3.2A1.2 1.2 0 0 1 2 11.8z";
    File 16 1.4 "M9.5 2H4a1 1 0 0 0-1 1v10a1 1 0 0 0 1 1h8a1 1 0 0 0 1-1V5.5zM9.5 2v3.5H13";
    Refresh 16 1.4 "M13 8a5 5 0 1 1-1.5-3.6M13 2.5v2.8h-2.8";
    Comment 16 1.4 "M2.5 4.5a1.5 1.5 0 0 1 1.5-1.5h8a1.5 1.5 0 0 1 1.5 1.5v5a1.5 1.5 0 0 1-1.5 1.5H7l-3 2.5V11a1.5 1.5 0 0 1-1.5-1.5z";
    SidebarRight 16 1.4 "M3.2 3h9.6A1.2 1.2 0 0 1 14 4.2v7.6a1.2 1.2 0 0 1-1.2 1.2H3.2A1.2 1.2 0 0 1 2 11.8V4.2A1.2 1.2 0 0 1 3.2 3M9.7 3v10";
    Clip 16 1.4 "M13.2 7.3L7.9 12.6a3.2 3.2 0 0 1-4.5-4.5l5.5-5.5a2.1 2.1 0 0 1 3 3L6.5 11a1 1 0 0 1-1.5-1.4l4.7-4.8";
    Picture 16 1.4 "M3.7 2.5h8.6a1.2 1.2 0 0 1 1.2 1.2v8.6a1.2 1.2 0 0 1-1.2 1.2H3.7a1.2 1.2 0 0 1-1.2-1.2V3.7a1.2 1.2 0 0 1 1.2-1.2M6 4.9a1.1 1.1 0 1 0 0 2.2a1.1 1.1 0 0 0 0-2.2M4 13.4l6-5.6 3.5 3.3";
    Link 16 1.4 "M6.7 8.7a2.8 2.8 0 0 0 4.2.3l1.7-1.7a2.8 2.8 0 0 0-4-4l-.9.9M9.3 7.3a2.8 2.8 0 0 0-4.2-.3L3.4 8.7a2.8 2.8 0 0 0 4 4l.9-.9";
    Mic 16 1.4 "M8 2a2 2 0 0 0-2 2v3.6a2 2 0 0 0 4 0V4a2 2 0 0 0-2-2M3.7 7.4a4.3 4.3 0 0 0 8.6 0M8 11.7V14M6 14h4";
    Label 16 1.4 "M2.5 3.5a1 1 0 0 1 1-1h4.3a1 1 0 0 1 .7.3l5 5a1 1 0 0 1 0 1.4l-4.3 4.3a1 1 0 0 1-1.4 0l-5-5a1 1 0 0 1-.3-.7zM5.4 5.4v.01";
    Person 16 1.4 "M8 2.6a2.6 2.6 0 1 0 0 5.2a2.6 2.6 0 0 0 0-5.2M3 13.5a5 5 0 0 1 10 0";
    People 16 1.4 "M6 2.8a2.3 2.3 0 1 0 0 4.6a2.3 2.3 0 0 0 0-4.6M1.8 13a4.2 4.2 0 0 1 8.4 0M10.6 3a2.3 2.3 0 0 1 0 4.2M11.6 9.2a4.2 4.2 0 0 1 2.6 3.8";
    PersonAdd 16 1.4 "M6.5 2.8a2.4 2.4 0 1 0 0 4.8a2.4 2.4 0 0 0 0-4.8M2 13.2a4.5 4.5 0 0 1 9 0M13 5.2v4M11 7.2h4";
    Expand 16 1.4 "M9.5 2.8h3.7v3.7M13 3L9 7M6.5 13.2H2.8V9.5M3 13l4-4";
    FileDiff 16 1.4 "M9.5 2H4a1 1 0 0 0-1 1v10a1 1 0 0 0 1 1h8a1 1 0 0 0 1-1V5.5zM8 5.6v3.2M6.4 7.2h3.2M6.4 11h3.2";
    Warning 16 1.4 "M8 2.6L14.2 13.2H1.8zM8 6.6v3M8 11.4v.01";
    Into 16 1.4 "M13 8H3.5M7 4.5L3.5 8L7 11.5";
    Dot 16 6.0 "M8 8v.01";
    Status 16 1.4 "M8 2a6 6 0 1 0 0 12A6 6 0 0 0 8 2M8 5a3 3 0 0 1 0 6z";
    Bell 16 1.4 "M8 2.2a3.8 3.8 0 0 0-3.8 3.8c0 3.6-1.5 4.7-1.5 4.7h10.6s-1.5-1.1-1.5-4.7A3.8 3.8 0 0 0 8 2.2M6.8 13.2a1.4 1.4 0 0 0 2.4 0";
    Star 16 1.3 "M8 2.2l1.8 3.7 4 .6-2.9 2.8.7 4L8 11.4l-3.6 1.9.7-4L2.2 6.5l4-.6z";
    Starred 10 0.6 "M5 .9l1.25 2.6 2.85.4-2.05 2 .5 2.85L5 7.4 2.45 8.75l.5-2.85L.9 3.9l2.85-.4z";
    Shield 16 1.4 "M8 2l5 1.8v3.9c0 3-2.1 5.2-5 6.3-2.9-1.1-5-3.3-5-6.3V3.8z";
    Back 16 1.5 "M10 3.5L5.5 8l4.5 4.5";
    ArrowDown 10 1.0 "M1.5 3h7L5 7.5z";
    ArrowRight 10 1.0 "M3 1.5v7L7.5 5z";
    Running 14 1.6 "M7 1.5a5.5 5.5 0 1 1-5.5 5.5";
    Waiting 14 1.6 "M7 1.5a5.5 5.5 0 1 0 0 11a5.5 5.5 0 0 0 0-11M7 4.3v3M7 9.6v.01";
    Done 14 1.6 "M7 1.5a5.5 5.5 0 1 0 0 11a5.5 5.5 0 0 0 0-11M4.7 7.2l1.6 1.6 3-3.4";
    Failed 14 1.6 "M7 1.5a5.5 5.5 0 1 0 0 11a5.5 5.5 0 0 0 0-11M5.2 5.2l3.6 3.6M8.8 5.2l-3.6 3.6";
    Queued 14 1.6 "M7 1.5a5.5 5.5 0 1 0 0 11a5.5 5.5 0 0 0 0-11";
}

/// An icon at a size and in a color.
pub fn icon(glyph: Glyph, size: f32, color: impl Into<Hsla>) -> Svg {
    svg()
        .path(glyph.asset())
        .size(px(size))
        .flex_none()
        .text_color(color.into())
}

impl Glyph {
    /// In the size it was drawn at.
    pub fn draw(self, color: Color) -> Svg {
        icon(self, self.drawing().0 as f32, color)
    }

    pub fn kit(self) -> component::Icon {
        component::Icon::empty().path(self.asset())
    }
}

/// Drawings that are files: the makers' own logos, unchanged, as their editor
/// extensions ship them, and what of Google's Material Symbols is used.
const FILES: [(&str, &[u8]); 6] = [
    (
        "saihai/agents/claude.svg",
        include_bytes!("../../assets/agents/claude.svg"),
    ),
    (
        "saihai/agents/codex.svg",
        include_bytes!("../../assets/agents/codex.svg"),
    ),
    (
        "saihai/material/progress_activity.svg",
        include_bytes!("../../assets/material/progress_activity.svg"),
    ),
    (
        "saihai/material/sync.svg",
        include_bytes!("../../assets/material/sync.svg"),
    ),
    // "published_with_changes", in two parts to give the check its own color.
    (
        "saihai/material/changes.svg",
        include_bytes!("../../assets/material/changes.svg"),
    ),
    (
        "saihai/material/changes_check.svg",
        include_bytes!("../../assets/material/changes_check.svg"),
    ),
];

/// Turns while it is shown, also where the Mac is set to reduce motion. GPUI's
/// animations stand still there, but the system's own progress marks do not:
/// one that stands still looks stuck.
#[derive(IntoElement)]
struct Turning(Svg);

impl RenderOnce for Turning {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        const ROUND: Millis = 900;
        window.request_animation_frame();
        let turn = (now() % ROUND) as f32 / ROUND as f32;
        self.0
            .with_transformation(Transformation::rotate(percentage(turn)))
    }
}

/// How a sync with GitHub stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncLook {
    /// Not done yet, or it failed.
    Behind,
    Working,
    Done,
}

pub fn sync_icon(look: SyncLook) -> AnyElement {
    const SIZE: f32 = 18.;
    let part = |file: usize, color: Color| {
        let part = svg().path(FILES[file].0).size(px(SIZE)).flex_none();
        part.text_color(color)
    };
    match look {
        SyncLook::Behind => part(3, TEXT_SUB).into_any_element(),
        SyncLook::Working => Turning(part(2, ACCENT)).into_any_element(),
        SyncLook::Done => div()
            .relative()
            .flex_none()
            .size(px(SIZE))
            .child(part(4, TEXT_SUB))
            .child(part(5, GREEN).absolute().inset_0())
            .into_any_element(),
    }
}

/// An agent's logo, in the color its maker gives it on a dark ground.
pub fn agent_logo(agent: AgentKind, size: f32) -> Svg {
    let (logo, color) = match agent {
        AgentKind::Claude => (FILES[0].0, Color(0xd97757)),
        AgentKind::Codex => (FILES[1].0, Color(0xffffff)),
    };
    svg()
        .path(logo)
        .size(px(size))
        .flex_none()
        .text_color(color)
}

/// The app's own icons, and those of the component library.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some((_, file)) = FILES.iter().find(|(name, _)| *name == path) {
            return Ok(Some(Cow::Borrowed(*file)));
        }
        let Some(glyph) = Glyph::ALL.iter().find(|glyph| glyph.asset() == path) else {
            return gpui_kit::assets::Assets.load(path);
        };
        let (size, stroke, lines) = glyph.drawing();
        let fill = if size == 10 { "white" } else { "none" };
        let drawing = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{size}\" height=\"{size}\" viewBox=\"0 0 {size} {size}\" \
             fill=\"{fill}\" stroke=\"white\" stroke-width=\"{stroke}\" stroke-linecap=\"round\" stroke-linejoin=\"round\">\
             <path d=\"{lines}\"/></svg>"
        );
        Ok(Some(Cow::Owned(drawing.into_bytes())))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        gpui_kit::assets::Assets.list(path)
    }
}
