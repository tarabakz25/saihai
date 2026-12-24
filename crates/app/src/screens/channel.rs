//! The conversation with a channel's main agent: instructions, plans and
//! reports. What the coding agents do in detail stays on their own screens.

use super::composer::Composer;
use crate::state::*;
use crate::ui::glyph::*;
use crate::ui::log::{Log, Source};
use crate::ui::parts::*;
use crate::ui::theme::*;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use saihai_core::model::{Task, *};

const COLUMN: f32 = 780.;

pub struct ChannelScreen {
    id: String,
    log: Entity<Log>,
    composer: Entity<Composer>,
    /// What the list shows, in step with `list`.
    entries: Vec<Entry>,
    list: ListState,
    /// The report draft being turned into an issue.
    filing: Option<(String, usize)>,
}

/// Whether an entry belongs in the conversation. Tool use and the app's own
/// prompts to the agent do not.
fn is_shown(event: &Event) -> bool {
    !matches!(event, Event::Tool(_) | Event::Brief { .. })
}

impl ChannelScreen {
    pub fn new(id: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let log = cx.new(|_| Log::new(Source::Channel(id.clone())));
        cx.observe(&log, |this, log, cx| this.follow(log, cx))
            .detach();
        cx.observe(&State::entity(cx), |_, _, cx| cx.notify())
            .detach();
        // One more row than entries: what the agent is writing right now.
        let list = ListState::new(1, ListAlignment::Bottom, px(600.));
        list.set_follow_mode(FollowMode::Tail);
        Self {
            composer: cx.new(|cx| Composer::new(id.clone(), window, cx)),
            id,
            log,
            entries: vec![],
            list,
            filing: None,
        }
    }

    /// Takes over new entries, keeping the measured rows before them.
    fn follow(&mut self, log: Entity<Log>, cx: &mut Context<Self>) {
        let entries: Vec<Entry> = log
            .read(cx)
            .entries
            .iter()
            .filter(|e| is_shown(&e.event))
            .cloned()
            .collect();
        let same = self
            .entries
            .iter()
            .zip(&entries)
            .take_while(|(a, b)| a == b)
            .count();
        self.list
            .splice(same..self.entries.len(), entries.len() - same);
        self.entries = entries;
        cx.notify();
    }

    fn entry(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let content = match self.entries.get(index).cloned() {
            Some(entry) => self.shown(entry, window, cx),
            None => self.now_writing(cx),
        };
        div()
            .w_full()
            .flex()
            .justify_center()
            .child(
                div()
                    .w_full()
                    .max_w(px(COLUMN))
                    .px(px(24.))
                    .pt(px(24.))
                    .child(content),
            )
            .into_any_element()
    }

