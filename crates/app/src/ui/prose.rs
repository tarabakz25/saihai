//! Markdown as GitHub shows it: parts that fold away, and boxes to tick.

use super::glyph::Glyph;
use super::mention::Mentions;
use super::parts::row;
use super::theme::*;
use super::writing::parse;
use gpui_kit::component::StyledExt as _;
use gpui_kit::component::text::TextView;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use markdown::mdast::Node;
use std::collections::HashSet;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

/// A box somebody pressed.
pub struct Ticked {
    /// Where its `[ ]` is in the text.
    pub marker: Range<usize>,
    pub checked: bool,
}

type OnTick = dyn Fn(&Ticked, &mut Window, &mut App) + Send + Sync;

/// Markdown written by an agent or a person. It can be selected and copied.
#[derive(IntoElement)]
pub struct Prose {
    id: ElementId,
    text: SharedString,
    style: StyleRefinement,
    on_tick: Option<Arc<OnTick>>,
    mentions: Option<Mentions>,
}

impl Prose {
    pub fn new(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            text: text.into(),
            style: StyleRefinement::default(),
            on_tick: None,
            mentions: None,
        }
    }

    /// Shows the images of a message, and its links, by icon and name.
    pub fn mentions(mut self, images: &[PathBuf]) -> Self {
        let mentions = Mentions::new(images);
        self.text = mentions.link(&self.text).into();
        self.mentions = Some(mentions);
        self
    }

    /// Lets the boxes of its task lists be pressed.
    pub fn on_tick(
        mut self,
        on_tick: impl Fn(&Ticked, &mut Window, &mut App) + Send + Sync + 'static,
    ) -> Self {
        self.on_tick = Some(Arc::new(on_tick));
        self
    }
}

impl Styled for Prose {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

/// Markdown that begins at `start` of the whole text.
fn view(
    id: impl Into<ElementId>,
    text: SharedString,
    start: usize,
    on_tick: Option<Arc<OnTick>>,
    mentions: Option<Mentions>,
) -> TextView {
    TextView::markdown(id, text)
        .selectable(true)
        .when_some(mentions, |view, mentions| view.plugin(mentions))
        .when_some(on_tick, |view, on_tick| {
            view.on_task_toggle(move |event, window, cx| {
                let marker = event.marker_range();
                let ticked = Ticked {
                    marker: start + marker.start..start + marker.end,
                    checked: event.checked(),
                };
                on_tick(&ticked, window, cx);
            })
        })
}

impl RenderOnce for Prose {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        if !is_special(&self.text) {
            let mut plain = view(self.id, self.text, 0, self.on_tick, self.mentions);
            *Styled::style(&mut plain) = self.style;
            return plain.into_any_element();
        }
        let page = window.use_keyed_state(self.id.clone(), cx, |_, _| Page::new(&self.text));
        if page.read(cx).source != self.text {
            page.update(cx, |page, _| {
                let turned = std::mem::take(&mut page.turned);
                *page = Page {
                    turned,
                    ..Page::new(&self.text)
                };
            });
        }
        let pieces = page.read(cx).pieces.clone();
        column()
            .id(self.id)
            .refine_style(&self.style)
            .children(draw(&pieces, &page, &self.on_tick, &self.mentions, cx))
            .into_any_element()
    }
}

fn column() -> Div {
    div().flex().flex_col().gap(px(10.))
}

