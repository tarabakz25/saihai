//! Small pieces shared by the screens.

use super::glyph::{Glyph, agent_logo, icon};
use super::prose::Prose;
use super::theme::*;
use crate::state::{State, ToggleDetails, ToggleSidebar};
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use saihai_core::model::{Task, *};
use std::cell::Cell;
use std::rc::Rc;

// ---- Buttons ----

/// The one thing a card or page most wants pressed.
pub fn primary(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    Button::new(id)
        .primary()
        .label(label)
        .h(px(32.))
        .px(px(13.))
        .font_weight(FontWeight::SEMIBOLD)
}

pub fn secondary(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    Button::new(id)
        .outline()
        .label(label)
        .h(px(32.))
        .px(px(12.))
        .font_weight(FontWeight::MEDIUM)
}

/// Without a frame until the pointer is over it.
pub fn ghost(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    Button::new(id).ghost().label(label).h(px(30.)).px(px(10.))
}

pub fn icon_button(
    id: impl Into<ElementId>,
    glyph: Glyph,
    label: impl Into<SharedString>,
) -> Button {
    let label = label.into();
    Button::new(id)
        .ghost()
        .icon(glyph.kit().with_size(px(16.)).text_color(TEXT_SUB))
        .size(px(32.))
        .accessibility_label(label.clone())
        .tooltip(label)
}

/// Sends the text it stands beside. `ready` is false while there is nothing to
/// send.
pub fn send_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    ready: bool,
    cx: &App,
) -> Button {
    let label = label.into();
    Button::new(id)
        .custom(
            ButtonCustomVariant::new(cx)
                .color(SEND.into())
                .hover(SEND.alpha(0.85))
                .active(SEND.alpha(0.7))
                .foreground(white()),
        )
        // The variant alone would only be tinted.
        .bg(SEND)
        .accessibility_label(label.clone())
        .tooltip(label)
        .icon(Glyph::Send.kit().size(px(16.)).text_color(white()))
        .size(px(32.))
        .p_0()
        .rounded(px(16.))
        .disabled(!ready)
        .opacity(if ready { 1. } else { 0.45 })
}

/// `busy` keeps a button from being pressed twice while its work is under way.
pub fn while_busy(button: Button, busy: bool) -> Button {
    button.loading(busy).disabled(busy)
}

// ---- Frames ----

/// The rounded panel every screen is drawn on.
pub fn panel() -> Div {
    div()
        .size_full()
        .flex()
        .overflow_hidden()
        .bg(PANEL)
        .border_1()
        .border_color(LINE)
        .rounded(px(10.))
}

/// The bar at the top of a screen. It offers the sidebar when that is closed.
pub fn header(cx: &App) -> Div {
    let hidden = !State::get(cx).sidebar_open;
    div()
        .h(px(48.))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(12.))
        .pl(px(24.))
        .pr(px(18.))
        .border_b_1()
        .border_color(LINE)
        .when(hidden, |bar| {
            bar.pl(px(76.)).child(
                icon_button("open-sidebar", Glyph::Sidebar, "Open sidebar ⌘B")
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(ToggleSidebar), cx)),
            )
        })
}

/// Opens and closes what is shown to the right.
pub fn details_button(cx: &App) -> Button {
    let label = if State::get(cx).details_open {
        "Close details ⌥⌘B"
    } else {
        "Open details ⌥⌘B"
    };
    icon_button("toggle-details", Glyph::SidebarRight, label)
        .on_click(|_, window, cx| window.dispatch_action(Box::new(ToggleDetails), cx))
}

pub fn title(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(14.))
        .font_weight(FontWeight::SEMIBOLD)
        .truncate()
        .child(text.into())
}

/// A quiet heading over a group of things.
pub fn caption(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(TEXT_MUTED)
        .child(text.into())
}

pub fn card() -> Div {
    div()
        .bg(CARD)
        .border_1()
        .border_color(LINE_CARD)
        .rounded(px(10.))
        .overflow_hidden()
}

/// A label with its value at the other end of the line.
pub fn fact(label: impl Into<SharedString>, value: impl IntoElement) -> Div {
    div()
        .flex()
        .justify_between()
        .gap(px(8.))
        .child(div().flex_none().text_color(TEXT_SUB).child(label.into()))
        .child(div().min_w_0().truncate().child(value))
}

