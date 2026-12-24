//! Beside the thread: what the task is, what came out of it, and what it
//! changed.

use crate::state::*;
use crate::ui::glyph::*;
use crate::ui::parts::*;
use crate::ui::theme::*;
use crate::ui::{diff, log::Log};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use saihai_core::model::{Task, *};
use std::collections::HashSet;
use std::time::Duration;

/// The least time between two looks at the worktree.
const PAUSE: Duration = Duration::from_secs(3);

pub struct Aside {
    task_id: String,
    files: Vec<FileDiff>,
    error: Option<String>,
    loaded: bool,
    /// Something may have changed since the files were read.
    stale: bool,
    reading: Option<gpui_kit::Task<()>>,
    open: HashSet<String>,
    seen: Option<(TaskStatus, bool)>,
}

impl Aside {
    pub fn new(task_id: String, log: &Entity<Log>, cx: &mut Context<Self>) -> Self {
        cx.observe(&State::entity(cx), |this, state, cx| {
            let seen = state
                .read(cx)
                .now
                .task(&this.task_id)
                .map(|task| (task.status, task.worktree.is_some()));
            this.stale |= seen != this.seen;
            this.seen = seen;
            cx.notify();
        })
        .detach();
        cx.observe(log, |this, _, cx| {
            this.stale = true;
            cx.notify();
        })
        .detach();
        Self {
            task_id,
            files: vec![],
            error: None,
            loaded: false,
            stale: true,
            reading: None,
            open: HashSet::new(),
            seen: None,
        }
    }

    /// Whether a diff is open and wants more room.
    pub fn is_wide(&self) -> bool {
        self.files.iter().any(|file| self.open.contains(&file.path))
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if !self.stale || self.reading.is_some() {
            return;
        }
        self.stale = false;
        let state = State::get(cx);
        let (engine, id) = (state.engine.clone(), self.task_id.clone());
        let read = state
            .runtime
            .spawn(async move { engine.task_diff(&id).await });
        self.reading = Some(cx.spawn(async move |this, cx| {
            let files = read.await.unwrap_or_else(|error| Err(error.into()));
            let _ = this.update(cx, |this, cx| {
                this.loaded = true;
                match files {
                    Ok(files) => (this.files, this.error) = (files, None),
                    Err(error) => this.error = Some(format!("{error:#}")),
                }
                cx.notify();
            });
            cx.background_executor().timer(PAUSE).await;
            let _ = this.update(cx, |this, cx| {
                this.reading = None;
                if this.stale {
                    cx.notify();
                }
            });
        }));
    }

    fn changes(&self, cx: &mut Context<Self>) -> Div {
        let (added, removed) = self.files.iter().fold((0, 0), |(a, d), file| {
            (a + file.additions, d + file.deletions)
        });
        let quiet = |text: String| div().text_color(TEXT_MUTED).child(text);
        section("Changed files")
            .when(!self.files.is_empty(), |section| {
                section.child(
                    fact(count(self.files.len(), "file"), change_size(added, removed))
                        .text_size(px(12.)),
                )
            })
            .map(
                |section| match (&self.error, self.loaded, self.files.is_empty()) {
                    (Some(error), ..) => {
                        section.child(quiet(format!("The changes could not be read: {error}")))
                    }
                    (None, false, _) => section.child(quiet("Reading the worktree…".into())),
                    (None, true, true) => section.child(quiet("None".into())),
                    _ => section,
                },
            )
            .child(
                div().flex().flex_col().gap(px(2.)).mx(px(-8.)).children(
                    self.files
                        .iter()
                        .enumerate()
                        .map(|(index, file)| self.file(index, file, cx)),
                ),
            )
    }

    fn file(&self, index: usize, file: &FileDiff, cx: &mut Context<Self>) -> Stateful<Div> {
        let (open, path) = (self.open.contains(&file.path), file.path.clone());
        let arrow = if open {
            Glyph::ArrowDown
        } else {
            Glyph::ArrowRight
        };
        div()
            .id(("file", index))
            .child(
                row("path", false)
                    .role(Role::Button)
                    .aria_label(file.path.clone())
                    .aria_expanded(open)
                    .gap(px(8.))
                    .h(px(30.))
                    .px(px(8.))
                    .font_family(MONO)
                    .text_size(px(12.))
                    .text_color(TEXT_SUB)
                    .child(arrow.draw(TEXT_MUTED))
                    // The end of a path says more than its beginning.
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis_start()
                            .child(file.path.clone()),
                    )
                    .child(change_size(file.additions, file.deletions))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.open.remove(&path) {
                            this.open.insert(path.clone());
                        }
                        cx.notify();
                    })),
            )
            .when(open, |row| {
                row.child(framed_diff("diff", file).mx(px(8.)).mt(px(4.)).mb(px(8.)))
            })
    }
}

/// A diff in a frame of its own, without repeating the file's name.
pub fn framed_diff(id: impl Into<ElementId>, file: &FileDiff) -> Div {
    div()
        .border_1()
        .border_color(LINE)
        .rounded(px(8.))
        .overflow_hidden()
        .child(diff::body(id, file, None).restrict_scroll_to_axis())
}

fn section(heading: &'static str) -> Div {
    div().flex().flex_col().gap(px(10.)).child(caption(heading))
}

fn tokens(n: u64) -> String {
    if n < 1000 {
        n.to_string()
    } else {
        format!("{}k", (n + 500) / 1000)
    }
}

/// "12m", from the start to the end or to now.
pub fn elapsed(task: &Task) -> Option<String> {
    let start = task.started_at?;
    Some(match task.finished_at {
        Some(end) => ago(now() - (end - start).max(0)),
        None => ago(start),
    })
}

