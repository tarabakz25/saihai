//! One pull request: what it does, its changes and its checks, up to the merge.
//! It is a screen of its own, and part of the reviews.

mod checks;
mod head;
mod side;
mod timeline;

use super::github::arrange::{Key, at_work};
use super::github::changes::Changes;
use super::github::comment::{CommentBox, Done};
use super::github::list::PullOrder;
use super::github::*;
use crate::state::*;
use crate::ui::glyph::*;
use crate::ui::parts::*;
use crate::ui::side::Side;
use crate::ui::theme::*;
use crate::ui::writing::show_markdown;
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Disableable as _, IconName, Selectable as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use saihai_core::model::{Task, *};
use side::{Menu, Offered};
use std::collections::HashSet;
use std::sync::Arc;

const ASIDE: Side = Side {
    name: "pull-facts",
    usual: 300.,
    least: 240.,
};
/// Below this the facts move from the side into the summary.
const BESIDE: f32 = 860.;
/// Text wider than this is hard to read.
const COLUMN: f32 = 760.;

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Summary,
    Timeline,
    Code,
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
    /// Part of the reviews, which say when it is in sight.
    embedded: bool,
    in_sight: bool,
    tab: Tab,
    asking: Asking,
    busy: bool,
    all_activity: bool,
    /// Checks whose log is not as it is at first: failed ones start open.
    turned: HashSet<u64>,
    changes: Entity<Changes>,
    comment: Entity<CommentBox>,
    timeline: ScrollHandle,
    /// The person just wrote something, which will stand at the end.
    to_end: bool,
    menu: Option<Menu>,
    offered: Offered,
    /// The reviewer or label whose change is on its way.
    changing: Option<String>,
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
        show_markdown(&wanted, cx);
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
        let comment = cx.new(|cx| CommentBox::new(repo.clone(), number, None, window, cx));
        cx.subscribe(&comment, |this, _, _: &Done, cx| {
            this.turn_to(Tab::Timeline, cx);
            this.to_end = true;
            this.timeline.scroll_to_bottom();
        })
        .detach();
        let mut this = Self {
            changes: cx.new(|cx| Changes::new(repo.clone(), number, cx)),
            comment,
            timeline: ScrollHandle::new(),
            to_end: false,
            menu: None,
            offered: Offered::default(),
            changing: None,
            repo,
            number,
            detail: None,
            items: Arc::default(),
            here: false,
            loading: false,
            error: None,
            embedded: false,
            in_sight: false,
            tab: Tab::Summary,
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

    /// For the reviews, which show it beside their list.
    pub fn embedded(
        repo: String,
        number: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self::new(repo, number, window, cx);
        this.embedded = true;
        this
    }

    pub fn set_in_sight(&mut self, in_sight: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.in_sight = in_sight;
        self.follow(window, cx);
    }

    // ---- Data ----

    /// Reads the saved copy when it may have changed, and asks GitHub each
    /// time the person comes here. Does nothing while out of sight.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = State::get(cx);
        let here = match &state.route {
            Route::Pull { repo, number } => {
                !self.embedded && *repo == self.repo && *number == self.number
            }
            Route::Reviews => self.embedded && self.in_sight,
            _ => false,
        };
        let came = here && !self.here;
        self.here = here;
        if !here {
            self.menu = None;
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
            // Beside a list, the list keeps the keyboard.
            if !self.embedded {
                self.focus.focus(window, cx);
            }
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
        State::entity(cx).update(cx, |state, _| {
            state.settle_ticks(|at| {
                let id = at.comment.as_ref()?;
                let here = at.repo == detail.repo && at.number == detail.number;
                let comment = detail.comments.iter().find(|c| here && c.id == *id)?;
                Some(&comment.body)
            });
        });
        let detail = Arc::new(detail);
        self.changes
            .update(cx, |changes, cx| changes.show(detail.clone(), cx));
        self.detail = Some(detail);
        if std::mem::take(&mut self.to_end) {
            self.timeline.scroll_to_bottom();
        }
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
            async move { engine.message_task(&id, &text, vec![]).await },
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
                let viewer = page.now.viewer.as_ref();
                let mine = page.item.is_some_and(|item| Some(&item.author) == viewer);
                let working = page.task.is_some_and(Task::is_active);
                let mut text = format!(
                    "{} #{} into {base} on GitHub? This cannot be undone.",
                    if mine { "Merge" } else { "Approve and merge" },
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
                let label = format!("Send to {agent} ⌘↩");
                let send = send_button("send-changes", label, !blank && !self.busy, cx)
                    .loading(self.busy)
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
    item: Option<&'a GithubItem>,
    task: Option<&'a Task>,
    held: Option<String>,
    /// There is room for the facts at the side.
    beside: bool,
}

/// Pull requests of other repositories are only known from the request to
/// review them until they are read.
fn item_of<'a>(now: &'a Snapshot, repo: &str, number: u64) -> Option<&'a GithubItem> {
    let mut requests = now.github.review_requests.iter();
    now.item(repo, number)
        .or_else(|| requests.find(|item| item.number == number && item.repo == repo))
}

