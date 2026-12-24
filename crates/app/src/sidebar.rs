//! Where to go: what needs the person, the channels with their tasks, and
//! GitHub.

use crate::state::*;
use crate::ui::glyph::*;
use crate::ui::parts::*;
use crate::ui::theme::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use saihai_core::model::{Task, *};

/// Tasks shown under a channel before older ones are left out.
const THREADS: usize = 8;

pub struct Sidebar {
    channels_open: bool,
    workspace_open: bool,
    _tick: gpui_kit::Task<()>,
}

impl Sidebar {
    pub fn new(cx: &mut Context<Self>) -> Self {
        cx.observe(&State::entity(cx), |_, _, cx| cx.notify())
            .detach();
        Self {
            channels_open: true,
            workspace_open: true,
            // Keeps "12s ago" true.
            _tick: cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(5))
                        .await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            }),
        }
    }

    fn link(
        id: impl Into<ElementId>,
        glyph: Glyph,
        text: &str,
        count: usize,
        to: Route,
        here: &Route,
    ) -> Stateful<Div> {
        let selected = &to == here;
        row(id, selected)
            .aria_label(text.to_string())
            .gap(px(10.))
            .h(px(32.))
            .px(px(8.))
            .font_weight(FontWeight::MEDIUM)
            .child(glyph.draw(if selected { TEXT } else { TEXT_SUB }))
            .child(div().flex_1().min_w_0().truncate().child(text.to_string()))
            .when(count > 0, |row| {
                row.child(
                    div()
                        .text_color(TEXT_SUB)
                        .font_weight(FontWeight::NORMAL)
                        .child(count.to_string()),
                )
            })
            .on_click(move |_, _, cx| State::go(to.clone(), cx))
    }

    fn heading(id: &'static str, text: &'static str, open: bool) -> Stateful<Div> {
        row(id, false)
            .aria_label(text)
            .aria_expanded(open)
            .flex_1()
            .gap(px(6.))
            .h(px(28.))
            .px(px(8.))
            .text_size(px(12.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(TEXT_MUTED)
            .child(text)
            .child(
                (if open {
                    Glyph::ArrowDown
                } else {
                    Glyph::ArrowRight
                })
                .draw(TEXT_MUTED),
            )
    }

    /// The tasks worth a line: what is under way, then what ended last.
    fn threads<'a>(now: &'a Snapshot, channel: &Channel) -> Vec<&'a Task> {
        let mut tasks: Vec<&Task> = now
            .tasks
            .iter()
            .rev()
            .filter(|task| task.channel_id == channel.id && task.session_id.is_some())
            .collect();
        tasks.sort_by_key(|task| match task.status {
            TaskStatus::Waiting => 0,
            TaskStatus::Running | TaskStatus::Pending => 1,
            TaskStatus::Review => 2,
            TaskStatus::Done | TaskStatus::Failed => 3,
        });
        tasks.truncate(THREADS);
        tasks
    }
}

