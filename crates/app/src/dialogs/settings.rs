//! Everything about a channel that can be changed, and its removal.

use super::form::{self, *};
use crate::state::{State, explain};
use crate::ui::parts::*;
use crate::ui::theme::*;
use anyhow::Context as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::input::{InputEvent, InputState, NumberInput};
use gpui_kit::component::radio::RadioGroup;
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use saihai_core::git::github_slug;
use saihai_core::model::{AgentKind, Channel, Permissions, PlanApproval, Snapshot};

/// Agents at once, as the engine accepts them.
const AGENTS: std::ops::RangeInclusive<u32> = 1..=10;

struct Inputs {
    name: Entity<InputState>,
    base_branch: Entity<InputState>,
    main_model: Entity<InputState>,
    task_model: Entity<InputState>,
    max_agents: Entity<InputState>,
    repo_slug: Entity<InputState>,
}

pub struct ChannelSettings {
    /// As it was when the dialog opened.
    before: Channel,
    /// With what was chosen here. What is typed stays in the inputs.
    after: Channel,
    inputs: Inputs,
    busy: bool,
    error: Option<SharedString>,
    removing: bool,
    focus: FocusHandle,
    keep: FocusHandle,
    _changes: Vec<Subscription>,
}

/// What was typed, put into a channel.
struct Typed {
    name: String,
    base_branch: String,
    main_model: String,
    task_model: String,
    max_agents: String,
    repo_slug: String,
}

impl Typed {
    fn put_into(self, channel: &mut Channel) -> anyhow::Result<()> {
        let or_none = |text: String| Some(text.trim().to_string()).filter(|text| !text.is_empty());
        channel.name = or_none(self.name).context("a channel needs a name")?;
        channel.base_branch =
            or_none(self.base_branch).context("enter the branch that finished work goes to")?;
        channel.main_model = or_none(self.main_model);
        channel.task_model = or_none(self.task_model);
        channel.repo_slug = match or_none(self.repo_slug) {
            Some(text) => Some(
                github_slug(&text)
                    .or_else(|| {
                        github_slug(&format!("https://github.com/{text}"))
                            .filter(|slug| *slug == text)
                    })
                    .context("enter the GitHub repository as owner/name")?,
            ),
            None => None,
        };
        let count = self
            .max_agents
            .trim()
            .parse()
            .ok()
            .filter(|count| AGENTS.contains(count));
        channel.max_agents = count.context("choose between 1 and 10 agents")?;
        Ok(())
    }
}

fn explained(approval: PlanApproval) -> &'static str {
    match approval {
        PlanApproval::Multiple => "One task starts at once. A plan with more waits in your inbox.",
        PlanApproval::Always => "Nothing starts before you approved it.",
        PlanApproval::Never => "Every plan starts at once.",
    }
}

fn allowed(permissions: Permissions) -> &'static str {
    match permissions {
        Permissions::Auto => {
            "Agents work on their own. A safety check looks at each step, and only what it holds back comes to your inbox."
        }
        Permissions::Bypass => {
            "Agents run everything without a check, as you, anywhere on this Mac. Only for repositories you trust."
        }
        Permissions::Ask => "Commands wait in your inbox until you allow them.",
    }
}

/// What removing a channel does, before it is done.
fn removal(now: &Snapshot, channel: &Channel) -> String {
    let unfinished = now
        .tasks
        .iter()
        .filter(|task| task.channel_id == channel.id && task.is_active())
        .count();
    let tasks = match unfinished {
        0 => String::new(),
        1 => " 1 task is unfinished.".into(),
        n => format!(" {n} tasks are unfinished."),
    };
    format!(
        "Its agents stop.{tasks} The conversation, plans, reports and logs are deleted from Saihai, and so are the \
         worktrees of its tasks. Work that is not merged yet is committed and stays on its branch; the other \
         branches of its tasks are deleted. The repository itself and everything on GitHub stay."
    )
}

