//! One pull request: what it does, its changes and its checks, up to the merge.

use super::github::arrange::{Key, Standing, at_work, standing};
use super::github::changes::Changes;
use super::github::comment::CommentBox;
use super::github::list::PullOrder;
use super::github::*;
use crate::state::*;
use crate::ui::glyph::*;
use crate::ui::parts::*;
use crate::ui::theme::*;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::{Disableable as _, IconName};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use saihai_core::model::{Task, *};
use std::collections::HashSet;
use std::sync::Arc;

const ASIDE: f32 = 264.;
/// Below this the facts move from the side into the overview.
const BESIDE: f32 = 860.;
/// Older entries wait behind a button, to keep the page light.
const ACTIVITY: usize = 40;

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Overview,
    Files,
    Checks,
}

/// What the bar under the header asks.
#[derive(Clone, Copy, PartialEq)]
enum Asking {
    Nothing,
    Merge,
    Changes,
}

pub struct PullScreen {
    repo: String,
    number: u64,
    detail: Option<Arc<PullDetail>>,
    /// The items the saved copy was last read with.
    items: Arc<Vec<GithubItem>>,
    here: bool,
    loading: bool,
    /// Why GitHub could not be asked.
    error: Option<String>,
    tab: Tab,
    asking: Asking,
    busy: bool,
    all_activity: bool,
    /// Checks whose log is not as it is at first: failed ones start open.
    turned: HashSet<u64>,
    changes: Entity<Changes>,
    comment: Entity<CommentBox>,
    wanted: Entity<TextareaState>,
    focus: FocusHandle,
}

/// Why a pull request cannot be merged yet. The engine would refuse too, or
/// GitHub would.
fn held_back(
    now: &Snapshot,
    item: &GithubItem,
    detail: Option<&PullDetail>,
    task: Option<&Task>,
) -> Option<String> {
    if signed_out(now) {
        return Some("Sign in to GitHub first".into());
    }
    let Some(detail) = detail else {
        return Some("Its details have not been read yet".into());
    };
    if item.draft {
        return Some("It is still a draft".into());
    }
    if let Some(parent) = unmerged_parent(now, detail, task) {
        let name = parent.pr_number.map_or(parent.title.clone(), |number| {
            format!("#{number} {}", parent.title)
        });
        return Some(format!("It is built on {name}, which is not merged yet"));
    }
    if detail.mergeable == Some(false) {
        return Some(format!("It conflicts with {}", detail.base_ref));
    }
    let named = |state| -> Vec<&str> {
        detail
            .checks
            .iter()
            .filter(|check| check.state == state)
            .map(|check| check.name.as_str())
            .collect()
    };
    let (failed, running) = (named(CiState::Failed), named(CiState::Running));
    if !failed.is_empty() {
        return Some(format!("Failed: {}", failed.join(", ")));
    }
    if !running.is_empty() {
        return Some(format!("Still running: {}", running.join(", ")));
    }
    None
}

/// The task whose unmerged work this pull request contains.
fn unmerged_parent<'a>(
    now: &'a Snapshot,
    detail: &PullDetail,
    task: Option<&Task>,
) -> Option<&'a Task> {
    let open = |other: &&Task| {
        other.branch.is_some() && !matches!(other.status, TaskStatus::Done | TaskStatus::Failed)
    };
    let named = |task: &Task| {
        task.depends_on
            .iter()
            .filter_map(|id| now.task(id))
            .find(open)
    };
    let below = || {
        let channel = |task: &Task| {
            now.channel(&task.channel_id)
                .and_then(|c| c.repo_slug.as_deref())
        };
        now.tasks.iter().filter(open).find(|other| {
            other.branch.as_ref() == Some(&detail.base_ref)
                && channel(other) == Some(detail.repo.as_str())
        })
    };
    task.and_then(named).or_else(below)
}

/// "2m 14s"
fn duration(seconds: i64) -> String {
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3600 => format!("{}m {:02}s", seconds / 60, seconds % 60),
        _ => format!("{}h {:02}m", seconds / 3600, seconds / 60 % 60),
    }
}

/// The neighbours of a pull request in the list, and its place there.
struct Neighbours {
    place: String,
    before: Key,
    after: Key,
}

fn neighbours(order: &[Key], here: &Key) -> Option<Neighbours> {
    let at = order.iter().position(|key| key == here)?;
    let count = order.len();
    (count > 1).then(|| Neighbours {
        place: format!("{} of {count}", at + 1),
        before: order[(at + count - 1) % count].clone(),
        after: order[(at + 1) % count].clone(),
    })
}

