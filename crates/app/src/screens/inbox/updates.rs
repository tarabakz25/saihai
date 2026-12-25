//! Pages for what the main agents reported.

use super::{Inbox, READING, Tab, channel_name, heading};
use crate::screens::reviews;
use crate::state::*;
use crate::ui::glyph::*;
use crate::ui::parts::*;
use crate::ui::theme::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use saihai_core::model::{Task, *};

/// The first of a report's tasks that waits for a review.
fn to_review<'a>(now: &Snapshot, report: &'a Report) -> Option<&'a String> {
    report.task_ids.iter().find(|id| now.reviews.contains(id))
}

pub fn open_name(now: &Snapshot, report: &Report) -> &'static str {
    if to_review(now, report).is_some() {
        "Open review"
    } else {
        "Open channel"
    }
}

fn section(name: &'static str) -> Div {
    div().flex().flex_col().gap(px(8.)).child(caption(name))
}

impl Inbox {
    pub(super) fn open_report(&mut self, report: &Report, cx: &mut Context<Self>) {
        let now = State::get(cx).now.clone();
        self.mark_read(report.id.clone(), cx);
        match to_review(&now, report) {
            Some(task) => reviews::open(task.clone(), cx),
            None => State::go(Route::Channel(report.channel_id.clone()), cx),
        }
    }

    pub(super) fn mark_read(&mut self, id: String, cx: &mut Context<Self>) {
        let state = State::get(cx);
        if self.tab == Tab::Github {
            return self.mark_notification_read(id, cx);
        }
        if !state
            .now
            .reports
            .iter()
            .any(|report| report.id == id && !report.read)
        {
            return;
        }
        self.just_read.insert(id.clone());
        let engine = state.engine.clone();
        cx.background_spawn(async move {
            if let Err(error) = engine.mark_report_read(&id) {
                tracing::warn!(%error, "could not mark a report as read");
            }
        })
        .detach();
    }