/// Goes on top of a list, to keep its scrollbar true. A list forgets the
/// heights of its entries when its width changes, and what it has not drawn
/// yet would count for nothing: the bar would stand near the end all along.
/// `each` is about how high an entry is, `width` what the list had last.
pub fn keep_heights(list: &ListState, each: Pixels, width: &Rc<Cell<Pixels>>) -> impl IntoElement {
    let (list, width) = (list.clone(), width.clone());
    let measure = move |bounds: Bounds<Pixels>, _: &mut Window, _: &mut App| {
        if width.replace(bounds.size.width) != bounds.size.width {
            guess_heights(&list, each);
        }
    };
    canvas(measure, |_, _, _, _| {}).absolute().size_full()
}

/// Gives the entries a list has not drawn yet a height.
pub fn guess_heights(list: &ListState, each: Pixels) {
    // Entries it has drawn keep theirs.
    let _ = list.clone().with_uniform_item_height(each);
}

/// An agent's logo and name.
pub fn agent(agent: AgentKind) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .child(agent_logo(agent, 14.))
        .child(agent.label())
}

pub fn empty(heading: impl Into<SharedString>, detail: impl Into<SharedString>) -> Div {
    div()
        .flex_1()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .p(px(32.))
        .child(
            div()
                .text_size(px(14.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(heading.into()),
        )
        .child(
            div()
                .max_w(px(380.))
                .text_center()
                .text_color(TEXT_MUTED)
                .child(detail.into()),
        )
}

/// Text in the code font.
pub fn mono(text: impl Into<SharedString>) -> Div {
    div()
        .font_family(MONO)
        .text_size(px(12.))
        .child(text.into())
}

/// Markdown written by an agent or a person. It can be selected and copied.
pub fn markdown(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Prose {
    Prose::new(id, text)
}

/// The first line that says something, for places without room for more.
/// Marks around code would only show as marks there.
pub fn one_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
        .replace('`', "")
}

/// A tab with an optional count, as at the top of the inbox.
pub fn tab(id: impl Into<ElementId>, label: impl Into<SharedString>, selected: bool) -> Button {
    ghost(id, label)
        .aria_selected(selected)
        .font_weight(FontWeight::MEDIUM)
        .text_color(if selected { TEXT } else { TEXT_SUB })
        .when(selected, |tab| tab.bg(SELECTED))
}

/// A key, as printed on the keyboard.
pub fn key_hint(key: impl Into<SharedString>) -> Div {
    div()
        .px(px(5.))
        .h(px(18.))
        .flex()
        .items_center()
        .rounded(px(4.))
        .border_1()
        .border_color(LINE_CARD)
        .text_size(px(11.))
        .text_color(TEXT_MUTED)
        .child(key.into())
}

// ---- GitHub ----

pub fn item_look(kind: ItemKind, state: ItemState) -> (Glyph, Color) {
    match (kind, state) {
        (ItemKind::Issue, ItemState::Open) => (Glyph::Issue, GREEN),
        (ItemKind::Issue, _) => (Glyph::IssueClosed, MAUVE),
        (ItemKind::PullRequest, ItemState::Open) => (Glyph::Pull, BLUE),
        (ItemKind::PullRequest, ItemState::Merged) => (Glyph::Merged, MAUVE),
        (ItemKind::PullRequest, ItemState::Closed) => (Glyph::Pull, RED),
    }
}

/// An issue or pull request attached to a message.
pub fn reference(item: &RefSnapshot, cx: &App) -> Div {
    let state = State::get(cx);
    let now = state.now.item(&item.repo, item.number);
    let (_, color) = item_look(item.kind, now.map_or(item.state, |i| i.state));
    let newer = now.is_some_and(|i| i.updated_at > item.updated_at);
    div()
        .flex()
        .items_center()
        .gap(px(5.))
        .max_w(px(260.))
        .h(px(22.))
        .px(px(8.))
        .rounded(px(5.))
        .bg(PANEL)
        .text_color(color)
        .child(
            div()
                .min_w_0()
                .truncate()
                .child(format!("#{} {}", item.number, item.title)),
        )
        // It has changed on GitHub since it was attached.
        .when(newer, |chip| {
            chip.child(div().size(px(6.)).flex_none().rounded_full().bg(ORANGE))
        })
}

// ---- Tasks ----

pub struct TaskLook {
    pub glyph: Glyph,
    pub color: Color,
    pub label: &'static str,
}

/// A channel's tasks that got an agent: what is under way, then what ended
/// last.
pub fn launched<'a>(now: &'a Snapshot, channel_id: &str) -> Vec<&'a Task> {
    let mut tasks: Vec<&Task> = now
        .tasks
        .iter()
        .rev()
        .filter(|task| task.channel_id == channel_id && task.session_id.is_some())
        .collect();
    tasks.sort_by_key(|task| match task.status {
        TaskStatus::Waiting => 0,
        TaskStatus::Running | TaskStatus::Pending => 1,
        TaskStatus::Review => 2,
        TaskStatus::Done | TaskStatus::Failed => 3,
    });
    tasks
}

