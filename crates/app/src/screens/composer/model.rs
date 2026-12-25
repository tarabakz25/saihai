//! Which model the main agent uses, and how much effort it takes: the chip in
//! the message box that says so.

use super::*;
use gpui_kit::component::Selectable as _;
use gpui_kit::component::popover::Popover;
use std::collections::HashSet;

/// Agents that were asked what they offer since the app started.
#[derive(Default)]
struct Asked(HashSet<AgentKind>);
impl Global for Asked {}

/// A model as the chip names it. An agent's own default says in its
/// description which model that is.
pub fn model_name(offer: &Offer) -> String {
    let named = offer.description.split(['·', ',', '(']).next();
    match named.map(str::trim).filter(|name| !name.is_empty()) {
        Some(name) if offer.value == "default" => name.into(),
        _ => offer.name.clone(),
    }
}

/// Agents name this one after its value.
pub fn effort_name(offer: &Offer) -> &str {
    match offer.value.as_str() {
        "xhigh" => "Extra High",
        _ => &offer.name,
    }
}

/// What a channel's main agent runs with, as far as it is known.
pub struct Running<'a> {
    pub model: Option<&'a str>,
    pub efforts: Option<&'a Efforts>,
    pub effort: Option<&'a str>,
}

pub fn running<'a>(channel: &'a Channel, options: Option<&'a AgentOptions>) -> Running<'a> {
    let usual = options.map(|options| options.usual.as_str());
    let model = channel.main_model.as_deref().or(usual);
    let efforts = options.and_then(|options| options.efforts.get(model?));
    let chosen = channel.main_effort.as_deref();
    // Another model may not have the effort that was chosen for the last.
    let chosen = chosen.filter(|value| {
        efforts.is_none_or(|efforts| efforts.offers.iter().any(|offer| offer.value == *value))
    });
    let usual = efforts.map(|efforts| efforts.usual.as_str());
    let usual = usual.filter(|usual| !usual.is_empty());
    Running {
        model,
        efforts,
        effort: chosen.or(usual),
    }
}

/// The words of the chip: the model, and the effort when it is not simply
/// the model's own.
pub fn chip_words(channel: &Channel, options: Option<&AgentOptions>) -> (String, Option<String>) {
    let now = running(channel, options);
    let offer = options.and_then(|options| {
        let mut models = options.models.iter();
        models.find(|offer| Some(offer.value.as_str()) == now.model)
    });
    let model = match (offer, now.model) {
        (Some(offer), _) => model_name(offer),
        (None, Some(model)) => model.into(),
        (None, None) => channel.main_agent.label().into(),
    };
    let effort = now.effort.filter(|value| *value != "default").map(|value| {
        let mut offers = now.efforts.into_iter().flat_map(|efforts| &efforts.offers);
        let offer = offers.find(|offer| offer.value == value);
        offer.map_or(value, effort_name).into()
    });
    (model, effort)
}

impl Composer {
    /// Asks the channel's agent what it offers, once while the app runs.
    pub(super) fn learn_models(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(kind) = self.channel(cx).map(|channel| channel.main_agent) else {
            return;
        };
        if cx.default_global::<Asked>().0.insert(kind) {
            self.ask_agent(kind, None, window, cx);
        }
    }

    pub(super) fn ask_agent(
        &mut self,
        kind: AgentKind,
        model: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.models.asking.insert(kind);
        self.models.errors.remove(&kind);
        let engine = State::get(cx).engine.clone();
        let this = cx.weak_entity();
        let work = async move { engine.learn_options(kind, model).await };
        State::attempt(window, cx, work, move |result, _, cx| {
            let _ = this.update(cx, |this, cx| {
                this.models.asking.remove(&kind);
                if let Err(error) = result {
                    this.models.errors.insert(kind, format!("{error:#}"));
                }
                cx.notify();
            });
        });
    }

    pub(super) fn change_channel(
        &mut self,
        change: impl FnOnce(&mut Channel),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(mut channel) = self.channel(cx).cloned() else {
            return;
        };
        change(&mut channel);
        if let Err(error) = State::get(cx).engine.update_channel(channel) {
            State::complain(&error, window, cx);
        }
        cx.notify();
    }