impl Render for Sidebar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = State::get(cx);
        let now = state.now.clone();
        let here = match &state.route {
            Route::Pull { .. } => Route::Pulls,
            route => route.clone(),
        };
        let unread = now.reports.iter().filter(|report| !report.read).count();
        let needed = now.attention.len() + unread;
        let working = now
            .tasks
            .iter()
            .filter(|t| t.is_active() && t.session_id.is_some())
            .count();

        let synced = now.sync.values().filter_map(|sync| sync.synced_at).max();
        let failed = now.sync.values().any(|sync| sync.error.is_some());
        let (sync_text, sync_color) = match synced {
            _ if now.tools.checked && !now.tools.github => ("Not signed in".to_string(), ORANGE),
            Some(at) if failed => (format!("Offline, {} ago", ago(at)), ORANGE),
            Some(at) => (format!("{} ago", ago(at)), TEXT_SUB),
            None => ("Not yet".to_string(), TEXT_SUB),
        };

        let mut channels = Vec::new();
        for channel in &now.channels {
            let route = Route::Channel(channel.id.clone());
            channels.push(
                Self::link(
                    SharedString::from(format!("channel-{}", channel.id)),
                    Glyph::Channel,
                    &channel.name,
                    0,
                    route,
                    &here,
                )
                .into_any_element(),
            );
            let threads = Self::threads(&now, channel);
            if threads.is_empty() {
                continue;
            }
            let rows = threads.into_iter().map(|task| {
                let look = task_look(&now, task);
                let to = Route::Thread(task.id.clone());
                row(
                    SharedString::from(format!("thread-{}", task.id)),
                    to == here,
                )
                .aria_label(format!("{}, {}", task.title, look.label))
                .gap(px(8.))
                .h(px(30.))
                .px(px(8.))
                .child(look.glyph.draw(look.color))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(task.title.clone()),
                )
                .on_click(move |_, _, cx| State::go(to.clone(), cx))
            });
            channels.push(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .ml(px(15.))
                    .pl(px(8.))
                    .border_l_1()
                    .border_color(LINE)
                    .children(rows)
                    .into_any_element(),
            );
        }

        let group = || div().flex().flex_col().gap(px(2.));
        div()
            .id("sidebar")
            .size_full()
            .flex()
            .flex_col()
            .gap(px(18.))
            .pt(px(14.))
            .pb(px(12.))
            .pl(px(12.))
            .pr(px(8.))
            .text_color(TEXT_SUB)
            .line_height(relative(1.4))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(4.))
                    // Room for the window's own buttons.
                    .pl(px(68.))
                    .child(title("Personal").flex_1().min_w_0().text_color(TEXT))
                    .child(
                        icon_button("palette", Glyph::Search, "Command palette ⌘K")
                            .on_click(|_, _, cx| State::show(Some(Overlay::Palette), cx)),
                    )
                    .child(
                        icon_button("close-sidebar", Glyph::Sidebar, "Close sidebar ⌘B")
                            .on_click(|_, _, cx| State::toggle_sidebar(cx)),
                    ),
            )
            .child(
                div()
                    .id("sidebar-links")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(18.))
                    .child(
                        group()
                            .child(Self::link(
                                "inbox",
                                Glyph::Inbox,
                                "Inbox",
                                needed,
                                Route::Inbox,
                                &here,
                            ))
                            .child(Self::link(
                                "reviews",
                                Glyph::Reviews,
                                "Reviews",
                                now.reviews.len(),
                                Route::Reviews,
                                &here,
                            ))
                            .child(Self::link(
                                "agents",
                                Glyph::Agents,
                                "Agents",
                                working,
                                Route::Agents,
                                &here,
                            )),
                    )
                    .child(
                        group()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .child(
                                        Self::heading("channels", "Channel", self.channels_open)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.channels_open = !this.channels_open;
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        icon_button("add-channel", Glyph::Plus, "Add channel")
                                            .size(px(28.))
                                            .on_click(|_, _, cx| {
                                                State::show(Some(Overlay::AddChannel), cx)
                                            }),
                                    ),
                            )
                            .when(self.channels_open, |group| group.children(channels)),
                    )
                    .child(
                        group()
                            .child(
                                div().flex().child(
                                    Self::heading("workspace", "Workspace", self.workspace_open)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.workspace_open = !this.workspace_open;
                                            cx.notify();
                                        })),
                                ),
                            )
                            .when(self.workspace_open, |group| {
                                group
                                    .child(Self::link(
                                        "issues",
                                        Glyph::Issue,
                                        "Issue",
                                        0,
                                        Route::Issues,
                                        &here,
                                    ))
                                    .child(Self::link(
                                        "pulls",
                                        Glyph::Pull,
                                        "Pull Request",
                                        0,
                                        Route::Pulls,
                                        &here,
                                    ))
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .flex_col()
                    .gap(px(6.))
                    .px(px(8.))
                    .text_size(px(12.))
                    .text_color(TEXT_MUTED)
                    .child(fact("Agents running", now.running().to_string()).text_color(TEXT_SUB))
                    .when(
                        now.channels
                            .iter()
                            .any(|channel| channel.repo_slug.is_some()),
                        |facts| {
                            facts.child(fact(
                                "GitHub synced",
                                div().text_color(sync_color).child(sync_text),
                            ))
                        },
                    ),
            )
    }
}
