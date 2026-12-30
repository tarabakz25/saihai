//! What an agent did, drawn as lines that open: its commands, what it read,
//! the skills it used and its thoughts.

use super::diff;
use super::glyph::*;
use super::parts::*;
use super::steps::{Body, Key, Kind, Opened, Row, Step, step};
use super::theme::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use saihai_core::model::{Entry, Event, Millis, ToolState};
use std::rc::Rc;

/// Opens or closes a line.
pub type Toggle = Rc<dyn Fn(Key, bool, &mut App)>;

/// Where the words of a line start, below which lies what it opens to.
const INDENT: f32 = 25.;

/// Draws any row that is not an entry of its own.
pub fn draw(row: &Row, log: &[Entry], opened: &Opened, toggle: &Toggle) -> Option<AnyElement> {
    let entries = log.get(row.range())?;
    let key = row.key(entries.first()?);
    let toggle = toggle.clone();
    Some(match row {
        Row::Entry(_) => return None,
        Row::Worked {
            time, ended, open, ..
        } => worked(*time, *ended, *open, move |open, cx| toggle(key, open, cx)),
        Row::Commands { open, .. } => {
            let label = format!("Ran {}", count(entries.len(), "command"));
            let mark = kind_icon(Kind::Command).into_any_element();
            let line = line(mark, label.into(), vec![], entries.last()?.at, Some(*open));
            let open = *open;
            line.on_click(move |_, _, cx| toggle(key, !open, cx))
                .into_any_element()
        }
        Row::Step { inner, live, .. } => {
            let step = step(entries)?;
            let openable = step.body != Body::Nothing;
            let open = openable
                && opened
                    .get(&key)
                    .copied()
                    .unwrap_or_else(|| step.starts_open());
            let running = step.state == ToolState::Running;
            let mark = match running && *live {
                true => spinner(ACCENT),
                false => kind_icon(step.kind).into_any_element(),
            };
            // Opened, all of it is below.
            let label = match step.kind == Kind::Thought && open {
                true => "Thought".into(),
                false => step.label.clone().into(),
            };
            let end = match running && !live {
                true => vec![word("Stopped".into(), TEXT_MUTED)],
                false => outcome(&step),
            };
            let line = line(
                mark,
                label,
                end,
                entries.last()?.at,
                openable.then_some(open),
            )
            .when(openable, |line| {
                line.on_click(move |_, _, cx| toggle(key, !open, cx))
            });
            div()
                .when(*inner, |step| step.ml(px(INDENT)))
                .child(line)
                .when(open, |shown| {
                    let body = div().ml(px(INDENT)).mt(px(4.)).mb(px(10.));
                    shown.child(body.child(contents(&step.body)))
                })
                .into_any_element()
        }
    })
}

/// The space above a row that belongs with the one before it.
pub fn gap(before: &Row, row: &Row) -> Option<f32> {
    let is_line = |row: &Row| matches!(row, Row::Step { .. } | Row::Commands { .. });
    match (before, row) {
        (Row::Worked { .. }, _) if is_line(row) => Some(8.),
        (before, row) if is_line(before) && is_line(row) => Some(0.),
        (before, row) if is_line(before) || is_line(row) => Some(12.),
        _ => None,
    }
}

/// What the agent does right now, below everything else. `None` when the
/// last line says the same.
pub fn doing(activity: &str, log: &[Entry]) -> Option<Div> {
    if let Some(Event::Tool(tool)) = log.last().map(|entry| &entry.event)
        && tool.state == ToolState::Running
        && tool.title.lines().next() == Some(activity)
    {
        return None;
    }
    let activity = if activity.is_empty() {
        "Working"
    } else {
        activity
    };
    Some(
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .text_color(TEXT_SUB)
            .child(spinner(ACCENT))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(activity.to_string()),
            ),
    )
}

/// Tells a list what became of its rows, so that it measures no more than
/// that. `kept` is whether a row still shows the same as before.
pub fn follow<T: PartialEq>(list: &ListState, old: &[T], new: &[T], kept: impl Fn(&T) -> bool) {
    let same = |(old, new): &(&T, &T)| old == new && kept(new);
    let before = old.iter().zip(new).take_while(same).count();
    let (old, new) = (&old[before..], &new[before..]);
    let after = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take_while(same)
        .count();
    let (old, new) = (old.len() - after, new.len() - after);
    // Rows that are only different now keep the place that was scrolled to.
    let changed = old.min(new);
    if changed > 0 {
        list.remeasure_items(before..before + changed);
    }
    if old != new {
        list.splice(before + changed..before + old, new - changed);
    }
    // The space above a row depends on the one before it.
    if after > 0 && (old, new) != (0, 0) {
        list.remeasure_items(before + new..before + new + 1);
    }
}

fn worked(
    time: Option<Millis>,
    ended: Millis,
    open: bool,
    toggle: impl Fn(bool, &mut App) + 'static,
) -> AnyElement {
    let label = match time {
        Some(time) => format!("Worked for {}", duration(time)),
        None => "Worked".into(),
    };
    div()
        .pb(px(6.))
        .border_b_1()
        .border_color(LINE)
        .child(
            row("worked", false)
                .aria_label(label.clone())
                .aria_expanded(open)
                .mx(px(-10.))
                .px(px(10.))
                .h(px(32.))
                .gap(px(6.))
                .text_size(px(14.))
                .child(label)
                .child(chevron(open))
                .child(div().flex_1())
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(TEXT_MUTED)
                        .child(when(ended)),
                )
                .on_click(move |_, _, cx| toggle(!open, cx)),
        )
        .into_any_element()
}

