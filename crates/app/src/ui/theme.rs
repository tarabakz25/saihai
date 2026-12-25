//! Colors and type, as drawn in the design.

use gpui_kit::component::Theme;
use gpui_kit::component::theme::ThemeMode;
use gpui_kit::*;

/// A color of the design, usable wherever GPUI takes one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color(pub u32);

impl From<Color> for Hsla {
    fn from(color: Color) -> Self {
        rgb(color.0).into()
    }
}

impl From<Color> for Fill {
    fn from(color: Color) -> Self {
        Hsla::from(color).into()
    }
}

impl Color {
    pub fn alpha(self, alpha: f32) -> Hsla {
        Hsla::from(self).opacity(alpha)
    }
}

/// Behind everything: the window and the sidebar.
pub const BACKDROP: Color = Color(0x060609);
/// The large rounded panel a screen is drawn on.
pub const PANEL: Color = Color(0x0d0d12);
pub const CARD: Color = Color(0x121219);
/// Inputs, buttons and cards that ask for something.
pub const RAISED: Color = Color(0x15151d);
pub const HOVER: Color = Color(0x191922);
pub const SELECTED: Color = Color(0x21212c);
pub const CODE: Color = Color(0x08080c);

pub const LINE: Color = Color(0x21212c);
pub const LINE_CARD: Color = Color(0x2c2c3a);
pub const LINE_STRONG: Color = Color(0x45475a);

pub const TEXT: Color = Color(0xcdd6f4);
pub const TEXT_SOFT: Color = Color(0xbac2de);
pub const TEXT_SUB: Color = Color(0xa6adc8);
pub const TEXT_MUTED: Color = Color(0x8f95b2);
pub const TEXT_DIM: Color = Color(0x6c7086);

pub const ACCENT: Color = Color(0xb4befe);
pub const ON_ACCENT: Color = Color(0x11111b);
pub const ORANGE: Color = Color(0xfab387);
pub const GREEN: Color = Color(0xa6e3a1);
pub const RED: Color = Color(0xf38ba8);
pub const BLUE: Color = Color(0x89b4fa);
/// The button that sends a message, under a white arrow.
pub const SEND: Color = Color(0x2f7de1);
pub const MAUVE: Color = Color(0xcba6f7);

pub const FONT: &str = "Inter";
pub const MONO: &str = "JetBrains Mono";

pub fn install(cx: &mut App) {
    let fonts = [
        &include_bytes!("../../assets/fonts/Inter-Regular.ttf")[..],
        include_bytes!("../../assets/fonts/Inter-Medium.ttf"),
        include_bytes!("../../assets/fonts/Inter-SemiBold.ttf"),
        include_bytes!("../../assets/fonts/JetBrainsMono-Regular.ttf"),
    ];
    if let Err(error) = cx.text_system().add_fonts(fonts.map(Into::into).to_vec()) {
        tracing::warn!(%error, "could not load the app's fonts");
    }
    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |theme| {
        theme.font_family = FONT.into();
        theme.mono_font_family = MONO.into();
        theme.font_size = px(13.);
        theme.mono_font_size = px(12.);
        theme.radius = px(7.);
        theme.radius_lg = px(10.);
        theme.shadow = false;
        // The other corners hold buttons and the box to write in.
        theme.notification.placement = Anchor::TopCenter;
        let c = &mut theme.colors;
        c.background = PANEL.into();
        c.foreground = TEXT.into();
        c.border = LINE_CARD.into();
        c.input = LINE_STRONG.into();
        c.ring = ACCENT.into();
        c.caret = ACCENT.into();
        c.selection = ACCENT.alpha(0.28);
        c.link = ACCENT.into();
        c.link_hover = TEXT.into();
        c.link_active = TEXT.into();
        c.muted = CARD.into();
        c.muted_foreground = TEXT_MUTED.into();
        c.accent = HOVER.into();
        c.accent_foreground = TEXT.into();
        c.popover = RAISED.into();
        c.popover_foreground = TEXT.into();
        c.primary = ACCENT.into();
        c.primary_foreground = ON_ACCENT.into();
        c.primary_hover = Color(0xc6cdfe).into();
        c.primary_active = Color(0xa3aef5).into();
        c.button_primary = ACCENT.into();
        c.button_primary_foreground = ON_ACCENT.into();
        c.button_primary_hover = Color(0xc6cdfe).into();
        c.button_primary_active = Color(0xa3aef5).into();
        c.secondary = RAISED.into();
        c.secondary_foreground = TEXT.into();
        c.secondary_hover = HOVER.into();
        c.secondary_active = SELECTED.into();
        c.button = RAISED.into();
        c.button_foreground = TEXT.into();
        c.button_hover = HOVER.into();
        c.button_active = SELECTED.into();
        c.button_secondary = RAISED.into();
        c.button_secondary_foreground = TEXT.into();
        c.button_secondary_hover = HOVER.into();
        c.button_secondary_active = SELECTED.into();
        c.danger = RED.into();
        c.danger_foreground = ON_ACCENT.into();
        c.success = GREEN.into();
        c.warning = ORANGE.into();
        c.info = BLUE.into();
        c.list = PANEL.into();
        c.list_hover = HOVER.into();
        c.list_active = SELECTED.into();
        c.table_head = CARD.into();
        c.table_head_foreground = TEXT_SUB.into();
        c.table_hover = HOVER.into();
        c.scrollbar = transparent_black();
        c.scrollbar_thumb = LINE_CARD.into();
        c.scrollbar_thumb_hover = LINE_STRONG.into();
        c.switch = LINE_STRONG.into();
        c.overlay = BACKDROP.alpha(0.62);
    });
}
