//! One module per screen.

mod agents;
mod channel;
mod composer;
pub mod github;
mod inbox;
mod issues;
mod pull;
mod pulls;
mod reviews;
mod thread;

pub use reviews::requests as review_requests;

use crate::state::Route;
use gpui_kit::*;

pub fn build(route: &Route, window: &mut Window, cx: &mut App) -> AnyView {
    match route.clone() {
        Route::Inbox => cx.new(|cx| inbox::Inbox::new(window, cx)).into(),
        Route::Reviews => cx.new(|cx| reviews::Reviews::new(window, cx)).into(),
        Route::Agents => cx.new(|cx| agents::Agents::new(window, cx)).into(),
        Route::Channel(id) => cx
            .new(|cx| channel::ChannelScreen::new(id, window, cx))
            .into(),
        Route::Thread(id) => cx.new(|cx| thread::Thread::new(id, window, cx)).into(),
        Route::Issues => cx.new(|cx| issues::Issues::new(window, cx)).into(),
        Route::Pulls => cx.new(|cx| pulls::Pulls::new(window, cx)).into(),
        Route::Pull { repo, number } => cx
            .new(|cx| pull::PullScreen::new(repo, number, window, cx))
            .into(),
    }
}
