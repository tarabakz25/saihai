//! The conversation with a channel's main agent: instructions, plans and
//! reports, and what the agent did to get there. What the coding agents do in
//! detail stays on their own screens.

use super::composer::{Composer, chip_words};
use super::github::{open_issue, room};
use crate::state::*;
use crate::ui::glyph::*;
use crate::ui::log::{Log, Source};
use crate::ui::mention::Mentions;
use crate::ui::parts::*;
use crate::ui::picture::sent;
use crate::ui::side::Side;
use crate::ui::steps::{Key, Opened, Row, rows};
use crate::ui::theme::*;
use crate::ui::work;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use saihai_core::model::{Task, *};
use std::rc::Rc;
use std::sync::Arc;

const COLUMN: f32 = 780.;
const DETAILS: Side = Side {
    name: "channel-details",
    usual: 280.,
    least: 220.,
};
/// Lines of the panel before the rest is left out.
const SUBAGENTS: usize = 8;
const LINKS: usize = 10;

pub struct ChannelScreen {
    id: String,
    log: Entity<Log>,
    composer: Entity<Composer>,
    entries: Arc<Vec<Entry>>,
    /// What the list shows, in step with `list`.
    rows: Vec<Row>,
    /// Since when the agent was at work when the rows were made.
    since: Option<Millis>,
    opened: Opened,
    /// The line that was opened or closed since the list was last told.
    turned: Option<Key>,
    list: ListState,
    /// The report draft being turned into an issue.
    filing: Option<(String, usize)>,
    /// The panel lists every issue and pull request.
    all_links: bool,
}

impl ChannelScreen {
    pub fn new(id: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let log = cx.new(|_| Log::new(Source::Channel(id.clone())));
        cx.observe(&log, |_, _, cx| cx.notify()).detach();
        cx.observe(&State::entity(cx), |_, _, cx| cx.notify())
            .detach();
        // One more than there are rows: what the agent is writing right now.
        let list = ListState::new(1, ListAlignment::Bottom, px(600.));
        list.set_follow_mode(FollowMode::Tail);
        Self {
            composer: cx.new(|cx| Composer::new(id.clone(), window, cx)),
            id,
            log,
            entries: Arc::default(),
            rows: vec![],
            since: None,
            opened: Opened::new(),
            turned: None,
            list,
            filing: None,
            all_links: false,
        }
    }

    /// Tells the list what is new in the log, or was opened in it.
    fn follow(&mut self, now: &Snapshot, cx: &mut Context<Self>) {
        self.log.update(cx, |log, cx| log.refresh(cx));
        let log = self.log.read(cx);
        let (entries, since) = (log.entries.clone(), log.live(now).since());
        if Arc::ptr_eq(&entries, &self.entries) && since == self.since && self.turned.is_none() {
            return;
        }
        let turned = self.turned.take();
        let rows = rows(&entries, since, &self.opened);
        work::follow(&self.list, &self.rows, &rows, |row| {
            let shown = entries.get(row.range());
            let key = shown.and_then(|all| all.first()).map(|e| row.key(e));
            shown == self.entries.get(row.range()) && (turned.is_none() || key != turned)
        });
        (self.entries, self.rows, self.since) = (entries, rows, since);
    }

    /// Opens or closes a line of the log.
    fn toggle(&mut self, key: Key, open: bool, cx: &mut Context<Self>) {
        self.opened.insert(key, open);
        self.turned = Some(key);
        // Opening something is a wish to read it, not to be carried off.
        self.list.pause_following_tail();
        cx.notify();
    }