    /// Goes on with another model, which may be another agent's: that one is
    /// told what was said before.
    pub(super) fn choose_model(
        &mut self,
        kind: AgentKind,
        model: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = State::get(cx);
        let Some(channel) = state.now.channel(&self.channel_id) else {
            return;
        };
        let options = state.now.options.get(&kind);
        let known = options.and_then(|options| options.efforts.get(&model));
        let has = |effort: &String| {
            known.is_none_or(|known| known.offers.iter().any(|offer| offer.value == *effort))
        };
        let same_agent = channel.main_agent == kind;
        let effort = channel.main_effort.clone().filter(has);
        // Agents name their levels differently, so an unknown one is dropped.
        let effort = effort.filter(|_| same_agent || known.is_some());
        if known.is_none() {
            self.ask_agent(kind, Some(model.clone()), window, cx);
        }
        let change = |channel: &mut Channel| {
            channel.main_agent = kind;
            channel.main_model = Some(model);
            channel.main_effort = effort;
        };
        self.change_channel(change, window, cx);
    }

    pub(super) fn model_chip(&self, cx: &mut Context<Self>) -> Option<Popover> {
        let state = State::get(cx);
        let channel = state.now.channel(&self.channel_id)?;
        let options = state.now.options.get(&channel.main_agent);
        let (model, effort) = chip_words(channel, options);
        let said = match &effort {
            Some(effort) => format!("Model and effort: {model}, {effort}"),
            None => format!("Model and effort: {model}"),
        };
        let trigger = Button::new("model")
            .ghost()
            .h(px(32.))
            .px(px(8.))
            .rounded(px(8.))
            .selected(self.models.open)
            .accessibility_label(said)
            .tooltip("Model and effort of the main agent")
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .whitespace_nowrap()
                    .child(agent_logo(channel.main_agent, 14.))
                    .child(div().text_color(TEXT).child(model))
                    .children(effort.map(|effort| div().text_color(TEXT_MUTED).child(effort))),
            );
        let (this, that) = (cx.entity(), cx.entity());
        Some(
            Popover::new("model-menu")
                .anchor(Anchor::BottomRight)
                .appearance(false)
                .open(self.models.open)
                .track_focus(&self.models.search().focus_handle(cx))
                .on_open_change(move |open, window, cx| {
                    that.update(cx, |this, cx| this.open_models(*open, window, cx));
                })
                .trigger(trigger)
                .content(move |_, window, cx| {
                    let room = window.viewport_size();
                    this.update(cx, |this, cx| this.model_menu(room, cx))
                }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn offer(value: &str, name: &str, description: &str) -> Offer {
        Offer {
            value: value.into(),
            name: name.into(),
            description: description.into(),
        }
    }

    fn channel(model: Option<&str>, effort: Option<&str>) -> Channel {
        Channel {
            id: "c".into(),
            name: "app".into(),
            repo_path: "/app".into(),
            repo_slug: None,
            base_branch: "main".into(),
            main_agent: AgentKind::Claude,
            task_agent: AgentKind::Claude,
            main_model: model.map(Into::into),
            main_effort: effort.map(Into::into),
            task_model: None,
            max_agents: 1,
            plan_approval: PlanApproval::Multiple,
            permissions: Permissions::Auto,
            auto_pr: true,
            created_at: 0,
        }
    }

    #[test]
    fn the_chip_says_what_the_agent_runs_with() {
        let efforts = Efforts {
            offers: vec![offer("default", "Default", ""), offer("high", "High", "")],
            usual: "default".into(),
        };
        let options = AgentOptions {
            models: vec![
                offer("default", "Default (recommended)", "Opus 5.6"),
                offer("haiku", "Haiku 5.5", ""),
            ],
            usual: "default".into(),
            efforts: [
                ("default".to_string(), efforts),
                ("haiku".to_string(), Efforts::default()),
            ]
            .into(),
        };
        let words = |model, effort, options| chip_words(&channel(model, effort), options);
        let some = |text: &str| Some(text.to_string());
        assert_eq!(words(None, None, None), ("Claude Code".into(), None));
        assert_eq!(
            words(Some("x"), Some("low"), None),
            ("x".into(), some("low"))
        );
        let options = Some(&options);
        assert_eq!(words(None, None, options), ("Opus 5.6".into(), None));
        assert_eq!(
            words(None, Some("high"), options),
            ("Opus 5.6".into(), some("High"))
        );
        // This model has no efforts to choose from.
        assert_eq!(
            words(Some("haiku"), Some("high"), options),
            ("Haiku 5.5".into(), None)
        );
    }
}
