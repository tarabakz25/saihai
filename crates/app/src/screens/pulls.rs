//! Pull requests of every repository.

use super::github::list::*;
use crate::state::*;
use crate::ui::parts::*;
use gpui_kit::*;
use saihai_core::model::ItemKind;

pub struct Pulls {
    list: Entity<ItemList>,
}

impl Pulls {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let list = cx.new(|cx| ItemList::new(ItemKind::PullRequest, window, cx));
        cx.subscribe(&list, |_, _, event, cx| {
            if let ListEvent::Open((repo, number)) = event {
                State::go(
                    Route::Pull {
                        repo: repo.clone(),
                        number: *number,
                    },
                    cx,
                );
            }
        })
        .detach();
        cx.observe(&State::entity(cx), |_, _, cx| cx.notify())
            .detach();
        Self { list }
    }
}

impl Render for Pulls {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        panel()
            .flex_col()
            .child(list_header("Pull Requests", [], cx))
            .children(sync_strip(cx))
            .child(div().flex_1().min_h_0().flex().child(self.list.clone()))
    }
}
