//! Issues of every repository, one of them open beside the list, and handing
//! them to a channel.

use super::github::arrange::Key;
use super::github::list::*;
use super::github::*;
use crate::state::*;
use crate::ui::glyph::*;
use crate::ui::parts::*;
use crate::ui::theme::*;
use gpui_kit::component::Disableable as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use saihai_core::model::*;

const PANE: f32 = 420.;
/// Below this an open issue covers the list.
const BESIDE: f32 = 900.;

pub struct Issues {
    list: Entity<ItemList>,
    open: Option<Key>,
    /// The channel to send to, when a repository has several.
    channel: Option<String>,
    /// Takes the keys while the issue covers the list.
    pane: FocusHandle,
}

/// Where the selected issues can go.
#[derive(Debug, PartialEq)]
enum Destination<'a> {
    Channels(Vec<&'a Channel>),
    /// They are in this many repositories.
    Mixed(usize),
}

fn destination<'a>(channels: &'a [Channel], chosen: &[Key]) -> Destination<'a> {
    let mut repos: Vec<&str> = chosen.iter().map(|(repo, _)| repo.as_str()).collect();
    repos.sort_unstable();
    repos.dedup();
    match repos.as_slice() {
        [repo] => Destination::Channels(
            channels
                .iter()
                .filter(|c| c.repo_slug.as_deref() == Some(repo))
                .collect(),
        ),
        _ => Destination::Mixed(repos.len()),
    }
}

