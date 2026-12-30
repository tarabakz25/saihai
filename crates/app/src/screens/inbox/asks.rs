//! Pages for what cannot go on without the person.

use super::{Inbox, channel_name, heading, lead, one_line};
use crate::state::*;
use crate::ui::parts::*;
use crate::ui::theme::*;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::radio::Radio;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use saihai_core::model::{Task, *};

/// What Enter and the highlighted button do. Written text always goes along,
/// so nothing the person wrote is silently dropped.
fn suggested(body: &AttentionBody, text: String, choice: Option<&Choice>) -> Option<Resolution> {
    Some(match body {
        AttentionBody::Permission { .. } if text.is_empty() => Resolution::Allow,
        AttentionBody::Permission { .. } => Resolution::Deny { instructions: text },
        AttentionBody::Question { .. } => Resolution::Answer(answer(choice, text)?),
        AttentionBody::Plan { .. } if text.is_empty() => Resolution::ApprovePlan,
        AttentionBody::Plan { .. } => Resolution::ChangePlan { instructions: text },
        AttentionBody::CiFailed { .. } => Resolution::Retry { instructions: text },
    })
}

pub fn suggested_name(body: &AttentionBody, no_text: bool) -> &'static str {
    match body {
        AttentionBody::Permission { .. } if no_text => "Allow",
        AttentionBody::Permission { .. } => "Deny",
        AttentionBody::Question { .. } => "Send answer",
        AttentionBody::Plan { .. } if no_text => "Approve",
        AttentionBody::Plan { .. } => "Request changes",
        AttentionBody::CiFailed { .. } => "Retry",
    }
}

fn answer(choice: Option<&Choice>, text: String) -> Option<String> {
    match (choice, text.is_empty()) {
        (Some(choice), true) => Some(choice.label.clone()),
        (Some(choice), false) => Some(format!("{}\n\n{text}", choice.label)),
        (None, false) => Some(text),
        (None, true) => None,
    }
}

/// Whether a permission is about files rather than a command.
fn is_paths(subject: &str) -> bool {
    subject
        .split(", ")
        .all(|part| part.starts_with('/') && !part.contains(' '))
}

/// "~/…" for a folder in the home folder.
fn short_path(path: &str, home: Option<&str>) -> String {
    match home.and_then(|home| path.strip_prefix(home)) {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("~{rest}"),
        _ => path.to_string(),
    }
}

/// The last things a task's agent said or did, oldest first.
fn recent(entries: &[Entry]) -> Vec<(String, Millis)> {
    let words = |entry: &Entry| {
        let text = match &entry.event {
            Event::Agent { text } | Event::Notice { text } => one_line(text),
            Event::Tool(tool) => one_line(&tool.title),
            _ => return None,
        };
        (!text.is_empty()).then_some((text, entry.at))
    };
    let mut recent: Vec<_> = entries.iter().rev().filter_map(words).take(3).collect();
    recent.reverse();
    recent
}

/// A log line worth finding at a glance.
fn is_failure(line: &str) -> bool {
    let line = line.to_lowercase();
    !line.contains("note:")
        && ["error", "failed", "panicked", "fatal"]
            .iter()
            .any(|word| line.contains(word))
}

/// What else a planned task says: what it waits for, and what it touches.
fn task_note(task: &Task, tasks: &[&Task]) -> String {
    let after: Vec<String> = task
        .depends_on
        .iter()
        .filter_map(|id| tasks.iter().position(|other| &other.id == id))
        .map(|at| (at + 1).to_string())
        .collect();
    let mut notes = Vec::new();
    if !after.is_empty() {
        notes.push(format!("After {}", after.join(", ")));
    }
    if task.read_only {
        notes.push("Reads only".into());
    }
    if !task.files.is_empty() {
        notes.push(task.files.join(", "));
    }
    notes.join(" · ")
}

fn introduction(title: impl Into<SharedString>, detail: impl Into<SharedString>) -> Div {
    let detail = detail.into();
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(heading(title))
        .when(!detail.trim().is_empty(), |top| top.child(lead(detail)))
}

fn code_box(id: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .px(px(16.))
        .py(px(14.))
        .bg(BACKDROP)
        .border_1()
        .border_color(LINE)
        .rounded(px(8.))
        .font_family(MONO)
}