    fn row(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let row = self.rows.get(index).cloned();
        let entry = row.as_ref().map(|row| &self.entries[row.range().start]);
        let id = match (&row, entry) {
            (Some(row), Some(entry)) => format!("{:?}", row.key(entry)).into(),
            _ => SharedString::from("now"),
        };
        let content = match &row {
            Some(Row::Entry(index)) => {
                let entry = self.entries[*index].clone();
                Some(self.shown(entry, window, cx))
            }
            Some(row) => {
                let this = cx.weak_entity();
                let toggle: work::Toggle = Rc::new(move |key, open, cx| {
                    let _ = this.update(cx, |this, cx| this.toggle(key, open, cx));
                });
                work::draw(row, &self.entries, &self.opened, &toggle)
            }
            None => Some(self.now_writing(cx)),
        };
        let before = index.checked_sub(1).and_then(|index| self.rows.get(index));
        let near = before
            .zip(row.as_ref())
            .and_then(|(before, row)| work::gap(before, row));
        div()
            .id(id)
            .w_full()
            .flex()
            .justify_center()
            .when_some(content, |line, content| {
                line.child(
                    div()
                        .w_full()
                        .max_w(px(COLUMN))
                        .px(px(24.))
                        .pt(px(near.unwrap_or(24.)))
                        .child(content),
                )
            })
            .into_any_element()
    }

    fn shown(&mut self, entry: Entry, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let now = State::get(cx).now.clone();
        match entry.event {
            Event::Human { text, refs, images } => div()
                .flex()
                .flex_col()
                .items_end()
                .gap(px(8.))
                .when(!images.is_empty(), |said| {
                    said.child(sent(entry.seq, &images))
                })
                .when(
                    !Mentions::new(&images).are_all(&text) || !refs.is_empty(),
                    |said| {
                        said.child(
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
                                    let id = ("human", entry.seq as usize);
                                    bubble.child(markdown(id, text).mentions(&images))
                                }),
                        )
                    },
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
            // Tool use and thoughts have rows of their own. The rest is not for
            // the person.
            Event::Tool(_)
            | Event::Thought { .. }
            | Event::Brief { .. }
            | Event::TurnEnded { .. } => div().into_any_element(),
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
                row.children(work::doing(&live.activity, &self.entries))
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

    /// Who works in this channel, and on what.
    fn details(&self, channel: &Channel, now: &Snapshot, cx: &mut Context<Self>) -> Stateful<Div> {
        let tasks = launched(now, &channel.id);
        let items = linked(now, channel, &self.entries);
        let quiet = |text: &'static str| {
            let text = div().px(px(8.)).child(text);
            text.text_size(px(12.)).text_color(TEXT_MUTED)
        };
        let more = |id: &'static str, text: String| {
            row(id, false)
                .aria_label(text.clone())
                .h(px(28.))
                .px(px(8.))
                .text_size(px(12.))
                .text_color(TEXT_MUTED)
                .child(text)
        };
        let section = |heading: &'static str| {
            let heading = caption(heading).px(px(8.)).pb(px(6.));
            div().flex().flex_col().gap(px(1.)).child(heading)
        };
        let shown = if self.all_links { items.len() } else { LINKS };
        div()
            .id("details")
            .size_full()
            .overflow_y_scroll()
            .px(px(12.))
            .py(px(18.))
            .flex()
            .flex_col()
            .gap(px(24.))
            .child(
                section("Subagents")
                    .when(tasks.is_empty(), |section| {
                        section.child(quiet("None started yet"))
                    })
                    .children(tasks.iter().take(SUBAGENTS).map(|task| subagent(task, now)))
                    .when(tasks.len() > SUBAGENTS, |section| {
                        let all = more("all-agents", format!("Show all {}", tasks.len()));
                        section.child(all.on_click(|_, _, cx| State::go(Route::Agents, cx)))
                    }),
            )
            .child(
                section("Pull requests and issues")
                    .when(items.is_empty(), |section| {
                        section.child(quiet("Type # in a message to attach one"))
                    })
                    .children(items.iter().take(shown).map(link))
                    .when(items.len() > LINKS, |section| {
                        let text = match self.all_links {
                            true => "Show fewer".to_string(),
                            false => format!("Show all {}", items.len()),
                        };
                        section.child(more("all-links", text).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.all_links = !this.all_links;
                                cx.notify();
                            },
                        )))
                    }),
            )
            .child(section("Main agent").child(self.main_agent(channel, now, cx)))
    }

    /// The agent this conversation is with. Pressing it offers other models.
    fn main_agent(
        &self,
        channel: &Channel,
        now: &Snapshot,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (model, effort) = chip_words(channel, now.options.get(&channel.main_agent));
        let session = now.main_session(&channel.id);
        // Another agent starts with an empty context of its own.
        let used = session
            .filter(|session| session.agent == channel.main_agent && session.context_size > 0);
        let used = used.map(|session| session.tokens_used * 100 / session.context_size);
        let mut about = vec![model];
        about.extend(effort);
        about.extend(used.map(|share| format!("{share}% context")));
        let busy = self.log.read(cx).live(now).busy;
        let name = channel.main_agent.label();
        two_lines(
            "main-agent".into(),
            agent_logo(channel.main_agent, 15.).into_any_element(),
            name.into(),
            div().truncate().child(about.join(" · ")),
            Some(
                div()
                    .flex_none()
                    .text_size(px(12.))
                    .text_color(if busy { ACCENT } else { TEXT_MUTED })
                    .child(if busy { "Working" } else { "Idle" }),
            ),
        )
        .on_click(cx.listener(|this, _, window, cx| {
            this.composer
                .update(cx, |composer, cx| composer.open_models(true, window, cx));
        }))
    }
}

