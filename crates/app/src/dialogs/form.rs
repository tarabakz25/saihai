//! What the dialogs with fields have in common.

use crate::state::State;
use crate::ui::glyph::*;
use crate::ui::parts::*;
use crate::ui::theme::*;
use gpui_kit::base::FocusTrapElement as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::input::{
    IndentInline, Input, InputState, OutdentInline, Textarea, TextareaState,
};
use gpui_kit::component::radio::{Radio, RadioGroup};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use saihai_core::model::{AgentKind, Tools};

/// Where the shell draws dialogs, from the top of the window.
pub const TOP: f32 = 110.;

/// The surface every dialog is drawn on.
pub fn surface(width: f32) -> Stateful<Div> {
    div()
        .id("dialog")
        .w(px(width))
        .flex()
        .flex_col()
        .overflow_hidden()
        .bg(CARD)
        .border_1()
        .border_color(LINE_STRONG.alpha(0.8))
        .rounded(px(12.))
        .shadow(vec![BoxShadow {
            color: black().opacity(0.7),
            offset: point(px(0.), px(20.)),
            blur_radius: px(60.),
            spread_radius: px(0.),
            inset: false,
        }])
}

/// A titled dialog. Its fields scroll when the window is too low for them; an error stays in sight below them.
pub fn dialog(
    heading: impl Into<SharedString>,
    focus: &FocusHandle,
    fields: Fields,
    error: Option<SharedString>,
    footer: impl IntoElement,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let (scroll, rows) = follow_focus(fields.0.len(), window, cx);
    let rows = fields.0.into_iter().zip(rows);
    let heading = heading.into();
    surface(520.)
        .max_h(window.viewport_size().height - px(TOP + 24.))
        .role(Role::Dialog)
        .aria_label(heading.clone())
        .child(
            div()
                .h(px(48.))
                .flex_none()
                .flex()
                .items_center()
                .justify_between()
                .pl(px(18.))
                .pr(px(8.))
                .border_b_1()
                .border_color(LINE)
                .child(title(heading))
                .child(
                    icon_button("close-dialog", Glyph::Close, "Close")
                        .on_click(|_, _, cx| State::show(None, cx)),
                ),
        )
        .child(
            div()
                .id("fields")
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&scroll)
                .flex()
                .flex_col()
                .gap(px(18.))
                .p(px(18.))
                .children(
                    rows.map(|(row, focus)| div().flex_none().track_focus(&focus).child(row)),
                ),
        )
        .children(error.map(|error| {
            div()
                .flex_none()
                .px(px(18.))
                .pb(px(18.))
                .child(problem(error))
        }))
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .justify_end()
                .gap(px(8.))
                .px(px(18.))
                .py(px(12.))
                .border_t_1()
                .border_color(LINE)
                .child(footer),
        )
        .focus_trap("dialog", focus)
        .into_any_element()
}

/// The rows of a dialog, one below the other.
pub struct Fields(Vec<AnyElement>);

impl ParentElement for Fields {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.0.extend(elements);
    }
}

impl FluentBuilder for Fields {}

pub fn column() -> Fields {
    Fields(vec![])
}

#[derive(Default)]
struct Followed {
    scroll: ScrollHandle,
    rows: Vec<FocusHandle>,
    last: Option<FocusHandle>,
}

/// Keeps the row that the keyboard moved to in sight. A press must not scroll:
/// what is under the pointer would move away before the button is released.
fn follow_focus(
    count: usize,
    window: &mut Window,
    cx: &mut App,
) -> (ScrollHandle, Vec<FocusHandle>) {
    let followed = window.use_keyed_state("followed", cx, |_, _| Followed::default());
    let focused = window.focused(cx);
    followed.update(cx, |followed, cx| {
        while followed.rows.len() < count {
            followed.rows.push(cx.focus_handle());
        }
        if focused != followed.last {
            let row = followed
                .rows
                .iter()
                .position(|row| row.contains_focused(window, cx));
            if let Some(row) = row.filter(|_| window.last_input_was_keyboard()) {
                followed.scroll.scroll_to_item(row);
            }
            followed.last = focused;
        }
        (followed.scroll.clone(), followed.rows[..count].to_vec())
    })
}

/// Fields side by side.
pub fn pair(left: impl IntoElement, right: impl IntoElement) -> Div {
    let half = || div().flex_1().min_w_0();
    div()
        .flex()
        .gap(px(14.))
        .child(half().child(left))
        .child(half().child(right))
}

pub fn field(label: impl Into<SharedString>, control: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .text_color(TEXT_SUB)
                .child(label.into()),
        )
        .child(control)
}

/// A few quiet words under a field.
pub fn help(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(12.))
        .text_color(TEXT_MUTED)
        .child(text.into())
}

pub fn input(state: &Entity<InputState>, label: impl Into<SharedString>, disabled: bool) -> Input {
    // `Input::h` is for several lines only.
    Styled::h(Input::new(state), px(36.))
        .text_size(px(13.))
        .bg(RAISED)
        .aria_label(label)
        .disabled(disabled)
}