impl Issues {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let list = cx.new(|cx| ItemList::new(ItemKind::Issue, window, cx));
        cx.subscribe_in(&list, window, |this, _, event, window, cx| {
            match event {
                ListEvent::Open(key) => {
                    this.open = Some(key.clone());
                    if room(window, cx) < BESIDE {
                        this.pane.focus(window, cx);
                    }
                }
                ListEvent::Leave => this.open = None,
                ListEvent::Chosen => this.channel = None,
            }
            cx.notify();
        })
        .detach();
        cx.observe(&State::entity(cx), |_, _, cx| cx.notify())
            .detach();
        Self {
            list,
            open: None,
            channel: None,
            pane: cx.focus_handle(),
        }
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open = None;
        self.list.read(cx).focus.clone().focus(window, cx);
        cx.notify();
    }

    fn send(channel: &str, issues: &[Key], cx: &mut App) {
        let now = State::get(cx).now.clone();
        let refs = issues
            .iter()
            .filter_map(|(repo, number)| Some(now.item(repo, *number)?.snapshot()))
            .collect();
        State::hand_over(channel, refs, cx);
    }

    // ---- The bar for what is selected ----

    fn selection(&self, cx: &mut Context<Self>) -> Option<Div> {
        let chosen = self.list.read(cx).chosen();
        if chosen.is_empty() {
            return None;
        }
        let hidden = self.list.read(cx).hidden();
        let mut summary = format!("{} selected", chosen.len());
        if hidden > 0 {
            summary.push_str(&format!(", {hidden} not shown"));
        }
        let now = State::get(cx).now.clone();
        let note = |text: String| {
            div()
                .min_w_0()
                .text_color(TEXT_SUB)
                .child(text)
                .into_any_element()
        };
        let (place, channel): (Vec<AnyElement>, Option<String>) =
            match destination(&now.channels, &chosen) {
                Destination::Mixed(count) => (
                    vec![note(format!(
                        "They are in {count} repositories. Select issues of one to send them."
                    ))],
                    None,
                ),
                Destination::Channels(channels) => match channels.as_slice() {
                    [] => (
                        vec![note("Their repository has no channel any more.".into())],
                        None,
                    ),
                    [only] => (
                        vec![note(format!("Channel {}", only.name))],
                        Some(only.id.clone()),
                    ),
                    several => {
                        let known = |id: &String| several.iter().any(|channel| channel.id == *id);
                        let to = self
                            .channel
                            .clone()
                            .filter(known)
                            .unwrap_or_else(|| several[0].id.clone());
                        let choices = several.iter().map(|channel| {
                            let id = channel.id.clone();
                            round_tab(
                                SharedString::from(format!("to-{id}")),
                                channel.name.clone(),
                                id == to,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.channel = Some(id.clone());
                                cx.notify();
                            }))
                            .into_any_element()
                        });
                        (
                            std::iter::once(note("Channel".into()))
                                .chain(choices)
                                .collect(),
                            Some(to),
                        )
                    }
                },
            };
        let send = primary("send-to-channel", "Send to channel").disabled(channel.is_none());
        let send = send.when_some(channel, |button, channel| {
            button.on_click(cx.listener(move |this, _, _, cx| {
                this.list.update(cx, |list, cx| list.clear(cx));
                Self::send(&channel, &chosen, cx);
            }))
        });
        Some(
            div()
                .flex_none()
                .flex()
                .justify_center()
                .px(px(16.))
                .pt(px(8.))
                .pb(px(20.))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(10.))
                        .py(px(8.))
                        .pl(px(18.))
                        .pr(px(8.))
                        .rounded(px(12.))
                        .border_1()
                        .border_color(LINE_STRONG)
                        .bg(HOVER)
                        .child(
                            div()
                                .mr(px(10.))
                                .font_weight(FontWeight::MEDIUM)
                                .child(summary),
                        )
                        .children(place)
                        .child(send)
                        .child(ghost("clear-selection", "Clear").on_click(cx.listener(
                            |this, _, _, cx| this.list.update(cx, |list, cx| list.clear(cx)),
                        ))),
                ),
        )
    }

    // ---- One issue ----

    fn issue(&self, (repo, number): &Key, beside: bool, cx: &mut Context<Self>) -> Div {
        let now = State::get(cx).now.clone();
        let short = repo.rsplit('/').next().unwrap_or(repo);
        let close = if beside {
            icon_button("close-issue", Glyph::Close, "Close")
        } else {
            icon_button("close-issue", Glyph::Back, "Back to issues")
        };
        let close = close.on_click(cx.listener(|this, _, window, cx| this.close(window, cx)));
        let url = github_url(repo, *number, ItemKind::Issue);
        let open = icon_button("open-issue-on-github", Glyph::External, "Open on GitHub")
            .on_click(move |_, _, cx| cx.open_url(&url));
        let name = div()
            .flex_1()
            .min_w_0()
            .truncate()
            .text_color(TEXT_SUB)
            .child(format!("{short} #{number}"));
        let bar = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .h(px(48.))
            .pr(px(10.));
        let bar = match beside {
            true => bar.pl(px(22.)).child(name).child(open).child(close),
            false => bar.pl(px(12.)).child(close).child(name).child(open),
        };
        let pane = div()
            .track_focus(&self.pane)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.close(window, cx);
                    cx.stop_propagation();
                }
            }))
            .h_full()
            .min_h_0()
            .flex()
            .flex_col()
            .child(bar);
        let Some(item) = now.item(repo, *number) else {
            return pane.child(empty(
                "Not here any more",
                "This issue is not in the saved copy of GitHub.",
            ));
        };
        let task = now.task_for(repo, *number);
        let look = look(&now, item, task);
        let viewer = now.viewer.as_deref();
        let who = Who::person(&item.author, viewer);
        let assignees: Vec<String> = item
            .assignees
            .iter()
            .map(|a| Who::person(a, viewer).name)
            .collect();
        let facts = div()
            .flex()
            .flex_col()
            .gap(px(9.))
            .child(detail(
                "Status",
                div().text_color(look.color).child(look.label),
            ))
            .child(detail(
                "Assignee",
                div().truncate().child(if assignees.is_empty() {
                    "Nobody".into()
                } else {
                    assignees.join(", ")
                }),
            ))
            .children(task.map(|task| detail("Thread", thread_link("issue-thread", &now, task))))
            .children(task.and_then(|task| task.pr_number).map(|pull| {
                let to = Route::Pull {
                    repo: repo.clone(),
                    number: pull,
                };
                let link = row("issue-pull", false)
                    .role(Role::Link)
                    .aria_label(format!("Open pull request #{pull}"))
                    .text_color(ACCENT)
                    .child(format!("#{pull}"))
                    .on_click(move |_, _, cx| State::go(to.clone(), cx));
                detail("Pull request", link)
            }))
            .child(detail(
                "Edited",
                div().child(format!("{} ago", ago(item.updated_at))),
            ));
        let send = self.send_one(&now, item, cx);
        pane.child(
            div()
                .id(SharedString::from(format!("issue-{repo}-{number}")))
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px(px(22.))
                .pb(px(24.))
                .flex()
                .flex_col()
                .gap(px(16.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(
                            div()
                                .text_size(px(18.))
                                .line_height(relative(1.4))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(item.title.clone()),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .text_color(TEXT_SUB)
                                .child(who.avatar(20., cx))
                                .child(div().min_w_0().truncate().child(format!(
                                    "{} opened this {} ago",
                                    who.name,
                                    ago(item.created_at)
                                ))),
                        ),
                )
                .when(!item.labels.is_empty(), |page| {
                    page.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(5.))
                            .children(item.labels.iter().map(pill)),
                    )
                })
                .child(facts)
                .children(send)
                .child(div().h(px(1.)).flex_none().bg(LINE))
                .child(match item.body.trim() {
                    "" => div()
                        .text_color(TEXT_MUTED)
                        .child("No description.")
                        .into_any_element(),
                    body => div()
                        .line_height(relative(1.7))
                        .child(markdown(
                            SharedString::from(format!("body-{repo}-{number}")),
                            body.to_string(),
                        ))
                        .into_any_element(),
                }),
        )
    }

    fn send_one(&self, now: &Snapshot, item: &GithubItem, _: &mut Context<Self>) -> Option<Div> {
        let channels = now
            .channels
            .iter()
            .filter(|c| c.repo_slug.as_ref() == Some(&item.repo));
        let buttons: Vec<_> = channels
            .map(|channel| {
                let (id, key) = (channel.id.clone(), (item.repo.clone(), item.number));
                secondary(
                    SharedString::from(format!("send-{id}")),
                    format!("Send to {}", channel.name),
                )
                .on_click(move |_, _, cx| Self::send(&id, std::slice::from_ref(&key), cx))
            })
            .collect();
        (!buttons.is_empty()).then(|| div().flex().flex_wrap().gap(px(8.)).children(buttons))
    }
}