fn buttons() -> Div {
    div().flex().flex_wrap().gap(px(8.))
}

/// The suggested button stands out from the others.
fn button(id: &'static str, label: &'static str, suggested: bool) -> Button {
    let button = if suggested {
        primary(id, label).px(px(16.))
    } else {
        secondary(id, label).px(px(14.))
    };
    button.h(px(34.))
}

impl Inbox {
    pub(super) fn settle_as_suggested(
        &mut self,
        item: &Attention,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let choice = match &item.body {
            AttentionBody::Question { choices, .. } => {
                self.choices.get(&item.id).and_then(|at| choices.get(*at))
            }
            _ => None,
        };
        match suggested(&item.body, self.draft(cx), choice) {
            Some(how) => self.settle(&item.id, how, window, cx),
            None => self.input.update(cx, |input, cx| input.focus(window, cx)),
        }
    }

    /// Like [`State::resolve`], but knows when it failed, to let the person
    /// press the button again. A settled item stays busy until it is gone.
    fn settle(&mut self, id: &str, how: Resolution, window: &mut Window, cx: &mut Context<Self>) {
        let engine = State::get(cx).engine.clone();
        let attention = id.to_string();
        let work = async move { engine.resolve(&attention, how).await };
        let settled = id.to_string();
        let done = move |this: &mut Self, cx: &mut Context<Self>| {
            this.settling.insert(settled);
            this.forget_settled(cx);
        };
        self.work(id.to_string(), work, done, window, cx);
    }

    /// A button that settles the item in one way.
    fn way(
        &self,
        button: Button,
        item: &Attention,
        how: impl Fn(String) -> Resolution + 'static,
        cx: &mut Context<Self>,
    ) -> Button {
        let id = item.id.clone();
        button
            .disabled(self.busy.contains(&id))
            .on_click(cx.listener(move |this, _, window, cx| {
                let how = how(this.draft(cx));
                this.settle(&id, how, window, cx);
            }))
    }

    pub(super) fn ask_page(
        &self,
        now: &Snapshot,
        item: &Attention,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let whose = [channel_name(now, &item.channel_id), super::asker(now, item)];
        let to = match &item.task_id {
            Some(id) => Route::Thread(id.clone()),
            None => Route::Channel(item.channel_id.clone()),
        };
        let name = if item.task_id.is_some() {
            "Open thread"
        } else {
            "Open channel"
        };
        let link = ghost("open-source", name).on_click(move |_, _, cx| State::go(to.clone(), cx));
        let task = item.task_id.as_deref().and_then(|id| now.task(id));
        let placeholder = match &item.body {
            AttentionBody::Permission { .. } => "Tell the agent what to do instead",
            AttentionBody::Question { .. } => "Write your own answer",
            AttentionBody::Plan { .. } => "Say what should change",
            AttentionBody::CiFailed { .. } => "Tell the agent what to try next",
        };
        self.input.update(cx, |input, cx| {
            if input.presentation().placeholder() != placeholder {
                input.set_placeholder(placeholder, window, cx);
            }
        });
        let body = match &item.body {
            AttentionBody::Permission {
                detail,
                subject,
                cwd,
                ..
            } => self.permission(item, task, [detail, subject, cwd], cx),
            AttentionBody::Question {
                question,
                detail,
                choices,
            } => self.question(item, question, detail, choices, cx),
            AttentionBody::Plan { plan_id, .. } => self.plan(now, item, plan_id, cx),
            AttentionBody::CiFailed {
                repo,
                number,
                check,
                log,
                ..
            } => self.ci_failed(item, task, (repo, *number), [check, log], cx),
        };
        self.frame(whose, link, body)
    }