fn draw(
    pieces: &[Piece],
    page: &Entity<Page>,
    on_tick: &Option<Arc<OnTick>>,
    mentions: &Option<Mentions>,
    cx: &App,
) -> Vec<AnyElement> {
    let draw_one = |piece: &Piece| match piece {
        Piece::Text { start, text } => {
            let (on_tick, mentions) = (on_tick.clone(), mentions.clone());
            view(("text", *start), text.clone(), *start, on_tick, mentions).into_any_element()
        }
        Piece::Fold(fold) => {
            let (at, page) = (fold.at, page.clone());
            let open = fold.open != page.read(cx).turned.contains(&at);
            let arrow = if open {
                Glyph::ArrowDown
            } else {
                Glyph::ArrowRight
            };
            let inside = open.then(|| draw(&fold.inside, &page, on_tick, mentions, cx));
            column()
                .child(
                    row(("fold", at), false)
                        .aria_label(words(&fold.title))
                        .aria_expanded(open)
                        .items_start()
                        .gap(px(8.))
                        .px(px(6.))
                        .py(px(2.))
                        .child(
                            // The empty character makes it as high as a line.
                            div()
                                .flex()
                                .flex_none()
                                .items_center()
                                .child(arrow.draw(TEXT_MUTED))
                                .child("\u{200b}"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(TextView::html(("title", at), fold.title.clone())),
                        )
                        .on_click(move |_, _, cx| {
                            page.update(cx, |page, cx| {
                                if !page.turned.remove(&at) {
                                    page.turned.insert(at);
                                }
                                cx.notify();
                            });
                        }),
                )
                .children(inside.map(|inside| column().pl(px(24.)).children(inside)))
                .into_any_element()
        }
    };
    pieces.iter().map(draw_one).collect()
}

// ---- Reading ----

/// A text taken apart, and which folds the person turned over.
struct Page {
    source: SharedString,
    pieces: Rc<Vec<Piece>>,
    turned: HashSet<usize>,
}

#[derive(Debug, PartialEq)]
enum Piece {
    Text { start: usize, text: SharedString },
    Fold(Fold),
}

/// A `<details>`.
#[derive(Debug, Default, PartialEq)]
struct Fold {
    /// Which one it is in the text.
    at: usize,
    /// HTML.
    title: SharedString,
    open: bool,
    inside: Vec<Piece>,
}

impl Page {
    fn new(source: &SharedString) -> Self {
        Self {
            source: source.clone(),
            pieces: Rc::new(pieces(source)),
            turned: HashSet::new(),
        }
    }
}

/// Whether a text has what the component library does not show by itself.
fn is_special(text: &str) -> bool {
    let starts = |at: usize, tag: &str| {
        let there = text.as_bytes().get(at..at + tag.len());
        there.is_some_and(|there| there.eq_ignore_ascii_case(tag.as_bytes()))
    };
    text.match_indices('<')
        .any(|(at, _)| starts(at, "<details") || starts(at, "<img"))
}

struct Tag {
    /// In small letters, and `!` for a comment.
    name: String,
    closing: bool,
    place: Range<usize>,
}

/// The HTML tags in a range of a text.
fn tags(text: &str, within: Range<usize>) -> Vec<Tag> {
    let mut found = Vec::new();
    let mut at = within.start;
    while let Some(next) = text[at..within.end].find('<') {
        let start = at + next;
        let rest = &text[start..within.end];
        if rest.starts_with("<!--") {
            let end = rest.find("-->").map_or(within.end, |end| start + end + 3);
            found.push(Tag {
                name: "!".into(),
                closing: false,
                place: start..end,
            });
            at = end;
            continue;
        }
        let closing = rest.starts_with("</");
        let inner = &rest[1 + usize::from(closing)..];
        let length = inner
            .find(|c: char| !c.is_ascii_alphanumeric() && c != '-')
            .unwrap_or(inner.len());
        let after = inner[length..].chars().next();
        let named = inner.starts_with(|c: char| c.is_ascii_alphabetic())
            && after.is_some_and(|c| c.is_whitespace() || c == '>' || c == '/');
        let mut quote = None;
        let end = rest.find(|c: char| match quote {
            Some(open) => {
                if c == open {
                    quote = None;
                }
                false
            }
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                false
            }
            None => c == '>',
        });
        match end.filter(|_| named) {
            Some(end) => {
                at = start + end + 1;
                found.push(Tag {
                    name: inner[..length].to_ascii_lowercase(),
                    closing,
                    place: start..at,
                });
            }
            None => at = start + 1,
        }
    }
    found
}

fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    tag.match_indices(name).find_map(|(at, _)| {
        let value = tag[at + name.len()..].strip_prefix('=')?;
        if !tag[..at].ends_with(char::is_whitespace) {
            return None;
        }
        match value.chars().next()? {
            quote @ ('"' | '\'') => value[1..].split(quote).next(),
            _ => value.split([' ', '>', '/']).next(),
        }
    })
}

/// The words of a piece of HTML.
fn words(html: &str) -> String {
    let mut words = String::new();
    let mut at = 0;
    for tag in tags(html, 0..html.len()) {
        words.push_str(&html[at..tag.place.start]);
        at = tag.place.end;
    }
    words.push_str(&html[at..]);
    words.replace("&nbsp;", " ").trim().to_string()
}

/// Whether anything of a piece of Markdown can be seen.
fn is_blank(text: &str) -> bool {
    let pictures = ["img", "hr", "input"];
    words(text).is_empty()
        && !tags(text, 0..text.len())
            .iter()
            .any(|tag| pictures.contains(&tag.name.as_str()))
}

/// Every place with HTML, code left out.
fn html(node: &Node, found: &mut Vec<Range<usize>>) {
    if let (Node::Html(_), Some(at)) = (node, node.position()) {
        found.push(at.start.offset..at.end.offset);
    }
    for child in node.children().into_iter().flatten() {
        html(child, found);
    }
}