impl ChannelSettings {
    pub fn new(channel: Channel, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut input = |value: Option<&str>, placeholder: &'static str| {
            let value = value.unwrap_or_default().to_string();
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .default_value(value)
            })
        };
        let inputs = Inputs {
            name: input(Some(&channel.name), "Name"),
            base_branch: input(Some(&channel.base_branch), "main"),
            main_model: input(channel.main_model.as_deref(), "Default"),
            task_model: input(channel.task_model.as_deref(), "Default"),
            max_agents: input(Some(&channel.max_agents.to_string()), ""),
            repo_slug: input(channel.repo_slug.as_deref(), "owner/name"),
        };
        inputs.max_agents.update(cx, |input, cx| {
            input.set_min(Some((*AGENTS.start()).into()), window, cx);
            input.set_max(Some((*AGENTS.end()).into()), window, cx);
        });
        let all = [
            &inputs.name,
            &inputs.base_branch,
            &inputs.main_model,
            &inputs.task_model,
            &inputs.max_agents,
            &inputs.repo_slug,
        ];
        let mut changes: Vec<Subscription> = all
            .into_iter()
            .map(|input| {
                cx.subscribe_in(input, window, |this, _, event, window, cx| match event {
                    InputEvent::PressEnter { .. } => this.save(window, cx),
                    InputEvent::Change => {
                        this.error = None;
                        cx.notify();
                    }
                    _ => {}
                })
            })
            .collect();
        changes.push(cx.observe(&State::entity(cx), |_, _, cx| cx.notify()));
        inputs.name.update(cx, |name, cx| name.focus(window, cx));
        Self {
            before: channel.clone(),
            after: channel,
            inputs,
            busy: false,
            error: None,
            removing: false,
            focus: cx.focus_handle(),
            keep: cx.focus_handle(),
            _changes: changes,
        }
    }

    fn typed(&self, cx: &App) -> Typed {
        let value = |input: &Entity<InputState>| input.read(cx).value().to_string();
        Typed {
            name: value(&self.inputs.name),
            base_branch: value(&self.inputs.base_branch),
            main_model: value(&self.inputs.main_model),
            task_model: value(&self.inputs.task_model),
            max_agents: value(&self.inputs.max_agents),
            repo_slug: value(&self.inputs.repo_slug),
        }
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let mut channel = self.after.clone();
        if let Err(error) = self.typed(cx).put_into(&mut channel) {
            self.error = Some(explain(&error));
            return cx.notify();
        }
        let engine = State::get(cx).engine.clone();
        self.finish(async move { engine.update_channel(channel) }, window, cx);
    }

    fn remove(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (engine, id) = (State::get(cx).engine.clone(), self.after.id.clone());
        self.finish(async move { engine.remove_channel(&id).await }, window, cx);
    }

    /// Does the work, then closes the dialog, or says in it what went wrong.
    fn finish(
        &mut self,
        work: impl Future<Output = anyhow::Result<()>> + Send + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.busy = true;
        self.error = None;
        cx.notify();
        let this = cx.weak_entity();
        State::attempt(window, cx, work, move |result, window, cx| {
            match (result, this.upgrade()) {
                (Ok(()), Some(_)) => State::show(None, cx),
                (Ok(()), None) => {}
                (Err(error), None) => State::complain(&error, window, cx),
                (Err(error), Some(this)) => this.update(cx, |this, cx| {
                    this.busy = false;
                    this.error = Some(explain(&error));
                    cx.notify();
                }),
            }
        });
    }

    /// A model and its effort belong to one agent, so another agent starts
    /// from its defaults.
    fn choose_agent(
        &mut self,
        main: bool,
        kind: AgentKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (chosen, before, model, input) = if main {
            (
                &mut self.after.main_agent,
                self.before.main_agent,
                &self.before.main_model,
                &self.inputs.main_model,
            )
        } else {
            (
                &mut self.after.task_agent,
                self.before.task_agent,
                &self.before.task_model,
                &self.inputs.task_model,
            )
        };
        if *chosen == kind {
            return;
        }
        *chosen = kind;
        let model = model.clone().filter(|_| kind == before).unwrap_or_default();
        input.update(cx, |input, cx| input.set_value(model, window, cx));
        if main {
            let effort = self.before.main_effort.clone();
            self.after.main_effort = effort.filter(|_| kind == before);
        }
        cx.notify();
    }

    fn agent_field(&self, main: bool, cx: &mut Context<Self>) -> Div {
        let this = cx.entity();
        let tools = &State::get(cx).now.tools;
        let (label, id, chosen, input, name) = if main {
            (
                "Main agent",
                "main-agent",
                self.after.main_agent,
                &self.inputs.main_model,
                "Model of the main agent",
            )
        } else {
            (
                "Agent for tasks",
                "task-agent",
                self.after.task_agent,
                &self.inputs.task_model,
                "Model for tasks",
            )
        };
        let choose = move |kind, window: &mut Window, cx: &mut App| {
            this.update(cx, |this, cx| this.choose_agent(main, kind, window, cx));
        };
        field(label, agents(id, chosen, tools, self.busy, choose)).child(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(div().flex_none().text_color(TEXT_SUB).child("Model"))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(form::input(input, name, self.busy)),
                ),
        )
    }

    fn approval_field(&self, cx: &mut Context<Self>) -> Div {
        let options = PlanApproval::ALL.iter().map(|approval| {
            radio(("approval", *approval as usize), approval.label())
                .child(help(explained(*approval)))
        });
        field(
            "Ask me before a plan starts",
            RadioGroup::vertical("approval")
                .gap(px(10.))
                .disabled(self.busy)
                .selected_index(
                    PlanApproval::ALL
                        .iter()
                        .position(|one| *one == self.after.plan_approval),
                )
                .children(options)
                .on_change(cx.listener(|this, index: &usize, _, cx| {
                    this.after.plan_approval = PlanApproval::ALL[*index];
                    cx.notify();
                })),
        )
    }

    fn permissions_field(&self, cx: &mut Context<Self>) -> Div {
        let options = Permissions::ALL.iter().map(|one| {
            radio(("permissions", *one as usize), one.label())
                // The text is indented, which its width does not know of.
                .child(help(allowed(*one)).pr(px(20.)))
        });
        field(
            "What coding agents may do",
            RadioGroup::vertical("permissions")
                .gap(px(10.))
                .disabled(self.busy)
                .selected_index(
                    Permissions::ALL
                        .iter()
                        .position(|one| *one == self.after.permissions),
                )
                .children(options)
                .on_change(cx.listener(|this, index: &usize, _, cx| {
                    this.after.permissions = Permissions::ALL[*index];
                    cx.notify();
                })),
        )
        .child(help("Applies to agents that start from now on."))
    }

    fn render_removal(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let now = &State::get(cx).now;
        let fields = column()
            .child(div().text_color(TEXT_SOFT).child(removal(now, &self.after)))
            .child(
                mono(self.after.repo_path.display().to_string())
                    .text_color(TEXT_SUB)
                    .truncate(),
            );
        let footer = div()
            .flex()
            .gap(px(8.))
            .child(
                secondary("keep", "Keep channel")
                    .track_focus(&self.keep)
                    .disabled(self.busy)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.removing = false;
                        this.error = None;
                        this.focus.focus(window, cx);
                        cx.notify();
                    })),
            )
            .child(
                while_busy(secondary("remove", "Remove channel").danger(), self.busy)
                    .on_click(cx.listener(|this, _, window, cx| this.remove(window, cx))),
            );
        dialog(
            format!("Remove {}?", self.after.name),
            &self.focus,
            fields,
            self.error.clone(),
            footer,
            window,
            cx,
        )
    }
}

