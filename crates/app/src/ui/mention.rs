//! Images and links in the middle of a message: an icon and a short name in
//! place of what the text says.

use super::glyph::*;
use super::picture::Picture;
use super::theme::*;
use crate::state::{Overlay, State};
use gpui_kit::component::input::{
    InlineToken, InlineTokenClickEvent, InlineTokenContext, InlineTokenSpan, InputContent,
};
use gpui_kit::component::text::{MarkdownNode, MarkdownParseContext, MarkdownPlugin};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use markdown::mdast::Node;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The most characters of a name, and of an address.
const NAME: usize = 28;
const ADDRESS: usize = 44;
/// What the address of an image starts with, in the Markdown of a message.
const IMAGE: &str = "saihai-image:";

/// How an image is named in the text of a message.
pub fn mark(name: &str) -> String {
    format!("[{name}]")
}

/// A long text without its middle: both ends tell more.
fn short(text: &str, most: usize) -> String {
    let count = text.chars().count();
    if count <= most {
        return text.into();
    }
    let head = most / 2;
    let start: String = text.chars().take(head).collect();
    let end: String = text.chars().skip(count - (most - head - 1)).collect();
    format!("{start}…{end}")
}

fn short_address(url: &str) -> String {
    let bare = url.split_once("://").map_or(url, |(_, rest)| rest);
    let bare = bare.strip_prefix("www.").unwrap_or(bare);
    short(bare.trim_end_matches('/'), ADDRESS)
}

// ---- Finding ----

fn in_address(c: char) -> bool {
    c.is_ascii_graphic() && !matches!(c, '<' | '>' | '"' | '`' | '\\' | '^' | '{' | '}' | '|')
}

/// Where the address that starts a text ends. Punctuation after it belongs to
/// the sentence.
fn address_end(text: &str) -> usize {
    let end = text.find(|c| !in_address(c)).unwrap_or(text.len());
    let mut url = &text[..end];
    loop {
        let open = |url: &str| url.matches('(').count() >= url.matches(')').count();
        let ends = url.ends_with(['.', ',', ';', ':', '!', '?', '\'', '*', '_', ']'])
            || (url.ends_with(')') && !open(url));
        if !ends {
            return url.len();
        }
        url = &url[..url.len() - 1];
    }
}

/// The addresses in a text.
pub fn links_in(text: &str) -> Vec<&str> {
    // One that is pasted alone may hold any letters.
    let alone = text.trim();
    if is_address(alone) && !alone.contains(char::is_whitespace) {
        return vec![alone];
    }
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(next) = text[at..].find("http") {
        let start = at + next;
        let end = start + address_end(&text[start..]);
        if is_address(&text[start..end]) {
            found.push(&text[start..end]);
            at = end;
        } else {
            at = start + "http".len();
        }
    }
    found
}

fn is_address(text: &str) -> bool {
    let rest = text.strip_prefix("https://");
    let rest = rest.or_else(|| text.strip_prefix("http://"));
    rest.is_some_and(|rest| rest.starts_with(|c: char| c.is_alphanumeric() || c == '['))
}

/// The text of a message with its images and links as single pieces. Those
/// already there stay as they are; `inside` tells where the cursor is, which
/// cannot be in the middle of one.
pub fn pieces(
    text: &SharedString,
    before: &[InlineTokenSpan],
    images: &[SharedString],
    links: &[String],
    inside: impl Fn(&Range<usize>) -> bool,
) -> InputContent {
    let mut content = InputContent::new(text.clone());
    let mut add = |range: Range<usize>, token: InlineToken| {
        if !inside(&range)
            && let Ok(more) = content.clone().with_token(range, token)
        {
            content = more;
        }
    };
    for name in images {
        let mark = mark(name);
        for (at, _) in text.match_indices(&mark) {
            let token = InlineToken::new(format!("{IMAGE}{name}"), mark.clone());
            add(at..at + mark.len(), token.with_label(short(name, NAME)));
        }
    }
    for span in before {
        if is_address(span.token().id()) {
            add(span.range(), span.token().clone());
        }
    }
    // The longest first: one may be the beginning of another.
    let mut links: Vec<&String> = links.iter().collect();
    links.sort_by_key(|link| std::cmp::Reverse(link.len()));
    for link in links {
        for (at, _) in text.match_indices(link.as_str()) {
            let end = at + link.len();
            if text[end..].starts_with(in_address) && address_end(&text[at..]) != link.len() {
                continue;
            }
            let token = InlineToken::new(link.clone(), link.clone());
            add(at..end, token.with_label(short_address(link)));
        }
    }
    content
}

