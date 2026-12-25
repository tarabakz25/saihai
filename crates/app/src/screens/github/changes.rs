//! The Files tab: every changed file in one long list, whose lines can be
//! commented on.

use super::comment::{CommentBox, Done, Place};
use super::*;
use crate::ui::diff::{self, Line, LineKind};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::scroll::ScrollableElement as _;
use std::cell::Cell;
use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::rc::Rc;
use std::sync::Arc;

/// GitHub is asked for no more files than this.
const FILE_LIMIT: usize = 100;

const LINE_HEIGHT: Pixels = px(20.);

/// One entry of the list. The numbers are places in the files, their lines
/// and the comments.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Row {
    Head(usize),
    Line(usize, usize),
    /// The file has no text to compare.
    Blank(usize),
    Said(usize),
    Write,
    /// The rounded end of a file, and the space after it.
    Foot,
    More,
}

pub struct Changes {
    repo: String,
    number: u64,
    detail: Option<Arc<PullDetail>>,
    lines: Vec<Vec<Line>>,
    /// Each file's mark, see [`mark`].
    marks: Vec<String>,
    rows: Vec<Row>,
    list: ListState,
    width: Rc<Cell<Pixels>>,
    folded: HashSet<String>,
    /// Files the person has looked at, as path and version.
    viewed: HashSet<String>,
    writing: Option<(Place, Entity<CommentBox>, Subscription)>,
}

/// Changes with the file, so that a new version counts as not looked at.
fn mark(file: &FileDiff) -> String {
    let mut hasher = DefaultHasher::new();
    file.patch.hash(&mut hasher);
    format!("{:x} {}", hasher.finish(), file.path)
}

fn viewed_key(repo: &str, number: u64) -> String {
    format!("viewed:{repo}#{number}")
}

/// The lines a comment can stand under: its own side where it is known.
fn is_at(line: &Line, place: &Place) -> bool {
    let (_, number, removed) = place;
    if *removed {
        line.kind == LineKind::Removed && line.old == Some(*number)
    } else {
        line.new == Some(*number)
    }
}

fn rows(
    detail: &PullDetail,
    lines: &[Vec<Line>],
    folded: &HashSet<String>,
    writing: Option<&Place>,
) -> Vec<Row> {
    let mut rows = Vec::new();
    for (at, (file, lines)) in detail.files.iter().zip(lines).enumerate() {
        rows.push(Row::Head(at));
        if !folded.contains(&file.path) {
            if lines.is_empty() {
                rows.push(Row::Blank(at));
            }
            let said: Vec<(usize, u64)> = detail
                .comments
                .iter()
                .enumerate()
                .filter_map(|(at, comment)| {
                    let (path, line) = comment.place.as_deref()?.rsplit_once(':')?;
                    (path == file.path).then_some((at, line.parse().ok()?))
                })
                .collect();
            for (n, line) in lines.iter().enumerate() {
                rows.push(Row::Line(at, n));
                let here = said.iter().filter(|(_, number)| line.new == Some(*number));
                rows.extend(here.map(|(comment, _)| Row::Said(*comment)));
                if writing.is_some_and(|place| place.0 == file.path && is_at(line, place)) {
                    rows.push(Row::Write);
                }
            }
        }
        rows.push(Row::Foot);
    }
    if detail.files.len() >= FILE_LIMIT {
        rows.push(Row::More);
    }
    rows
}

