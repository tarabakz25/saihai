//! Shows Markdown as what it means while it is being written. The marks stay
//! in the text, but step back.

use super::theme::*;
use gpui_kit::component::input::{TextDecoration, TextareaState};
use gpui_kit::*;
use markdown::mdast::Node;
use std::ops::Range;

/// Text longer than this is left plain, to keep typing quick.
const LIMIT: usize = 40_000;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Look {
    Heading,
    Strong,
    Emphasis,
    Struck,
    Code,
    Link,
    Quote,
    /// The dot or number of a list.
    Bullet,
    /// What only says how the rest is meant.
    Mark,
}

impl Look {
    fn style(self) -> HighlightStyle {
        let colored = |color: Color| HighlightStyle {
            color: Some(color.into()),
            ..Default::default()
        };
        match self {
            Look::Heading => HighlightStyle {
                font_weight: Some(FontWeight::BOLD),
                ..colored(ACCENT)
            },
            Look::Strong => FontWeight::BOLD.into(),
            Look::Emphasis => HighlightStyle {
                font_style: Some(FontStyle::Italic),
                ..colored(MAUVE)
            },
            Look::Struck => HighlightStyle {
                strikethrough: Some(StrikethroughStyle {
                    thickness: px(1.),
                    color: None,
                }),
                ..colored(TEXT_MUTED)
            },
            Look::Code => HighlightStyle {
                background_color: Some(LINE_CARD.into()),
                ..colored(ORANGE)
            },
            Look::Link => HighlightStyle {
                underline: Some(UnderlineStyle {
                    thickness: px(1.),
                    ..Default::default()
                }),
                ..colored(BLUE)
            },
            Look::Quote => colored(TEXT_SUB),
            Look::Bullet => colored(ACCENT),
            Look::Mark => colored(TEXT_DIM),
        }
    }
}

/// Keeps a text field drawn the way its Markdown will be read.
pub fn show_markdown(input: &Entity<TextareaState>, cx: &mut App) {
    let mut drawn = SharedString::default();
    cx.observe(input, move |input, cx| {
        let text = input.read(cx).value();
        if text == drawn {
            return;
        }
        let looks = looks(&text).into_iter();
        let decorations = looks.map(|(range, look)| TextDecoration::new(range, look.style()));
        let decorations = decorations.collect();
        drawn = text;
        input.update(cx, |input, cx| input.set_decorations(decorations, cx));
    })
    .detach();
}

/// What each part of a text is. Later ones lie over earlier ones.
fn looks(text: &str) -> Vec<(Range<usize>, Look)> {
    let mut options = markdown::ParseOptions::gfm();
    // The dash that starts a list would make a heading of the line above.
    options.constructs.heading_setext = false;
    if text.len() > LIMIT {
        return vec![];
    }
    let mut found = Vec::new();
    if let Some(root) = parse(text, &options) {
        walk(&root, text, &mut found);
    }
    found
}

pub(super) fn parse(text: &str, options: &markdown::ParseOptions) -> Option<Node> {
    // The parser has been seen to panic on odd input.
    let parse = || markdown::to_mdast(text, options);
    let parsed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(parse));
    parsed.ok()?.ok()
}

fn place(node: &Node) -> Range<usize> {
    node.position()
        .map_or(0..0, |at| at.start.offset..at.end.offset)
}

fn walk(node: &Node, text: &str, found: &mut Vec<(Range<usize>, Look)>) {
    let whole = place(node);
    let within = |node: &Node| {
        let children = node.children()?;
        Some(place(children.first()?).start..place(children.last()?).end)
    };
    let look = match node {
        Node::Heading(_) => Some(Look::Heading),
        Node::Strong(_) => Some(Look::Strong),
        Node::Emphasis(_) => Some(Look::Emphasis),
        Node::Delete(_) => Some(Look::Struck),
        Node::Link(_) => Some(Look::Link),
        Node::Blockquote(_) => Some(Look::Quote),
        Node::InlineCode(_) | Node::Code(_) => Some(Look::Code),
        Node::Image(_) => Some(Look::Link),
        Node::ThematicBreak(_) => Some(Look::Mark),
        _ => None,
    };
    let mut marks = Vec::new();
    match node {
        Node::InlineCode(_) => {
            let words = &text[whole.clone()];
            let ticks = words.len() - words.trim_start_matches('`').len();
            marks.push(whole.start..whole.start + ticks);
            marks.push(whole.end - ticks..whole.end);
        }
        Node::Code(_) => {
            // The lines with the fences.
            let words = &text[whole.clone()];
            if words.starts_with(['`', '~']) {
                let first = words.find('\n').unwrap_or(words.len());
                marks.push(whole.start..whole.start + first);
                let last = words.rfind('\n').map_or(0, |at| at + 1);
                if last > first && words[last..].trim_start().starts_with(['`', '~']) {
                    marks.push(whole.start + last..whole.end);
                }
            }
        }
        Node::Blockquote(_) => {
            let mut at = whole.start;
            for line in text[whole.clone()].split_inclusive('\n') {
                let indent = line.len() - line.trim_start_matches([' ', '>']).len();
                marks.push(at..at + indent);
                at += line.len();
            }
        }
        Node::ListItem(_) => {
            let start = within(node).map_or(whole.end, |inside| inside.start);
            found.push((whole.start..start, Look::Bullet));
        }
        Node::Heading(_)
        | Node::Strong(_)
        | Node::Emphasis(_)
        | Node::Delete(_)
        | Node::Link(_) => {
            if let Some(inside) = within(node) {
                marks.push(whole.start..inside.start);
                marks.push(inside.end..whole.end);
            }
        }
        _ => {}
    }
    found.extend(look.map(|look| (whole, look)));
    for child in node.children().into_iter().flatten() {
        walk(child, text, found);
    }
    let marks = marks.into_iter().filter(|mark| !mark.is_empty());
    found.extend(marks.map(|mark| (mark, Look::Mark)));
}

#[cfg(test)]
mod tests {
    use super::{Look, looks};
    use core::prelude::v1::test;

    fn found(text: &str, wanted: Look) -> Vec<&str> {
        let looks = looks(text).into_iter();
        let these = looks.filter(|(range, look)| *look == wanted && !range.is_empty());
        these.map(|(range, _)| &text[range]).collect()
    }

    #[test]
    fn marks_step_back_from_what_they_mark() {
        let text = "# 見出し\n**太字**と`code`と~~古い~~";
        assert_eq!(found(text, Look::Heading), ["# 見出し"]);
        assert_eq!(found(text, Look::Strong), ["**太字**"]);
        assert_eq!(found(text, Look::Code), ["`code`"]);
        assert_eq!(
            found(text, Look::Mark),
            ["# ", "**", "**", "`", "`", "~~", "~~"]
        );
    }

    #[test]
    fn lists_quotes_links_and_fences_are_known() {
        let list = "- one\n- [x] two\n1. three";
        assert_eq!(found(list, Look::Bullet)[0], "- ");
        assert_eq!(found("> a\n> b", Look::Mark), ["> ", "> "]);
        let link = found("[docs](https://a.example)", Look::Mark);
        assert_eq!(link, ["[", "](https://a.example)"]);
        let fence = "```rust\nlet a = 1;\n```";
        assert_eq!(found(fence, Look::Mark), ["```rust", "```"]);
        // Not closed yet.
        assert_eq!(found("```rust\nlet", Look::Mark), ["```rust"]);
    }

    #[test]
    fn a_list_being_begun_makes_no_heading() {
        assert!(found("text\n-", Look::Heading).is_empty());
        assert!(looks("plain text").is_empty());
    }
}