impl PullScreen {
    pub fn new(repo: String, number: u64, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let wanted = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 8)
                .placeholder("What should change?")
        });
        cx.subscribe_in(&wanted, window, |this, _, event, window, cx| match event {
            InputEvent::PressEnter {
                secondary: true, ..
            } => this.request_changes(window, cx),
            InputEvent::Change => cx.notify(),
            _ => {}
        })
        .detach();
        cx.observe_in(&State::entity(cx), window, |this, _, window, cx| {
            this.follow(window, cx);
            cx.notify();
        })
        .detach();
        let mut this = Self {
            changes: cx.new(|cx| Changes::new(repo.clone(), number, cx)),
            comment: cx.new(|cx| CommentBox::new(repo.clone(), number, None, window, cx)),
            repo,
            number,
            detail: None,
            items: Arc::default(),
            here: false,
            loading: false,
            error: None,
            tab: Tab::Overview,
            asking: Asking::Nothing,
            busy: false,
            all_activity: false,
            turned: HashSet::new(),
            wanted,
            focus: cx.focus_handle(),
        };
        this.follow(window, cx);
        this
    }

    // ---- Data ----

    /// Reads the saved copy when it may have changed, and asks GitHub each
    /// time the person comes here. Does nothing while out of sight.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = State::get(cx);
        let here = matches!(&state.route, Route::Pull { repo, number } if *repo == self.repo && *number == self.number);
        let came = here && !self.here;
        self.here = here;
        if !here {
            self.asking = if self.busy {
                self.asking
            } else {
                Asking::Nothing
            };
            return;
        }
        let items = state.now.items.clone();
        if came || !Arc::ptr_eq(&items, &self.items) {
            self.items = items;
            self.read(window, cx);
        }
        if came {
            self.focus.focus(window, cx);
            self.load(window, cx);
        }
    }

    fn read(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (engine, repo, number) = (
            State::get(cx).engine.clone(),
            self.repo.clone(),
            self.number,
        );
        let this = cx.weak_entity();
        State::attempt(
            window,
            cx,
            async move { Ok(engine.pull(&repo, number)) },
            move |found, _, cx| {
                let _ = this.update(cx, |this, cx| {
                    if let Ok(Some(found)) = found {
                        this.receive(found, cx);
                    }
                });
            },
        );
    }

    fn receive(&mut self, detail: PullDetail, cx: &mut Context<Self>) {
        if self.detail.as_deref() == Some(&detail) {
            return;
        }
        // A yes was for the commits shown at that time.
        if self
            .detail
            .as_ref()
            .is_some_and(|old| old.head_sha != detail.head_sha)
            && !self.busy
        {
            self.asking = Asking::Nothing;
        }
        let detail = Arc::new(detail);
        self.changes
            .update(cx, |changes, cx| changes.show(detail.clone(), cx));
        self.detail = Some(detail);
        cx.notify();
    }

    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        self.loading = true;
        cx.notify();
        let (engine, repo, number) = (
            State::get(cx).engine.clone(),
            self.repo.clone(),
            self.number,
        );
        let this = cx.weak_entity();
        State::attempt(
            window,
            cx,
            async move { engine.load_pull(&repo, number).await },
            move |result, _, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.loading = false;
                    match result {
                        Ok(detail) => {
                            this.error = None;
                            this.receive(detail, cx);
                        }
                        Err(error) => this.error = Some(format!("{error:#}")),
                    }
                    cx.notify();
                });
            },
        );
    }

    // ---- Actions ----

    fn act(
        &mut self,
        work: impl Future<Output = anyhow::Result<()>> + Send + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.busy = true;
        cx.notify();
        let this = cx.weak_entity();
        State::attempt(window, cx, work, move |result, window, cx| {
            let done = result.is_ok();
            if let Err(error) = result {
                State::complain(&error, window, cx);
            }
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                if done {
                    this.asking = Asking::Nothing;
                    this.wanted
                        .update(cx, |input, cx| input.set_value("", window, cx));
                }
                cx.notify();
            });
        });
    }

    fn merge(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let (engine, repo, number) = (
            State::get(cx).engine.clone(),
            self.repo.clone(),
            self.number,
        );
        self.act(
            async move { engine.merge_pull(&repo, number).await },
            window,
            cx,
        );
    }

    fn request_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.wanted.read(cx).value().trim().to_string();
        let state = State::get(cx);
        let Some(task) = state.now.task_for(&self.repo, self.number) else {
            return;
        };
        if self.busy || text.is_empty() {
            return;
        }
        let (engine, id) = (state.engine.clone(), task.id.clone());
        self.act(
            async move { engine.message_task(&id, &text).await },
            window,
            cx,
        );
    }

    fn ask(&mut self, asking: Asking, window: &mut Window, cx: &mut Context<Self>) {
        self.asking = asking;
        if asking == Asking::Changes {
            self.wanted.update(cx, |input, cx| input.focus(window, cx));
        }
        cx.notify();
    }

    // ---- The top ----

    fn top(&self, page: &Page, narrow: bool, cx: &mut Context<Self>) -> Div {
        let bar = header(cx)
            .h_auto()
            .min_h(px(48.))
            .flex_wrap()
            .gap(px(8.))
            .py(px(7.))
            .pr(px(14.))
            .child(
                ghost("back", if narrow { "" } else { "Pull Requests" })
                    .accessibility_label("Pull Requests")
                    .icon(Glyph::Back.kit().text_color(TEXT_SUB))
                    .text_color(TEXT_SUB)
                    .ml(px(-8.))
                    .px(px(8.))
                    .on_click(|_, _, cx| State::go(Route::Pulls, cx)),
            )
            .child(div().text_color(TEXT_DIM).child("/"))
            .child(
                div()
                    .flex_1()
                    .min_w(px(120.))
                    .truncate()
                    .child(format!("{} #{}", page.short, self.number)),
            )
            .children(self.steps(cx));
        if page.item.is_none_or(|item| item.state != ItemState::Open) {
            return bar;
        }
        let blocked = page.held.is_some() || self.busy || self.asking == Asking::Merge;
        bar.children(self.second_action(page, cx)).child(
            primary("merge", "Approve and merge")
                .disabled(blocked)
                .when_some(page.held.clone(), |button, reason| button.tooltip(reason))
                .on_click(cx.listener(|this, _, window, cx| this.ask(Asking::Merge, window, cx))),
        )
    }

    /// The pull requests before and after this one in the list.
    fn steps(&self, cx: &App) -> Vec<AnyElement> {
        let order = cx
            .try_global::<PullOrder>()
            .map_or(&[][..], |order| &order.0);
        let Some(near) = neighbours(order, &(self.repo.clone(), self.number)) else {
            return vec![];
        };
        let step = |id: &'static str, name: IconName, label: &'static str, to: Key| {
            Button::new(id)
                .ghost()
                .icon(component::Icon::new(name).text_color(TEXT_SUB))
                .size(px(30.))
                .accessibility_label(label)
                .tooltip(label)
                .on_click(move |_, _, cx| {
                    State::go(
                        Route::Pull {
                            repo: to.0.clone(),
                            number: to.1,
                        },
                        cx,
                    )
                })
                .into_any_element()
        };
        vec![
            div()
                .flex_none()
                .text_size(px(12.))
                .text_color(TEXT_MUTED)
                .child(near.place)
                .into_any_element(),
            step(
                "previous",
                IconName::ChevronUp,
                "Previous pull request",
                near.before,
            ),
            step(
                "next",
                IconName::ChevronDown,
                "Next pull request",
                near.after,
            ),
        ]
    }

    /// What else is worth pressing, which depends on the agent behind it.
    fn second_action(&self, page: &Page, cx: &mut Context<Self>) -> Option<Button> {
        let task = page.task.filter(|task| at_work(task))?;
        let waiting = page
            .now
            .attention
            .iter()
            .rfind(|item| item.task_id.as_ref() == Some(&task.id));
        if let Some(waiting) = waiting {
            let label = if waiting.body.kind() == "ci_failed" {
                "Retry with instructions"
            } else {
                "Answer in Inbox"
            };
            let id = waiting.id.clone();
            return Some(
                secondary("answer", label)
                    .on_click(move |_, _, cx| State::go_to_item(id.clone(), cx)),
            );
        }
        if task.is_active() {
            let to = Route::Thread(task.id.clone());
            return Some(
                secondary("open-thread", "Open thread")
                    .on_click(move |_, _, cx| State::go(to.clone(), cx)),
            );
        }
        Some(
            secondary("request-changes", "Request changes")
                .disabled(self.busy || self.asking == Asking::Changes)
                .on_click(cx.listener(|this, _, window, cx| this.ask(Asking::Changes, window, cx))),
        )
    }

    fn question(&self, page: &Page, cx: &mut Context<Self>) -> Option<Div> {
        let cancel = |busy: bool| {
            ghost("cancel", "Cancel")
                .disabled(busy)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.asking = Asking::Nothing;
                    this.focus.focus(window, cx);
                    cx.notify();
                }))
        };
        match self.asking {
            Asking::Nothing => None,
            // Checks that began or failed since take the question back.
            Asking::Merge if page.held.is_some() && !self.busy => None,
            Asking::Merge => {
                let base = self
                    .detail
                    .as_ref()
                    .map_or("the base branch", |detail| &detail.base_ref);
                let working = page.task.is_some_and(Task::is_active);
                let mut text = format!(
                    "Merge #{} into {base} on GitHub? This cannot be undone.",
                    self.number
                );
                if working {
                    text.push_str(" Its agent is still working on it.");
                }
                let confirm = while_busy(primary("confirm-merge", "Merge"), self.busy)
                    .on_click(cx.listener(|this, _, window, cx| this.merge(window, cx)));
                Some(strip(ORANGE, text, [cancel(self.busy), confirm]))
            }
            Asking::Changes => {
                let agent = page.task?.agent.label();
                let blank = self.wanted.read(cx).value().trim().is_empty();
                let send = while_busy(
                    primary("send-changes", format!("Send to {agent}")),
                    self.busy,
                )
                .when(blank, |button| button.disabled(true))
                .on_click(cx.listener(|this, _, window, cx| this.request_changes(window, cx)));
                Some(
                    div()
                        .flex()
                        .flex_none()
                        .items_end()
                        .gap(px(8.))
                        .py(px(8.))
                        .pl(px(18.))
                        .pr(px(14.))
                        .bg(CARD)
                        .border_b_1()
                        .border_color(LINE)
                        .child(
                            div().flex_1().min_w_0().child(
                                Textarea::new(&self.wanted)
                                    .appearance(false)
                                    .aria_label("What should change?"),
                            ),
                        )
                        .child(cancel(self.busy))
                        .child(send),
                )
            }
        }
    }

    fn trouble(&self, cx: &mut Context<Self>) -> Option<Div> {
        let again = while_busy(secondary("load-again", "Try again"), self.loading)
            .on_click(cx.listener(|this, _, window, cx| this.load(window, cx)));
        let (error, detail) = (self.error.as_ref()?, self.detail.as_ref()?);
        let age = ago(detail.synced_at);
        Some(strip(
            ORANGE,
            format!("Could not refresh: {error}. This copy is from {age} ago."),
            [again],
        ))
    }

    fn summary(&self, page: &Page, item: &GithubItem, cx: &mut Context<Self>) -> Div {
        let mut tabs = vec![(Tab::Overview, "Overview".to_string())];
        if let Some(detail) = &self.detail {
            let passed = detail
                .checks
                .iter()
                .filter(|check| check.state == CiState::Passed)
                .count();
            tabs.push((Tab::Files, format!("Files {}", detail.files.len())));
            tabs.push((
                Tab::Checks,
                format!("Checks {passed}/{}", detail.checks.len()),
            ));
        }
        let tabs = tabs.into_iter().map(|(tab, label)| {
            let id = SharedString::from(label.split(' ').next().unwrap_or_default().to_string());
            round_tab(id, label, self.tab == tab).on_click(cx.listener(move |this, _, _, cx| {
                this.tab = tab;
                cx.notify();
            }))
        });
        let look = &page.look;
        let open = item.state == ItemState::Open;
        div()
            .flex_none()
            .px(px(28.))
            .pt(px(26.))
            .pb(px(18.))
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(9.))
                    .child(
                        div()
                            .text_size(px(20.))
                            .line_height(relative(1.4))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(item.title.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_x(px(14.))
                            .gap_y(px(6.))
                            .text_color(TEXT_SUB)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(7.))
                                    .text_color(look.color)
                                    .child(icon(look.glyph, 14., look.color))
                                    .child(page.standing.label()),
                            )
                            .children(self.detail.as_ref().map(|detail| {
                                mono(format!("{} → {}", detail.head_ref, detail.base_ref))
                                    .min_w_0()
                                    .truncate()
                            }))
                            .children(
                                self.detail
                                    .as_ref()
                                    .map(|detail| change_size(detail.additions, detail.deletions)),
                            )
                            .when(self.loading, |line| {
                                line.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(7.))
                                        .child(spinner(TEXT_MUTED))
                                        .child("Refreshing"),
                                )
                            }),
                    )
                    .children(
                        page.held
                            .as_ref()
                            .filter(|_| open && self.detail.is_some())
                            .map(|reason| {
                                div()
                                    .text_color(ORANGE)
                                    .child(format!("Cannot be merged yet. {reason}."))
                            }),
                    ),
            )
            .child(div().flex().flex_wrap().gap(px(6.)).children(tabs))
    }

    // ---- Overview ----

    fn overview(
        &self,
        page: &Page,
        item: &GithubItem,
        beside: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let body = match item.body.trim() {
            "" => div()
                .text_color(TEXT_MUTED)
                .child("No description.")
                .into_any_element(),
            body => div()
                .text_size(px(14.))
                .line_height(relative(1.75))
                .child(markdown("body", body.to_string()))
                .into_any_element(),
        };
        div()
            .id("overview")
            .size_full()
            .overflow_y_scroll()
            .px(px(28.))
            .pb(px(28.))
            .child(
                div()
                    .max_w(px(760.))
                    .flex()
                    .flex_col()
                    .gap(px(20.))
                    .child(body)
                    .when(!beside, |column| {
                        column.child(
                            self.facts(page, item)
                                .pt(px(20.))
                                .border_t_1()
                                .border_color(LINE),
                        )
                    })
                    .child(
                        div()
                            .pt(px(20.))
                            .border_t_1()
                            .border_color(LINE)
                            .flex()
                            .flex_col()
                            .gap(px(14.))
                            .child(div().font_weight(FontWeight::SEMIBOLD).child("Activity"))
                            .children(self.activity(page, item, cx))
                            .child(self.comment.clone()),
                    ),
            )
            .into_any_element()
    }

    fn activity(&self, page: &Page, item: &GithubItem, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let viewer = page.now.viewer.as_deref();
        let maker = page.task.map_or_else(
            || Who::person(&item.author, viewer),
            |task| Who::agent(task.agent),
        );
        let mut entries = vec![entry(
            maker,
            "opened this pull request".into(),
            item.created_at,
            None,
        )];
        let comments = self
            .detail
            .as_ref()
            .map_or(&[][..], |detail| &detail.comments);
        let skipped = if self.all_activity {
            0
        } else {
            comments.len().saturating_sub(ACTIVITY)
        };
        if skipped > 0 {
            entries.push(
                ghost(
                    "earlier",
                    format!("Show {}", count(skipped, "earlier comment")),
                )
                .text_color(ACCENT)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.all_activity = true;
                    cx.notify();
                }))
                .into_any_element(),
            );
        }
        entries.extend(comments[skipped..].iter().map(|comment| {
            let what = match (&comment.place, comment.id.starts_with("review-")) {
                (Some(place), _) => format!("commented on {place}"),
                (None, true) => "reviewed".into(),
                (None, false) => "commented".into(),
            };
            let said = div()
                .mt(px(7.))
                .px(px(14.))
                .py(px(10.))
                .rounded(px(9.))
                .border_1()
                .border_color(LINE)
                .bg(CARD)
                .line_height(relative(1.7))
                .child(markdown(
                    SharedString::from(comment.id.clone()),
                    comment.body.clone(),
                ));
            entry(
                Who::person(&comment.author, viewer),
                what,
                comment.created_at,
                Some(said),
            )
        }));
        if let Some(task) = page.task.filter(|task| task.is_active()) {
            let look = task_look(&page.now, task);
            entries.push(
                div()
                    .flex()
                    .items_center()
                    .gap(px(11.))
                    .child(Who::agent(task.agent).avatar(22.))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .child(task.agent.label()),
                    )
                    .child(div().text_color(look.color).child(look.label))
                    .into_any_element(),
            );
        }
        entries
    }

    // ---- Checks ----

    fn checks(&self, detail: &PullDetail, cx: &mut Context<Self>) -> AnyElement {
        let last = detail.checks.len().saturating_sub(1);
        let rows = detail.checks.iter().enumerate().map(|(at, check)| {
            div()
                .when(at < last, |row| row.border_b_1().border_color(LINE))
                .child(self.check(at, check, cx))
        });
        div()
            .id("checks")
            .size_full()
            .overflow_y_scroll()
            .px(px(28.))
            .pb(px(28.))
            .map(|page| match detail.checks.is_empty() {
                true => page.child(
                    div()
                        .text_color(TEXT_MUTED)
                        .child("No checks run on this pull request."),
                ),
                false => page.child(
                    div()
                        .max_w(px(760.))
                        .border_1()
                        .border_color(LINE)
                        .rounded(px(9.))
                        .overflow_hidden()
                        .children(rows),
                ),
            })
            .into_any_element()
    }

    fn check(&self, at: usize, check: &Check, cx: &mut Context<Self>) -> Div {
        let (glyph, color, state) = match check.state {
            CiState::Passed => (Glyph::Done, GREEN, "Passed"),
            CiState::Failed => (Glyph::Failed, RED, "Failed"),
            CiState::Running => (Glyph::Running, ACCENT, "Running"),
            CiState::None => (Glyph::Queued, TEXT_MUTED, "Not run"),
        };
        let log = check.log.as_ref().filter(|log| !log.trim().is_empty());
        let open =
            log.is_some() && ((check.state == CiState::Failed) != self.turned.contains(&check.id));
        let id = check.id;
        // Shown as selected, a row has no hover: without a log there is nothing to press.
        let line = row(("check", at), log.is_none())
            .flex_1()
            .min_w_0()
            .gap(px(11.))
            .h(px(32.))
            .px(px(6.))
            .child(icon(glyph, 14., color))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .child(check.name.clone()),
            )
            .child(div().flex_none().text_color(color).child(state))
            .child(
                div()
                    .flex_none()
                    .w(px(62.))
                    .text_right()
                    .text_color(TEXT_MUTED)
                    .child(check.seconds.map(duration).unwrap_or_default()),
            )
            .child(div().w(px(10.)).flex_none().when(log.is_some(), |space| {
                space.child(
                    (if open {
                        Glyph::ArrowDown
                    } else {
                        Glyph::ArrowRight
                    })
                    .draw(TEXT_MUTED),
                )
            }));
        let line = match log {
            Some(_) => line
                .role(Role::Button)
                .aria_label(format!("Log of {}", check.name))
                .aria_expanded(open)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !this.turned.remove(&id) {
                        this.turned.insert(id);
                    }
                    cx.notify();
                })),
            None => line
                .role(Role::ListItem)
                .bg(transparent_black())
                .tab_stop(false)
                .cursor_default(),
        };
        div()
            .px(px(10.))
            .py(px(6.))
            .child(
                div().flex().items_center().gap(px(4.)).child(line).child(
                    match check.url.clone() {
                        Some(url) => icon_button(
                            ("check-link", at),
                            Glyph::External,
                            format!("Open {} on GitHub", check.name),
                        )
                        .on_click(move |_, _, cx| cx.open_url(&url))
                        .into_any_element(),
                        None => div().w(px(32.)).flex_none().into_any_element(),
                    },
                ),
            )
            .children(log.filter(|_| open).map(|log| {
                div()
                    .id(("log", at))
                    .mt(px(4.))
                    .mb(px(6.))
                    .ml(px(31.))
                    .mr(px(6.))
                    .px(px(14.))
                    .py(px(10.))
                    .rounded(px(7.))
                    .bg(CODE)
                    .overflow_x_scroll()
                    .child(
                        mono(log.clone())
                            .whitespace_nowrap()
                            .line_height(relative(1.7))
                            .text_color(if check.state == CiState::Failed {
                                RED
                            } else {
                                TEXT_SUB
                            }),
                    )
            }))
    }

    // ---- The side ----

    fn facts(&self, page: &Page, item: &GithubItem) -> Div {
        let (now, viewer) = (&page.now, page.now.viewer.as_deref());
        let words =
            |text: String, color: Color| div().min_w_0().truncate().text_color(color).child(text);
        let plain = |text: String| words(text, TEXT);
        let mut facts = div().flex().flex_col().gap(px(13.));
        if let Some(detail) = &self.detail {
            let review = if detail.review.is_empty() {
                "Not reviewed"
            } else {
                &detail.review
            };
            let failed = detail
                .checks
                .iter()
                .filter(|check| check.state == CiState::Failed)
                .count();
            let (checks, color) = match item.ci {
                CiState::Failed if failed > 0 => (format!("{failed} failed"), RED),
                state => (
                    ci(state).0.trim_start_matches("Checks ").to_string(),
                    ci(state).1,
                ),
            };
            let conflicts = match detail.mergeable {
                Some(true) => plain("None".into()),
                Some(false) => words(format!("With {}", detail.base_ref), ORANGE),
                None => words("GitHub is checking".into(), TEXT_MUTED),
            };
            facts = facts
                .child(line("Review", plain(review.into())))
                .child(line("Checks", words(capital(&checks), color)))
                .child(line("Conflicts", conflicts))
                .child(line(
                    "Size",
                    change_size(detail.additions, detail.deletions),
                ))
                .child(div().h(px(1.)).flex_none().my(px(7.)).bg(LINE));
        }
        let who = Who::has(item, page.task, viewer).map_or(String::new(), |who| who.name);
        let labels: Vec<&str> = item
            .labels
            .iter()
            .map(|label| label.name.as_str())
            .collect();
        let issues: Vec<Key> = page.task.map_or(vec![], |task| {
            let of_task = now.links.iter().filter(|link| {
                link.task_id == task.id
                    && link.relation == LinkRelation::Source
                    && (link.number, &link.repo) != (self.number, &self.repo)
            });
            of_task
                .map(|link| (link.repo.clone(), link.number))
                .collect()
        });
        let issue_links = issues.into_iter().enumerate().map(|(at, key)| {
            let text = format!("#{}", key.1);
            row(("issue", at), false)
                .role(Role::Link)
                .aria_label(format!("Open issue {text}"))
                .text_color(ACCENT)
                .child(text)
                .on_click(move |_, _, cx| open_issue(key.clone(), cx))
        });
        let url = github_url(&self.repo, self.number, ItemKind::PullRequest);
        facts
            .child(line("Author", plain(who)))
            .children((!labels.is_empty()).then(|| line("Labels", plain(labels.join(", ")))))
            .children((issue_links.len() > 0).then(|| {
                line(
                    "Issue",
                    div()
                        .flex()
                        .flex_wrap()
                        .justify_end()
                        .gap(px(8.))
                        .children(issue_links),
                )
            }))
            .children(
                page.task
                    .map(|task| line("Thread", thread_link("thread", now, task))),
            )
            .child(line(
                "Edited",
                plain(format!("{} ago", ago(item.updated_at))),
            ))
            .child(
                secondary("open-on-github", "Open on GitHub")
                    .icon(Glyph::External.kit())
                    .mt(px(9.))
                    .on_click(move |_, _, cx| cx.open_url(&url)),
            )
    }

    /// Before anything is known about the pull request.
    fn unknown(&self, cx: &mut Context<Self>) -> Div {
        match &self.error {
            None => div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .gap(px(8.))
                .text_color(TEXT_MUTED)
                .child(spinner(TEXT_MUTED))
                .child("Reading the pull request"),
            Some(error) => div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(14.))
                .child(
                    empty("Could not read this pull request", capital(error))
                        .flex_none()
                        .p_0(),
                )
                .child(
                    while_busy(secondary("load-again", "Try again"), self.loading)
                        .on_click(cx.listener(|this, _, window, cx| this.load(window, cx))),
                ),
        }
    }
}

