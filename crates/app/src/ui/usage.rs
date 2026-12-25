//! The ring in a message box: how full the conversation is and, once it is
//! pressed, how much of the plan is used as well.

use super::glyph::*;
use super::parts::*;
use super::theme::*;
use crate::state::State;
use chrono::{DateTime, Local, TimeZone};
use gpui_kit::component::Selectable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::TextareaState;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::progress::ProgressCircle;
use gpui_kit::*;
use saihai_core::model::*;

const WIDTH: f32 = 380.;

type Whose = Box<dyn Fn(&Snapshot) -> Option<(AgentKind, Option<Session>)>>;

pub struct UsageMenu {
    /// The agent that is written to, and its conversation.
    whose: Whose,
    /// Where the person writes, and goes on writing afterwards.
    input: Entity<TextareaState>,
    open: bool,
    asking: bool,
    /// No agent was running that could have been asked.
    asleep: bool,
    error: Option<String>,
}

impl UsageMenu {
    pub fn new(
        input: &Entity<TextareaState>,
        whose: impl Fn(&Snapshot) -> Option<(AgentKind, Option<Session>)> + 'static,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&State::entity(cx), |_, _, cx| cx.notify())
            .detach();
        Self {
            whose: Box::new(whose),
            input: input.clone(),
            open: false,
            asking: false,
            asleep: false,
            error: None,
        }
    }

    fn turn(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.open = open;
        if open {
            self.ask(window, cx);
        } else {
            self.input.update(cx, |input, cx| input.focus(window, cx));
        }
        cx.notify();
    }

    fn ask(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = State::get(cx);
        let Some((kind, _)) = (self.whose)(&state.now) else {
            return;
        };
        if self.asking {
            return;
        }
        self.asking = true;
        self.error = None;
        let engine = state.engine.clone();
        let this = cx.weak_entity();
        let work = async move { engine.refresh_quota(kind).await };
        State::attempt(window, cx, work, move |result, _, cx| {
            let _ = this.update(cx, |this, cx| {
                this.asking = false;
                match result {
                    Ok(asked) => this.asleep = !asked,
                    Err(error) => this.error = Some(format!("{error:#}")),
                }
                cx.notify();
            });
        });
    }

    fn panel(&self, room: Size<Pixels>, cx: &App) -> Div {
        let now = &State::get(cx).now;
        let frame = div()
            .w(px(WIDTH).min(room.width - px(32.)))
            .p(px(16.))
            .flex()
            .flex_col()
            .gap(px(14.))
            .rounded(px(12.))
            .border_1()
            .border_color(LINE_STRONG)
            .bg(RAISED)
            .shadow_lg();
        let Some((kind, session)) = (self.whose)(now) else {
            return frame;
        };
        frame
            .child(caption("This conversation"))
            .child(context(kind, session.as_ref()))
            .child(div().h(px(1.)).bg(LINE_CARD))
            .child(self.plan(kind, now.quota.get(&kind)))
    }

    fn plan(&self, kind: AgentKind, quota: Option<&Quota>) -> Div {
        let agent = kind.label();
        let account = quota.and_then(|quota| quota.account.as_deref());
        let heading = match account {
            Some(account) => format!("Plan usage limits · {account}"),
            None => "Plan usage limits".into(),
        };
        let limits = quota.map(|quota| quota.limits.as_deref());
        let said = match limits {
            Some(Some([])) => Some(format!(
                "Not available: {agent} names no limits for this account. An API key has none."
            )),
            Some(None) => Some(format!("Not available: this {agent} does not say.")),
            None if self.asking => Some(format!("Asking {agent}…")),
            None if self.error.is_some() => None,
            None => Some(format!("Not known yet. {agent} says it while it works.")),
            Some(Some(_)) => None,
        };
        let limits = limits.flatten().unwrap_or_default();
        let moment = now();
        let as_of = quota.and_then(|quota| local(quota.read_at));
        let as_of = as_of.map(|at| match (self.asking, self.asleep) {
            (true, _) => "Updating…".to_string(),
            (_, true) => format!(
                "As of {}. {agent} says more while it works.",
                clock(at, Local::now())
            ),
            _ => format!("As of {}", clock(at, Local::now())),
        });
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(caption(heading))
            .children(
                limits
                    .iter()
                    .enumerate()
                    .map(|(at, limit)| line(at, limit, moment)),
            )
            .children(said.map(quiet))
            .children(
                self.error
                    .as_ref()
                    .map(|error| quiet(format!("Could not be read: {error}"))),
            )
            .children(as_of.map(quiet))
    }
}

