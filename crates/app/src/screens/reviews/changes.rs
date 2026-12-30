//! What a task changed: its summary and its diff.
//!
//! It is a view of its own so that it is drawn again only when it changed,
//! not each time an agent somewhere writes a word.

use crate::screens::inbox::heading;
use crate::state::*;
use crate::ui::diff::{self, OnLine};
use crate::ui::glyph::*;
use crate::ui::parts::*;
use crate::ui::theme::*;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use saihai_core::model::{Task, *};
use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;

/// Files with more lines than this start closed.
const LARGE: usize = 600;

/// What the top of the page says about the task.
#[derive(Clone, Debug, PartialEq)]
struct About {
    task: Task,
    repo: Option<String>,
    issue: Option<u64>,
    ci: Option<CiState>,
}

impl About {
    fn new(now: &Snapshot, task: Task) -> Self {
        let repo = now
            .channel(&task.channel_id)
            .and_then(|channel| channel.repo_slug.clone());
        let pull = repo
            .as_deref()
            .zip(task.pr_number)
            .and_then(|(repo, number)| now.item(repo, number));
        Self {
            issue: now.source_issue(&task.id),
            ci: pull.map(|pull| pull.ci),
            repo,
            task,
        }
    }

    /// Changes whenever the diff may have.
    fn version(&self) -> (&str, Option<Millis>, Option<u64>, u64, u64) {
        let task = &self.task;
        (
            &task.id,
            task.finished_at,
            task.pr_number,
            task.additions,
            task.deletions,
        )
    }
}

enum Files {
    Loading,
    Ready(Vec<FileDiff>),
    Failed(String),
}

pub struct Changes {
    about: Option<About>,
    files: Files,
    /// The branch a pull request goes into.
    pub base: Option<String>,
    closed: HashSet<String>,
    /// Item 0 is the summary; the files follow.
    list: ListState,
    width: Rc<Cell<Pixels>>,
    /// About how high a file is.
    each: Pixels,
    on_line: OnLine,
}

/// About how high an entry is, going by the lines of the open files.
fn usual_height(files: &[FileDiff], closed: &HashSet<String>) -> Pixels {
    const HEAD: usize = 60;
    const LINE: usize = 20;
    let open = files.iter().filter(|file| !closed.contains(&file.path));
    let lines: usize = open.map(|file| file.patch.lines().count()).sum();
    px((HEAD + lines * LINE / files.len().max(1)) as f32)
}

/// Generated files and the like, which would push the rest out of sight.
fn large(files: &[FileDiff]) -> HashSet<String> {
    files
        .iter()
        .filter(|file| file.patch.lines().count() > LARGE)
        .map(|file| file.path.clone())
        .collect()
}

impl Changes {
    pub fn new(on_line: OnLine, _: &mut Context<Self>) -> Self {
        Self {
            about: None,
            files: Files::Loading,
            base: None,
            closed: HashSet::new(),
            list: ListState::new(1, ListAlignment::Top, px(400.)),
            width: Rc::default(),
            each: px(0.),
            on_line,
        }
    }

