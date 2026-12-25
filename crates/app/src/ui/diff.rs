//! Changed files, drawn as a unified diff.

use super::theme::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use saihai_core::model::FileDiff;
use std::rc::Rc;

/// A line of a file somebody pressed: path, line number, and whether it is on
/// the removed side.
pub type OnLine = Rc<dyn Fn(&str, u64, bool, &mut Window, &mut App)>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LineKind {
    Hunk,
    Same,
    Added,
    Removed,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub kind: LineKind,
    pub old: Option<u64>,
    pub new: Option<u64>,
    pub text: String,
}

/// Numbers the lines of a patch.
pub fn lines(patch: &str) -> Vec<Line> {
    let (mut old, mut new) = (0, 0);
    let mut lines = Vec::new();
    for raw in patch.lines() {
        if let Some(place) = raw.strip_prefix("@@ -") {
            let start = |text: &str| -> u64 {
                text.split([',', ' '])
                    .next()
                    .and_then(|n| n.parse().ok())
                    .unwrap_or(1)
            };
            old = start(place);
            new = place.split_once('+').map_or(1, |(_, rest)| start(rest));
            lines.push(Line {
                kind: LineKind::Hunk,
                old: None,
                new: None,
                text: raw.into(),
            });
            continue;
        }
        let text = |raw: &str| raw.get(1..).unwrap_or_default().replace('\t', "    ");
        match raw.as_bytes().first() {
            Some(b'+') => {
                lines.push(Line {
                    kind: LineKind::Added,
                    old: None,
                    new: Some(new),
                    text: text(raw),
                });
                new += 1;
            }
            Some(b'-') => {
                lines.push(Line {
                    kind: LineKind::Removed,
                    old: Some(old),
                    new: None,
                    text: text(raw),
                });
                old += 1;
            }
            // "\ No newline at end of file"
            Some(b'\\') => {}
            _ => {
                lines.push(Line {
                    kind: LineKind::Same,
                    old: Some(old),
                    new: Some(new),
                    text: text(raw),
                });
                old += 1;
                new += 1;
            }
        }
    }
    lines
}

/// The most lines drawn for one file, so that a generated file cannot stall
/// the window.
const LINE_LIMIT: usize = 1500;

/// The lines of one file. `on_line` makes them pressable.
pub fn body(id: impl Into<ElementId>, file: &FileDiff, on_line: Option<OnLine>) -> Stateful<Div> {
    let all = lines(&file.patch);
    let hidden = all.len().saturating_sub(LINE_LIMIT);
    let path: SharedString = file.path.clone().into();
    let number = |n: Option<u64>| {
        div()
            .w(px(40.))
            .flex_none()
            .text_right()
            .text_color(TEXT_DIM)
            .child(n.map_or(String::new(), |n| n.to_string()))
    };
    div()
        .id(id)
        .bg(CODE)
        .py(px(6.))
        .font_family(MONO)
        .text_size(px(12.))
        .line_height(px(20.))
        .overflow_x_scroll()
        .when(all.is_empty(), |body| {
            body.child(
                div()
                    .px(px(14.))
                    .text_color(TEXT_MUTED)
                    .child("No text changes to show"),
            )
        })
        .children(
            all.into_iter()
                .take(LINE_LIMIT)
                .enumerate()
                .map(|(index, line)| {
                    let (sign, background, color) = match line.kind {
                        LineKind::Hunk => ("", None, TEXT_DIM),
                        LineKind::Same => (" ", None, TEXT_SUB),
                        LineKind::Added => ("+", Some(GREEN.alpha(0.10)), TEXT),
                        LineKind::Removed => ("-", Some(RED.alpha(0.10)), TEXT),
                    };
                    let place = line.new.or(line.old);
                    div()
                        .id(index)
                        .flex()
                        .min_w_full()
                        .whitespace_nowrap()
                        .when_some(background, |row, color| row.bg(color))
                        .child(number(line.old))
                        .child(number(line.new))
                        .child(
                            div()
                                .w(px(24.))
                                .flex_none()
                                .text_center()
                                .text_color(match line.kind {
                                    LineKind::Added => GREEN,
                                    LineKind::Removed => RED,
                                    _ => TEXT_DIM,
                                })
                                .child(sign),
                        )
                        .child(div().pr(px(14.)).text_color(color).child(line.text))
                        .when_some(on_line.clone().zip(place), |row, (on_line, number)| {
                            let (path, removed) = (path.clone(), line.kind == LineKind::Removed);
                            row.cursor_pointer()
                                .hover(|style| style.bg(SELECTED))
                                .on_click(move |_, window, cx| {
                                    on_line(&path, number, removed, window, cx)
                                })
                        })
                }),
        )
        .when(hidden > 0, |body| {
            body.child(
                div()
                    .px(px(14.))
                    .py(px(6.))
                    .text_color(TEXT_MUTED)
                    .child(format!(
                        "{hidden} more lines. Open the file in your editor to see them."
                    )),
            )
        })
}

/// A diff in a frame of its own, without repeating the file's name.
pub fn framed(id: impl Into<ElementId>, file: &FileDiff) -> Div {
    div()
        .border_1()
        .border_color(LINE)
        .rounded(px(8.))
        .overflow_hidden()
        .child(body(id, file, None).restrict_scroll_to_axis())
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn numbers_both_sides() {
        let lines = lines("@@ -3,3 +3,4 @@ fn main() {\n a\n-b\n+c\n+d\n e");
        let numbers: Vec<_> = lines.iter().map(|l| (l.old, l.new)).collect();
        assert_eq!(
            numbers,
            [
                (None, None),
                (Some(3), Some(3)),
                (Some(4), None),
                (None, Some(4)),
                (None, Some(5)),
                (Some(5), Some(6))
            ]
        );
        assert_eq!(lines[3].text, "c");
    }
}