impl Render for ChannelSettings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.removing {
            return self.render_removal(window, cx);
        }
        let busy = self.busy;
        let missing = missing_agents(
            [self.after.main_agent, self.after.task_agent],
            &State::get(cx).now.tools,
        );
        let main_changes = self.after.main_agent != self.before.main_agent;
        let fields = column()
            .child(pair(
                field("Name", form::input(&self.inputs.name, "Name", busy)),
                field("Base branch", form::input(&self.inputs.base_branch, "Base branch", busy)),
            ))
            .child(self.agent_field(true, cx).when(main_changes, |field| {
                field.child(help("The new agent starts a conversation of its own, with a record of what happened so far."))
            }))
            .child(self.agent_field(false, cx).child(help("An empty model means the agent's own default.")))
            .children(missing.map(warning))
            .child(setting(
                "Agents at once",
                "Between 1 and 10. More tasks wait their turn.",
                NumberInput::new(&self.inputs.max_agents)
                    .w(px(116.))
                    .h(px(36.))
                    .text_size(px(13.))
                    .bg(RAISED)
                    .accessibility_label("Agents at once")
                    .disabled(busy),
            ))
            .child(self.approval_field(cx))
            .child(self.permissions_field(cx))
            .child(setting(
                "Open pull requests automatically",
                "Pushes finished work and opens a pull request without asking.",
                Switch::new("auto-pr")
                    .checked(self.after.auto_pr)
                    .accessibility_label("Open pull requests automatically")
                    .disabled(busy)
                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                        this.after.auto_pr = *on;
                        cx.notify();
                    })),
            ))
            .child(
                field("GitHub repository", form::input(&self.inputs.repo_slug, "GitHub repository", busy))
                    .child(help("Where issues and pull requests are read and made. Empty if it is not on GitHub.")),
            )
            .child(field(
                "Folder",
                mono(self.after.repo_path.display().to_string()).text_color(TEXT_SUB).truncate(),
            ));
        let footer = div()
            .flex()
            .flex_1()
            .gap(px(8.))
            .child(
                ghost("ask-remove", "Remove channel…")
                    .text_color(RED)
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.removing = true;
                        this.error = None;
                        this.keep.focus(window, cx);
                        cx.notify();
                    })),
            )
            .child(div().flex_1())
            .child(cancel("Cancel"))
            .child(
                while_busy(primary("save", "Save"), busy)
                    .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
            );
        dialog(
            "Channel settings",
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

    fn channel() -> Channel {
        Channel {
            id: "c".into(),
            name: "app".into(),
            repo_path: "/app".into(),
            repo_slug: None,
            base_branch: "main".into(),
            main_agent: AgentKind::Claude,
            task_agent: AgentKind::Codex,
            main_model: Some("opus".into()),
            main_effort: Some("high".into()),
            task_model: None,
            max_agents: 3,
            plan_approval: PlanApproval::Multiple,
            permissions: Permissions::Auto,
            auto_pr: true,
            created_at: 0,
        }
    }

    fn typed(max_agents: &str, repo_slug: &str) -> Typed {
        Typed {
            name: " 新しい名前 ".into(),
            base_branch: "develop".into(),
            main_model: " ".into(),
            task_model: "gpt".into(),
            max_agents: max_agents.into(),
            repo_slug: repo_slug.into(),
        }
    }

    #[test]
    fn what_was_typed_is_trimmed_and_empty_means_default() {
        let mut to = channel();
        typed(" 10 ", "https://github.com/owner/name.git")
            .put_into(&mut to)
            .unwrap();
        assert_eq!(to.name, "新しい名前");
        assert_eq!((to.main_model, to.task_model), (None, Some("gpt".into())));
        assert_eq!(
            (to.max_agents, to.repo_slug),
            (10, Some("owner/name".into()))
        );
    }

    #[test]
    fn wrong_values_are_refused() {
        for (agents, slug) in [
            ("0", ""),
            ("11", ""),
            ("many", ""),
            ("3", "name"),
            ("3", "a/b/c"),
        ] {
            assert!(
                typed(agents, slug).put_into(&mut channel()).is_err(),
                "{agents} {slug}"
            );
        }
        assert!(typed("3", "").put_into(&mut channel()).is_ok());
    }
}