impl Render for UsageMenu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let whose = (self.whose)(&State::get(cx).now);
        let share = whose.and_then(|(_, session)| share(session.as_ref()?));
        let label = match share {
            Some(share) => format!("Usage: {} of the context window", percent(share)),
            None => "Usage: context not known yet".into(),
        };
        let ring = ProgressCircle::new("context-ring")
            .value(share.unwrap_or_default() as f32)
            .color(ACCENT)
            .with_size(px(16.))
            .size(px(16.));
        let trigger = Button::new("usage")
            .ghost()
            .size(px(32.))
            .p_0()
            .rounded(px(8.))
            .selected(self.open)
            .accessibility_label(label.clone())
            .tooltip(label)
            .child(ring);
        let (this, that) = (cx.entity(), cx.entity());
        Popover::new("usage-menu")
            .anchor(Anchor::BottomRight)
            .appearance(false)
            .open(self.open)
            .on_open_change(move |open, window, cx| {
                that.update(cx, |this, cx| this.turn(*open, window, cx));
            })
            .trigger(trigger)
            .content(move |_, window, cx| this.read(cx).panel(window.viewport_size(), cx))
    }
}

fn quiet(text: String) -> Div {
    div().text_size(px(12.)).text_color(TEXT_MUTED).child(text)
}

fn bar(percent: f64, color: Color) -> Div {
    let share = (percent / 100.).clamp(0., 1.) as f32;
    div()
        .h(px(4.))
        .w_full()
        .rounded_full()
        .bg(LINE_CARD)
        .child(div().h_full().w(relative(share)).rounded_full().bg(color))
}

/// A name, what there is to say about it, and the share at the end.
fn head(name: String, about: Option<String>, share: Option<String>) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .child(div().flex_1().min_w_0().truncate().child(name))
        .children(about.map(|about| div().flex_none().text_color(TEXT_MUTED).child(about)))
        .children(share.map(|share| {
            let share = div().flex_none().min_w(px(32.)).text_right().child(share);
            share.font_weight(FontWeight::MEDIUM)
        }))
}

fn context(kind: AgentKind, session: Option<&Session>) -> Stateful<Div> {
    let block = div()
        .id("context")
        .role(Role::Group)
        .flex()
        .flex_col()
        .gap(px(7.));
    let known = session.and_then(|session| Some((session, share(session)?)));
    let Some((session, share)) = known else {
        let said = format!(
            "Context not known yet. {} says it with its next answer.",
            kind.label()
        );
        return block.aria_label(said.clone()).child(quiet(said));
    };
    let (used, size) = (session.tokens_used, session.context_size);
    let about = format!("{} of {} tokens", tokens(used), tokens(size));
    let free = format!("{} free", tokens(size.saturating_sub(used)));
    block
        .aria_label(format!("Context: {about}, {}, {free}", percent(share)))
        .child(head("Context".into(), Some(about), Some(percent(share))))
        .child(bar(share, ACCENT))
        .child(quiet(free))
}

fn line(at: usize, limit: &Limit, now: Millis) -> Stateful<Div> {
    // What was used of a window that is over says nothing about the new one.
    let over = limit.resets_at.is_some_and(|at| at <= now);
    let used = limit.used_percent.filter(|_| !over);
    let resets = match (over, limit.resets_at.and_then(local)) {
        (true, _) => Some("Has reset since".to_string()),
        (_, Some(at)) => Some(resets(at, Local::now())),
        _ => None,
    };
    let state = if over { LimitState::Fine } else { limit.state };
    let (color, warning) = match state {
        LimitState::Fine => (ACCENT, None),
        LimitState::Warning => (ORANGE, Some((Glyph::Warning, "Almost used up"))),
        LimitState::Exceeded => (RED, Some((Glyph::Failed, "Limit reached"))),
    };
    let share = match used {
        Some(used) => Some(percent(used)),
        None if over => None,
        None => Some("Not said".into()),
    };
    let mut words = vec![limit.name.clone()];
    words.extend(used.map(|used| format!("{} used", percent(used))));
    words.extend(warning.map(|(_, word)| word.to_string()));
    words.extend(resets.clone());
    div()
        .id(("limit", at))
        .role(Role::Group)
        .aria_label(words.join(", "))
        .flex()
        .flex_col()
        .gap(px(7.))
        .child(head(limit.name.clone(), resets, share))
        .children(used.map(|used| bar(used, color)))
        .children(warning.map(|(glyph, word)| {
            div()
                .flex()
                .items_center()
                .gap(px(5.))
                .text_size(px(12.))
                .text_color(color)
                .child(icon(glyph, 13., color))
                .child(word)
        }))
}