// ---- Drawing ----

fn draw(glyph: Glyph, name: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(4.))
        .px(px(2.))
        .rounded(px(4.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(TEXT)
        .cursor_pointer()
        .child(glyph.draw(TEXT))
        .child(div().min_w_0().truncate().child(name.into()))
}

fn hint(text: SharedString) -> impl Fn(&mut Window, &mut App) -> AnyView {
    move |window, cx| Tooltip::new(text.clone()).build(window, cx)
}

/// One in a message that is being written.
pub fn draw_piece(piece: &InlineTokenContext, _: &mut Window, _: &mut App) -> Stateful<Div> {
    let id = piece.token().id().clone();
    let (glyph, whole) = match id.strip_prefix(IMAGE) {
        Some(name) => (Glyph::Picture, name.to_string().into()),
        None => (Glyph::Link, id),
    };
    draw(glyph, piece.token().label().clone())
        .id("piece")
        .h(piece.line_height())
        .max_w(piece.available_width())
        .when(piece.is_selected(), |drawn| drawn.bg(ACCENT.alpha(0.3)))
        .tooltip(hint(whole))
}

/// Opens one in a message that is being written.
pub fn open_piece(event: &InlineTokenClickEvent, pictures: &[Picture], cx: &mut App) {
    let id = event.token().id();
    match id.strip_prefix(IMAGE) {
        Some(name) => {
            let picture = pictures.iter().find(|picture| picture.name() == name);
            if let Some(picture) = picture {
                State::show(Some(Overlay::Picture(picture.clone())), cx);
            }
        }
        None => cx.open_url(id),
    }
}

/// The images and links in a message that was sent.
#[derive(Clone)]
pub struct Mentions(Arc<[PathBuf]>);

struct Found {
    link: String,
    /// The image it stands for, if it does.
    image: Option<Arc<Path>>,
}

impl Mentions {
    pub fn new(images: &[PathBuf]) -> Self {
        Self(images.into())
    }

    fn marks(&self) -> impl Iterator<Item = String> {
        let names = self.0.iter().filter_map(|path| path.file_name());
        names.map(|name| mark(&name.to_string_lossy()))
    }

    /// Whether a text says nothing but which images there are.
    pub fn are_all(&self, text: &str) -> bool {
        let rest = self
            .marks()
            .fold(text.to_string(), |rest, mark| rest.replace(&mark, ""));
        rest.trim().is_empty()
    }

    /// The text with links in place of the names of its images.
    pub fn link(&self, text: &str) -> String {
        let marks = self.marks().enumerate();
        marks.fold(text.to_string(), |text, (index, mark)| {
            text.replace(&mark, &format!("{mark}({IMAGE}{index})"))
        })
    }
}

impl MarkdownPlugin for Mentions {
    fn name(&self) -> &str {
        "mention"
    }

    fn parse(&self, node: &Node, _: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let Node::Link(link) = node else { return None };
        if let Some(index) = link.url.strip_prefix(IMAGE) {
            let path = self.0.get(index.parse::<usize>().ok()?)?;
            let name = path.file_name()?.to_string_lossy().into_owned();
            let found = Found {
                link: name.clone(),
                image: Some(path.as_path().into()),
            };
            return Some(MarkdownNode::new("mention", found).text(mark(&name)));
        }
        // One with words of its own is shown by those.
        let [Node::Text(words)] = link.children.as_slice() else {
            return None;
        };
        if words.value != link.url || !is_address(&link.url) {
            return None;
        }
        let found = Found {
            link: link.url.clone(),
            image: None,
        };
        Some(MarkdownNode::new("mention", found).text(link.url.clone()))
    }

    fn render(&self, node: &MarkdownNode, _: &mut Window, _: &mut App) -> impl IntoElement {
        let place = node.source_range().map_or(0, |range| range.start);
        let Some(Found { link, image }) = node.data::<Found>() else {
            return div().into_any_element();
        };
        let (link, image) = (link.clone(), image.clone());
        let drawn = match image {
            Some(_) => draw(Glyph::Picture, short(&link, NAME)),
            None => draw(Glyph::Link, short_address(&link)),
        };
        drawn
            .id(("mention", place))
            .role(Role::Link)
            .aria_label(link.clone())
            .tooltip(hint(link.clone().into()))
            .on_click(move |_, _, cx| match &image {
                Some(path) => {
                    let picture = Picture::Kept(path.clone());
                    State::show(Some(Overlay::Picture(picture)), cx);
                }
                None => cx.open_url(&link),
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn long_names_lose_their_middle() {
        assert_eq!(short("画面の写真.png", 28), "画面の写真.png");
        let name = "file-51c2f7d6154aa8c9f04f57135248.png";
        assert_eq!(short(name, 20), "file-51c2f…35248.png");
        assert_eq!(short(name, 20).chars().count(), 20);
        assert_eq!(short_address("https://www.a.example/b/"), "a.example/b");
    }

    #[test]
    fn addresses_end_where_the_sentence_goes_on() {
        assert_eq!(
            links_in("https://ja.example/wiki/扇"),
            ["https://ja.example/wiki/扇"]
        );
        assert_eq!(
            links_in("見て https://a.example/b?c=1を、(http://b.example/d_(e)). http は別"),
            ["https://a.example/b?c=1", "http://b.example/d_(e)"]
        );
        assert!(links_in("https:// http").is_empty());
    }

    #[test]
    fn what_was_attached_becomes_one_piece() {
        let found = |text: &str, before: &[InlineTokenSpan], cursor: usize| {
            let images = ["a.png".into()];
            let links = ["https://a.example".into(), "https://a.example/b".into()];
            let inside = |range: &Range<usize>| range.start < cursor && cursor < range.end;
            pieces(&text.to_string().into(), before, &images, &links, inside)
        };
        let texts = |content: &InputContent| {
            let spans = content.tokens().iter();
            spans
                .map(|s| s.token().text().to_string())
                .collect::<Vec<_>>()
        };
        let content = found("[a.png]と[b.png] https://a.example/b.", &[], 0);
        assert_eq!(texts(&content), ["[a.png]", "https://a.example/b"]);
        // Another address, which was typed.
        assert!(texts(&found("https://a.example/bc", &[], 0)).is_empty());
        assert!(texts(&found("[a.png]", &[], 3)).is_empty());
        // Typing right after one leaves it whole.
        let longer = found("[a.png]と[b.png] https://a.example/bx", content.tokens(), 0);
        assert_eq!(texts(&longer), ["[a.png]", "https://a.example/b"]);
    }

    #[test]
    fn a_sent_message_links_to_its_images() {
        let images = Mentions::new(&["/x/1/a.png".into(), "/x/2/b.png".into()]);
        assert_eq!(
            images.link("[b.png]と[c.png]"),
            "[b.png](saihai-image:1)と[c.png]"
        );
        assert!(images.are_all(" [a.png] [b.png] "));
        assert!(!images.are_all("[a.png] ok"));
    }
}