    fn permission(
        &self,
        item: &Attention,
        task: Option<&Task>,
        words: [&String; 3],
        cx: &mut Context<Self>,
    ) -> Div {
        let [detail, subject, cwd] = words;
        let (paths, no_text) = (is_paths(subject), self.draft(cx).is_empty());
        let home = std::env::var("HOME").ok();
        let fact = |name: &'static str, value: AnyElement| {
            div()
                .flex()
                .gap(px(16.))
                .child(
                    div()
                        .w(px(96.))
                        .flex_none()
                        .text_color(TEXT_MUTED)
                        .child(name),
                )
                .child(div().flex_1().min_w_0().child(value))
        };
        let recent = self
            .activity
            .as_ref()
            .map(|log| recent(&log.read(cx).entries))
            .unwrap_or_default();
        div()
            .child(introduction(
                if paths {
                    "Allow this change?"
                } else {
                    "Allow this command?"
                },
                detail.clone(),
            ))
            .child(
                code_box("subject")
                    .text_size(px(13.))
                    .max_h(px(260.))
                    .overflow_y_scroll()
                    // Wrapped, so that no part of what is allowed is out of sight.
                    .children(subject.lines().enumerate().map(|(index, line)| {
                        div()
                            .flex()
                            .when(!paths, |row| {
                                let sign = if index == 0 { "$ " } else { "  " };
                                row.child(
                                    div()
                                        .flex_none()
                                        .whitespace_nowrap()
                                        .text_color(TEXT_MUTED)
                                        .child(sign),
                                )
                            })
                            .child(div().flex_1().min_w_0().child(line.to_string()))
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .when(!cwd.is_empty(), |facts| {
                        let folder = mono(short_path(cwd, home.as_deref())).truncate();
                        facts.child(fact("Runs in", folder.into_any_element()))
                    })
                    .when_some(task, |facts, task| {
                        facts.child(fact("Agent", agent(task.agent).into_any_element()))
                    }),
            )
            .child(
                buttons()
                    .child(self.way(
                        button("allow", "Allow once", no_text),
                        item,
                        |_| Resolution::Allow,
                        cx,
                    ))
                    .child(self.way(
                        button("allow-for-task", "Allow for this task", false),
                        item,
                        |_| Resolution::AllowForTask,
                        cx,
                    ))
                    .child(self.way(
                        button(
                            "deny",
                            if no_text {
                                "Deny"
                            } else {
                                "Deny with instructions"
                            },
                            !no_text,
                        ),
                        item,
                        |instructions| Resolution::Deny { instructions },
                        cx,
                    )),
            )
            .child(self.field("Add instructions", self.busy.contains(&item.id)))
            .when(!recent.is_empty(), |page| {
                page.child(
                    div()
                        .mt(px(14.))
                        .pt(px(22.))
                        .border_t_1()
                        .border_color(LINE)
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(TEXT_SUB)
                                .child("Recent activity"),
                        )
                        .children(recent.into_iter().map(|(text, at)| {
                            div()
                                .flex()
                                .items_baseline()
                                .gap(px(12.))
                                .child(div().flex_1().min_w_0().truncate().child(text))
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(px(12.))
                                        .text_color(TEXT_MUTED)
                                        .child(ago(at)),
                                )
                        })),
                )
            })
    }

