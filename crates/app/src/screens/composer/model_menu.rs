//! The menu behind the chip: the models of every agent, how hard the chosen
//! one thinks, and what coding agents may do.

use super::model::{Running, effort_name, model_name, running};
use super::*;
use gpui_kit::component::input::{Input, InputState};
use std::collections::{HashMap, HashSet};

const WIDTH: f32 = 580.;
const HEIGHT: f32 = 400.;
const RAIL: f32 = 48.;
const REASONING: f32 = 190.;
const STARRED: &str = "starred_models";

type Model = (AgentKind, String);

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Tab {
    #[default]
    Starred,
    Of(AgentKind),
}

/// The menu while it is open.
pub struct ModelMenu {
    pub open: bool,
    tab: Tab,
    search: Entity<InputState>,
    at: usize,
    /// Agents that are being asked what they offer.
    pub asking: HashSet<AgentKind>,
    pub errors: HashMap<AgentKind, String>,
    starred: Vec<Model>,
    /// The choice of what coding agents may do is open as well.
    permitting: bool,
    scroll: ScrollHandle,
}

impl ModelMenu {
    pub fn new(window: &mut Window, cx: &mut Context<Composer>) -> Self {
        let search = |window: &mut Window, cx: &mut Context<InputState>| {
            InputState::new(window, cx).placeholder("Search models")
        };
        Self {
            open: false,
            tab: Tab::default(),
            search: cx.new(|cx| search(window, cx)),
            at: 0,
            asking: HashSet::new(),
            errors: HashMap::new(),
            starred: vec![],
            permitting: false,
            scroll: ScrollHandle::new(),
        }
    }

    pub fn search(&self) -> &Entity<InputState> {
        &self.search
    }
}

/// The models to choose from: those of one agent, the starred ones, or
/// whatever was searched for, no matter whose it is.
fn choices(
    now: &Snapshot,
    current: Option<Model>,
    tab: Tab,
    starred: &[Model],
    typed: &str,
) -> Vec<(AgentKind, Offer)> {
    let all = AgentKind::ALL.iter().flat_map(|kind| {
        let models = now.options.get(kind).map(|options| &options.models);
        models.into_iter().flatten().map(|offer| (*kind, offer))
    });
    let typed = typed.trim().to_lowercase();
    let words: Vec<&str> = typed.split_whitespace().collect();
    let fits = |kind: AgentKind, offer: &Offer| {
        let is = |model: &Model| model.0 == kind && model.1 == offer.value;
        if !words.is_empty() {
            let text = format!("{} {} {}", kind.label(), offer.name, offer.description);
            let text = text.to_lowercase();
            return words.iter().all(|word| text.contains(word));
        }
        match tab {
            Tab::Of(shown) => kind == shown,
            // Never empty: the one in use is always worth a line.
            Tab::Starred => starred.iter().any(is) || current.as_ref().is_some_and(is),
        }
    };
    all.filter(|(kind, offer)| fits(*kind, offer))
        .map(|(kind, offer)| (kind, offer.clone()))
        .collect()
}

pub fn allowed(permissions: Permissions) -> &'static str {
    match permissions {
        Permissions::Auto => "Asks only when a step looks unsafe",
        Permissions::Bypass => "Runs everything without asking",
        Permissions::Ask => "Commands wait in your inbox",
    }
}

impl Composer {
    pub fn open_models(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.models.open = open;
        self.models.permitting = false;
        if open {
            self.picker = None;
            self.slash.update(cx, |slash, cx| slash.close(cx));
            let state = State::get(cx);
            let starred = state.engine.setting(STARRED);
            let starred = starred.and_then(|json| serde_json::from_str(&json).ok());
            self.models.starred = starred.unwrap_or_default();
            let main = state.now.channel(&self.channel_id).map(|c| c.main_agent);
            self.models.tab = match main {
                Some(agent) if self.models.starred.is_empty() => Tab::Of(agent),
                _ => Tab::Starred,
            };
            self.start_list(window, cx);
            self.learn_effort(window, cx);
        } else {
            self.focus(window, cx);
        }
        cx.notify();
    }