/// A named value, kept to one line.
fn detail(label: &'static str, value: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(14.))
        .child(
            div()
                .flex_none()
                .w(px(92.))
                .text_color(TEXT_MUTED)
                .child(label),
        )
        .child(div().flex_1().min_w_0().flex().child(value))
}

impl Render for Issues {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(wanted) = take_wanted_issue(cx) {
            self.list
                .update(cx, |list, cx| list.point_at(wanted.clone(), cx));
            self.open = Some(wanted);
        }
        let beside = room(window, cx) >= BESIDE;
        let covered = self.open.is_some() && !beside;
        self.list.update(cx, |list, cx| {
            list.beside = if self.open.is_some() && beside {
                PANE
            } else {
                0.
            };
            // The bar below counts what the filters hide.
            list.refresh(cx);
        });
        let new = ghost("new-issue", "New issue")
            .icon(Glyph::Plus.kit().text_color(TEXT_SUB))
            .text_color(TEXT_SUB)
            .on_click(|_, _, cx| {
                let channel = match State::get(cx).now.channels.as_slice() {
                    [only] => Some(only.id.clone()),
                    _ => None,
                };
                State::show(Some(Overlay::NewIssue { channel }), cx);
            });
        let selection = self.selection(cx);
        let open = self.open.clone().map(|key| self.issue(&key, beside, cx));
        panel()
            .flex_col()
            .child(list_header("Issues", [new], cx))
            .children(sync_strip(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .when(!covered, |body| {
                        body.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .flex()
                                .flex_col()
                                .child(div().flex_1().min_h_0().flex().child(self.list.clone()))
                                .children(selection),
                        )
                    })
                    .children(open.map(|open| match beside {
                        true => open.flex_none().w(px(PANE)).border_l_1().border_color(LINE),
                        false => open.flex_1().min_w_0(),
                    })),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // Not the attribute of the same name from GPUI.
    use std::prelude::v1::test;

    fn channel(id: &str, repo: &str) -> Channel {
        Channel {
            id: id.into(),
            name: id.into(),
            repo_path: "/".into(),
            repo_slug: Some(repo.into()),
            base_branch: "main".into(),
            main_agent: AgentKind::Claude,
            task_agent: AgentKind::Claude,
            main_model: None,
            main_effort: None,
            task_model: None,
            max_agents: 1,
            plan_approval: PlanApproval::Never,
            permissions: Permissions::Auto,
            auto_pr: true,
            created_at: 0,
        }
    }

    #[test]
    fn issues_go_only_to_channels_of_their_repository() {
        let channels = [
            channel("a", "me/app"),
            channel("b", "me/web"),
            channel("c", "me/app"),
        ];
        let to = |chosen: &[(&str, u64)]| {
            let chosen: Vec<Key> = chosen
                .iter()
                .map(|(repo, n)| (repo.to_string(), *n))
                .collect();
            match destination(&channels, &chosen) {
                Destination::Channels(channels) => channels.iter().map(|c| c.id.clone()).collect(),
                Destination::Mixed(count) => vec![count.to_string()],
            }
        };
        assert_eq!(to(&[("me/web", 1), ("me/web", 2)]), ["b"]);
        assert_eq!(to(&[("me/app", 1)]), ["a", "c"]);
        assert_eq!(to(&[("me/app", 1), ("me/web", 2)]), ["2"]);
        assert!(to(&[("me/gone", 1)]).is_empty());
    }
}