/// Puts words in the place of badges, which are pictures of words that the
/// app does not load. Everything else stays where it was in the text.
fn without_badges(text: &str, html: &[Range<usize>]) -> String {
    const HEIGHT: f32 = 24.;
    let mut out = text.to_string();
    let tags: Vec<Tag> = html
        .iter()
        .flat_map(|place| tags(text, place.clone()))
        .collect();
    for (at, tag) in tags.iter().enumerate() {
        let whole = &text[tag.place.clone()];
        let height = attribute(whole, "height").and_then(|n| n.trim_end_matches("px").parse().ok());
        if tag.name != "img" || height.is_none_or(|height: f32| height > HEIGHT) {
            continue;
        }
        let name = attribute(whole, "alt").unwrap_or_default();
        // A comment, which nobody sees, fills up the rest.
        let Some(rest) = whole.len().checked_sub(name.len() + "<!---->".len()) else {
            continue;
        };
        let words = format!("{name}<!--{}-->", " ".repeat(rest));
        out.replace_range(tag.place.clone(), &words);
        // Badges are often set small, which is hard to read as words. Bold
        // takes the same room.
        let around = |tag: &&Tag| !matches!(tag.name.as_str(), "picture" | "source");
        let before = tags[..at].iter().rev().find(around);
        let after = tags[at + 1..].iter().find(around);
        if let (Some(before), Some(after)) = (before, after)
            && text[before.place.clone()] == *"<sub>"
            && text[after.place.clone()] == *"</sub>"
            && self::words(&text[before.place.end..after.place.start]).is_empty()
        {
            out.replace_range(before.place.clone(), "<b  >");
            out.replace_range(after.place.clone(), "</b  >");
        }
    }
    out
}

/// Takes a text apart at its `<details>`.
fn pieces(source: &str) -> Vec<Piece> {
    let whole = |text: &str| {
        vec![Piece::Text {
            start: 0,
            text: text.to_string().into(),
        }]
    };
    let Some(root) = parse(source, &markdown::ParseOptions::gfm()) else {
        return whole(source);
    };
    let mut everywhere = Vec::new();
    html(&root, &mut everywhere);
    let text = without_badges(source, &everywhere);
    // One inside a list or a quote cannot be taken out of it.
    let mut blocks = Vec::new();
    for node in root.children().into_iter().flatten() {
        match node {
            Node::Html(_) => html(node, &mut blocks),
            Node::Paragraph(paragraph) => {
                let inline = paragraph.children.iter();
                inline
                    .filter(|node| matches!(node, Node::Html(_)))
                    .for_each(|node| html(node, &mut blocks));
            }
            _ => {}
        }
    }

    let mut taking = Taking {
        text: &text,
        at: 0,
        open: vec![(Fold::default(), None)],
    };
    let (mut count, mut held) = (0, 0_usize);
    for block in blocks {
        for tag in tags(&text, block.clone()) {
            // What follows a tag in its block may be set in, which would make
            // code of it.
            let after = &text[tag.place.end..block.end];
            let next = block.end - after.trim_start().len();
            match (tag.name.as_str(), tag.closing) {
                ("table" | "ul" | "ol", false) => held += 1,
                ("table" | "ul" | "ol", true) => held = held.saturating_sub(1),
                _ if held > 0 => {}
                ("details", false) => {
                    taking.keep(tag.place.start);
                    let fold = Fold {
                        at: count,
                        open: words_of_tag(&text[tag.place.clone()]).any(|word| word == "open"),
                        ..Default::default()
                    };
                    count += 1;
                    taking.open.push((fold, None));
                    taking.at = next;
                }
                ("details", true) if taking.open.len() > 1 => {
                    taking.keep(tag.place.start);
                    taking.close();
                    taking.at = next;
                }
                ("summary", false) if taking.open.len() > 1 => {
                    taking.keep(tag.place.start);
                    taking.top().1 = Some(tag.place.end);
                    taking.at = next;
                }
                ("summary", true) => {
                    if let Some(start) = taking.top().1.take() {
                        let title = text[start..tag.place.start].replace("&nbsp;", " ");
                        taking.top().0.title = title.trim().to_string().into();
                        taking.at = next;
                    }
                }
                _ => {}
            }
        }
    }
    taking.keep(text.len());
    while taking.open.len() > 1 {
        taking.close();
    }
    let (page, _) = taking.open.remove(0);
    if page.inside.is_empty() {
        return whole(&text);
    }
    page.inside
}

/// `<details open>` as `details` and `open`.
fn words_of_tag(tag: &str) -> impl Iterator<Item = String> {
    tag.trim_matches(['<', '>', '/'])
        .split_whitespace()
        .map(|word| word.split('=').next().unwrap_or(word).to_ascii_lowercase())
}

struct Taking<'a> {
    text: &'a str,
    /// Everything before this is taken.
    at: usize,
    /// The page, and in it the folds that are not closed yet. With each, where
    /// its title starts while that is not closed.
    open: Vec<(Fold, Option<usize>)>,
}