/// Several lines of text. Tab goes on to the next field, as in every form.
pub fn textarea(
    state: &Entity<TextareaState>,
    label: impl Into<SharedString>,
    disabled: bool,
) -> Div {
    div()
        .capture_action(|_: &IndentInline, window, cx| {
            window.focus_next(cx);
            cx.stop_propagation();
        })
        .capture_action(|_: &OutdentInline, window, cx| {
            window.focus_prev(cx);
            cx.stop_propagation();
        })
        .child(
            Textarea::new(state)
                .h(px(190.))
                .text_size(px(13.))
                .bg(RAISED)
                .aria_label(label)
                .disabled(disabled),
        )
}

/// What went wrong, where it can be read next to what was entered.
fn problem(text: impl Into<SharedString>) -> Stateful<Div> {
    let text = text.into();
    div()
        .id("problem")
        .role(Role::Alert)
        .aria_label(text.clone())
        .flex()
        .gap(px(8.))
        .p(px(10.))
        .rounded(px(7.))
        .bg(RED.alpha(0.08))
        .border_1()
        .border_color(RED.alpha(0.3))
        .child(div().pt(px(3.)).child(Glyph::Failed.draw(RED)))
        .child(
            div()
                .id("reason")
                .flex_1()
                .min_w_0()
                .max_h(px(120.))
                .overflow_y_scroll()
                .child(text),
        )
}

/// Something to know before going on.
pub fn warning(text: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .gap(px(8.))
        .text_color(TEXT_SOFT)
        .child(div().pt(px(3.)).child(Glyph::Waiting.draw(ORANGE)))
        .child(div().flex_1().min_w_0().child(text.into()))
}

pub fn radio(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Radio {
    Radio::new(id)
        .label(label.into())
        .small()
        .text_size(px(13.))
}

/// Claude Code or Codex, saying which of them is missing.
pub fn agents(
    id: &'static str,
    chosen: AgentKind,
    tools: &Tools,
    disabled: bool,
    choose: impl Fn(AgentKind, &mut Window, &mut App) + 'static,
) -> RadioGroup {
    RadioGroup::horizontal(id)
        .gap(px(18.))
        .disabled(disabled)
        .selected_index(AgentKind::ALL.iter().position(|kind| *kind == chosen))
        .children(AgentKind::ALL.iter().map(|kind| {
            let missing = if is_missing(*kind, tools) {
                " (not installed)"
            } else {
                ""
            };
            radio((id, *kind as usize), format!("{}{missing}", kind.label()))
        }))
        .on_change(move |index, window, cx| choose(AgentKind::ALL[*index], window, cx))
}

pub fn is_missing(kind: AgentKind, tools: &Tools) -> bool {
    let found = match kind {
        AgentKind::Claude => &tools.claude,
        AgentKind::Codex => &tools.codex,
    };
    tools.checked && found.is_none()
}

/// What to install before the chosen agents can work.
pub fn missing_agents(chosen: [AgentKind; 2], tools: &Tools) -> Option<String> {
    let kind = chosen.into_iter().find(|kind| is_missing(*kind, tools))?;
    Some(format!(
        "{} is not installed. Install the {} command and sign in to it once; until then the channel cannot use it.",
        kind.label(),
        kind.as_str()
    ))
}

pub fn cancel(label: &'static str) -> impl IntoElement {
    secondary("cancel", label).on_click(|_, _, cx| State::show(None, cx))
}

/// A row with a switch-like control at its end.
pub fn setting(label: &'static str, detail: &'static str, control: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(16.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(TEXT_SUB)
                        .child(label),
                )
                .child(help(detail)),
        )
        .child(div().flex_none().child(control))
}

// ---- Dialogs that outlive being closed ----

/// The last dialog of a kind, and the window it belongs to.
struct Kept<T: 'static>(Entity<T>, AnyWindowHandle);
impl<T> Global for Kept<T> {}

/// The dialog as it was closed if that is `worth` keeping, or a new one.
pub fn reopen<T: 'static>(
    window: &mut Window,
    cx: &mut App,
    worth: impl FnOnce(&T, &App) -> bool,
    build: impl FnOnce(&mut Window, &mut Context<T>) -> T,
) -> Entity<T> {
    let here = window.window_handle();
    let kept = cx
        .try_global::<Kept<T>>()
        .filter(|kept| kept.1 == here)
        .map(|kept| kept.0.clone());
    let dialog = match kept.filter(|dialog| worth(dialog.read(cx), cx)) {
        Some(dialog) => dialog,
        None => cx.new(|cx| build(window, cx)),
    };
    cx.set_global(Kept(dialog.clone(), here));
    dialog
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use std::prelude::v1::test;

    #[test]
    fn an_agent_is_missing_only_once_looked_for() {
        let mut tools = Tools::default();
        assert_eq!(
            missing_agents([AgentKind::Claude, AgentKind::Codex], &tools),
            None
        );
        tools.checked = true;
        tools.claude = Some("2".into());
        assert_eq!(missing_agents([AgentKind::Claude; 2], &tools), None);
        let said = missing_agents([AgentKind::Claude, AgentKind::Codex], &tools).unwrap();
        assert!(said.starts_with("Codex is not installed. Install the codex command"));
    }
}