    fn shown(&mut self, entry: Entry, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let now = State::get(cx).now.clone();
        match entry.event {
            Event::Human { text, refs } => div()
                .flex()
                .justify_end()
                .child(
                    div()
                        .max_w(relative(0.78))
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .px(px(15.))
                        .py(px(11.))
                        .bg(SELECTED)
                        .rounded(px(12.))
                        .text_size(px(14.))
                        .when(!refs.is_empty(), |bubble| {
                            bubble.child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap(px(6.))
                                    .text_size(px(13.))
                                    .children(refs.iter().map(|item| reference(item, cx))),
                            )
                        })
                        .when(!text.is_empty(), |bubble| {
                            bubble.child(markdown(("human", entry.seq as usize), text))
                        }),
                )
                .into_any_element(),
            Event::Agent { text } => words(("agent", entry.seq as usize), text),
            Event::Plan { plan_id } => match now.plans.iter().find(|plan| plan.id == plan_id) {
                Some(plan) => self.plan(plan, &now, window, cx).into_any_element(),
                None => div().into_any_element(),
            },
            Event::Report { report_id } => match now.reports.iter().find(|r| r.id == report_id) {
                Some(report) => self.report(report, &now, cx).into_any_element(),
                None => div().into_any_element(),
            },
            Event::Notice { text } => div()
                .text_size(px(12.))
                .text_color(TEXT_MUTED)
                .child(text)
                .into_any_element(),
            Event::Error { text } => div()
                .flex()
                .items_start()
                .gap(px(10.))
                .px(px(14.))
                .py(px(10.))
                .rounded(px(8.))
                .border_1()
                .border_color(RED.alpha(0.4))
                .child(div().pt(px(3.)).child(Glyph::Failed.draw(RED)))
                .child(div().flex_1().min_w_0().child(text))
                .into_any_element(),
            Event::Tool(_) | Event::Brief { .. } => div().into_any_element(),
        }
    }

    /// The last row: the answer as it is being written.
    fn now_writing(&self, cx: &App) -> AnyElement {
        let live = self.log.read(cx).live(&State::get(cx).now);
        div()
            .pb(px(18.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .when(!live.partial.trim().is_empty(), |row| {
                row.child(words("partial", live.partial.clone()))
            })
            .when(live.busy, |row| {
                row.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .text_size(px(12.))
                        .text_color(TEXT_MUTED)
                        .child(spinner(ACCENT))
                        .child(div().min_w_0().truncate().child(live.activity.clone())),
                )
            })
            .into_any_element()
    }

    fn plan(&self, plan: &Plan, now: &Snapshot, _: &mut Window, _: &mut Context<Self>) -> Div {
        let tasks: Vec<&Task> = now
            .tasks
            .iter()
            .filter(|t| t.plan_id.as_ref() == Some(&plan.id))
            .collect();
        let last = tasks.len().saturating_sub(1);
        let waiting = now.attention.iter().find(
            |item| matches!(&item.body, AttentionBody::Plan { plan_id, .. } if plan_id == &plan.id),
        );
        let status = match (plan.status, plan.decided_at) {
            (PlanStatus::Pending, _) => "Waiting for approval".to_string(),
            (PlanStatus::Approved, Some(at)) if tasks.len() > 1 => format!("Approved {}", when(at)),
            (PlanStatus::Approved, at) => {
                format!("Started {}", when(at.unwrap_or(plan.created_at)))
            }
            (PlanStatus::ChangesRequested, _) => "Changed".to_string(),
        };
        let dropped = plan.status == PlanStatus::ChangesRequested;
        card()
            .when(dropped, |card| card.opacity(0.6))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .px(px(16.))
                    .py(px(11.))
                    .border_b_1()
                    .border_color(LINE)
                    .child(
                        div()
                            .flex_1()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Plan"),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(if waiting.is_some() {
                                ORANGE
                            } else {
                                TEXT_MUTED
                            })
                            .child(status),
                    ),
            )
            .when(!plan.summary.is_empty(), |card| {
                card.child(
                    div()
                        .px(px(16.))
                        .py(px(11.))
                        .border_b_1()
                        .border_color(LINE)
                        .text_color(TEXT_SOFT)
                        .child(plan.summary.clone()),
                )
            })
            .children(tasks.into_iter().enumerate().map(|(index, task)| {
                let look = task_look(now, task);
                let id = task.id.clone();
                row(SharedString::from(format!("plan-task-{id}")), false)
                    .aria_label(format!("{}, {}", task.title, look.label))
                    .rounded_none()
                    .gap(px(12.))
                    .px(px(16.))
                    .py(px(11.))
                    .when(index < last, |row| row.border_b_1().border_color(LINE))
                    .child(look.glyph.draw(look.color))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(task.title.clone()),
                    )
                    .when(!dropped, |row| {
                        row.child(div().flex_none().text_color(look.color).child(look.label))
                    })
                    .child(
                        div()
                            .w(px(104.))
                            .flex_none()
                            .text_color(TEXT_MUTED)
                            .child(agent(task.agent)),
                    )
                    .on_click(move |_, _, cx| State::go(Route::Thread(id.clone()), cx))
            }))
            .when_some(waiting.map(|item| item.id.clone()), |card, id| {
                let open = id.clone();
                card.child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .px(px(16.))
                        .py(px(12.))
                        .border_t_1()
                        .border_color(LINE)
                        .child(
                            secondary(
                                SharedString::from(format!("change-{id}")),
                                "Ask for changes",
                            )
                            .on_click(move |_, _, cx| State::go_to_item(open.clone(), cx)),
                        )
                        .child(
                            primary(
                                SharedString::from(format!("approve-{id}")),
                                "Approve and start",
                            )
                            .on_click(move |_, window, cx| {
                                State::resolve(id.clone(), Resolution::ApprovePlan, window, cx)
                            }),
                        ),
                )
            })
    }

    fn report(&self, report: &Report, now: &Snapshot, cx: &mut Context<Self>) -> Div {
        let tasks: Vec<&Task> = report
            .task_ids
            .iter()
            .filter_map(|id| now.task(id))
            .collect();
        let failed = tasks.iter().any(|task| task.status == TaskStatus::Failed);
        let (glyph, color) = if failed {
            (Glyph::Failed, RED)
        } else {
            (Glyph::Done, GREEN)
        };
        let reviewable = tasks
            .iter()
            .find(|task| now.reviews.contains(&task.id))
            .map(|task| task.id.clone());
        let on_github = now
            .channel(&report.channel_id)
            .is_some_and(|channel| channel.repo_slug.is_some());
        let divided = || div().pt(px(14.)).border_t_1().border_color(LINE);
        card()
            .p(px(16.))
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(icon(glyph, 16., color))
                    .child(title(report.title.clone()).flex_1().min_w_0())
                    .when_some(reviewable, |head, task| {
                        head.child(
                            primary(
                                SharedString::from(format!("review-{}", report.id)),
                                "Review",
                            )
                            .h(px(30.))
                            .on_click(move |_, _, cx| super::reviews::open(task.clone(), cx)),
                        )
                    }),
            )
            .when(!report.body.is_empty(), |card| {
                card.child(div().text_color(TEXT_SOFT).child(markdown(
                    SharedString::from(format!("report-{}", report.id)),
                    report.body.clone(),
                )))
            })
            .children(tasks.iter().map(|task| outcome(task, now)))
            .when(!report.decisions.is_empty(), |card| {
                card.child(
                    divided()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(caption("For you to decide"))
                        .children(report.decisions.iter().enumerate().map(|(index, text)| {
                            markdown(
                                SharedString::from(format!("decide-{}-{index}", report.id)),
                                text.clone(),
                            )
                        })),
                )
            })
            .children(
                report
                    .out_of_scope
                    .iter()
                    .enumerate()
                    .map(|(index, draft)| {
                        divided()
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_color(TEXT_SOFT)
                                    .child(format!("Out of scope: {}", draft.title)),
                            )
                            .when(on_github, |line| {
                                line.child(self.draft_button(report, index, draft, cx))
                            })
                    }),
            )
    }

    fn draft_button(
        &self,
        report: &Report,
        index: usize,
        draft: &IssueDraft,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(number) = draft.number {
            return div()
                .flex_none()
                .text_color(GREEN)
                .child(format!("#{number} created"))
                .into_any_element();
        }
        let this_one = Some((report.id.clone(), index));
        let busy = self.filing == this_one;
        let id = SharedString::from(format!("file-{}-{index}", report.id));
        while_busy(secondary(id, "Create issue").h(px(30.)), busy)
            .on_click(cx.listener(move |this, _, window, cx| {
                let Some((report, index)) = this_one.clone() else {
                    return;
                };
                this.filing = this_one.clone();
                cx.notify();
                let (engine, this) = (State::get(cx).engine.clone(), cx.entity());
                State::attempt(
                    window,
                    cx,
                    async move { engine.file_draft(&report, index).await },
                    move |result, window, cx| {
                        this.update(cx, |this, cx| {
                            this.filing = None;
                            cx.notify();
                        });
                        if let Err(error) = result {
                            State::complain(&error, window, cx);
                        }
                    },
                );
            }))
            .into_any_element()
    }

    fn details(&self, channel: &Channel, now: &Snapshot) -> Stateful<Div> {
        let waiting: Vec<&Attention> = now
            .attention
            .iter()
            .filter(|i| i.channel_id == channel.id)
            .collect();
        let section =
            |heading: &'static str| div().flex().flex_col().gap(px(10.)).child(caption(heading));
        let settings = channel.id.clone();
        let session = now.main_session(&channel.id);
        let used: u64 = now
            .sessions
            .iter()
            .filter(|s| s.channel_id == channel.id)
            .map(|s| s.tokens_used)
            .sum();
        div()
            .id("details")
            .w(px(280.))
            .h_full()
            .flex_none()
            .overflow_y_scroll()
            .border_l_1()
            .border_color(LINE)
            .px(px(20.))
            .py(px(18.))
            .flex()
            .flex_col()
            .gap(px(26.))
            .when_some(
                waiting.first().map(|item| item.id.clone()),
                |aside, first| {
                    aside.child(
                        section("Waiting for you").child(
                            row("waiting", false)
                                .aria_label("Open the inbox")
                                .justify_between()
                                .gap(px(8.))
                                .px(px(12.))
                                .py(px(10.))
                                .border_1()
                                .border_color(LINE_CARD)
                                .rounded(px(8.))
                                .bg(RAISED)
                                .child(div().flex_1().min_w_0().child(kinds(&waiting)))
                                .child(div().flex_none().text_color(ACCENT).child("Open"))
                                .on_click(move |_, _, cx| State::go_to_item(first.clone(), cx)),
                        ),
                    )
                },
            )
            .child(
                section("Repository")
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div().min_w_0().truncate().child(
                                    channel
                                        .repo_slug
                                        .clone()
                                        .unwrap_or_else(|| channel.name.clone()),
                                ),
                            )
                            .child(
                                mono(channel.base_branch.clone())
                                    .flex_none()
                                    .text_color(TEXT_MUTED),
                            ),
                    )
                    .when(channel.repo_slug.is_none(), |section| {
                        section.child(
                            div()
                                .text_size(px(12.))
                                .text_color(TEXT_MUTED)
                                .child("Not on GitHub. Finished work is merged on this Mac."),
                        )
                    }),
            )
            .child(
                section("Channel settings")
                    .child(fact(
                        "Agents at once",
                        format!("Up to {}", channel.max_agents),
                    ))
                    .child(fact("Plan approval", channel.plan_approval.label()))
                    .child(fact("Coding agent", agent(channel.task_agent)))
                    .child(fact("Merging", "Only you"))
                    .child(
                        div()
                            .flex()
                            .child(secondary("settings", "Change").h(px(30.)).on_click(
                                move |_, _, cx| {
                                    State::show(
                                        Some(Overlay::ChannelSettings {
                                            channel: settings.clone(),
                                        }),
                                        cx,
                                    )
                                },
                            )),
                    ),
            )
            .when(used > 0, |aside| {
                aside.child(
                    section("Usage")
                        .when_some(
                            session.filter(|s| s.context_size > 0),
                            |section, session| {
                                let share = session.tokens_used * 100 / session.context_size;
                                section.child(fact("Main agent's context", format!("{share}%")))
                            },
                        )
                        .child(fact("Tokens in all contexts", tokens(used))),
                )
            })
    }
}

