//! What an agent can be told with a `/`: its commands and skills, offered
//! while the first word of a message is being typed.

use super::parts::*;
use super::theme::*;
use crate::state::State;
use gpui_kit::component::input::{
    Enter, Escape, IndentInline, InputEvent, MoveDown, MoveUp, TextareaState,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use saihai_core::model::*;
use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;

/// Channels and agents that were asked since the app started.
#[derive(Default)]
struct Asked(HashSet<(String, AgentKind)>);
impl Global for Asked {}

type AgentOf = Box<dyn Fn(&Snapshot) -> Option<(String, AgentKind)>>;

pub struct SlashMenu {
    input: Entity<TextareaState>,
    /// Commands of the app itself, offered before those of the agent.
    own: Vec<SlashCommand>,
    /// Whose commands these are, and in which channel.
    agent_of: AgentOf,
    /// What stands after the `/`, while it is being typed.
    typed: Option<String>,
    at: usize,
    asking: bool,
    error: Option<String>,
    scroll: ScrollHandle,
    _changes: Subscription,
}

/// The first word, if it starts with a `/` and the cursor is still in it.
fn typed_command(text: &str, cursor: usize) -> Option<Range<usize>> {
    let end = text.find(char::is_whitespace).unwrap_or(text.len());
    (text.starts_with('/') && (1..=end).contains(&cursor)).then_some(0..end)
}

fn bare(command: &SlashCommand) -> &str {
    command.name.trim_start_matches(['/', '$'])
}

/// The commands that fit, by how well they do. In the agent's own order when
/// nothing was typed yet.
fn found<'a>(commands: &'a [SlashCommand], typed: &str) -> Vec<&'a SlashCommand> {
    let typed = typed.to_lowercase();
    let rank = |command: &SlashCommand| {
        let name = bare(command).to_lowercase();
        // Skills of a plugin are named after it: `design:ux-copy`.
        let last = name.rsplit(':').next().unwrap_or_default();
        if name == typed {
            Some(0)
        } else if name.starts_with(&typed) {
            Some(1)
        } else if last.starts_with(&typed) {
            Some(2)
        } else if name.contains(&typed) {
            Some(3)
        } else {
            let said = typed.chars().count() > 2 || !typed.is_ascii();
            let fits = said && command.description.to_lowercase().contains(&typed);
            fits.then_some(4)
        }
    };
    let ranked = commands
        .iter()
        .filter_map(|c| rank(c).map(|rank| (rank, c)));
    let mut ranked: Vec<_> = ranked.collect();
    ranked.sort_by_key(|(rank, _)| *rank);
    ranked.into_iter().map(|(_, command)| command).collect()
}