    /// Marks the open entry as read once it has been open for a moment.
    pub(super) fn start_reading(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.reading = None;
        let id = match self.tab {
            Tab::NeedsYou => None,
            Tab::Updates | Tab::Github => self.selected().map(str::to_string),
        };
        let Some(id) = id else { return };
        self.reading = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(READING).await;
            let _ = this.update(cx, |this, cx| this.mark_read(id, cx));
        }));
    }

    /// E: done with this report, on to the next unread one.
    pub(super) fn finish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab == Tab::Github {
            return self.finish_notification(window, cx);
        }
        let (Tab::Updates, Some(id)) = (self.tab, self.updates.id.clone()) else {
            return;
        };
        let now = State::get(cx).now.clone();
        let next = super::updates(&now, self.only.as_deref(), &self.just_read)
            .into_iter()
            .find(|report| !report.read && report.id != id && !self.just_read.contains(&report.id))
            .map(|report| report.id.clone());
        self.mark_read(id, cx);
        if let Some(next) = next {
            self.updates.pick(next);
            self.follow(true, window, cx);
        }
    }

    fn create_issue(
        &mut self,
        report: &str,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (key, id) = (draft_key(report, index), report.to_string());
        let engine = State::get(cx).engine.clone();
        let work = async move { engine.file_draft(&id, index).await.map(|_| ()) };
        let done = key.clone();
        self.work(key, work, move |this, _| this.finished(&done), window, cx);
    }

    pub(super) fn report_page(
        &self,
        now: &Snapshot,
        report: &Report,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let channel = report.channel_id.clone();
        let link = ghost("open-source", "Open channel").on_click({
            let channel = channel.clone();
            move |_, _, cx| State::go(Route::Channel(channel.clone()), cx)
        });
        let tasks: Vec<&Task> = report
            .task_ids
            .iter()
            .filter_map(|id| now.task(id))
            .collect();
        let review = to_review(now, report).cloned();
        let body =
            div()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(14.))
                        .child(heading(report.title.clone()))
                        .child(
                            markdown(
                                SharedString::from(format!("report-{}", report.id)),
                                report.body.clone(),
                            )
                            .text_size(px(14.))
                            .line_height(relative(1.75))
                            .text_color(TEXT_SOFT),
                        ),
                )
                .when(!tasks.is_empty(), |page| {
                    let rows = tasks
                        .iter()
                        .enumerate()
                        .map(|(index, task)| task_row(now, task, index));
                    page.child(
                        section("Work").child(
                            div()
                                .border_1()
                                .border_color(LINE)
                                .rounded(px(8.))
                                .flex()
                                .flex_col()
                                .children(rows),
                        ),
                    )
                })
                .when(!report.decisions.is_empty(), |page| {
                    let channel = channel.clone();
                    page.child(
                        section("Decisions for you")
                            .children(report.decisions.iter().map(|decision| {
                                div()
                                    .flex()
                                    .gap(px(10.))
                                    .child(div().pt(px(3.)).child(Glyph::Waiting.draw(ORANGE)))
                                    .child(div().flex_1().min_w_0().child(decision.clone()))
                            }))
                            .child(div().flex().child(
                                secondary("answer", "Answer in the channel").on_click(
                                    move |_, _, cx| State::go(Route::Channel(channel.clone()), cx),
                                ),
                            )),
                    )
                })
                .when(!report.out_of_scope.is_empty(), |page| {
                    let drafts = report.out_of_scope.iter().enumerate();
                    let drafts: Vec<_> = drafts
                        .map(|(index, draft)| self.draft_card(now, report, index, draft, cx))
                        .collect();
                    page.child(section("Found outside the task").children(drafts))
                })
                .when_some(review, |page, task| {
                    page.child(div().flex().child(
                        primary("open-review", "Open review").h(px(34.)).on_click(
                            move |_, _, cx| {
                                reviews::open(task.clone(), cx);
                            },
                        ),
                    ))
                });
        self.frame(
            [channel_name(now, &report.channel_id), "Main agent".into()],
            link,
            body,
        )
    }

    fn draft_card(
        &self,
        now: &Snapshot,
        report: &Report,
        index: usize,
        draft: &IssueDraft,
        cx: &mut Context<Self>,
    ) -> Div {
        let repo = now
            .channel(&report.channel_id)
            .and_then(|channel| channel.repo_slug.clone());
        let busy = self.busy.contains(&draft_key(&report.id, index));
        let action = match (draft.number, repo) {
            (Some(number), Some(repo)) => {
                let url = format!("https://github.com/{repo}/issues/{number}");
                Some(
                    ghost(("filed", index), format!("Created #{number}"))
                        .on_click(move |_, _, cx| cx.open_url(&url)),
                )
            }
            (None, Some(_)) => {
                let id = report.id.clone();
                let button = while_busy(secondary(("file", index), "Create issue"), busy);
                Some(button.on_click(cx.listener(move |this, _, window, cx| {
                    this.create_issue(&id, index, window, cx);
                })))
            }
            // The repository is not on GitHub.
            (_, None) => None,
        };
        div()
            .flex()
            .gap(px(12.))
            .px(px(14.))
            .py(px(12.))
            .bg(RAISED)
            .border_1()
            .border_color(LINE_CARD)
            .rounded(px(8.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .child(draft.title.clone()),
                    )
                    .when(!draft.body.trim().is_empty(), |words| {
                        words.child(
                            markdown(
                                SharedString::from(format!("draft-{}-{index}", report.id)),
                                draft.body.clone(),
                            )
                            .text_color(TEXT_SUB),
                        )
                    }),
            )
            .children(action.map(|button| button.flex_none()))
    }
}

fn draft_key(report: &str, index: usize) -> String {
    format!("draft-{report}-{index}")
}

/// One of the report's tasks: its state, its pull request, and its tests.
fn task_row(now: &Snapshot, task: &Task, index: usize) -> Stateful<Div> {
    let look = task_look(now, task);
    let verified = task
        .result
        .as_ref()
        .map(|result| one_line(&result.verification))
        .unwrap_or_default();
    let pull = task.pr_number.map(|number| format!("PR #{number}"));
    let note: Vec<String> = pull
        .into_iter()
        .chain((!verified.is_empty()).then_some(verified))
        .collect();
    let (id, review) = (task.id.clone(), now.reviews.contains(&task.id));
    row(("report-task", index), false)
        .gap(px(12.))
        .px(px(16.))
        .py(px(11.))
        .child(look.glyph.draw(look.color))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(div().truncate().child(task.title.clone()))
                .when(!note.is_empty(), |words| {
                    words.child(
                        div()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(TEXT_MUTED)
                            .child(note.join(" · ")),
                    )
                }),
        )
        .child(
            div()
                .flex_none()
                .text_size(px(12.))
                .text_color(look.color)
                .child(look.label),
        )
        .on_click(move |_, _, cx| match review {
            true => reviews::open(id.clone(), cx),
            false => State::go(Route::Thread(id.clone()), cx),
        })
}