/// How full a conversation is, once its agent has said so. One that began
/// is never empty, so zero only means that nothing was said.
fn share(session: &Session) -> Option<f64> {
    let known = session.tokens_used > 0 && session.context_size > 0;
    known.then(|| session.tokens_used as f64 * 100. / session.context_size as f64)
}

/// "940", "62k" or "1.2M".
pub fn tokens(n: u64) -> String {
    match n {
        0..1000 => n.to_string(),
        1000..999_500 => format!("{}k", (n + 500) / 1000),
        _ => {
            let millions = format!("{:.1}", n as f64 / 1e6);
            format!("{}M", millions.trim_end_matches(".0"))
        }
    }
}

/// Never rounds to nothing or to everything.
fn percent(used: f64) -> String {
    match used {
        used if used > 0. && used < 1. => "<1%".into(),
        used if used > 99. && used < 100. => "99%".into(),
        used => format!("{used:.0}%"),
    }
}

fn local(at: Millis) -> Option<DateTime<Local>> {
    Some(DateTime::from_timestamp_millis(at)?.with_timezone(&Local))
}

/// "10:20 PM" today, "Sun 8:00 PM" within a week of now, or "Jan 3, 8:00 PM".
fn clock<Z: TimeZone<Offset: std::fmt::Display>>(at: DateTime<Z>, now: DateTime<Z>) -> String {
    let days = (at.date_naive() - now.date_naive()).num_days();
    let format = match days {
        0 => "%-I:%M %p",
        -6..=6 => "%a %-I:%M %p",
        _ => "%b %-d, %-I:%M %p",
    };
    at.format(format).to_string()
}

fn resets<Z: TimeZone<Offset: std::fmt::Display>>(at: DateTime<Z>, now: DateTime<Z>) -> String {
    let today = at.date_naive() == now.date_naive();
    let on = if today { "at " } else { "" };
    format!("Resets {on}{}", clock(at, now))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn rounds_tokens() {
        assert_eq!(
            [0, 940, 62_400, 200_000, 999_499].map(tokens),
            ["0", "940", "62k", "200k", "999k"]
        );
        assert_eq!(
            [999_500, 1_000_000, 1_240_000].map(tokens),
            ["1M", "1M", "1.2M"]
        );
    }

    #[test]
    fn little_is_not_nothing() {
        assert_eq!(
            [0., 0.2, 14.4, 99.7, 100., 104.].map(percent),
            ["0%", "<1%", "14%", "99%", "100%", "104%"]
        );
    }

    #[test]
    fn says_when_a_limit_resets() {
        let at = |time| DateTime::parse_from_rfc3339(time).unwrap();
        let now = at("2026-12-25T18:30:00+09:00");
        for (time, said) in [
            ("2026-12-25T22:20:00+09:00", "Resets at 10:20 PM"),
            ("2026-12-26T00:05:00+09:00", "Resets Sat 12:05 AM"),
            ("2026-12-27T20:00:00+09:00", "Resets Sun 8:00 PM"),
            // The same weekday would read as today.
            ("2027-01-01T20:00:00+09:00", "Resets Jan 1, 8:00 PM"),
        ] {
            assert_eq!(resets(at(time), now), said);
        }
    }

    #[test]
    fn a_context_nobody_spoke_of_is_not_empty() {
        let session = |tokens_used, context_size| Session {
            id: "s".into(),
            channel_id: "c".into(),
            task_id: None,
            agent: AgentKind::Claude,
            agent_session_id: None,
            tokens_used,
            context_size,
            created_at: 0,
        };
        assert_eq!(share(&session(0, 0)), None);
        assert_eq!(share(&session(0, 200_000)), None);
        assert_eq!(share(&session(50_000, 200_000)), Some(25.));
    }
}