fn words(id: impl Into<ElementId>, text: String) -> AnyElement {
    div()
        .text_size(px(14.))
        .line_height(relative(1.75))
        .child(markdown(id, text))
        .into_any_element()
}

fn tokens(count: u64) -> String {
    match count {
        0..1000 => count.to_string(),
        1000..1_000_000 => format!("{}k", count / 1000),
        _ => format!("{:.1}M", count as f64 / 1e6),
    }
}

/// "1 permission, 2 questions".
fn kinds(items: &[&Attention]) -> String {
    [
        ("permission", "permission"),
        ("question", "question"),
        ("plan", "plan"),
        ("ci_failed", "failed check"),
    ]
    .into_iter()
    .filter_map(|(kind, name)| {
        let n = items.iter().filter(|item| item.body.kind() == kind).count();
        (n > 0).then(|| count(n, name))
    })
    .collect::<Vec<_>>()
    .join(", ")
}

/// A task's line on a report: its pull request, and what was tested. Both are
/// taken from the task, not from what the main agent wrote.
fn outcome(task: &Task, now: &Snapshot) -> Stateful<Div> {
    let look = task_look(now, task);
    let verification = task.result.as_ref().map(|r| one_line(&r.verification));
    let note = match (&task.error, verification) {
        (Some(error), _) => one_line(error),
        (None, Some(text)) if !text.is_empty() => text,
        _ => "Not verified".into(),
    };
    let to = match (
        task.pr_number,
        now.channel(&task.channel_id)
            .and_then(|c| c.repo_slug.clone()),
    ) {
        (Some(number), Some(repo)) => Route::Pull { repo, number },
        _ => Route::Thread(task.id.clone()),
    };
    row(SharedString::from(format!("outcome-{}", task.id)), false)
        .aria_label(task.title.clone())
        .mx(px(-8.))
        .px(px(8.))
        .py(px(5.))
        .gap(px(10.))
        .child(look.glyph.draw(look.color))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(task.title.clone()),
        )
        .child(
            div()
                .max_w(relative(0.5))
                .min_w_0()
                .truncate()
                .text_size(px(12.))
                .text_color(ACCENT)
                .child(match task.pr_number {
                    Some(number) => format!("PR #{number}, {note}"),
                    None => note,
                }),
        )
        .on_click(move |_, _, cx| State::go(to.clone(), cx))
}

