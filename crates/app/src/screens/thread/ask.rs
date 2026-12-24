//! What the agent waits for, settled where it came up.

use crate::state::*;
use crate::ui::glyph::*;
use crate::ui::parts::*;
use crate::ui::theme::*;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use saihai_core::model::*;

pub struct AskCard {
    pub item: Attention,
    input: Entity<InputState>,
    picked: Option<usize>,
    /// The button whose work is under way.
    busy: Option<&'static str>,
    _typing: Subscription,
}

impl AskCard {
    pub fn new(item: Attention, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hint = match &item.body {
            AttentionBody::Question { choices, .. } if choices.is_empty() => "Write your answer",
            AttentionBody::Question { .. } => "Write your own answer",
            AttentionBody::CiFailed { .. } => "Tell the agent what to try next",
            _ => "Tell the agent what to do instead",
        };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(hint));
        let _typing = cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
            InputEvent::PressEnter { .. } if !this.written(cx).is_empty() => {
                this.submit(window, cx)
            }
            InputEvent::Change => cx.notify(),
            _ => {}
        });
        Self {
            item,
            input,
            picked: None,
            busy: None,
            _typing,
        }
    }

    fn written(&self, cx: &App) -> String {
        self.input.read(cx).value().trim().to_string()
    }

    /// What the person wrote, or else the choice they made.
    fn answer(&self, cx: &App) -> Option<String> {
        let AttentionBody::Question { choices, .. } = &self.item.body else {
            return None;
        };
        let written = self.written(cx);
        let picked = || {
            self.picked
                .and_then(|index| choices.get(index))
                .map(|choice| choice.label.clone())
        };
        if written.is_empty() {
            picked()
        } else {
            Some(written)
        }
    }

    /// Enter in the input.
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let instructions = self.written(cx);
        match &self.item.body {
            AttentionBody::Permission { .. } => {
                self.settle("deny", Resolution::Deny { instructions }, window, cx)
            }
            AttentionBody::CiFailed { .. } => {
                self.settle("retry", Resolution::Retry { instructions }, window, cx)
            }
            _ => self.send_answer(window, cx),
        }
    }

    fn send_answer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(answer) = self.answer(cx) {
            self.settle("answer", Resolution::Answer(answer), window, cx);
        }
    }

    fn settle(
        &mut self,
        button: &'static str,
        how: Resolution,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(button);
        cx.notify();
        let (engine, id, this) = (
            State::get(cx).engine.clone(),
            self.item.id.clone(),
            cx.weak_entity(),
        );
        State::attempt(
            window,
            cx,
            async move { engine.resolve(&id, how).await },
            move |result, window, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.busy = None;
                    cx.notify();
                });
                if let Err(error) = result {
                    State::complain(&error, window, cx);
                }
            },
        );
    }

    fn button(&self, id: &'static str, button: Button) -> Button {
        while_busy(button, self.busy == Some(id)).disabled(self.busy.is_some())
    }

    fn heading(&self, text: impl Into<SharedString>) -> Div {
        div()
            .flex()
            .gap(px(10.))
            .child(div().pt(px(3.)).child(icon(Glyph::Waiting, 16., ORANGE)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(text.into()),
            )
    }

    fn field(&self, label: &'static str) -> Input {
        Input::new(&self.input)
            .aria_label(label)
            .disabled(self.busy.is_some())
            .min_h(px(36.))
            .text_size(px(13.))
            .px(px(12.))
            .bg(PANEL)
            .border_color(LINE_CARD)
    }

    fn permission(&self, title: &str, detail: &str, subject: &str, cx: &mut Context<Self>) -> Div {
        // A command reads differently from the files an edit asks about.
        let command = title.trim() == subject.trim();
        let instructions = self.written(cx);
        column()
            .child(self.heading(if command {
                "Allow this command?".into()
            } else {
                format!("Allow this? {title}")
            }))
            .when(!detail.trim().is_empty(), |card| {
                card.child(soft(detail.to_string()))
            })
            .child(code("subject", subject.to_string()))
            .child(
                buttons()
                    .child(
                        self.button("allow", primary("allow", "Allow").px(px(16.)))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.settle("allow", Resolution::Allow, window, cx)
                            })),
                    )
                    .child(
                        self.button("allow-task", secondary("allow-task", "Allow for this task"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.settle("allow-task", Resolution::AllowForTask, window, cx)
                            })),
                    )
                    .child(
                        self.button("deny", secondary("deny", "Deny"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let how = Resolution::Deny {
                                    instructions: instructions.clone(),
                                };
                                this.settle("deny", how, window, cx)
                            })),
                    ),
            )
            .child(self.field("Instructions when denying"))
    }

    fn question(
        &self,
        question: &str,
        detail: &str,
        choices: &[Choice],
        cx: &mut Context<Self>,
    ) -> Div {
        let written = !self.written(cx).is_empty();
        let ready = self.answer(cx).is_some();
        column()
            .child(self.heading(question.to_string()))
            .when(!detail.trim().is_empty(), |card| {
                card.child(soft(detail.to_string()))
            })
            .when(!choices.is_empty(), |card| {
                card.child(div().flex().flex_col().gap(px(8.)).children(
                    choices.iter().enumerate().map(|(index, choice)| {
                        let on = self.picked == Some(index) && !written;
                        choice_row(index, choice, on).on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.picked = Some(index);
                                this.input
                                    .update(cx, |input, cx| input.set_value("", window, cx));
                                cx.notify();
                            },
                        ))
                    }),
                ))
            })
            .child(self.field("Your own answer"))
            .child(
                buttons().child(
                    self.button("answer", primary("answer", "Send answer"))
                        .disabled(!ready || self.busy.is_some())
                        .on_click(cx.listener(|this, _, window, cx| this.send_answer(window, cx))),
                ),
            )
    }

    fn ci(&self, repo: &str, number: u64, check: &str, log: &str, cx: &mut Context<Self>) -> Div {
        let instructions = self.written(cx);
        let retry = if instructions.is_empty() {
            "Retry"
        } else {
            "Retry with instructions"
        };
        let pull = Route::Pull {
            repo: repo.to_string(),
            number,
        };
        column()
            .child(self.heading("CI failed twice"))
            .child(soft(format!(
                "{check} still fails on pull request #{number} after two repairs."
            )))
            .when(!log.trim().is_empty(), |card| {
                card.child(code("log", log.trim().to_string()))
            })
            .child(self.field("Instructions for the next try"))
            .child(
                buttons()
                    .child(
                        self.button("retry", primary("retry", retry))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let how = Resolution::Retry {
                                    instructions: instructions.clone(),
                                };
                                this.settle("retry", how, window, cx)
                            })),
                    )
                    .child(
                        self.button("stop-task", secondary("stop-task", "Stop task"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.settle("stop-task", Resolution::StopTask, window, cx)
                            })),
                    )
                    .child(
                        secondary("pull", "Open pull request")
                            .on_click(move |_, _, cx| State::go(pull.clone(), cx)),
                    ),
            )
    }
}