/// An issue or pull request that has to do with a channel.
#[derive(Clone, Debug, PartialEq)]
struct Linked {
    repo: String,
    number: u64,
    kind: ItemKind,
    state: ItemState,
    title: String,
    updated_at: Millis,
}

/// What a channel's tasks came from and led to, and what was attached to its
/// messages. The open ones first.
fn linked(now: &Snapshot, channel: &Channel, entries: &[Entry]) -> Vec<Linked> {
    let mut found: Vec<Linked> = vec![];
    let mut add = |item: Linked| {
        let same = |one: &Linked| one.number == item.number && one.repo == item.repo;
        if !found.iter().any(same) {
            found.push(item);
        }
    };
    let known = |repo: &str, number: u64| {
        now.item(repo, number).map(|item| Linked {
            repo: item.repo.clone(),
            number: item.number,
            kind: item.kind,
            state: item.state,
            title: item.title.clone(),
            updated_at: item.updated_at,
        })
    };
    for task in now.tasks.iter().filter(|t| t.channel_id == channel.id) {
        if let (Some(repo), Some(number)) = (&channel.repo_slug, task.pr_number) {
            // GitHub may not have been read since the agent opened it.
            add(known(repo, number).unwrap_or_else(|| Linked {
                repo: repo.clone(),
                number,
                kind: ItemKind::PullRequest,
                state: ItemState::Open,
                title: task.title.clone(),
                updated_at: task.finished_at.unwrap_or(task.created_at),
            }));
        }
        let links = now.links.iter().filter(|link| link.task_id == task.id);
        links
            .filter_map(|link| known(&link.repo, link.number))
            .for_each(&mut add);
    }
    for entry in entries {
        if let Event::Human { refs, .. } = &entry.event {
            for item in refs {
                add(known(&item.repo, item.number).unwrap_or_else(|| Linked {
                    repo: item.repo.clone(),
                    number: item.number,
                    kind: item.kind,
                    state: item.state,
                    title: item.title.clone(),
                    updated_at: item.updated_at,
                }));
            }
        }
    }
    found.sort_by_key(|item| (item.state != ItemState::Open, -item.updated_at));
    found
}

/// A line of the panel with a second, quieter one below it.
fn two_lines(
    id: SharedString,
    mark: AnyElement,
    name: SharedString,
    about: Div,
    state: Option<Div>,
) -> Stateful<Div> {
    row(id, false)
        .aria_label(name.clone())
        .items_start()
        .gap(px(9.))
        .px(px(8.))
        .py(px(6.))
        .child(div().flex_none().pt(px(2.)).child(mark))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(div().flex_1().min_w_0().truncate().child(name))
                        .children(state),
                )
                .child(div().text_size(px(12.)).text_color(TEXT_MUTED).child(about)),
        )
}

