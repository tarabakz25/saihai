//! Adding a channel: which repository, and which agents work on it.

use super::form::{self, *};
use crate::state::{Overlay, Route, State, explain};
use crate::ui::glyph::Glyph;
use crate::ui::parts::*;
use crate::ui::theme::*;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use saihai_core::NewChannel;
use saihai_core::git::github_slug;
use saihai_core::model::{AgentKind, Channel};

pub struct AddChannel {
    source: Entity<InputState>,
    main: AgentKind,
    task: AgentKind,
    busy: bool,
    /// Added, and about to appear in the snapshot.
    added: Option<Channel>,
    error: Option<SharedString>,
    focus: FocusHandle,
    _changes: [Subscription; 2],
}

/// What the person has entered so far.
#[derive(Debug, PartialEq)]
enum Source {
    Nothing,
    Folder,
    Github(String),
    Unclear,
}

fn read(text: &str) -> Source {
    let text = text.trim();
    if text.is_empty() {
        return Source::Nothing;
    }
    if text.starts_with('/') || text.starts_with("~/") {
        return Source::Folder;
    }
    let on_github = |path: &str| github_slug(&format!("https://github.com/{path}"));
    // Without the scheme, as browsers show it, or without the host.
    let short = text.strip_prefix("github.com/");
    let bare = || on_github(text).filter(|slug| slug == text);
    let slug = short
        .map_or_else(|| github_slug(text), on_github)
        .or_else(bare);
    slug.map_or(Source::Unclear, Source::Github)
}

impl AddChannel {
    /// A channel still being added is shown again rather than started over.
    pub fn open(window: &mut Window, cx: &mut App) -> Entity<Self> {
        let dialog = reopen(window, cx, |this: &Self, _| this.busy, Self::new);
        dialog
            .read(cx)
            .source
            .clone()
            .update(cx, |source, cx| source.focus(window, cx));
        dialog
    }

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let source =
            cx.new(|cx| InputState::new(window, cx).placeholder("~/Projects/app or owner/name"));
        let typed = cx.subscribe_in(&source, window, |this, _, event, window, cx| match event {
            InputEvent::PressEnter { .. } => this.add(window, cx),
            InputEvent::Change => {
                this.error = None;
                cx.notify();
            }
            _ => {}
        });
        let state = State::entity(cx);
        let tools = &state.read(cx).now.tools;
        // Whichever is there does both jobs when the other is missing.
        let main = if is_missing(AgentKind::Claude, tools) {
            AgentKind::Codex
        } else {
            AgentKind::Claude
        };
        let task = if is_missing(AgentKind::Codex, tools) {
            AgentKind::Claude
        } else {
            AgentKind::Codex
        };
        Self {
            source,
            main,
            task,
            busy: false,
            added: None,
            error: None,
            focus: cx.focus_handle(),
            _changes: [
                typed,
                cx.observe_in(&state, window, |this, _, window, cx| {
                    this.go_there(window, cx);
                    cx.notify();
                }),
            ],
        }
    }

    fn choose_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                let path = path.to_string_lossy().into_owned();
                this.source.update(cx, |source, cx| {
                    source.set_value(path, window, cx);
                    source.focus(window, cx);
                });
                this.error = None;
                cx.notify();
            });
        })
        .detach();
    }

    fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let text = self.source.read(cx).value().trim().to_string();
        let source = match read(&text) {
            Source::Folder => text,
            Source::Github(slug) => slug,
            Source::Nothing => {
                return self.fail("Enter a folder or a GitHub repository first.", cx);
            }
            Source::Unclear => {
                return self.fail(
                    "Enter a folder starting with / or ~/, or a GitHub repository as owner/name.",
                    cx,
                );
            }
        };
        self.busy = true;
        self.error = None;
        cx.notify();
        let engine = State::get(cx).engine.clone();
        let new = NewChannel {
            source,
            main_agent: self.main,
            task_agent: self.task,
        };
        let this = cx.entity();
        State::attempt(
            window,
            cx,
            async move { engine.add_channel(new).await },
            move |result, window, cx| {
                this.update(cx, |this, cx| match result {
                    Ok(channel) => {
                        this.added = Some(channel);
                        this.go_there(window, cx);
                    }
                    Err(error) => {
                        this.busy = false;
                        if !Self::is_shown(cx) {
                            State::complain(&error, window, cx);
                        }
                        this.fail(explain(&error), cx);
                    }
                });
            },
        );
    }

    fn fail(&mut self, error: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.error = Some(error.into());
        cx.notify();
    }

    fn is_shown(cx: &App) -> bool {
        State::get(cx).overlay == Some(Overlay::AddChannel)
    }

    /// Goes to the new channel once the snapshot has it. Someone who closed
    /// the dialog is only told.
    fn go_there(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = State::get(cx).now.clone();
        let Some(channel) = self.added.take_if(|added| now.channel(&added.id).is_some()) else {
            return;
        };
        self.busy = false;
        if Self::is_shown(cx) {
            State::go(Route::Channel(channel.id), cx);
        } else {
            window.push_notification(
                Notification::success(format!("Added {}.", channel.name)),
                cx,
            );
        }
    }
}

