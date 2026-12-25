//! What is drawn over the screens.

mod add_channel;
mod form;
mod issue;
mod palette;
mod picture;
mod settings;

use crate::state::{Overlay, State};
use gpui_kit::*;

pub fn build(overlay: &Overlay, window: &mut Window, cx: &mut App) -> AnyView {
    match overlay.clone() {
        Overlay::Palette => cx.new(|cx| palette::Palette::new(window, cx)).into(),
        Overlay::AddChannel => add_channel::AddChannel::open(window, cx).into(),
        Overlay::NewIssue { channel } => issue::NewIssue::open(channel, window, cx).into(),
        Overlay::Picture(picture) => cx
            .new(|cx| picture::Preview::new(picture, window, cx))
            .into(),
        Overlay::ChannelSettings { channel } => match State::get(cx).now.channel(&channel).cloned()
        {
            Some(channel) => cx
                .new(|cx| settings::ChannelSettings::new(channel, window, cx))
                .into(),
            None => {
                cx.defer(|cx| State::show(None, cx));
                cx.new(|_| EmptyView).into()
            }
        },
    }
}