impl Taking<'_> {
    fn top(&mut self) -> &mut (Fold, Option<usize>) {
        self.open.last_mut().expect("the page is never closed")
    }

    fn keep(&mut self, end: usize) {
        let (start, end) = (self.at, end.max(self.at));
        let text = &self.text[start..end];
        if !is_blank(text) {
            let text = text.to_string().into();
            self.top().0.inside.push(Piece::Text { start, text });
        }
        self.at = end;
    }

    fn close(&mut self) {
        let Some((mut fold, _)) = self.open.pop() else {
            return;
        };
        if fold.title.is_empty() {
            fold.title = "Details".into();
        }
        self.top().0.inside.push(Piece::Fold(fold));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // Not the attribute of the same name from GPUI.
    use core::prelude::v1::test;

    /// Folds as `[title|inside]`, `[+` when open.
    fn outline(pieces: &[Piece]) -> String {
        let one = |piece: &Piece| match piece {
            Piece::Text { text, .. } => words(text),
            Piece::Fold(fold) => {
                let sign = if fold.open { "+" } else { "" };
                format!("[{sign}{}|{}]", words(&fold.title), outline(&fold.inside))
            }
        };
        pieces.iter().map(one).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn details_fold_and_nest() {
        let text = "before\n\n<dl><dd>\n\n<details>\n<summary>&nbsp;<b>One</b> · 2</summary>\n\n\
                    <dl><dd>\n\nfirst\n\n<details open><summary>Two</summary>\n\nsecond\n\n\
                    </details>\n\n</dd></dl>\n\n</details>\n\n</dd></dl>\n\nafter";
        assert_eq!(
            outline(&pieces(text)),
            "before [One · 2|first [+Two|second]] after"
        );
        assert_eq!(
            outline(&pieces("<details>\n\nx\n\n</details>")),
            "[Details|x]"
        );
        // Never closed.
        let open = "<details><summary>A</summary>\n\nx";
        assert_eq!(outline(&pieces(open)), "[A|x]");
    }

    #[test]
    fn only_real_details_fold() {
        for text in [
            "```html\n<details><summary>A</summary>x</details>\n```",
            "Use `<details>` here",
            "- <details><summary>A</summary>x</details>",
            "<table><tr><td><details><summary>A</summary>x</details></td></tr></table>",
            "stray\n\n</details>",
        ] {
            let pieces = pieces(text);
            assert!(
                matches!(&pieces[..], [Piece::Text { start: 0, .. }]),
                "{text}"
            );
        }
    }

    #[test]
    fn what_follows_a_tag_is_not_code() {
        let text = "<details>\n  <summary>A</summary>\n    <p>x</p>\n</details>";
        let pieces = pieces(text);
        let [Piece::Fold(fold)] = &pieces[..] else {
            panic!("{pieces:?}")
        };
        let [
            Piece::Text {
                start,
                text: inside,
            },
        ] = &fold.inside[..]
        else {
            panic!("{fold:?}")
        };
        assert!(inside.starts_with("<p>") && text[*start..].starts_with("<p>"));
    }

    #[test]
    fn boxes_keep_their_place() {
        let text = "- [ ] a\n\n<details><summary>箱</summary>\n\n\
                    <img height=\"16\" alt=\"Minor\" src=\"https://a.example/minor.svg\"> x\n\n\
                    - [ ] b\n\n</details>\n\n- [ ] c";
        let mut left = pieces(text);
        let mut boxes = 0;
        while let Some(piece) = left.pop() {
            match piece {
                Piece::Text { start, text: part } => {
                    for (at, _) in part.match_indices("[ ]") {
                        assert_eq!(&text[start + at..start + at + 3], "[ ]");
                        boxes += 1;
                    }
                }
                Piece::Fold(fold) => left.extend(fold.inside),
            }
        }
        assert_eq!(boxes, 3);
    }

    #[test]
    fn badges_become_words() {
        let shown = |text: &str| match &pieces(text)[..] {
            [Piece::Text { text, .. }] => text.to_string(),
            other => panic!("{other:?}"),
        };
        let badge =
            "a <picture><img width=\"36\" height=\"16\" alt=\"Major\" src=\"x\" /></picture> b";
        assert_eq!(words(&shown(badge)), "a Major b");
        assert_eq!(shown(badge).len(), badge.len());
        let small = "<sub><img height=\"16\" alt=\"Major\" src=\"x\"></sub> · 3";
        assert!(shown(small).starts_with("<b  >Major<!--"));
        assert!(shown(small).ends_with("--></b  > · 3"));
        assert_eq!(shown(small).len(), small.len());
        let picture = "<img height=\"400\" alt=\"Screen\" src=\"x\">";
        assert_eq!(shown(picture), picture);
        let code = "`<img height=\"16\" alt=\"Major\">`";
        assert_eq!(shown(code), code);
    }
}