fn subagent(task: &Task, now: &Snapshot) -> Stateful<Div> {
    let look = task_look(now, task);
    let id = task.id.clone();
    two_lines(
        SharedString::from(format!("subagent-{id}")),
        look.glyph.draw(look.color).into_any_element(),
        task.title.clone().into(),
        div()
            .flex()
            .items_center()
            .gap(px(5.))
            .child(agent_logo(task.agent, 11.))
            .child(task.agent.label())
            .child("·")
            .child(div().text_color(look.color).child(look.label)),
        None,
    )
    .on_click(move |_, _, cx| State::go(Route::Thread(id.clone()), cx))
}

fn link(item: &Linked) -> Stateful<Div> {
    let (glyph, color) = item_look(item.kind, item.state);
    let (repo, number, kind) = (item.repo.clone(), item.number, item.kind);
    row(SharedString::from(format!("link-{repo}-{number}")), false)
        .aria_label(format!("#{number} {}", item.title))
        .gap(px(9.))
        .h(px(30.))
        .px(px(8.))
        .child(glyph.draw(color))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(item.title.clone()),
        )
        .child(
            div()
                .flex_none()
                .text_size(px(12.))
                .text_color(TEXT_MUTED)
                .child(format!("#{number}")),
        )
        .on_click(move |_, _, cx| match kind {
            ItemKind::Issue => open_issue((repo.clone(), number), cx),
            ItemKind::PullRequest => {
                let repo = repo.clone();
                State::go(Route::Pull { repo, number }, cx)
            }
        })
}

fn words(id: impl Into<ElementId>, text: String) -> AnyElement {
    div()
        .text_size(px(14.))
        .line_height(relative(1.75))
        .child(markdown(id, text))
        .into_any_element()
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
        let now = State::get(cx).now.clone();
        self.follow(&now, cx);
        let Some(channel) = now.channel(&self.id).cloned() else {
            return panel();
        };
        let fresh = self.log.read(cx).loaded
            && self.entries.is_empty()
            && !self.log.read(cx).live(&now).busy;
        let wide = window.viewport_size().width > px(1080.);
        let details = wide && State::get(cx).details_open;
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
                            .child({
                                let id = channel.id.clone();
                                icon_button("open-settings", Glyph::Settings, "Channel settings").on_click(
                                    move |_, _, cx| {
                                        State::show(Some(Overlay::ChannelSettings { channel: id.clone() }), cx)
                                    },
                                )
                            })
                            .when(wide, |bar| bar.child(details_button(cx))),
                    )
                    .child(if fresh {
                        empty(
                            format!("What should happen in {}?", channel.name),
                            "Write what you want. The main agent splits it into tasks, runs coding agents and reports back here. Type # to attach issues and pull requests, / for commands and skills.",
                        )
                        .into_any_element()
                    } else {
                        div()
                            .flex_1()
                            .min_h_0()
                            .child(
                                list(
                                    self.list.clone(),
                                    cx.processor(|this, index, window, cx| this.row(index, window, cx)),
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
            .when(details, |panel| {
                let details = self.details(&channel, &now, cx);
                panel.child(DETAILS.frame(room(window, cx), details, cx))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screens::github::arrange::tests::channel;
    use core::prelude::v1::test;

    #[test]
    fn what_a_channel_is_about_is_listed_once() {
        let mut here = channel("app");
        here.repo_slug = Some("me/app".into());
        let attached = |number, state, updated_at| RefSnapshot {
            repo: "me/app".into(),
            number,
            kind: ItemKind::Issue,
            state,
            title: format!("Issue {number}"),
            body: String::new(),
            labels: vec![],
            updated_at,
        };
        let said = |refs| Entry {
            seq: 0,
            at: 0,
            event: Event::Human {
                text: String::new(),
                refs,
                images: vec![],
            },
        };
        let entries = [
            said(vec![
                attached(1, ItemState::Closed, 9),
                attached(2, ItemState::Open, 1),
            ]),
            said(vec![
                attached(2, ItemState::Open, 1),
                attached(3, ItemState::Open, 5),
            ]),
        ];
        let found = linked(&Snapshot::default(), &here, &entries);
        let numbers: Vec<_> = found.iter().map(|item| item.number).collect();
        assert_eq!(numbers, [3, 2, 1]);
    }
}