/// What differs between two lists: a range of the old one, and how many
/// entries take its place.
fn difference(old: &[Row], new: &[Row]) -> (std::ops::Range<usize>, usize) {
    let start = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let end = old[start..]
        .iter()
        .rev()
        .zip(new[start..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    (start..old.len() - end, new.len() - end - start)
}

impl Changes {
    pub fn new(repo: String, number: u64, cx: &App) -> Self {
        let saved = State::get(cx)
            .engine
            .setting(&viewed_key(&repo, number))
            .unwrap_or_default();
        Self {
            repo,
            number,
            detail: None,
            lines: vec![],
            marks: vec![],
            rows: vec![],
            list: ListState::new(0, ListAlignment::Top, px(400.)),
            width: Rc::default(),
            folded: HashSet::new(),
            viewed: saved.lines().map(str::to_string).collect(),
            writing: None,
        }
    }

    pub fn show(&mut self, detail: Arc<PullDetail>, cx: &mut Context<Self>) {
        let first = self.detail.is_none();
        let same = self
            .detail
            .as_ref()
            .is_some_and(|old| old.files == detail.files);
        if !same {
            self.lines = detail
                .files
                .iter()
                .map(|file| diff::lines(&file.patch))
                .collect();
            self.marks = detail.files.iter().map(mark).collect();
        }
        if first {
            let files = detail.files.iter().zip(&self.marks);
            let looked_at = files.filter(|(_, mark)| self.viewed.contains(*mark));
            self.folded = looked_at.map(|(file, _)| file.path.clone()).collect();
        }
        self.detail = Some(detail);
        self.arrange(cx);
        if !same {
            self.list.remeasure();
        }
    }

    fn arrange(&mut self, cx: &mut Context<Self>) {
        let Some(detail) = &self.detail else { return };
        let place = self.writing.as_ref().map(|(place, ..)| place);
        let rows = rows(detail, &self.lines, &self.folded, place);
        let (range, count) = difference(&self.rows, &rows);
        if !range.is_empty() || count > 0 {
            self.list.splice(range, count);
            guess_heights(&self.list, LINE_HEIGHT);
        }
        self.rows = rows;
        cx.notify();
    }

    fn fold(&mut self, path: &str, folded: bool, cx: &mut Context<Self>) {
        if folded {
            self.folded.insert(path.to_string());
        } else {
            self.folded.remove(path);
        }
        self.arrange(cx);
    }

    fn view(&mut self, at: usize, viewed: bool, cx: &mut Context<Self>) {
        let Some((mark, detail)) = self.marks.get(at).zip(self.detail.clone()) else {
            return;
        };
        if viewed {
            self.viewed.insert(mark.clone());
        } else {
            self.viewed.remove(mark);
        }
        // Marks of older versions are of no use any more.
        self.viewed.retain(|mark| self.marks.contains(mark));
        let saved: Vec<&str> = self.viewed.iter().map(String::as_str).collect();
        State::get(cx)
            .engine
            .set_setting(&viewed_key(&self.repo, self.number), &saved.join("\n"));
        self.fold(&detail.files[at].path, viewed, cx);
    }

    fn write(&mut self, place: Place, window: &mut Window, cx: &mut Context<Self>) {
        // What is written already moves along to the line pressed.
        let mut draft = SharedString::default();
        if let Some((at, input, _)) = &self.writing {
            draft = input.read(cx).text(cx);
            if input.read(cx).is_busy() || (*at == place && !draft.is_empty()) {
                return;
            }
            if *at == place {
                self.writing = None;
                return self.arrange(cx);
            }
        }
        let (repo, number) = (self.repo.clone(), self.number);
        let input = cx.new(|cx| CommentBox::new(repo, number, Some(place.clone()), window, cx));
        input.update(cx, |input, cx| {
            input.write(draft, window, cx);
            input.focus(window, cx);
        });
        let done = cx.subscribe(&input, |this, _, _: &Done, cx| {
            this.writing = None;
            this.arrange(cx);
        });
        self.writing = Some((place, input, done));
        self.arrange(cx);
    }

    fn head(&self, at: usize, file: &FileDiff, cx: &mut Context<Self>) -> AnyElement {
        let folded = self.folded.contains(&file.path);
        let path = file.path.clone();
        div()
            .flex()
            .items_center()
            .gap(px(12.))
            .h(px(40.))
            .pl(px(6.))
            .pr(px(14.))
            .bg(RAISED)
            .border_1()
            .border_color(LINE)
            .rounded_t(px(9.))
            .child(
                row("fold", false)
                    .role(Role::Button)
                    .aria_label(file.path.clone())
                    .aria_expanded(!folded)
                    .flex_1()
                    .min_w_0()
                    .gap(px(9.))
                    .h(px(32.))
                    .px(px(8.))
                    .font_family(MONO)
                    .text_size(px(12.))
                    .child(
                        (if folded {
                            Glyph::ArrowRight
                        } else {
                            Glyph::ArrowDown
                        })
                        .draw(TEXT_MUTED),
                    )
                    .child(div().min_w_0().truncate().child(file.path.clone()))
                    .on_click(cx.listener(move |this, _, _, cx| this.fold(&path, !folded, cx))),
            )
            .child(change_size(file.additions, file.deletions))
            .child(
                div().flex_none().text_color(TEXT_SUB).child(
                    Checkbox::new("viewed")
                        .label("Viewed")
                        .checked(self.viewed.contains(&self.marks[at]))
                        .on_click(
                            cx.listener(move |this, viewed, _, cx| this.view(at, *viewed, cx)),
                        ),
                ),
            )
            .into_any_element()
    }

    fn line(&self, path: &str, line: &Line, cx: &mut Context<Self>) -> AnyElement {
        let (sign, background, color) = match line.kind {
            LineKind::Hunk => ("", None, TEXT_DIM),
            LineKind::Same => ("", None, TEXT_SUB),
            LineKind::Added => ("+", Some(GREEN.alpha(0.10)), TEXT),
            LineKind::Removed => ("−", Some(RED.alpha(0.10)), TEXT),
        };
        let removed = line.kind == LineKind::Removed;
        let number = |n: Option<u64>| {
            let text = n.map_or(String::new(), |n| n.to_string());
            div()
                .w(px(40.))
                .flex_none()
                .text_right()
                .text_color(TEXT_DIM)
                .child(text)
        };
        let row = code_frame()
            .flex()
            .when_some(background, |row, color| row.bg(color))
            .child(number(line.old))
            .child(number(line.new))
            .child(
                div()
                    .w(px(28.))
                    .flex_none()
                    .text_center()
                    .text_color(if removed { RED } else { GREEN })
                    .child(sign),
            )
            // Long lines wrap, so that nothing hides beyond the edge.
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .pr(px(14.))
                    .text_color(color)
                    .child(line.text.clone()),
            );
        let Some(number) = line.new.or(line.old) else {
            return row.into_any_element();
        };
        let place = (path.to_string(), number, removed);
        row.id("line")
            .role(Role::Button)
            .aria_label(format!("Comment on line {number}"))
            .cursor_pointer()
            .hover(|style| style.bg(SELECTED))
            .on_click(cx.listener(move |this, _, window, cx| this.write(place.clone(), window, cx)))
            .into_any_element()
    }

    fn entry(&mut self, at: usize, cx: &mut Context<Self>) -> AnyElement {
        let (Some(row), Some(detail)) = (self.rows.get(at).copied(), self.detail.clone()) else {
            return div().into_any_element();
        };
        let content = match row {
            Row::Head(file) => self.head(file, &detail.files[file], cx),
            Row::Line(file, line) => self.line(&detail.files[file].path, &self.lines[file][line], cx),
            Row::Blank(_) => code_frame()
                .px(px(14.))
                .py(px(8.))
                .text_color(TEXT_MUTED)
                .child("No text changes to show")
                .into_any_element(),
            Row::Said(comment) => {
                let viewer = State::get(cx).now.viewer.clone();
                code_frame()
                    .py(px(6.))
                    .pl(px(80.))
                    .pr(px(14.))
                    .child(remark(&detail, &detail.comments[comment], viewer.as_deref(), cx))
                    .into_any_element()
            }
            Row::Write => match &self.writing {
                Some((_, input, _)) => code_frame()
                    .py(px(6.))
                    .pl(px(80.))
                    .pr(px(14.))
                    .child(div().max_w(px(560.)).child(input.clone()))
                    .into_any_element(),
                None => div().into_any_element(),
            },
            Row::Foot => div()
                .pb(px(18.))
                .child(div().h(px(7.)).bg(CODE).rounded_b(px(9.)).border_1().border_t_0().border_color(LINE))
                .into_any_element(),
            Row::More => div()
                .pb(px(18.))
                .text_color(TEXT_MUTED)
                .child(format!("Only the first {FILE_LIMIT} files are here. Open the pull request on GitHub for the rest."))
                .into_any_element(),
        };
        div().id(at).px(px(24.)).child(content).into_any_element()
    }
}

/// The dark ground of a diff, with its frame at both sides.
fn code_frame() -> Div {
    div()
        .bg(CODE)
        .border_x_1()
        .border_color(LINE)
        .font_family(MONO)
        .text_size(px(12.))
        .line_height(LINE_HEIGHT)
}

/// What somebody said about a line.
fn remark(detail: &PullDetail, comment: &Comment, viewer: Option<&str>, cx: &App) -> Div {
    let who = Who::person(&comment.author, viewer);
    div()
        .max_w(px(640.))
        .px(px(12.))
        .py(px(9.))
        .rounded(px(9.))
        .border_1()
        .border_color(LINE_CARD)
        .bg(CARD)
        .font_family(FONT)
        .text_size(px(13.))
        .line_height(relative(1.6))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .pb(px(4.))
                .child(who.avatar(18., cx))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::MEDIUM)
                        .child(who.name),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(TEXT_MUTED)
                        .child(ago(comment.created_at)),
                ),
        )
        .child(said(format!("said-{}", comment.id), detail, comment, cx))
}