/// What a render needs from the snapshot.
struct Page<'a> {
    now: Arc<Snapshot>,
    short: String,
    item: Option<&'a GithubItem>,
    task: Option<&'a Task>,
    look: TaskLook,
    standing: Standing,
    held: Option<String>,
}

fn capital(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or(String::new(), |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

fn line(label: &'static str, value: impl IntoElement) -> Div {
    div()
        .flex()
        .justify_between()
        .gap(px(14.))
        .child(div().flex_none().text_color(TEXT_MUTED).child(label))
        .child(div().min_w_0().flex().justify_end().child(value))
}

/// One thing somebody did, and what they said.
fn entry(who: Who, what: String, at: Millis, said: Option<Div>) -> AnyElement {
    div()
        .flex()
        .gap(px(11.))
        .child(who.avatar(22.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .pt(px(1.))
                .child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .child(
                            div()
                                .flex_none()
                                .font_weight(FontWeight::MEDIUM)
                                .child(who.name),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(TEXT_SUB)
                                .child(what),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(12.))
                                .text_color(TEXT_MUTED)
                                .child(ago(at)),
                        ),
                )
                .children(said),
        )
        .into_any_element()
}

impl Render for PullScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = State::get(cx).now.clone();
        let item = now.item(&self.repo, self.number);
        let task = now.task_for(&self.repo, self.number);
        let page = Page {
            now: now.clone(),
            short: self
                .repo
                .rsplit('/')
                .next()
                .unwrap_or(&self.repo)
                .to_string(),
            item,
            task,
            look: item.map_or(
                TaskLook {
                    glyph: Glyph::Queued,
                    color: TEXT_MUTED,
                    label: "",
                },
                |item| look(&now, item, task),
            ),
            standing: item.map_or(Standing::Progress, |item| standing(&now, item, task)),
            held: item.and_then(|item| held_back(&now, item, self.detail.as_deref(), task)),
        };
        let beside = room(window, cx) >= BESIDE;
        let frame = panel()
            .flex_col()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && this.asking != Asking::Nothing && !this.busy {
                    this.asking = Asking::Nothing;
                    this.focus.focus(window, cx);
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .child(self.top(&page, room(window, cx) < 700., cx));
        let Some(item) = item else {
            return frame.child(self.unknown(cx));
        };
        let content = match (self.tab, &self.detail) {
            (Tab::Files, Some(_)) => self.changes.clone().into_any_element(),
            (Tab::Checks, Some(detail)) => self.checks(detail, cx),
            _ => self.overview(&page, item, beside, cx),
        };
        // Without a saved copy the error is all there is to say about it.
        let trouble = match (&self.detail, &self.error) {
            (None, Some(error)) => Some(strip(
                ORANGE,
                format!("Could not read its changes and checks: {error}."),
                [
                    while_busy(secondary("load-again", "Try again"), self.loading)
                        .on_click(cx.listener(|this, _, window, cx| this.load(window, cx))),
                ],
            )),
            _ => self.trouble(cx),
        };
        frame
            .children(self.question(&page, cx))
            .children(trouble)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .flex_col()
                            .child(self.summary(&page, item, cx))
                            .child(div().flex_1().min_h_0().child(content)),
                    )
                    .when(beside, |body| {
                        body.child(
                            self.facts(&page, item)
                                .id("facts")
                                .flex_none()
                                .w(px(ASIDE))
                                .h_full()
                                .overflow_y_scroll()
                                .border_l_1()
                                .border_color(LINE)
                                .px(px(22.))
                                .py(px(26.)),
                        )
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::super::github::arrange::tests::{item, link, task};
    use super::*;
    // Not the attribute of the same name from GPUI.
    use std::prelude::v1::test;

    fn detail(checks: &[(&str, CiState)]) -> PullDetail {
        PullDetail {
            repo: "me/app".into(),
            number: 1,
            head_ref: "saihai/b".into(),
            head_sha: "0".into(),
            base_ref: "main".into(),
            additions: 0,
            deletions: 0,
            mergeable: Some(true),
            review: String::new(),
            files: vec![],
            checks: checks
                .iter()
                .map(|(name, state)| Check {
                    id: 1,
                    name: name.to_string(),
                    state: *state,
                    seconds: None,
                    log: None,
                    url: None,
                })
                .collect(),
            comments: vec![],
            synced_at: 0,
        }
    }

    #[test]
    fn says_what_holds_a_merge_back() {
        let mut now = Snapshot::default();
        let pull = item("me/app", 1, ItemKind::PullRequest);
        let held =
            |now: &Snapshot, detail: &PullDetail, task| held_back(now, &pull, Some(detail), task);
        assert_eq!(
            held(&now, &detail(&[("test", CiState::Passed)]), None),
            None
        );
        assert!(held_back(&now, &pull, None, None).is_some());
        let failed = detail(&[("test", CiState::Failed), ("lint", CiState::Running)]);
        assert_eq!(held(&now, &failed, None).unwrap(), "Failed: test");
        let running = detail(&[("lint", CiState::Running)]);
        assert_eq!(held(&now, &running, None).unwrap(), "Still running: lint");
        let conflict = PullDetail {
            mergeable: Some(false),
            ..detail(&[])
        };
        assert_eq!(
            held(&now, &conflict, None).unwrap(),
            "It conflicts with main"
        );

        let below = Task {
            pr_number: Some(7),
            ..task("a", TaskStatus::Review)
        };
        let above = Task {
            depends_on: vec!["a".into()],
            ..task("b", TaskStatus::Review)
        };
        now.tasks = vec![below, above.clone()];
        now.links = vec![link("b", "me/app", 1, LinkRelation::Result)];
        assert_eq!(
            held(&now, &detail(&[]), Some(&above)).unwrap(),
            "It is built on #7 a, which is not merged yet"
        );
        now.tasks[0].status = TaskStatus::Done;
        assert_eq!(held(&now, &detail(&[]), Some(&above)), None);
    }

    #[test]
    fn writes_durations() {
        assert_eq!([8, 134, 3720].map(duration), ["8s", "2m 14s", "1h 02m"]);
    }

    #[test]
    fn steps_around_the_list() {
        let key = |n| ("r".to_string(), n);
        let order = [key(1), key(2), key(3)];
        let near = neighbours(&order, &key(1)).unwrap();
        assert_eq!(
            (near.place.as_str(), near.before.1, near.after.1),
            ("1 of 3", 3, 2)
        );
        assert!(neighbours(&order, &key(9)).is_none());
        assert!(neighbours(&order[..1], &key(1)).is_none());
    }
}