impl SlashMenu {
    pub fn new(
        input: &Entity<TextareaState>,
        own: Vec<SlashCommand>,
        agent_of: impl Fn(&Snapshot) -> Option<(String, AgentKind)> + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            input: input.clone(),
            own,
            agent_of: Box::new(agent_of),
            typed: None,
            at: 0,
            asking: false,
            error: None,
            scroll: ScrollHandle::new(),
            _changes: cx.subscribe_in(input, window, |this, input, event, window, cx| {
                if matches!(event, InputEvent::Change) {
                    let (text, cursor) = {
                        let input = input.read(cx);
                        (input.value(), input.cursor())
                    };
                    let typed = typed_command(&text, cursor);
                    this.type_in(typed.map(|word| text[word].trim_start_matches('/').into()));
                    if this.typed.is_some() {
                        this.learn(window, cx);
                    }
                    cx.notify();
                }
            }),
        }
    }

    fn type_in(&mut self, typed: Option<String>) {
        if self.typed != typed {
            self.typed = typed;
            self.at = 0;
            self.scroll.set_offset(Point::default());
        }
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.typed = None;
        cx.notify();
    }

    /// What fits, and whether the agent's part of it is known.
    fn offered(&self, cx: &App) -> (Vec<SlashCommand>, bool) {
        let Some(typed) = &self.typed else {
            return (vec![], false);
        };
        let theirs = self.commands(cx);
        let mut all = self.own.clone();
        all.extend(theirs.iter().flat_map(|theirs| theirs.iter().cloned()));
        let found = found(&all, typed).into_iter().cloned().collect();
        (found, theirs.is_some())
    }

    fn commands(&self, cx: &App) -> Option<Arc<Vec<SlashCommand>>> {
        let now = &State::get(cx).now;
        let (channel, agent) = (self.agent_of)(now)?;
        now.commands(&channel, agent).cloned()
    }

    /// Asks the agent, once while the app runs. What it said the last time is
    /// shown meanwhile.
    fn learn(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = State::get(cx);
        let engine = state.engine.clone();
        let Some(whose) = (self.agent_of)(&state.now) else {
            return;
        };
        if !cx.default_global::<Asked>().0.insert(whose.clone()) {
            return;
        }
        self.asking = true;
        self.error = None;
        let this = cx.weak_entity();
        let (channel, agent) = whose.clone();
        let work = async move { engine.learn_commands(&channel, agent).await };
        State::attempt(window, cx, work, move |result, _, cx| {
            if result.is_err() {
                // The next `/` tries again.
                cx.default_global::<Asked>().0.remove(&whose);
            }
            let _ = this.update(cx, |this, cx| {
                this.asking = false;
                this.error = result.err().map(|error| format!("{error:#}"));
                cx.notify();
            });
        });
    }

    /// Whether there is something to show. A path starts with a `/` as well.
    fn is_open(&self, cx: &App) -> bool {
        let Some(typed) = &self.typed else {
            return false;
        };
        let (found, known) = self.offered(cx);
        !found.is_empty() || (!known && self.waiting().is_some() && !typed.contains('/'))
    }

    /// Why the agent's commands are missing.
    fn waiting(&self) -> Option<String> {
        match &self.error {
            Some(error) => Some(format!("Could not ask for the commands: {error}")),
            None => self
                .asking
                .then(|| "Asking the agent for its commands and skills…".into()),
        }
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let (found, _) = self.offered(cx);
        if found.is_empty() {
            return;
        }
        self.at = (self.at as isize + by).rem_euclid(found.len() as isize) as usize;
        // The headings are lines as well.
        let headings = match self.typed.as_deref() == Some("") {
            true => 1 + usize::from(found[self.at].skill && !found[0].skill),
            false => 0,
        };
        let line = if self.at == 0 { 0 } else { self.at + headings };
        self.scroll.scroll_to_item(line);
        cx.notify();
    }

    fn choose(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.typed = None;
        self.input.update(cx, |input, cx| {
            let text = input.value();
            let end = text.find(char::is_whitespace).unwrap_or(text.len());
            let rest = text[end..].trim_start();
            let start = name.len() + 1;
            input.set_value(format!("{name} {rest}"), window, cx);
            input.set_selected_range(start..start, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    /// Takes the chosen command. Returns whether there was still something to
    /// take: a name typed in full is sent as it stands.
    fn take(&mut self, sends: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let (found, _) = self.offered(cx);
        let (Some(command), Some(typed)) = (found.get(self.at), &self.typed) else {
            return false;
        };
        if sends && command.name == format!("/{typed}") {
            self.close(cx);
            return false;
        }
        let name = command.name.clone();
        self.choose(&name, window, cx);
        true
    }

    /// Puts the list on top of the box a message is written in, and gives it
    /// the keys that the input would take for itself.
    pub fn around(menu: &Entity<Self>, frame: Div, cx: &App) -> Div {
        if !menu.read(cx).is_open(cx) {
            return frame;
        }
        let [up, down, enter, tab, escape, outside] = std::array::from_fn(|_| menu.clone());
        frame
            .capture_action(move |_: &MoveUp, _, cx| {
                up.update(cx, |menu, cx| menu.step(-1, cx));
                cx.stop_propagation();
            })
            .capture_action(move |_: &MoveDown, _, cx| {
                down.update(cx, |menu, cx| menu.step(1, cx));
                cx.stop_propagation();
            })
            .capture_action(move |key: &Enter, window, cx| {
                if !key.shift && enter.update(cx, |menu, cx| menu.take(true, window, cx)) {
                    cx.stop_propagation();
                }
            })
            .capture_action(move |_: &IndentInline, window, cx| {
                tab.update(cx, |menu, cx| menu.take(false, window, cx));
                cx.stop_propagation();
            })
            .capture_action(move |_: &Escape, _, cx| {
                escape.update(cx, |menu, cx| menu.close(cx));
                cx.stop_propagation();
            })
            .on_mouse_down_out(move |_, _, cx| outside.update(cx, |menu, cx| menu.close(cx)))
            .child(menu.clone())
    }
}

impl Render for SlashMenu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let list = div()
            .id("commands")
            .role(Role::ListBox)
            .aria_label("Commands and skills")
            .max_h(px(300.))
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .p(px(6.))
            .flex()
            .flex_col()
            .border_b_1()
            .border_color(LINE_CARD);
        let typed = self.typed.clone().unwrap_or_default();
        let (found, known) = self.offered(cx);
        let waiting = self.waiting().filter(|_| !known);
        let heading = |name: &'static str| {
            let heading = caption(name).flex_none().px(px(10.));
            heading.pt(px(6.)).pb(px(4.)).into_any_element()
        };
        let mut lines = Vec::new();
        let mut last = None;
        for (index, command) in found.into_iter().enumerate() {
            if typed.is_empty() && last != Some(command.skill) {
                lines.push(heading(if command.skill { "Skills" } else { "Commands" }));
                last = Some(command.skill);
            }
            let name = command.name.clone();
            let line = row(("command", index), index == self.at)
                .role(Role::ListBoxOption)
                .aria_label(command.name.clone())
                .flex_none()
                .gap(px(10.))
                .h(px(32.))
                .px(px(10.))
                .child(
                    div()
                        .flex_none()
                        .max_w(relative(0.5))
                        .truncate()
                        .child(command.name.clone()),
                )
                .when(!command.hint.is_empty(), |line| {
                    line.child(
                        div()
                            .flex_none()
                            .max_w(relative(0.25))
                            .truncate()
                            .text_size(px(12.))
                            .text_color(TEXT_DIM)
                            .child(command.hint.clone()),
                    )
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(TEXT_MUTED)
                        .child(command.description.clone()),
                )
                .on_click(cx.listener(move |this, _, window, cx| this.choose(&name, window, cx)));
            lines.push(line.into_any_element());
        }
        list.children(lines).children(waiting.map(|said| {
            let said = div().flex_none().px(px(10.)).py(px(7.)).child(said);
            said.text_color(TEXT_MUTED)
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // Not the attribute of the same name from GPUI.
    use std::prelude::v1::test;

    #[test]
    fn a_command_is_the_first_word() {
        assert_eq!(typed_command("/", 1), Some(0..1));
        assert_eq!(typed_command("/com", 4), Some(0..4));
        assert_eq!(typed_command("/com now", 2), Some(0..4));
        assert_eq!(typed_command("/com now", 6), None);
        assert_eq!(typed_command("see /com", 8), None);
        assert_eq!(typed_command("/com", 0), None);
    }

    #[test]
    fn names_go_before_descriptions() {
        let command = |name: &str, description: &str| SlashCommand {
            name: name.into(),
            description: description.into(),
            ..Default::default()
        };
        let commands = [
            command("/recap", "What was said"),
            command("/tidy", "Makes files compact"),
            command("/design:compare", ""),
            command("$compact", ""),
        ];
        let names = |typed| {
            let found = found(&commands, typed).into_iter();
            found.map(|c| c.name.as_str()).collect::<Vec<_>>()
        };
        assert_eq!(names("").len(), 4);
        assert_eq!(names("comp"), ["$compact", "/design:compare", "/tidy"]);
        assert_eq!(names("compact"), ["$compact", "/tidy"]);
        assert!(names("Users/me").is_empty());
    }
}