impl Render for Changes {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewed = self
            .marks
            .iter()
            .filter(|mark| self.viewed.contains(*mark))
            .count();
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .flex_none()
                    .px(px(24.))
                    .pt(px(12.))
                    .text_color(TEXT_SUB)
                    .child(format!(
                        "{viewed} of {} viewed. Press a line to comment on it.",
                        self.marks.len()
                    )),
            )
            .child(
                div()
                    .id("files")
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(
                        list(
                            self.list.clone(),
                            cx.processor(|this, at, _, cx| this.entry(at, cx)),
                        )
                        .size_full(),
                    )
                    .child(keep_heights(&self.list, LINE_HEIGHT, &self.width))
                    .vertical_scrollbar(&self.list),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // Not the attribute of the same name from GPUI.
    use std::prelude::v1::test;

    fn detail() -> PullDetail {
        let file = |path: &str, patch: &str| FileDiff {
            path: path.into(),
            additions: 1,
            deletions: 1,
            patch: patch.into(),
        };
        let comment = Comment {
            id: "1".into(),
            author: "ann".into(),
            trusted: true,
            body: "why".into(),
            place: Some("a.rs:2".into()),
            created_at: 0,
        };
        PullDetail {
            repo: "me/app".into(),
            number: 1,
            head_ref: "x".into(),
            head_sha: "0".into(),
            base_ref: "main".into(),
            additions: 2,
            deletions: 2,
            mergeable: Some(true),
            behind: false,
            review: String::new(),
            reviews: vec![],
            requested: vec![],
            files: vec![
                file("a.rs", "@@ -1,2 +1,2 @@\n a\n-b\n+c"),
                file("logo.png", ""),
            ],
            checks: vec![],
            comments: vec![comment],
            synced_at: 0,
        }
    }

    fn list(folded: &[&str], writing: Option<Place>) -> Vec<Row> {
        let detail = detail();
        let lines: Vec<_> = detail
            .files
            .iter()
            .map(|file| diff::lines(&file.patch))
            .collect();
        let folded = folded.iter().map(|path| path.to_string()).collect();
        rows(&detail, &lines, &folded, writing.as_ref())
    }

    #[test]
    fn comments_stand_under_their_line() {
        use Row::*;
        let plain = list(&[], None);
        let expected = [
            Head(0),
            Line(0, 0),
            Line(0, 1),
            Line(0, 2),
            Line(0, 3),
            Said(0),
            Foot,
            Head(1),
            Blank(1),
            Foot,
        ];
        assert_eq!(plain, expected);
        // Line 2 of the old file is the removed one, not the added one.
        let removed = list(&[], Some(("a.rs".into(), 2, true)));
        assert_eq!(removed[3..6], [Line(0, 2), Write, Line(0, 3)]);
        let added = list(&[], Some(("a.rs".into(), 2, false)));
        assert_eq!(added[4..7], [Line(0, 3), Said(0), Write]);
        assert_eq!(list(&["a.rs"], None)[..3], [Head(0), Foot, Head(1)]);
    }

    #[test]
    fn only_what_differs_is_replaced() {
        let (open, folded) = (list(&[], None), list(&["a.rs"], None));
        assert_eq!(difference(&open, &folded), (1..6, 0));
        assert_eq!(difference(&folded, &open), (1..1, 5));
        assert_eq!(difference(&open, &open), (10..10, 0));
    }
}