fn column() -> Div {
    div().flex().flex_col().gap(px(14.))
}

fn buttons() -> Div {
    div().flex().flex_wrap().gap(px(8.))
}

fn soft(text: String) -> Div {
    div()
        .text_color(TEXT_SOFT)
        .line_height(relative(1.75))
        .child(text)
}

/// Commands and logs, scrolled sideways rather than wrapped.
fn code(id: &'static str, text: String) -> Stateful<Div> {
    div()
        .id(id)
        .px(px(14.))
        .py(px(10.))
        .bg(CODE)
        .rounded(px(7.))
        .font_family(MONO)
        .text_size(px(12.))
        .line_height(relative(1.7))
        .whitespace_nowrap()
        .overflow_x_scroll()
        .restrict_scroll_to_axis()
        .children(
            text.lines()
                .map(|line| div().child(line.to_string()))
                .collect::<Vec<_>>(),
        )
}

fn choice_row(index: usize, choice: &Choice, on: bool) -> Stateful<Div> {
    div()
        .id(("choice", index))
        .role(Role::RadioButton)
        .aria_label(choice.label.clone())
        .aria_selected(on)
        .tab_index(0)
        .flex()
        .gap(px(12.))
        .px(px(14.))
        .py(px(11.))
        .rounded(px(8.))
        .border_1()
        .border_color(if on { ACCENT } else { LINE_CARD })
        .bg(RAISED)
        .cursor_pointer()
        .hover(|style| style.bg(HOVER))
        .focus_visible(|style| style.border_color(ACCENT))
        .child(
            div()
                .mt(px(3.))
                .size(px(14.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_1()
                .border_color(if on { ACCENT } else { LINE_STRONG })
                .when(on, |dot| {
                    dot.child(div().size(px(6.)).rounded_full().bg(ACCENT))
                }),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .child(choice.label.clone()),
                )
                .when(!choice.description.is_empty(), |text| {
                    text.child(div().text_color(TEXT_SUB).child(choice.description.clone()))
                }),
        )
}

impl Render for AskCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match self.item.body.clone() {
            AttentionBody::Permission {
                title,
                detail,
                subject,
                ..
            } => self.permission(&title, &detail, &subject, cx),
            AttentionBody::Question {
                question,
                detail,
                choices,
            } => self.question(&question, &detail, &choices, cx),
            AttentionBody::CiFailed {
                repo,
                number,
                check,
                log,
                ..
            } => self.ci(&repo, number, &check, &log, cx),
            // Plans belong to the channel, never to one task.
            AttentionBody::Plan { title, .. } => column().child(self.heading(title)),
        };
        body.id(SharedString::from(self.item.id.clone()))
            .p(px(16.))
            .bg(RAISED)
            .border_1()
            .border_color(LINE_STRONG)
            .rounded(px(10.))
    }
}