fn capital(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or(String::new(), |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

impl PullScreen {
    fn summary(
        &self,
        page: &Page,
        item: &GithubItem,
        aside: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let body = match item.body.trim() {
            "" => div()
                .text_color(TEXT_MUTED)
                .child("No description.")
                .into_any_element(),
            _ => div()
                .text_size(px(14.))
                .line_height(relative(1.75))
                .child(opening("body", item, cx))
                .into_any_element(),
        };
        div()
            .id("summary")
            .size_full()
            .overflow_y_scroll()
            .px(px(24.))
            .py(px(16.))
            .child(
                div()
                    .max_w(px(COLUMN))
                    .flex()
                    .flex_col()
                    .gap(px(16.))
                    .when(!aside, |column| {
                        column.child(
                            self.facts(page, item, cx)
                                .pb(px(16.))
                                .border_b_1()
                                .border_color(LINE),
                        )
                    })
                    .child(body),
            )
            .into_any_element()
    }
}

impl Render for PullScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = State::get(cx).now.clone();
        let item = item_of(&now, &self.repo, self.number);
        let task = now.task_for(&self.repo, self.number);
        let room = room(window, cx);
        let room = match self.embedded {
            true => super::reviews::page_width(room),
            false => room,
        };
        let page = Page {
            now: now.clone(),
            item,
            task,
            held: item.and_then(|item| held_back(&now, item, self.detail.as_deref(), task)),
            beside: room >= BESIDE,
        };
        let aside = page.beside && (self.embedded || State::get(cx).details_open);
        let width = if aside {
            room - ASIDE.width(room, cx)
        } else {
            room
        };
        let frame = match self.embedded {
            true => div().size_full().flex(),
            false => panel(),
        };
        let frame = frame.track_focus(&self.focus).on_key_down(cx.listener(
            |this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && this.asking != Asking::Nothing && !this.busy {
                    this.asking = Asking::Nothing;
                    this.focus.focus(window, cx);
                    cx.stop_propagation();
                    cx.notify();
                }
            },
        ));
        let main = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(self.top(&page, width, cx));
        let Some(item) = item else {
            return frame.child(main.child(self.unknown(cx)));
        };
        let content = match (self.tab, &self.detail) {
            (Tab::Summary, _) => self.summary(&page, item, aside, cx),
            (Tab::Timeline, _) => self.timeline(&page, item, cx),
            (Tab::Code, Some(_)) => self.changes.clone().into_any_element(),
            (Tab::Checks, Some(detail)) => self.checks(detail, cx),
            (Tab::Code | Tab::Checks, None) => div()
                .p(px(24.))
                .text_color(TEXT_MUTED)
                .child("Not read yet.")
                .into_any_element(),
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
        let question = self.question(&page, cx);
        let below_a_strip = question.is_some() || trouble.is_some();
        let main = main
            .children(question)
            .children(trouble)
            .child(
                self.head(&page, item, width, cx)
                    .when(below_a_strip, |head| head.pt(px(12.))),
            )
            .child(self.tabs(cx))
            .child(div().flex_1().min_h_0().child(content))
            .child(
                div()
                    .flex_none()
                    .px(px(24.))
                    .pt(px(10.))
                    .pb(px(14.))
                    .border_t_1()
                    .border_color(LINE)
                    .child(self.comment.clone()),
            );
        frame.child(main).when(aside, |frame| {
            let facts = self
                .facts(&page, item, cx)
                .id("facts")
                .size_full()
                .overflow_y_scroll()
                .px(px(20.))
                .py(px(12.));
            frame.child(ASIDE.frame(room, facts, cx))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::github::arrange::tests::{item, link, task};
    use super::*;
    // Not the attribute of the same name from GPUI.
    use std::prelude::v1::test;

    pub fn detail(checks: &[(&str, CiState)]) -> PullDetail {
        PullDetail {
            repo: "me/app".into(),
            number: 1,
            head_ref: "saihai/b".into(),
            head_sha: "0".into(),
            base_ref: "main".into(),
            additions: 0,
            deletions: 0,
            mergeable: Some(true),
            behind: false,
            review: String::new(),
            reviews: vec![],
            requested: vec![],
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
