//! Writing an issue, and handing it to the channel's agent once it exists.

use super::form::{self, *};
use crate::state::{Overlay, State, explain};
use crate::ui::glyph::Glyph;
use crate::ui::parts::*;
use crate::ui::theme::*;
use crate::ui::writing::show_markdown;
use gpui_kit::component::IndexPath;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::select::{Select, SelectEvent, SelectItem, SelectState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use saihai_core::model::{Channel, GithubItem};

/// A channel whose repository is on GitHub.
#[derive(Clone, Debug, PartialEq)]
struct Target {
    id: String,
    name: String,
    repo: String,
}

impl SelectItem for Target {
    type Value = String;
    fn title(&self) -> SharedString {
        if self.repo.ends_with(&format!("/{}", self.name)) {
            self.repo.clone().into()
        } else {
            format!("{} ({})", self.name, self.repo).into()
        }
    }
    fn value(&self) -> &String {
        &self.id
    }
}

fn targets(channels: &[Channel]) -> Vec<Target> {
    let target = |channel: &Channel| {
        Some(Target {
            id: channel.id.clone(),
            name: channel.name.clone(),
            repo: channel.repo_slug.clone()?,
        })
    };
    channels.iter().filter_map(target).collect()
}

pub struct NewIssue {
    targets: Vec<Target>,
    channel: Entity<SelectState<Vec<Target>>>,
    title: Entity<InputState>,
    body: Entity<TextareaState>,
    busy: bool,
    error: Option<SharedString>,
    /// The channel it was made for, and what GitHub made of it.
    created: Option<(Target, GithubItem)>,
    focus: FocusHandle,
    send: FocusHandle,
    _changes: [Subscription; 4],
}

impl NewIssue {
    /// What was being written when the dialog was closed is still there.
    pub fn open(channel: Option<String>, window: &mut Window, cx: &mut App) -> Entity<Self> {
        let dialog = reopen(window, cx, Self::is_unfinished, Self::new);
        dialog.update(cx, |this, cx| this.enter(channel, window, cx));
        dialog
    }

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let targets = targets(&State::get(cx).now.channels);
        let channel = cx.new(|cx| SelectState::new(targets.clone(), None, window, cx));
        let title = cx.new(|cx| InputState::new(window, cx).placeholder("What should change"));
        let body = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("Background, steps, what done looks like. Markdown works.")
        });
        show_markdown(&body, cx);
        Self {
            _changes: [
                cx.subscribe_in(
                    &channel,
                    window,
                    |this, _, _: &SelectEvent<Vec<Target>>, _, cx| this.edited(cx),
                ),
                cx.subscribe_in(&title, window, |this, _, event, window, cx| match event {
                    InputEvent::PressEnter {
                        secondary: true, ..
                    } => this.create(window, cx),
                    InputEvent::PressEnter { .. } => {
                        this.body.update(cx, |body, cx| body.focus(window, cx))
                    }
                    InputEvent::Change => this.edited(cx),
                    _ => {}
                }),
                cx.subscribe_in(&body, window, |this, _, event, window, cx| match event {
                    InputEvent::PressEnter {
                        secondary: true, ..
                    } => this.create(window, cx),
                    InputEvent::Change => this.edited(cx),
                    _ => {}
                }),
                cx.observe_in(&State::entity(cx), window, |this, _, window, cx| {
                    this.follow_channels(window, cx);
                    cx.notify();
                }),
            ],
            targets,
            channel,
            title,
            body,
            busy: false,
            error: None,
            created: None,
            focus: cx.focus_handle(),
            send: cx.focus_handle(),
        }
    }

    fn is_unfinished(&self, cx: &App) -> bool {
        let written = !self.title.read(cx).value().trim().is_empty()
            || !self.body.read(cx).value().trim().is_empty();
        self.busy || (self.created.is_none() && written)
    }

    /// Settles the channel if there is no doubt, and the focus on what is
    /// to be filled in first.
    fn enter(&mut self, channel: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.follow_channels(window, cx);
        let wanted = match self.targets.as_slice() {
            [only] => Some(only.id.clone()),
            _ => channel.filter(|id| self.targets.iter().any(|target| target.id == *id)),
        };
        if let Some(id) = wanted.filter(|_| !self.busy) {
            self.channel
                .update(cx, |select, cx| select.set_selected_value(&id, window, cx));
        }
        if self.target(cx).is_some() {
            self.title.update(cx, |title, cx| title.focus(window, cx));
        } else {
            self.channel.read(cx).focus_handle(cx).focus(window, cx);
        }
    }

    fn follow_channels(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = targets(&State::get(cx).now.channels);
        if now == self.targets {
            return;
        }
        let chosen = self
            .target(cx)
            .and_then(|old| now.iter().position(|target| target.id == old.id));
        self.targets = now.clone();
        self.channel.update(cx, |select, cx| {
            select.set_items(now, window, cx);
            select.set_selected_index(chosen.map(IndexPath::new), window, cx);
        });
    }

    fn target(&self, cx: &App) -> Option<Target> {
        let id = self.channel.read(cx).selected_value()?;
        self.targets.iter().find(|target| target.id == *id).cloned()
    }

    fn edited(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        cx.notify();
    }

    fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.created.is_some() {
            return;
        }
        let Some(target) = self.target(cx) else {
            self.error = Some("Choose a channel first.".into());
            return cx.notify();
        };
        let title = self.title.read(cx).value().trim().to_string();
        if title.is_empty() {
            self.error = Some("An issue needs a title.".into());
            self.title.update(cx, |title, cx| title.focus(window, cx));
            return cx.notify();
        }
        let body = self.body.read(cx).value().to_string();
        self.busy = true;
        self.error = None;
        cx.notify();
        let engine = State::get(cx).engine.clone();
        let (this, channel) = (cx.entity(), target.id.clone());
        let work = async move { engine.create_issue(&channel, &title, &body).await };
        State::attempt(window, cx, work, move |result, window, cx| {
            this.update(cx, |this, cx| this.finish(target, result, window, cx));
        });
    }

    fn finish(
        &mut self,
        target: Target,
        result: anyhow::Result<GithubItem>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shown = matches!(State::get(cx).overlay, Some(Overlay::NewIssue { .. }));
        self.busy = false;
        match result {
            Ok(item) => {
                if shown {
                    self.send.focus(window, cx);
                } else {
                    let text = format!("Created #{} {}.", item.number, item.title);
                    window.push_notification(Notification::success(text), cx);
                }
                self.created = Some((target, item));
            }
            Err(error) => {
                if !shown {
                    State::complain(&error, window, cx);
                }
                self.error = Some(explain(&error));
            }
        }
        cx.notify();
    }

    fn render_created(
        &self,
        target: &Target,
        item: &GithubItem,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let (glyph, color) = item_look(item.kind, item.state);
        let url = format!("https://github.com/{}/issues/{}", item.repo, item.number);
        let fields = column()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(glyph.draw(color))
                    .child(div().flex_none().text_color(TEXT_SUB).child(format!("#{}", item.number)))
                    .child(
                        div().flex_1().min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(item.title.clone()),
                    ),
            )
            .child(div().text_color(TEXT_SUB).child(format!(
                "It is in {}. Send it to {}'s agent to have it worked on; you can add a few words before it goes.",
                item.repo, target.name
            )));
        let (channel, refs) = (target.id.clone(), vec![item.snapshot()]);
        let footer = div()
            .flex()
            .flex_1()
            .gap(px(8.))
            .child(
                ghost("open-issue", "Open on GitHub")
                    .icon(Glyph::External.kit())
                    .on_click(move |_, _, cx| cx.open_url(&url)),
            )
            .child(div().flex_1())
            .child(cancel("Done"))
            .child(
                primary("send-issue", "Send to agent")
                    .track_focus(&self.send)
                    .on_click(move |_, _, cx| State::hand_over(&channel, refs.clone(), cx)),
            );
        dialog(
            "Issue created",
            &self.focus,
            fields,
            None,
            footer,
            window,
            cx,
        )
    }
}