    /// What is offered for the chosen model may not be known yet.
    fn learn_effort(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = State::get(cx);
        let Some(channel) = state.now.channel(&self.channel_id) else {
            return;
        };
        let kind = channel.main_agent;
        let known = running(channel, state.now.options.get(&kind)).efforts;
        if known.is_none() && !self.models.asking.contains(&kind) {
            let model = channel.main_model.clone();
            self.ask_agent(kind, model, window, cx);
        }
    }

    pub(super) fn on_model_search(
        &mut self,
        _: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => {
                self.models.at = 0;
                self.models.scroll.set_offset(Point::default());
                cx.notify();
            }
            InputEvent::PressEnter { .. } if self.models.open => {
                self.choose_nth(self.models.at, window, cx);
                self.open_models(false, window, cx);
            }
            _ => {}
        }
    }

    /// Shows all of the tab, from the model that is in use.
    fn start_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.models.search.update(cx, |search, cx| {
            search.set_value("", window, cx);
            search.focus(window, cx);
        });
        let current = self.current_model(&State::get(cx).now);
        let mut choices = self.model_choices(cx).into_iter();
        let used = choices.position(|(kind, offer)| Some((kind, offer.value)) == current);
        self.models.at = used.unwrap_or_default();
        self.models.scroll.set_offset(Point::default());
        self.models.scroll.scroll_to_item(self.models.at);
    }

    fn turn_to(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        self.models.tab = tab;
        self.start_list(window, cx);
        if let Tab::Of(kind) = tab
            && !State::get(cx).now.options.contains_key(&kind)
            && !self.models.asking.contains(&kind)
        {
            self.ask_agent(kind, None, window, cx);
        }
        cx.notify();
    }

    /// What the main agent runs with now, for telling it apart in the list.
    fn current_model(&self, now: &Snapshot) -> Option<Model> {
        let channel = now.channel(&self.channel_id)?;
        let kind = channel.main_agent;
        let model = running(channel, now.options.get(&kind)).model?;
        Some((kind, model.to_string()))
    }

    fn model_choices(&self, cx: &App) -> Vec<(AgentKind, Offer)> {
        let now = &State::get(cx).now;
        let typed = self.models.search.read(cx).value();
        let current = self.current_model(now);
        choices(now, current, self.models.tab, &self.models.starred, &typed)
    }

    fn step_model(&mut self, by: isize, cx: &mut Context<Self>) {
        let count = self.model_choices(cx).len() as isize;
        if count > 0 {
            self.models.at = (self.models.at as isize + by).rem_euclid(count) as usize;
            self.models.scroll.scroll_to_item(self.models.at);
            cx.notify();
        }
    }

    fn choose_nth(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((kind, offer)) = self.model_choices(cx).into_iter().nth(at) {
            self.models.at = at;
            self.choose_model(kind, offer.value, window, cx);
        }
    }

    fn star(&mut self, model: Model, cx: &mut Context<Self>) {
        let starred = &mut self.models.starred;
        match starred.iter().position(|one| *one == model) {
            Some(at) => _ = starred.remove(at),
            None => starred.push(model),
        }
        let json = serde_json::to_string(starred).unwrap_or_default();
        State::get(cx).engine.set_setting(STARRED, &json);
        cx.notify();
    }

    pub(super) fn model_menu(&self, room: Size<Pixels>, cx: &mut Context<Self>) -> Div {
        let now = State::get(cx).now.clone();
        let frame = div()
            .w(px(WIDTH).min(room.width - px(32.)))
            .h(px(HEIGHT).min(room.height - px(120.)))
            .flex()
            .flex_col()
            .rounded(px(12.))
            .border_1()
            .border_color(LINE_STRONG)
            .bg(RAISED)
            .shadow_lg()
            .overflow_hidden();
        let Some(channel) = now.channel(&self.channel_id) else {
            return frame;
        };
        let running = running(channel, now.options.get(&channel.main_agent));
        // While the menu is open the numbers choose a model, not a screen.
        macro_rules! nth {
            ($frame:expr, $($action:ident => $at:literal),+) => {
                $frame$(.capture_action(cx.listener(|this, _: &crate::state::$action, window, cx| {
                    this.choose_nth($at, window, cx);
                    cx.stop_propagation();
                })))+
            };
        }
        let frame =
            nth!(frame, GoInbox => 0, GoReviews => 1, GoAgents => 2, GoIssues => 3, GoPulls => 4);
        frame
            .when(self.models.permitting, |frame| {
                frame.on_any_mouse_down(cx.listener(|this, _, _, cx| {
                    this.models.permitting = false;
                    cx.notify();
                }))
            })
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                this.step_model(-1, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                this.step_model(1, cx);
                cx.stop_propagation();
            }))
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let key = &event.keystroke;
                if let Ok(nth @ 6..=9) = key.key.parse::<usize>()
                    && key.modifiers.secondary(cx)
                {
                    this.choose_nth(nth - 1, window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.rail(cx))
                    .child(self.models_list(&now, cx))
                    .child(self.reasoning(channel, &running, cx)),
            )
            .child(self.permission_bar(channel, cx))
    }

    /// The starred models, and each agent.
    fn rail(&self, cx: &mut Context<Self>) -> Div {
        let searching = !self.models.search.read(cx).value().trim().is_empty();
        let one = |id: &'static str, tab: Tab, name: &'static str, mark: AnyElement| {
            let on = self.models.tab == tab && !searching;
            row(id, false)
                .role(Role::Tab)
                .aria_label(name)
                .aria_selected(on)
                .relative()
                .flex_none()
                .justify_center()
                .size(px(34.))
                .child(mark)
                .when(on, |tab| {
                    tab.child(
                        div()
                            .absolute()
                            .right(px(-7.))
                            .top(px(7.))
                            .w(px(2.5))
                            .h(px(20.))
                            .rounded_full()
                            .bg(SEND),
                    )
                })
                .on_click(cx.listener(move |this, _, window, cx| this.turn_to(tab, window, cx)))
        };
        let on = self.models.tab == Tab::Starred && !searching;
        let star = icon(Glyph::Starred, 17., if on { TEXT } else { TEXT_MUTED });
        let agents = AgentKind::ALL.iter().map(|kind| {
            let id = kind.as_str();
            let logo = agent_logo(*kind, 18.).into_any_element();
            one(id, Tab::Of(*kind), kind.label(), logo)
        });
        let agents: Vec<_> = agents.collect();
        div()
            .flex_none()
            .w(px(RAIL))
            .h_full()
            .py(px(8.))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(6.))
            .border_r_1()
            .border_color(LINE_CARD)
            .child(one(
                "starred",
                Tab::Starred,
                "Starred",
                star.into_any_element(),
            ))
            .child(div().w(px(32.)).h(px(1.)).flex_none().bg(LINE_CARD))
            .children(agents)
    }

    fn models_list(&self, now: &Snapshot, cx: &mut Context<Self>) -> Div {
        let choices = self.model_choices(cx);
        let current = self.current_model(now);
        let typed = !self.models.search.read(cx).value().trim().is_empty();
        let note = |text: String| {
            let note = div().px(px(10.)).py(px(8.)).text_color(TEXT_MUTED);
            note.text_size(px(12.)).child(text)
        };
        let said = match self.models.tab {
            _ if typed && choices.is_empty() => Some("No model has that name".to_string()),
            _ if typed => None,
            Tab::Of(kind) if self.models.asking.contains(&kind) && choices.is_empty() => {
                Some(format!("Asking {} what it offers…", kind.label()))
            }
            Tab::Of(kind) if choices.is_empty() => {
                let error = self.models.errors.get(&kind);
                error.map(|e| format!("Could not ask {} what it offers: {e}", kind.label()))
            }
            Tab::Starred if self.models.starred.is_empty() => {
                Some("Press the star of a model to keep it here.".into())
            }
            _ => None,
        };
        let rows: Vec<_> = choices
            .into_iter()
            .enumerate()
            .map(|(at, (kind, offer))| {
                let model = (kind, offer.value.clone());
                let on = current.as_ref() == Some(&model);
                self.model_line(at, model, &offer, on, cx)
            })
            .collect();
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(8.))
                    .mx(px(12.))
                    .border_b_1()
                    .border_color(SEND)
                    .child(icon(Glyph::Search, 15., TEXT_MUTED))
                    .child(
                        // Its own `h` is for several lines only.
                        Styled::h(
                            Input::new(&self.models.search)
                                .appearance(false)
                                .aria_label("Search models"),
                            px(42.),
                        )
                        .flex_1()
                        .px(px(0.))
                        .text_size(px(14.)),
                    ),
            )
            .child(
                div()
                    .id("models")
                    .role(Role::ListBox)
                    .aria_label("Models")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.models.scroll)
                    .p(px(8.))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .children(rows)
                    .children(said.map(note)),
            )
    }

    fn model_line(
        &self,
        at: usize,
        model: Model,
        offer: &Offer,
        on: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let starred = self.models.starred.contains(&model);
        let group = SharedString::from(format!("model-{at}"));
        let name = model_name(offer);
        let is_usual = offer.value == "default";
        let (glyph, color) = match starred {
            true => (Glyph::Starred, ORANGE),
            false => (Glyph::Star, TEXT_MUTED),
        };
        let toggled = model.clone();
        let star = icon_button(
            ("star", at),
            Glyph::Star,
            if starred { "Remove the star" } else { "Star" },
        )
        .icon(glyph.kit().size(px(14.)).text_color(color))
        .size(px(24.))
        .on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            this.star(toggled.clone(), cx);
        }));
        row(("model", at), at == self.models.at)
            .role(Role::ListBoxOption)
            .aria_label(name.clone())
            .aria_selected(on)
            .group(group.clone())
            .flex_none()
            .gap(px(9.))
            .h(px(36.))
            .px(px(9.))
            .child(agent_logo(model.0, 15.))
            .child(div().min_w_0().truncate().child(name))
            .when(is_usual, |line| {
                line.child(div().flex_none().text_color(TEXT_MUTED).child("Default"))
            })
            .when(on, |line| line.child(icon(Glyph::Check, 14., TEXT_SUB)))
            .child(div().flex_1())
            .child(
                div()
                    .flex_none()
                    .when(!starred, |star| {
                        star.invisible().group_hover(group, |star| star.visible())
                    })
                    .child(star),
            )
            .when(at < 9, |line| {
                line.child(key_hint(format!("⌘{}", at + 1)).flex_none())
            })
            .on_click(cx.listener(move |this, _, window, cx| this.choose_nth(at, window, cx)))
    }

    fn reasoning(&self, channel: &Channel, running: &Running, cx: &mut Context<Self>) -> Div {
        let kind = channel.main_agent;
        let options = State::get(cx).now.options.get(&kind).cloned();
        let (model, _) = super::model::chip_words(channel, options.as_ref());
        let offers = running.efforts.map_or(&[][..], |efforts| &efforts.offers);
        let usual = running.efforts.map(|efforts| efforts.usual.clone());
        let levels = offers.iter().enumerate().map(|(at, offer)| {
            let on = Some(offer.value.as_str()) == running.effort;
            let is_usual = offer.value != "default" && usual.as_ref() == Some(&offer.value);
            let value = offer.value.clone();
            row(("effort", at), false)
                .role(Role::MenuItemRadio)
                .aria_label(effort_name(offer).to_string())
                .aria_toggled(on.into())
                .flex_none()
                .gap(px(8.))
                .h(px(34.))
                .px(px(9.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(effort_name(offer).to_string()),
                )
                .when(is_usual, |level| {
                    level.child(div().text_color(TEXT_DIM).child("Default"))
                })
                .when(on, |level| level.child(icon(Glyph::Check, 14., TEXT)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    let value = value.clone();
                    let change = |channel: &mut Channel| channel.main_effort = Some(value);
                    this.change_channel(change, window, cx);
                }))
        });
        let said = match (self.models.errors.get(&kind), running.efforts) {
            _ if self.models.asking.contains(&kind) && offers.is_empty() => Some("Asking…".into()),
            (_, Some(efforts)) if efforts.offers.is_empty() => {
                Some("This model has no levels to choose from.".to_string())
            }
            (Some(error), None) => Some(format!("Could not be read: {error}")),
            _ => None,
        };
        div()
            .flex_none()
            .w(px(REASONING))
            .h_full()
            .flex()
            .flex_col()
            .border_l_1()
            .border_color(LINE_CARD)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .h(px(43.))
                    .mx(px(12.))
                    .border_b_1()
                    .border_color(LINE_CARD)
                    .text_color(TEXT_SUB)
                    .child(div().flex_none().child("Reasoning"))
                    .child(div().min_w_0().truncate().child(model)),
            )
            .child(
                div()
                    .id("levels")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(6.))
                    .flex()
                    .flex_col()
                    .children(levels)
                    .children(said.map(|said| {
                        let said = div().px(px(9.)).py(px(8.)).child(said);
                        said.text_size(px(12.)).text_color(TEXT_MUTED)
                    })),
            )
    }

    /// What the agents that write code may do. The main agent only reads.
    fn permission_bar(&self, channel: &Channel, cx: &mut Context<Self>) -> Div {
        let open = self.models.permitting;
        let choices = Permissions::ALL.iter().map(|one| {
            let (one, on) = (*one, *one == channel.permissions);
            row(("permission", one as usize), false)
                .role(Role::MenuItemRadio)
                .aria_label(one.label())
                .aria_toggled(on.into())
                .flex_none()
                .gap(px(10.))
                .px(px(9.))
                .py(px(7.))
                .child(
                    div().flex_1().min_w_0().child(one.label()).child(
                        div()
                            .text_size(px(12.))
                            .text_color(TEXT_MUTED)
                            .child(allowed(one)),
                    ),
                )
                .when(on, |line| line.child(icon(Glyph::Check, 14., ACCENT)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.models.permitting = false;
                    this.change_channel(|channel| channel.permissions = one, window, cx);
                }))
        });
        let choices: Vec<_> = choices.collect();
        div()
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .h(px(46.))
            .px(px(12.))
            .border_t_1()
            .border_color(LINE_CARD)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .text_color(TEXT_MUTED)
                    .child(agent_logo(channel.task_agent, 13.))
                    .child("Subagents"),
            )
            .child(
                row("permissions", open)
                    .aria_label(format!("Subagents may: {}", channel.permissions.label()))
                    .aria_expanded(open)
                    .gap(px(7.))
                    .h(px(30.))
                    .px(px(9.))
                    .text_color(TEXT_SUB)
                    .child(icon(Glyph::Shield, 14., TEXT_SUB))
                    .child(channel.permissions.label())
                    .child(Glyph::ArrowDown.draw(TEXT_MUTED))
                    .on_any_mouse_down(keep_press)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.models.permitting = !this.models.permitting;
                        cx.notify();
                    })),
            )
            .when(open, |bar| {
                bar.child(
                    div()
                        .absolute()
                        .right(px(8.))
                        .bottom(px(44.))
                        .w(px(260.))
                        .p(px(6.))
                        .flex()
                        .flex_col()
                        .rounded(px(10.))
                        .border_1()
                        .border_color(LINE_STRONG)
                        .bg(RAISED)
                        .shadow_lg()
                        .occlude()
                        .on_any_mouse_down(keep_press)
                        .children(choices),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn models_are_found_across_agents() {
        let options = |names: &[&str]| AgentOptions {
            models: names
                .iter()
                .map(|name| Offer {
                    value: name.to_lowercase(),
                    name: name.to_string(),
                    description: String::new(),
                })
                .collect(),
            ..Default::default()
        };
        let now = Snapshot {
            options: [
                (AgentKind::Claude, options(&["Opus", "Haiku"])),
                (AgentKind::Codex, options(&["Large", "Small"])),
            ]
            .into(),
            ..Default::default()
        };
        let model = |kind, value: &str| (kind, value.to_string());
        let names = |tab, starred: &[Model], typed| {
            let current = Some(model(AgentKind::Claude, "opus"));
            let found = choices(&now, current, tab, starred, typed).into_iter();
            found.map(|(_, offer)| offer.name).collect::<Vec<_>>()
        };
        let small = [model(AgentKind::Codex, "small")];
        assert_eq!(names(Tab::Starred, &[], ""), ["Opus"]);
        assert_eq!(names(Tab::Starred, &small, ""), ["Opus", "Small"]);
        assert_eq!(
            names(Tab::Of(AgentKind::Codex), &[], ""),
            ["Large", "Small"]
        );
        // A search looks everywhere, by the agent's name as well.
        assert_eq!(names(Tab::Starred, &[], "codex la"), ["Large"]);
        assert_eq!(names(Tab::Of(AgentKind::Codex), &[], "hai"), ["Haiku"]);
    }
}