fn facts(now: &Snapshot, task: &Task, cx: &App) -> Div {
    let session = now
        .sessions
        .iter()
        .find(|session| Some(&session.id) == task.session_id.as_ref());
    let repo = now
        .channel(&task.channel_id)
        .and_then(|channel| channel.repo_slug.clone());
    let needs = task.depends_on.iter().filter_map(|id| now.task(id));
    section("Task")
        .child(fact("Agent", agent(task.agent)))
        .when(task.read_only, |facts| {
            facts.child(fact("Access", "Reads only"))
        })
        .when_some(elapsed(task), |facts, time| facts.child(fact("Time", time)))
        .when_some(task.branch.clone(), |facts, branch| {
            facts.child(fact("Branch", mono(branch).truncate()))
        })
        .when_some(task.port, |facts, port| {
            facts.child(fact("Port", port.to_string()))
        })
        .when_some(
            session.filter(|session| session.context_size > 0),
            |facts, session| {
                let used = format!(
                    "{} of {} tokens",
                    tokens(session.tokens_used),
                    tokens(session.context_size)
                );
                facts.child(fact("Context", used))
            },
        )
        .when_some(task.pr_number.zip(repo), |facts, (number, repo)| {
            let link = link("pull-request", format!("#{number}")).on_click(move |_, _, cx| {
                State::go(
                    Route::Pull {
                        repo: repo.clone(),
                        number,
                    },
                    cx,
                )
            });
            facts.child(fact("Pull request", link))
        })
        .when(!task.refs.is_empty(), |facts| {
            facts.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .children(task.refs.iter().map(|item| {
                        let (repo, number, kind) = (item.repo.clone(), item.number, item.kind);
                        div()
                            .id(("ref", number as usize))
                            .role(Role::Link)
                            .aria_label(format!("#{} {}", item.number, item.title))
                            .tab_index(0)
                            .cursor_pointer()
                            .rounded(px(5.))
                            .border_1()
                            .border_color(LINE)
                            .hover(|style| style.border_color(LINE_STRONG))
                            .focus_visible(|style| style.border_color(ACCENT))
                            .on_click(move |_, _, cx| match kind {
                                ItemKind::PullRequest => State::go(
                                    Route::Pull {
                                        repo: repo.clone(),
                                        number,
                                    },
                                    cx,
                                ),
                                ItemKind::Issue => cx.open_url(&format!(
                                    "https://github.com/{repo}/issues/{number}"
                                )),
                            })
                            .child(reference(item, cx))
                    })),
            )
        })
        .when(!task.depends_on.is_empty(), |facts| {
            facts
                .child(div().text_color(TEXT_SUB).child("Builds on"))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .mx(px(-8.))
                        .children(needs.map(|task| task_link(now, task))),
                )
        })
}

fn link(id: &'static str, text: String) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Link)
        .aria_label(text.clone())
        .tab_index(0)
        .text_color(ACCENT)
        .cursor_pointer()
        .hover(|style| style.text_color(TEXT))
        .focus_visible(|style| style.underline())
        .child(text)
}

/// Another task, by its state and title.
pub fn task_link(now: &Snapshot, task: &Task) -> Stateful<Div> {
    let (look, id) = (task_look(now, task), task.id.clone());
    row(SharedString::from(format!("task-{id}")), false)
        .role(Role::Link)
        .aria_label(task.title.clone())
        .gap(px(8.))
        .h(px(30.))
        .px(px(8.))
        .child(look.glyph.draw(look.color))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(task.title.clone()),
        )
        .on_click(move |_, _, cx| State::go(Route::Thread(id.clone()), cx))
}

fn result(result: &TaskResult) -> Div {
    let field = |label: &'static str| {
        div()
            .flex()
            .flex_col()
            .gap(px(3.))
            .child(div().text_size(px(12.)).text_color(TEXT_SUB).child(label))
    };
    let points = |id: &'static str, points: &[String]| {
        markdown(
            id,
            points
                .iter()
                .map(|point| format!("- {point}\n"))
                .collect::<String>(),
        )
    };
    section("Result")
        .child(field("Summary").child(markdown("summary", result.summary.clone())))
        .child(match result.changed_files.as_slice() {
            [] => field("Changed files").child("None"),
            files => field("Changed files")
                .children(files.iter().map(|path| mono(path.clone()).truncate())),
        })
        .child(
            field("Verification").child(match result.verification.trim() {
                "" => div()
                    .text_color(TEXT_MUTED)
                    .child("Nothing was checked")
                    .into_any_element(),
                text => markdown("verification", text.to_string()).into_any_element(),
            }),
        )
        .child(
            field("Open points").child(match result.open_points.as_slice() {
                [] => div().child("None").into_any_element(),
                open => points("open-points", open).into_any_element(),
            }),
        )
        .when(!result.out_of_scope.is_empty(), |section| {
            section.child(field("Out of scope").child(points("out-of-scope", &result.out_of_scope)))
        })
}

impl Render for Aside {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh(cx);
        let now = State::get(cx).now.clone();
        let task = now.task(&self.task_id);
        div()
            .id("task-details")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(26.))
            .px(px(20.))
            .py(px(18.))
            .when_some(task, |aside, task| {
                aside
                    .child(facts(&now, task, cx).flex_none())
                    .when_some(task.result.as_ref(), |aside, done| {
                        aside.child(result(done).flex_none())
                    })
                    // A task without a worktree has changed nothing yet.
                    .when(task.session_id.is_some(), |aside| {
                        aside.child(self.changes(cx).flex_none())
                    })
            })
    }
}

#[cfg(test)]
mod tests {
    use super::tokens;

    #[test]
    fn rounds_tokens() {
        assert_eq!(
            [tokens(0), tokens(940), tokens(62_400), tokens(200_000)],
            ["0", "940", "62k", "200k"]
        );
    }
}