impl Render for AddChannel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tools = State::get(cx).now.tools.clone();
        let source = read(&self.source.read(cx).value());
        let hint = match &source {
            Source::Nothing | Source::Unclear => {
                "A folder on this Mac, or a GitHub repository to clone.".to_string()
            }
            Source::Folder => {
                "Agents work in worktrees of their own. Your checkout is left as it is.".to_string()
            }
            Source::Github(slug) => format!("Clones github.com/{slug} into Saihai's own folder."),
        };
        let busy = self.busy;
        let this = cx.entity();
        let choose = move |set: fn(&mut Self, AgentKind)| {
            let this = this.clone();
            move |kind, _: &mut Window, cx: &mut App| {
                this.update(cx, |this, cx| {
                    set(this, kind);
                    cx.notify();
                })
            }
        };
        let fields = column()
            .child(
                field(
                    "Repository",
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(div().flex_1().min_w_0().child(form::input(
                            &self.source,
                            "Repository",
                            busy,
                        )))
                        .child(
                            secondary("choose-folder", "Choose folder…")
                                .h(px(36.))
                                .disabled(busy)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.choose_folder(window, cx)
                                })),
                        ),
                )
                .child(help(hint)),
            )
            .child(
                field(
                    "Main agent",
                    agents(
                        "main-agent",
                        self.main,
                        &tools,
                        busy,
                        choose(|this, kind| this.main = kind),
                    ),
                )
                .child(help(
                    "Takes your instructions, plans the work and reports back.",
                )),
            )
            .child(
                field(
                    "Agent for tasks",
                    agents(
                        "task-agent",
                        self.task,
                        &tools,
                        busy,
                        choose(|this, kind| this.task = kind),
                    ),
                )
                .child(help(
                    "Writes the code. You can change both later in the channel's settings.",
                )),
            )
            .children(missing_agents([self.main, self.task], &tools).map(warning));
        let progress = match source {
            Source::Github(slug) => {
                format!("Cloning {slug}. This can take minutes; it goes on if you close this.")
            }
            _ => "Adding the channel…".into(),
        };
        let footer = div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .justify_end()
            .gap(px(8.))
            .when(busy, |footer| {
                footer.child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .items_center()
                        .gap(px(8.))
                        .text_size(px(12.))
                        .text_color(TEXT_SUB)
                        .child(spinner(ACCENT))
                        .child(div().flex_1().min_w_0().child(progress)),
                )
            })
            .child(cancel(if busy { "Close" } else { "Cancel" }))
            .child(
                primary("add", "Add channel")
                    .icon(Glyph::Plus.kit())
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| this.add(window, cx))),
            );
        dialog(
            "Add channel",
            &self.focus,
            fields,
            self.error.clone(),
            footer,
            window,
            cx,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use std::prelude::v1::test;

    #[test]
    fn a_source_is_a_folder_or_a_github_repository() {
        let github = |slug: &str| Source::Github(slug.into());
        assert_eq!(read("  "), Source::Nothing);
        assert_eq!(read("/Users/me/app"), Source::Folder);
        assert_eq!(read(" ~/Projects/app "), Source::Folder);
        assert_eq!(read("owner/name"), github("owner/name"));
        assert_eq!(
            read("https://github.com/owner/name.git"),
            github("owner/name")
        );
        assert_eq!(
            read("https://github.com/owner/name/issues/4"),
            github("owner/name")
        );
        assert_eq!(read("git@github.com:owner/name.git"), github("owner/name"));
        assert_eq!(read("github.com/owner/name"), github("owner/name"));
        assert_eq!(read("name"), Source::Unclear);
        assert_eq!(read("Projects/app/src"), Source::Unclear);
        assert_eq!(read("https://example.com/owner/name"), Source::Unclear);
    }
}