/// How a task's state is shown everywhere.
pub fn task_look(now: &Snapshot, task: &Task) -> TaskLook {
    let look = |glyph, color, label| TaskLook {
        glyph,
        color,
        label,
    };
    match task.status {
        TaskStatus::Pending => {
            let undecided = now.plans.iter().any(|plan| {
                Some(&plan.id) == task.plan_id.as_ref() && plan.status == PlanStatus::Pending
            });
            look(
                Glyph::Queued,
                TEXT_MUTED,
                if undecided { "Not started" } else { "Queued" },
            )
        }
        TaskStatus::Running => look(Glyph::Running, ACCENT, "Running"),
        TaskStatus::Waiting => {
            let kind = now
                .attention
                .iter()
                .rfind(|item| item.task_id.as_ref() == Some(&task.id))
                .map(|item| item.body.kind());
            let label = match kind {
                Some("permission") => "Needs permission",
                Some("question") => "Has a question",
                Some("ci_failed") => "CI failed twice",
                _ => "Waiting for you",
            };
            look(Glyph::Waiting, ORANGE, label)
        }
        TaskStatus::Review if now.reviews.contains(&task.id) => {
            look(Glyph::Done, GREEN, "Ready for review")
        }
        TaskStatus::Review => look(Glyph::Running, BLUE, "Checks running"),
        TaskStatus::Done => look(Glyph::Done, GREEN, "Done"),
        TaskStatus::Failed => look(Glyph::Failed, RED, "Failed"),
    }
}

// ---- Words ----

/// "12s", "7m", "3h" or "5d" since a moment.
pub fn ago(at: Millis) -> String {
    let seconds = (now() - at).max(0) / 1000;
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3600 => format!("{}m", seconds / 60),
        3600..86400 => format!("{}h", seconds / 3600),
        _ => format!("{}d", seconds / 86400),
    }
}

/// A clock time today, or a date before that, in local time.
pub fn when(at: Millis) -> String {
    let Some(time) = chrono::DateTime::from_timestamp_millis(at) else {
        return String::new();
    };
    let time = time.with_timezone(&chrono::Local);
    if time.date_naive() == chrono::Local::now().date_naive() {
        time.format("%H:%M").to_string()
    } else {
        time.format("%b %-d").to_string()
    }
}

/// "1 task", "2 tasks".
pub fn count(n: usize, one: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {one}s")
    }
}

/// "+84 -3" in green and red.
pub fn change_size(additions: u64, deletions: u64) -> Div {
    div()
        .flex()
        .flex_none()
        .gap(px(6.))
        .child(div().text_color(GREEN).child(format!("+{additions}")))
        .child(div().text_color(RED).child(format!("-{deletions}")))
}

/// A row that can be pressed, with the hover and keyboard focus of the design.
pub fn row(id: impl Into<ElementId>, selected: bool) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Button)
        .flex()
        .items_center()
        .rounded(px(7.))
        .cursor_pointer()
        .tab_index(0)
        .focus_visible(|style| style.border_1().border_color(ACCENT))
        .when(selected, |row| row.bg(SELECTED).text_color(TEXT))
        .when(!selected, |row| row.hover(|style| style.bg(HOVER)))
}

/// Keeps a press to itself, for what lies on something that closes when it is
/// pressed anywhere else.
pub fn keep_press(_: &MouseDownEvent, _: &mut Window, cx: &mut App) {
    cx.stop_propagation();
}

/// The state of checks, as a word in its color.
pub fn ci(state: CiState) -> (&'static str, Color) {
    match state {
        CiState::None => ("No checks", TEXT_MUTED),
        CiState::Running => ("Checks running", BLUE),
        CiState::Passed => ("Checks passed", GREEN),
        CiState::Failed => ("Checks failed", RED),
    }
}

pub fn spinner(color: Color) -> AnyElement {
    icon(Glyph::Running, 14., color)
        .with_animation(
            "spin",
            Animation::new(std::time::Duration::from_millis(1100)).repeat(),
            |icon, delta| icon.with_transformation(Transformation::rotate(percentage(delta))),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::one_line;
    use core::prelude::v1::test;

    #[test]
    fn rows_show_one_line() {
        assert_eq!(one_line("\n  cargo add `serde`\nmore"), "cargo add serde");
        assert_eq!(one_line(""), "");
    }
}