    pub fn show(
        &mut self,
        now: &Snapshot,
        task: Option<Task>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let about = task.map(|task| About::new(now, task));
        if about == self.about {
            return;
        }
        let same = |a: &About, b: &About| a.version() == b.version();
        let known = self
            .about
            .as_ref()
            .zip(about.as_ref())
            .is_some_and(|(a, b)| same(a, b));
        self.about = about;
        if known {
            self.list.remeasure_items(0..1);
        } else {
            self.load(window, cx);
        }
        cx.notify();
    }

    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.files = Files::Loading;
        self.base = None;
        self.closed.clear();
        self.list.reset(2);
        cx.notify();
        let Some(about) = self.about.clone() else {
            return;
        };
        let engine = State::get(cx).engine.clone();
        let (id, pull) = (
            about.task.id.clone(),
            about.repo.clone().zip(about.task.pr_number),
        );
        let work = async move {
            let files = engine.task_diff(&id).await?;
            let detail = pull.and_then(|(repo, number)| engine.pull(&repo, number));
            Ok((files, detail.map(|detail| detail.base_ref)))
        };
        let this = cx.weak_entity();
        State::attempt(window, cx, work, move |result, _, cx| {
            let _ = this.update(cx, |this, cx| {
                // Another task may have been selected meanwhile.
                if this
                    .about
                    .as_ref()
                    .is_none_or(|now| now.version() != about.version())
                {
                    return;
                }
                match result {
                    Ok((files, base)) => {
                        this.closed = large(&files);
                        this.list.splice(1..2, files.len().max(1));
                        this.each = usual_height(&files, &this.closed);
                        guess_heights(&this.list, this.each);
                        (this.files, this.base) = (Files::Ready(files), base);
                    }
                    Err(error) => this.files = Files::Failed(format!("{error:#}")),
                }
                cx.notify();
            });
        });
    }

    fn toggle(&mut self, index: usize, path: &str, cx: &mut Context<Self>) {
        if !self.closed.remove(path) {
            self.closed.insert(path.to_string());
        }
        self.list.remeasure_items(index + 1..index + 2);
        cx.notify();
    }

    fn item(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let space = div().px(px(24.));
        if index == 0 {
            let about = self.about.as_ref().map(|about| self.summary(about, cx));
            return space
                .pt(px(24.))
                .pb(px(20.))
                .children(about)
                .into_any_element();
        }
        let message = |text: SharedString| div().py(px(12.)).text_color(TEXT_MUTED).child(text);
        let content = match &self.files {
            Files::Loading => message("Reading the changes…".into()).into_any_element(),
            Files::Failed(error) => div()
                .flex()
                .items_center()
                .gap(px(12.))
                .child(
                    message(format!("Could not read the changes: {error}").into())
                        .flex_1()
                        .min_w_0(),
                )
                .child(
                    secondary("read-again", "Try again")
                        .flex_none()
                        .on_click(cx.listener(|this, _, window, cx| this.load(window, cx))),
                )
                .into_any_element(),
            Files::Ready(files) => match files.get(index - 1) {
                Some(file) => self.file(index - 1, file, cx).into_any_element(),
                None => message("There are no changes to show.".into()).into_any_element(),
            },
        };
        space.pb(px(12.)).child(content).into_any_element()
    }

    fn file(&self, index: usize, file: &FileDiff, cx: &mut Context<Self>) -> Div {
        let open = !self.closed.contains(&file.path);
        let path = file.path.clone();
        div()
            .border_1()
            .border_color(LINE)
            .rounded(px(8.))
            .overflow_hidden()
            .child(
                row(("file", index), false)
                    .rounded_none()
                    .gap(px(10.))
                    .h(px(38.))
                    .px(px(14.))
                    .bg(RAISED)
                    .role(Role::Button)
                    .aria_expanded(open)
                    .aria_label(format!("Changes in {path}"))
                    .when(open, |bar| bar.border_b_1().border_color(LINE))
                    .child(
                        (if open {
                            Glyph::ArrowDown
                        } else {
                            Glyph::ArrowRight
                        })
                        .draw(TEXT_MUTED),
                    )
                    .child(mono(file.path.clone()).flex_1().min_w_0().truncate())
                    .child(change_size(file.additions, file.deletions).text_size(px(12.)))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle(index, &path, cx))),
            )
            .when(open, |block| {
                block.child(
                    diff::body(("diff", index), file, Some(self.on_line.clone()))
                        // The wheel scrolls the page unless it moves sideways.
                        .restrict_scroll_to_axis(),
                )
            })
    }

    fn summary(&self, about: &About, cx: &mut Context<Self>) -> Div {
        let task = &about.task;
        let result = task.result.clone().unwrap_or_default();
        let text = if result.summary.trim().is_empty() {
            "The agent left no summary.".into()
        } else {
            result.summary
        };
        div()
            .flex()
            .flex_col()
            .gap(px(20.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(heading(task.title.clone()))
                    .child(
                        div().max_w(px(720.)).child(
                            markdown(SharedString::from(format!("summary-{}", task.id)), text)
                                .text_size(px(14.))
                                .line_height(relative(1.75))
                                .text_color(TEXT_SOFT),
                        ),
                    ),
            )
            .when_some(task.error.clone(), |top, error| {
                top.child(div().text_color(RED).child(error))
            })
            .child(facts(about, &result.verification, &result.open_points, cx))
    }
}