    fn question(
        &self,
        item: &Attention,
        question: &str,
        detail: &str,
        choices: &[Choice],
        cx: &mut Context<Self>,
    ) -> Div {
        let (busy, no_text) = (self.busy.contains(&item.id), self.draft(cx).is_empty());
        let picked = self.choices.get(&item.id).copied();
        let cards: Vec<_> = choices
            .iter()
            .enumerate()
            .map(|(index, choice)| {
                let id = item.id.clone();
                let on = picked == Some(index);
                Radio::new(("choice", index))
                    .accessibility_label(choice.label.clone())
                    .checked(on)
                    .disabled(busy)
                    .w_full()
                    .gap(px(12.))
                    .px(px(14.))
                    .py(px(13.))
                    .bg(RAISED)
                    .border_1()
                    .border_color(if on { LINE_STRONG } else { LINE_CARD })
                    .rounded(px(8.))
                    .cursor_pointer()
                    .text_size(px(13.))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .child(choice.label.clone()),
                    )
                    .when(!choice.description.is_empty(), |card| {
                        card.child(div().text_color(TEXT_SUB).child(choice.description.clone()))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        // Pressing it again takes it back.
                        if this.choices.get(&id) == Some(&index) {
                            this.choices.remove(&id);
                        } else {
                            this.choices.insert(id.clone(), index);
                        }
                        cx.notify();
                    }))
            })
            .collect();
        let label = match (choices.is_empty(), picked) {
            (true, _) => "Answer",
            (_, None) => "Other answer",
            (_, Some(_)) => "Add to your answer",
        };
        let id = item.id.clone();
        let send = button("send-answer", "Send answer", true)
            .disabled(busy || (no_text && picked.is_none()))
            .on_click(cx.listener(move |this, _, window, cx| {
                let now = State::get(cx).now.clone();
                if let Some(item) = now.attention.iter().find(|item| item.id == id) {
                    this.settle_as_suggested(item, window, cx);
                }
            }));
        div()
            .child(introduction(question.to_string(), detail.to_string()))
            .when(!cards.is_empty(), |page| {
                page.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(div().text_color(TEXT_SUB).child("Answer"))
                        .children(cards),
                )
            })
            .child(self.field(label, busy))
            .child(buttons().child(send))
    }

    fn plan(&self, now: &Snapshot, item: &Attention, plan_id: &str, cx: &mut Context<Self>) -> Div {
        let plan = now.plans.iter().find(|plan| plan.id == plan_id);
        let tasks: Vec<&Task> = now
            .tasks
            .iter()
            .filter(|task| task.plan_id.as_deref() == Some(plan_id))
            .collect();
        let busy = self.busy.contains(&item.id);
        let no_text = self.draft(cx).is_empty();
        let summary = plan.map(|plan| plan.summary.clone()).unwrap_or_default();
        let rows = tasks.iter().enumerate().map(|(index, task)| {
            let note = task_note(task, &tasks);
            div()
                .flex()
                .gap(px(14.))
                .px(px(16.))
                .py(px(13.))
                .when(index > 0, |row| row.border_t_1().border_color(LINE))
                .child(
                    div()
                        .flex_none()
                        .text_color(TEXT_MUTED)
                        .child((index + 1).to_string()),
                )
                .child(div().flex_1().min_w_0().child(task.title.clone()).when(
                    !note.is_empty(),
                    |cell| {
                        cell.child(
                            div()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(TEXT_MUTED)
                                .child(note),
                        )
                    },
                ))
                .child(
                    div()
                        .flex_none()
                        .text_color(TEXT_SUB)
                        .child(agent(task.agent)),
                )
        });
        let change = button("change-plan", "Request changes", !no_text).disabled(busy);
        let id = item.id.clone();
        div()
            .child(
                introduction("Approve this plan?", "")
                    .when_some(plan, |top, plan| {
                        top.child(
                            div()
                                .text_size(px(14.))
                                .font_weight(FontWeight::MEDIUM)
                                .child(plan.title.clone()),
                        )
                    })
                    .when(!summary.trim().is_empty(), |top| top.child(lead(summary))),
            )
            .child(
                div()
                    .border_1()
                    .border_color(LINE)
                    .rounded(px(8.))
                    .flex()
                    .flex_col()
                    .when(tasks.is_empty(), |list| {
                        list.child(
                            div()
                                .p(px(16.))
                                .text_color(TEXT_MUTED)
                                .child("This plan has no tasks."),
                        )
                    })
                    .children(rows),
            )
            .child(
                buttons()
                    .child(self.way(
                        button("approve-plan", "Approve and start", no_text),
                        item,
                        |_| Resolution::ApprovePlan,
                        cx,
                    ))
                    .child(change.on_click(cx.listener(move |this, _, window, cx| {
                        let instructions = this.draft(cx);
                        if instructions.is_empty() {
                            this.input.update(cx, |input, cx| input.focus(window, cx));
                        } else {
                            this.settle(&id, Resolution::ChangePlan { instructions }, window, cx);
                        }
                    }))),
            )
            .child(self.field("Changes", busy))
    }

    fn ci_failed(
        &self,
        item: &Attention,
        task: Option<&Task>,
        pull: (&str, u64),
        words: [&String; 2],
        cx: &mut Context<Self>,
    ) -> Div {
        let ([check, log], (repo, number)) = (words, pull);
        let no_text = self.draft(cx).is_empty();
        let tries = match task.map_or(0, |task| task.fix_attempts) {
            0 => String::new(),
            1 => " One automatic fix did not help.".into(),
            n => format!(" {n} automatic fixes did not help."),
        };
        let to = Route::Pull {
            repo: repo.to_string(),
            number,
        };
        div()
            .child(introduction(
                "CI failed twice",
                format!("\"{check}\" fails on pull request #{number}.{tries}"),
            ))
            .child(
                code_box("ci-log")
                    .text_size(px(12.))
                    .line_height(relative(1.8))
                    .max_h(px(320.))
                    .overflow_scroll()
                    .whitespace_nowrap()
                    .child(div().text_color(TEXT_SUB).child(check.clone()))
                    .children(log.lines().map(|line| {
                        div()
                            .min_h(px(21.))
                            .text_color(if is_failure(line) { RED } else { TEXT_MUTED })
                            .child(line.replace('\t', "    "))
                    }))
                    .when(log.trim().is_empty(), |log| {
                        log.child(div().text_color(TEXT_MUTED).child("The check left no log."))
                    }),
            )
            .child(
                buttons()
                    .child(self.way(
                        button(
                            "retry",
                            if no_text {
                                "Retry"
                            } else {
                                "Retry with instructions"
                            },
                            true,
                        ),
                        item,
                        |instructions| Resolution::Retry { instructions },
                        cx,
                    ))
                    .child(
                        button("open-pull", "Open PR", false)
                            .on_click(move |_, _, cx| State::go(to.clone(), cx)),
                    )
                    .child(self.way(
                        button("stop-task", "Stop task", false),
                        item,
                        |_| Resolution::StopTask,
                        cx,
                    )),
            )
            .child(self.field("Instructions", self.busy.contains(&item.id)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // `gpui_kit::*` brings a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn written_text_is_never_dropped() {
        let ask = AttentionBody::Permission {
            title: String::new(),
            detail: String::new(),
            subject: String::new(),
            cwd: String::new(),
            request_id: String::new(),
        };
        assert_eq!(
            suggested(&ask, String::new(), None),
            Some(Resolution::Allow)
        );
        let instructions = "use sled".to_string();
        assert_eq!(
            suggested(&ask, instructions.clone(), None),
            Some(Resolution::Deny { instructions })
        );
        let plan = AttentionBody::Plan {
            plan_id: String::new(),
            title: String::new(),
        };
        assert_eq!(
            suggested(&plan, String::new(), None),
            Some(Resolution::ApprovePlan)
        );
        let instructions = "one task".to_string();
        assert_eq!(
            suggested(&plan, instructions.clone(), None),
            Some(Resolution::ChangePlan { instructions })
        );
    }

    #[test]
    fn answers_need_a_choice_or_words() {
        let choice = Choice {
            label: "Yes".into(),
            description: String::new(),
        };
        assert_eq!(answer(None, String::new()), None);
        assert_eq!(answer(Some(&choice), String::new()).as_deref(), Some("Yes"));
        assert_eq!(answer(None, "No".into()).as_deref(), Some("No"));
        assert_eq!(
            answer(Some(&choice), "but later".into()).as_deref(),
            Some("Yes\n\nbut later")
        );
    }

    #[test]
    fn tells_paths_from_commands() {
        assert!(is_paths("/a/b.rs, /a/c.rs"));
        assert!(!is_paths("cargo add rusqlite"));
        assert!(!is_paths("/bin/rm -rf x"));
    }

    #[test]
    fn shortens_the_home_folder() {
        assert_eq!(short_path("/Users/me/x", Some("/Users/me")), "~/x");
        assert_eq!(
            short_path("/Users/mel/x", Some("/Users/me")),
            "/Users/mel/x"
        );
        assert_eq!(short_path("/x", None), "/x");
    }

    #[test]
    fn recent_activity_is_the_last_three() {
        let say = |seq, text: &str| Entry {
            seq,
            at: seq,
            event: Event::Agent { text: text.into() },
        };
        let mut log = vec![
            say(1, "a"),
            say(2, "b\nmore"),
            say(3, ""),
            say(4, "c"),
            say(5, "d"),
        ];
        log.push(Entry {
            seq: 6,
            at: 6,
            event: Event::Human {
                text: "me".into(),
                refs: vec![],
                images: vec![],
            },
        });
        assert_eq!(
            recent(&log),
            [("b".into(), 2), ("c".into(), 4), ("d".into(), 5)]
        );
    }
}