impl Render for ChannelScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.log.update(cx, |log, cx| log.refresh(cx));
        let now = State::get(cx).now.clone();
        let Some(channel) = now.channel(&self.id).cloned() else {
            return panel();
        };
        let fresh = self.log.read(cx).loaded
            && self.entries.is_empty()
            && !self.log.read(cx).live(&now).busy;
        let wide = window.viewport_size().width > px(1080.);
        panel()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        header(cx)
                            .child(title(channel.name.clone()))
                            .child(agent_logo(channel.main_agent, 14.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(TEXT_MUTED)
                                    .child(format!("Main agent, {}", channel.main_agent.label())),
                            )
                            .when(!wide, |bar| {
                                let id = channel.id.clone();
                                bar.child(icon_button("open-settings", Glyph::Settings, "Channel settings").on_click(
                                    move |_, _, cx| {
                                        State::show(Some(Overlay::ChannelSettings { channel: id.clone() }), cx)
                                    },
                                ))
                            }),
                    )
                    .child(if fresh {
                        empty(
                            format!("What should happen in {}?", channel.name),
                            "Write what you want. The main agent splits it into tasks, runs coding agents and reports back here. Type # to attach issues and pull requests.",
                        )
                        .into_any_element()
                    } else {
                        div()
                            .flex_1()
                            .min_h_0()
                            .child(
                                list(
                                    self.list.clone(),
                                    cx.processor(|this, index, window, cx| this.entry(index, window, cx)),
                                )
                                .size_full(),
                            )
                            .vertical_scrollbar(&self.list)
                            .into_any_element()
                    })
                    .child(
                        div().flex().flex_none().justify_center().child(
                            div().w_full().max_w(px(COLUMN)).px(px(24.)).pb(px(20.)).child(self.composer.clone()),
                        ),
                    ),
            )
            .when(wide, |panel| panel.child(self.details(&channel, &now)))
    }
}