/// One line. `open` is `None` when there is nothing to open.
fn line(
    mark: AnyElement,
    label: SharedString,
    outcome: Vec<AnyElement>,
    at: Millis,
    open: Option<bool>,
) -> Stateful<Div> {
    row("step", false)
        .group("step")
        .aria_label(label.clone())
        .mx(px(-10.))
        .px(px(10.))
        .min_h(px(32.))
        .gap(px(10.))
        .text_color(TEXT_MUTED)
        .child(
            div()
                .w(px(INDENT - 10.))
                .flex_none()
                .flex()
                .justify_center()
                .child(mark),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(div().min_w_0().truncate().child(label))
                .children(open.map(chevron))
                .children(outcome),
        )
        .child(
            div()
                .flex_none()
                .text_size(px(12.))
                .invisible()
                .group_hover("step", |time| time.visible())
                .child(when(at)),
        )
        .map(|line| match open {
            Some(open) => line.aria_expanded(open),
            None => line.cursor_default().tab_stop(false),
        })
}

fn chevron(open: bool) -> Svg {
    let path = match open {
        true => "icons/chevron-down.svg",
        false => "icons/chevron-right.svg",
    };
    lucide(path).size(px(13.))
}

fn lucide(path: &'static str) -> Svg {
    svg()
        .path(path)
        .size(px(15.))
        .flex_none()
        .text_color(TEXT_MUTED)
}

fn kind_icon(kind: Kind) -> Svg {
    lucide(match kind {
        Kind::Thought => "icons/brain.svg",
        Kind::Read => "icons/file-text.svg",
        Kind::Search => "icons/search.svg",
        Kind::Fetch => "icons/globe.svg",
        Kind::Edit => "icons/pencil.svg",
        Kind::Command => "icons/terminal.svg",
        Kind::Skill => "icons/book-open.svg",
        Kind::Own => return icon(Glyph::Agents, 15., TEXT_MUTED),
        Kind::Other => "icons/wrench.svg",
    })
}

/// "54s", "3m 12s", "1h 4m".
fn duration(time: Millis) -> String {
    let seconds = (time / 1000).max(1);
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3600 => format!("{}m {}s", seconds / 60, seconds % 60),
        _ => format!("{}h {}m", seconds / 3600, seconds / 60 % 60),
    }
}

fn word(text: String, color: Color) -> AnyElement {
    div()
        .flex_none()
        .text_color(color)
        .child(text)
        .into_any_element()
}

/// How a step ended, beside its name.
fn outcome(step: &Step) -> Vec<AnyElement> {
    let mut parts = Vec::new();
    if let Some((added, removed)) = step.size() {
        parts.push(change_size(added, removed).into_any_element());
    }
    let mut told = false;
    if let Some((passed, failed)) = step.tests {
        if passed > 0 || failed == 0 {
            parts.push(word(format!("{passed} passed"), GREEN));
        }
        if failed > 0 {
            parts.push(word(format!("{failed} failed"), RED));
            told = true;
        }
    }
    // Something else can go wrong after all tests have passed.
    if step.state == ToolState::Failed && !told {
        parts.push(word("Failed".into(), RED));
    }
    parts
}

fn contents(body: &Body) -> AnyElement {
    let output = |text: &str| {
        div()
            .id("output")
            .px(px(14.))
            .py(px(10.))
            .bg(CODE)
            .border_1()
            .border_color(LINE)
            .rounded(px(8.))
            .overflow_x_scroll()
            .restrict_scroll_to_axis()
            .whitespace_nowrap()
            .children(
                text.lines()
                    .map(|line| div().min_h(px(20.)).child(line.to_string()))
                    .collect::<Vec<_>>(),
            )
    };
    let lines = div()
        .flex()
        .flex_col()
        .text_color(TEXT_MUTED)
        .font_family(MONO)
        .text_size(px(12.))
        .line_height(px(21.));
    match body {
        Body::Nothing => div().into_any_element(),
        Body::Lines(all) => lines
            .children(
                all.iter()
                    .map(|line| div().truncate().child(line.to_string())),
            )
            .into_any_element(),
        Body::Files(files) => div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .children(files.iter().enumerate().map(|(index, file)| {
                div()
                    .when(files.len() > 1, |part| {
                        part.child(mono(file.path.clone()).text_color(TEXT_MUTED).pb(px(4.)))
                    })
                    .child(diff::framed(index, file))
            }))
            .into_any_element(),
        Body::Output { command, text } => lines
            .gap(px(8.))
            .when(!command.is_empty(), |shown| {
                shown.child(div().child(command.to_string()))
            })
            .when(!text.is_empty(), |shown| shown.child(output(text)))
            .into_any_element(),
        Body::Words(text) => div()
            .text_color(TEXT_SUB)
            .line_height(relative(1.65))
            .child(markdown("thought", text.to_string()))
            .into_any_element(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn durations_are_short() {
        assert_eq!(duration(900), "1s");
        assert_eq!(duration(54_000), "54s");
        assert_eq!(duration(192_000), "3m 12s");
        assert_eq!(duration(3_840_000), "1h 4m");
    }

    #[test]
    fn a_list_is_told_only_what_changed() {
        let list = ListState::new(4, ListAlignment::Top, px(0.));
        let told = |old: &[i32], new: &[i32]| {
            follow(&list, old, new, |_| true);
            assert_eq!(list.item_count(), new.len());
        };
        told(&[1, 2, 3, 9], &[1, 2, 3, 4, 9]);
        told(&[1, 2, 3, 4, 9], &[1, 5, 9]);
        told(&[1, 5, 9], &[1, 5, 9]);
        told(&[1, 5, 9], &[1, 1, 5, 9]);
        told(&[1, 1, 5, 9], &[]);
    }
}
