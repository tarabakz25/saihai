//! What the inbox shows before there is a channel.

use super::Inbox;
use crate::state::*;
use crate::ui::glyph::Glyph;
use crate::ui::parts::*;
use crate::ui::theme::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use saihai_core::model::Tools;

/// The busy key of looking for the tools again.
const CHECK: &str = "tools";

#[derive(Debug, PartialEq)]
struct Need {
    name: &'static str,
    /// What was found, or `None` when it is missing.
    found: Option<String>,
    /// How to get it.
    remedy: &'static str,
}

fn needs(tools: &Tools) -> [Need; 4] {
    let agents: Vec<&str> = [&tools.claude, &tools.codex]
        .into_iter()
        .flatten()
        .map(String::as_str)
        .collect();
    [
        Need {
            name: "Git",
            found: tools.git.then(|| "Installed".into()),
            remedy: "Install it with `xcode-select --install`.",
        },
        Need {
            name: "Node.js",
            found: tools.node.clone(),
            remedy: "Install it from nodejs.org. It connects Saihai to the agents.",
        },
        Need {
            name: "Claude Code or Codex",
            found: (!agents.is_empty()).then(|| agents.join(", ")),
            remedy: "Install at least one of them and sign in to it in a terminal.",
        },
        Need {
            name: "GitHub sign-in",
            found: tools.github.then(|| "Signed in".into()),
            remedy: "Run `gh auth login` in a terminal. Without it, work stays on this computer.",
        },
    ]
}

impl Inbox {
    pub(super) fn welcome(&self, tools: &Tools, cx: &mut Context<Self>) -> AnyElement {
        let checking = self.busy.contains(CHECK);
        let rows = needs(tools).into_iter().enumerate().map(|(index, need)| {
            let (glyph, color) = match &need.found {
                Some(_) => (Glyph::Done, GREEN),
                None if !tools.checked => (Glyph::Queued, TEXT_MUTED),
                None => (Glyph::Waiting, ORANGE),
            };
            let detail = match need.found {
                Some(found) => found,
                None if !tools.checked => "Not checked yet".into(),
                None => need.remedy.into(),
            };
            div()
                .flex()
                .gap(px(12.))
                .px(px(16.))
                .py(px(12.))
                .when(index > 0, |row| row.border_t_1().border_color(LINE))
                .child(div().pt(px(3.)).child(glyph.draw(color)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().font_weight(FontWeight::MEDIUM).child(need.name))
                        .child(
                            markdown(("need", index), detail)
                                .text_size(px(12.))
                                .text_color(TEXT_MUTED),
                        ),
                )
        });
        let page = div()
            .w_full()
            .max_w(px(560.))
            .flex()
            .flex_col()
            .gap(px(22.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(super::heading("Welcome to Saihai"))
                    .child(super::lead(
                        "Add a repository as a channel and tell its agent what you want. It plans the work, \
                         runs coding agents, and asks you here when it needs a decision.",
                    )),
            )
            .child(
                div().border_1().border_color(LINE).rounded(px(8.)).flex().flex_col().children(rows),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(
                        primary("add-first-channel", "Add channel")
                            .h(px(34.))
                            .on_click(|_, _, cx| State::show(Some(Overlay::AddChannel), cx)),
                    )
                    .child(
                        while_busy(secondary("check-tools", "Check again"), checking)
                            .h(px(34.))
                            .on_click(cx.listener(|this, _, window, cx| this.check_tools(window, cx))),
                    ),
            );
        div()
            .id("welcome")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .items_center()
            .px(px(28.))
            .py(px(64.))
            .child(page.flex_none())
            .into_any_element()
    }

    fn check_tools(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let engine = State::get(cx).engine.clone();
        let work = async move {
            engine.check_tools().await;
            // This also looks for a GitHub sign-in made since the last time.
            engine.sync_now();
            Ok(())
        };
        self.work(
            CHECK.into(),
            work,
            |this, _| this.finished(CHECK),
            window,
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // `gpui_kit::*` brings a `test` of its own.
    use core::prelude::v1::test;

    fn missing(tools: &Tools) -> Vec<&'static str> {
        needs(tools)
            .into_iter()
            .filter(|n| n.found.is_none())
            .map(|n| n.name)
            .collect()
    }

    #[test]
    fn one_agent_is_enough() {
        let mut tools = Tools {
            checked: true,
            git: true,
            ..Default::default()
        };
        assert_eq!(
            missing(&tools),
            ["Node.js", "Claude Code or Codex", "GitHub sign-in"]
        );
        tools.codex = Some("codex 1.0".into());
        assert_eq!(missing(&tools), ["Node.js", "GitHub sign-in"]);
    }
}