fn facts(
    about: &About,
    verification: &str,
    open_points: &[String],
    _: &mut Context<Changes>,
) -> Div {
    let task = &about.task;
    let name = |name: &'static str| div().flex_none().text_color(TEXT_MUTED).child(name);
    let fact = || div().flex().max_w_full().gap(px(10.));
    let link = |id: &'static str, text: String, to: Route| {
        div()
            .id(id)
            .role(Role::Link)
            .aria_label(text.clone())
            .min_w_0()
            .truncate()
            .tab_index(0)
            .cursor_pointer()
            .text_color(ACCENT)
            .hover(|style| style.text_color(TEXT))
            .focus_visible(|style| style.underline())
            .child(text)
            .on_click(move |_, _, cx| State::go(to.clone(), cx))
    };
    let (mark, tests) = match verification.trim() {
        "" => (
            Glyph::Waiting.draw(ORANGE),
            div().child("Not verified by the agent"),
        ),
        text => (
            icon(Glyph::Check, 14., GREEN),
            div().child(markdown(
                SharedString::from(format!("verified-{}", task.id)),
                text.to_string(),
            )),
        ),
    };
    let points = match open_points {
        [] => div().child("None"),
        [one] => div().child(one.clone()),
        many => div()
            .flex()
            .flex_col()
            .children(many.iter().map(|point| div().child(format!("• {point}")))),
    };
    div()
        .flex()
        .flex_wrap()
        .gap_x(px(28.))
        .gap_y(px(8.))
        .py(px(14.))
        .border_y_1()
        .border_color(LINE)
        .child(
            fact()
                .gap(px(7.))
                .child(mark.mt(px(3.)))
                .child(tests.min_w_0()),
        )
        .child(
            fact()
                .child(name("Agent"))
                .child(agent_logo(task.agent, 14.).mt(px(3.)))
                .child(link(
                    "open-thread",
                    task.agent.label().into(),
                    Route::Thread(task.id.clone()),
                )),
        )
        .when_some(
            about.repo.clone().zip(task.pr_number),
            |facts, (repo, number)| {
                facts.child(
                    fact()
                        .child(name("Pull request"))
                        .child(link(
                            "open-pull",
                            format!("#{number}"),
                            Route::Pull { repo, number },
                        ))
                        .when_some(about.ci, |fact, state| {
                            let (words, color) = ci(state);
                            fact.child(div().text_color(color).child(words))
                        }),
                )
            },
        )
        .when_some(about.issue, |facts, issue| {
            facts.child(fact().child(name("Issue")).child(format!("#{issue}")))
        })
        .child(fact().child(name("Open points")).child(points.min_w_0()))
}

impl Render for Changes {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let item = cx.processor(|this, index: usize, _, cx| this.item(index, cx));
        div()
            .size_full()
            .relative()
            .child(list(self.list.clone(), item).size_full())
            .child(keep_heights(&self.list, self.each, &self.width))
            .vertical_scrollbar(&self.list)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // `gpui_kit::*` brings a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn large_files_start_closed() {
        let file = |path: &str, lines| FileDiff {
            path: path.into(),
            additions: 0,
            deletions: 0,
            patch: "+x\n".repeat(lines),
        };
        let closed = large(&[file("a.rs", 10), file("Cargo.lock", LARGE + 1)]);
        assert_eq!(closed.into_iter().collect::<Vec<_>>(), ["Cargo.lock"]);
    }
}