impl Render for NewIssue {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some((target, item)) = &self.created {
            return self.render_created(target, item, window, cx);
        }
        let state = State::get(cx);
        let signed_out = state.now.tools.checked && !state.now.tools.github;
        if self.targets.is_empty() {
            let text = if state.now.channels.is_empty() {
                "Issues are made in a channel's repository. Add a channel first."
            } else {
                "None of your channels has a GitHub repository. Set one in a channel's settings, or add a channel for one."
            };
            let footer = div().flex().gap(px(8.)).child(cancel("Close")).child(
                primary("add-channel-first", "Add channel")
                    .on_click(|_, _, cx| State::show(Some(Overlay::AddChannel), cx)),
            );
            let text = column().child(div().text_color(TEXT_SUB).child(text));
            return dialog("New issue", &self.focus, text, None, footer, window, cx);
        }
        let busy = self.busy;
        let fields = column()
            .when(signed_out, |fields| {
                fields.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .child(
                            warning("Saihai is not signed in to GitHub. Run gh auth login in a terminal, then check again.")
                                .flex_1()
                                .min_w_0(),
                        )
                        .child(
                            secondary("check-sign-in", "Check again")
                                .on_click(|_, _, cx| State::get(cx).engine.sync_now()),
                        ),
                )
            })
            .child(field(
                "Channel",
                Select::new(&self.channel)
                    .h(px(36.))
                    .text_size(px(13.))
                    .bg(RAISED)
                    .placeholder("Choose a channel")
                    .accessibility_label("Channel")
                    .disabled(busy),
            ))
            .child(field("Title", form::input(&self.title, "Title", busy)))
            .child(field("Description", form::textarea(&self.body, "Description", busy)));
        let footer = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .pr(px(4.))
                    .text_size(px(12.))
                    .text_color(TEXT_MUTED)
                    .child("⌘Enter"),
            )
            .child(cancel("Cancel"))
            .child(
                while_busy(primary("create", "Create issue"), busy)
                    .on_click(cx.listener(|this, _, window, cx| this.create(window, cx))),
            );
        dialog(
            "New issue",
            &self.focus,
            fields,
            self.error.clone(),
            footer,
            window,
            cx,
        )
    }
}
