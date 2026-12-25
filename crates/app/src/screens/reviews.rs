//! Changes that wait for the person: those their agents finished, and pull
//! requests other people asked them to review.

mod changes;

use super::github::Who;
use super::inbox::{Selection, crumbs, page_bar};
use super::pull::PullScreen;
use crate::state::*;
use crate::ui::parts::*;
use crate::ui::theme::*;
use crate::ui::writing::show_markdown;
use changes::Changes;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use saihai_core::model::{Task, *};
use std::collections::{HashMap, HashSet};

/// What the list and the page beside it start from, and how many parts of the
/// rest the page takes for each one of the list.
const LIST: f32 = 280.;
const PAGE: f32 = 520.;
const PAGE_SHARE: f32 = 3.;

/// The width of the page when the whole screen has `room`.
pub fn page_width(room: f32) -> f32 {
    let more = room - LIST - PAGE;
    // Both give way in proportion once there is too little.
    match more > 0. {
        true => PAGE + more * PAGE_SHARE / (PAGE_SHARE + 1.),
        false => room * PAGE / (LIST + PAGE),
    }
}

gpui_kit::actions!(reviews, [SelectUp, SelectDown]);

/// The task to select when the screen is next shown.
struct Wanted(String);
impl Global for Wanted {}

/// Opens the screen at one task.
pub fn open(task_id: String, cx: &mut App) {
    cx.set_global(Wanted(task_id));
    State::go(Route::Reviews, cx);
}

/// How a task's change can be merged.
#[derive(Clone, Debug, PartialEq)]
enum Way {
    Pull {
        repo: String,
        number: u64,
    },
    /// On GitHub, but no pull request exists yet.
    Publish,
    Local {
        branch: String,
        base: String,
    },
}

fn way(now: &Snapshot, task: &Task) -> Option<Way> {
    let channel = now.channel(&task.channel_id)?;
    Some(match (&channel.repo_slug, task.pr_number) {
        (Some(repo), Some(number)) => Way::Pull {
            repo: repo.clone(),
            number,
        },
        (Some(_), None) => Way::Publish,
        (None, _) => Way::Local {
            branch: task.branch.clone().unwrap_or_default(),
            base: channel.base_branch.clone(),
        },
    })
}

/// Adds the start of a comment about one line to what is already written.
fn about_line(draft: &str, path: &str, number: u64, removed: bool) -> String {
    let place = if removed {
        format!("{path}:{number} (removed line): ")
    } else {
        format!("{path}:{number}: ")
    };
    match draft.trim_end() {
        "" => place,
        draft => format!("{draft}\n{place}"),
    }
}

pub struct Reviews {
    selection: Selection,
    changes: Entity<Changes>,
    /// The pages of requests looked at, with what is half written on them.
    pulls: HashMap<String, Entity<PullScreen>>,
    /// The one text field, which holds the draft of the task in `shown`.
    input: Entity<TextareaState>,
    shown: Option<String>,
    drafts: HashMap<String, String>,
    /// The task whose merge waits for the second press.
    confirming: Option<String>,
    busy: HashSet<String>,
    here: bool,
    focus: FocusHandle,
    scroll: ScrollHandle,
    _subscriptions: [Subscription; 3],
}

fn bind_keys(cx: &mut App) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        cx.bind_keys([
            KeyBinding::new("up", SelectUp, Some("Reviews && !Input")),
            KeyBinding::new("down", SelectDown, Some("Reviews && !Input")),
        ]);
    });
}

/// Pull requests that others want the person to review. Those of the person's
/// own agents are listed as tasks already.
pub fn requests(now: &Snapshot) -> Vec<&GithubItem> {
    let listed = |item: &GithubItem| {
        now.reviews
            .iter()
            .filter_map(|id| now.task(id))
            .any(|task| {
                let channel = now.channel(&task.channel_id);
                task.pr_number == Some(item.number)
                    && channel.and_then(|c| c.repo_slug.as_ref()) == Some(&item.repo)
            })
    };
    let requests = now.github.review_requests.iter();
    requests.filter(|item| !listed(item)).collect()
}

/// How a review request is told from a task in the list.
fn request_id(item: &GithubItem) -> String {
    format!("{}#{}", item.repo, item.number)
}

fn finished(now: &Snapshot) -> impl Iterator<Item = &Task> {
    now.reviews.iter().filter_map(|id| now.task(id))
}

fn ids(now: &Snapshot) -> Vec<String> {
    let tasks = finished(now).map(|task| task.id.clone());
    tasks
        .chain(requests(now).into_iter().map(request_id))
        .collect()
}

/// The place in the drawn list, where a heading stands over each part once
/// there are requests.
fn place_of(at: usize, finished: usize, requests: usize) -> usize {
    match (requests, finished) {
        (0, _) => at,
        (_, 0) => at + 1,
        _ if at < finished => at + 1,
        _ => at + 2,
    }
}

impl Reviews {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        bind_keys(cx);
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 8)
                .placeholder("Sent to the agent when you request changes")
        });
        show_markdown(&input, cx);
        let this = cx.weak_entity();
        let changes = cx.new(|cx| {
            let on_line = move |path: &str, number, removed, window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |this: &mut Self, cx| {
                    this.comment_on(path, number, removed, window, cx);
                });
            };
            Changes::new(std::rc::Rc::new(on_line), cx)
        });
        let subscriptions =
            [
                cx.observe_in(&State::entity(cx), window, |this, _, window, cx| {
                    this.state_changed(window, cx);
                    cx.notify();
                }),
                cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
                    match event {
                        InputEvent::Change => cx.notify(),
                        InputEvent::PressEnter {
                            secondary: true, ..
                        } => this.request_changes(window, cx),
                        _ => {}
                    }
                }),
                cx.observe(&changes, |_, _, cx| cx.notify()),
            ];
        let mut reviews = Self {
            selection: Selection::default(),
            changes,
            pulls: HashMap::new(),
            input,
            shown: None,
            drafts: HashMap::new(),
            confirming: None,
            busy: HashSet::new(),
            here: false,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            _subscriptions: subscriptions,
        };
        reviews.state_changed(window, cx);
        reviews
    }

    fn state_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = State::get(cx);
        let (now, covered) = (state.now.clone(), state.overlay.is_some());
        let here = state.route == Route::Reviews;
        let arrived = here && !self.here;
        self.here = here;
        if here && cx.has_global::<Wanted>() {
            let Wanted(task) = cx.remove_global::<Wanted>();
            if now.reviews.contains(&task) {
                self.selection.pick(task);
            }
        }
        // A task that comes back after changes starts afresh.
        self.busy.retain(|id| now.reviews.contains(id));
        self.drafts.retain(|id, _| now.task(id).is_some());
        self.follow(&now, window, cx);
        if arrived && !covered {
            self.focus.focus(window, cx);
        }
    }

    /// Keeps the page in step with the selection.
    fn follow(&mut self, now: &Snapshot, window: &mut Window, cx: &mut Context<Self>) {
        let ids = ids(now);
        let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
        self.selection.follow(&ids);
        let selected = self.selection.id.clone();
        if selected != self.shown {
            let draft = self.input.read(cx).value().to_string();
            if let Some(before) = self.shown.take() {
                self.drafts.insert(before, draft);
            }
            let text = selected
                .as_ref()
                .and_then(|id| self.drafts.remove(id))
                .unwrap_or_default();
            self.input
                .update(cx, |input, cx| input.set_value(text, window, cx));
            // Words meant for a task that is gone must not reach the next one.
            if self.input.focus_handle(cx).is_focused(window) {
                self.focus.focus(window, cx);
            }
            self.shown = selected.clone();
            self.confirming = None;
            let (finished, requests) = (finished(now).count(), requests(now).len());
            let place = place_of(self.selection.at(), finished, requests);
            self.scroll.scroll_to_item(place);
        }
        self.follow_request(now, selected.as_deref(), window, cx);
        // Nothing is read from disk while the person is elsewhere.
        if self.here {
            let task = selected.and_then(|id| now.task(&id).cloned());
            self.changes
                .update(cx, |changes, cx| changes.show(now, task, window, cx));
        }
    }

    /// Keeps the page of the selected request, and only that one, up to date.
    fn follow_request(
        &mut self,
        now: &Snapshot,
        selected: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let requests = requests(now);
        self.pulls
            .retain(|id, _| requests.iter().any(|item| request_id(item) == *id));
        for item in requests {
            let id = request_id(item);
            let shown = selected == Some(id.as_str());
            if shown && self.here && !self.pulls.contains_key(&id) {
                let (repo, number) = (item.repo.clone(), item.number);
                let page = cx.new(|cx| PullScreen::embedded(repo, number, window, cx));
                self.pulls.insert(id.clone(), page);
            }
            if let Some(page) = self.pulls.get(&id) {
                page.update(cx, |page, cx| page.set_in_sight(shown, window, cx));
            }
        }
    }

    fn step(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let now = State::get(cx).now.clone();
        let ids = ids(&now);
        let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
        if self.selection.step(&ids, by) {
            self.follow(&now, window, cx);
            cx.notify();
        }
    }

    fn pick(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let now = State::get(cx).now.clone();
        self.selection.pick(id);
        self.follow(&now, window, cx);
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn comment_on(
        &mut self,
        path: &str,
        number: u64,
        removed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.input.update(cx, |input, cx| {
            let text = about_line(&input.value(), path, number, removed);
            input.replace_all("", window, cx);
            // Leaves the cursor at the end, unlike setting the value.
            input.insert(text, window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    // ---- Work on the engine ----

    /// Runs something about the selected task. `keep` leaves the buttons off
    /// afterwards, for when the task is about to leave the list.
    fn work(
        &mut self,
        id: String,
        work: impl Future<Output = anyhow::Result<()>> + Send + 'static,
        keep: bool,
        done: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.busy.insert(id.clone()) {
            return;
        }
        cx.notify();
        let this = cx.weak_entity();
        State::attempt(window, cx, work, move |result, window, cx| {
            let worked = result.is_ok();
            let _ = this.update(cx, |this, cx| {
                if !(worked && keep) {
                    this.busy.remove(&id);
                }
                if worked {
                    done(this, window, cx);
                }
                cx.notify();
            });
            if let Err(error) = result {
                State::complain(&error, window, cx);
            }
        });
    }

    fn request_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selection.id.clone() else {
            return;
        };
        let text = self.input.read(cx).value().trim().to_string();
        if text.is_empty() {
            return self.input.update(cx, |input, cx| input.focus(window, cx));
        }
        let engine = State::get(cx).engine.clone();
        let (key, task) = (id.clone(), id.clone());
        let work = async move { engine.message_task(&task, &text, vec![]).await };
        let done = move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            this.drafts.remove(&id);
            if this.shown.as_ref() == Some(&id) {
                this.input
                    .update(cx, |input, cx| input.set_value("", window, cx));
            }
        };
        self.work(key, work, false, done, window, cx);
    }

    fn publish(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let engine = State::get(cx).engine.clone();
        let task = id.clone();
        let work = async move { engine.publish_task(&task).await };
        self.work(id, work, false, |_, _, _| {}, window, cx);
    }

    fn merge(&mut self, id: String, way: Way, window: &mut Window, cx: &mut Context<Self>) {
        self.confirming = None;
        let engine = State::get(cx).engine.clone();
        let task = id.clone();
        let work = async move {
            match way {
                Way::Pull { repo, number } => engine.merge_pull(&repo, number).await,
                Way::Local { .. } => engine.merge_task_locally(&task).await,
                Way::Publish => anyhow::bail!("open its pull request first"),
            }
        };
        self.work(id, work, true, |_, _, _| {}, window, cx);
    }

    // ---- Drawing ----

    /// A line of the list: its title, and below it where it is from.
    fn row_of(
        &self,
        id: String,
        name: &str,
        place: String,
        more: Div,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let selected = self.selection.id.as_ref() == Some(&id);
        row(SharedString::from(format!("review-{id}")), selected)
            // The list as a whole takes the keyboard.
            .tab_index(-1)
            .role(Role::ListBoxOption)
            .aria_selected(selected)
            .aria_label(format!("{name}, {place}"))
            .flex_none()
            .flex_col()
            .items_stretch()
            .gap(px(5.))
            .p(px(12.))
            .rounded(px(8.))
            .child(
                div()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .child(one_line(name)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(px(12.))
                    .text_color(TEXT_MUTED)
                    .child(div().flex_1().min_w_0().truncate().child(place))
                    .child(more),
            )
            .on_click(cx.listener(move |this, _, window, cx| this.pick(id.clone(), window, cx)))
    }

    fn request_row(
        &self,
        now: &Snapshot,
        item: &GithubItem,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let author = Who::person(&item.author, now.viewer.as_deref());
        let more = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .child(author.avatar(16., cx))
            .child(ago(item.updated_at));
        let place = format!("{} #{}", item.repo, item.number);
        self.row_of(request_id(item), &item.title, place, more, cx)
    }

    fn row(&self, now: &Snapshot, task: &Task, cx: &mut Context<Self>) -> Stateful<Div> {
        let channel = now
            .channel(&task.channel_id)
            .map(|c| c.name.clone())
            .unwrap_or_default();
        let place = task
            .pr_number
            .map_or(channel.clone(), |number| format!("{channel} #{number}"));
        let size = change_size(task.additions, task.deletions);
        self.row_of(task.id.clone(), &task.title, place, size, cx)
    }

    fn list(&self, now: &Snapshot, cx: &mut Context<Self>) -> Div {
        let requests = requests(now);
        let mut rows: Vec<AnyElement> = finished(now)
            .map(|task| self.row(now, task, cx).into_any_element())
            .collect();
        let count = rows.len() + requests.len();
        if !requests.is_empty() {
            let part = |name: &'static str| {
                let name = caption(name).flex_none().px(px(12.)).pt(px(8.)).pb(px(4.));
                name.into_any_element()
            };
            if !rows.is_empty() {
                rows.insert(0, part("From your agents"));
            }
            rows.push(part("Requested from you"));
        }
        for item in requests {
            rows.push(self.request_row(now, item, cx).into_any_element());
        }
        div()
            .flex_basis(px(LIST))
            .flex_grow(1.)
            .flex_shrink(1.)
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(LINE)
            .child(
                header(cx)
                    .when(State::get(cx).sidebar_open, |bar| bar.pl(px(18.)))
                    .child(title("Reviews").flex_1().min_w_0())
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(12.))
                            .text_color(TEXT_MUTED)
                            .child(format!("{count} ready")),
                    ),
            )
            .child(
                div()
                    .id("reviews-focus")
                    .track_focus(&self.focus)
                    .tab_index(0)
                    .role(Role::ListBox)
                    .aria_label("Ready for review")
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(
                        div()
                            .id("reviews-list")
                            .size_full()
                            .track_scroll(&self.scroll)
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .p(px(8.))
                            .children(rows),
                    )
                    .vertical_scrollbar(&self.scroll),
            )
    }

    fn page(&self, task: &Task, way: Way, now: &Snapshot, cx: &mut Context<Self>) -> Div {
        let busy = self.busy.contains(&task.id);
        let channel = now
            .channel(&task.channel_id)
            .map(|c| c.name.clone())
            .unwrap_or_default();
        let id = task.id.clone();
        let main = if way == Way::Publish {
            while_busy(primary("publish", "Open pull request"), busy)
                .tooltip("Pushes the branch and opens a pull request on GitHub")
                .on_click(
                    cx.listener(move |this, _, window, cx| this.publish(id.clone(), window, cx)),
                )
        } else {
            let asked = self.confirming.is_some();
            while_busy(primary("approve", "Approve and merge"), busy)
                .when(asked, |b| b.disabled(true))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.confirming = Some(id.clone());
                    cx.notify();
                }))
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                page_bar()
                    .pl(px(24.))
                    .child(crumbs(
                        channel,
                        mono(task.branch.clone().unwrap_or_default()).truncate(),
                    ))
                    .child(
                        secondary("request-changes", "Request changes")
                            .flex_none()
                            .disabled(busy)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.request_changes(window, cx)),
                            ),
                    )
                    .child(main.flex_none()),
            )
            .when(self.confirming.as_ref() == Some(&task.id), |page| {
                page.child(self.confirmation(task, way, cx))
            })
            .child(
                self.changes
                    .clone()
                    .cached(StyleRefinement::default().w_full().flex_1().min_h_0()),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .flex_col()
                    .gap(px(6.))
                    .px(px(24.))
                    .pt(px(12.))
                    .pb(px(16.))
                    .border_t_1()
                    .border_color(LINE)
                    .text_color(TEXT_SUB)
                    .child("Comment to the agent")
                    .child(
                        Textarea::new(&self.input)
                            .aria_label("Comment to the agent")
                            .disabled(busy)
                            .bg(RAISED)
                            .text_size(px(13.))
                            .text_color(TEXT),
                    ),
            )
    }

    /// Merging cannot be taken back, so it says what happens and asks again.
    fn confirmation(&self, task: &Task, way: Way, cx: &mut Context<Self>) -> Div {
        let (words, label) = match &way {
            Way::Pull { number, .. } => {
                let base = self
                    .changes
                    .read(cx)
                    .base
                    .clone()
                    .unwrap_or("its base branch".into());
                (
                    format!("Merge #{number} into {base} on GitHub? This cannot be undone here."),
                    "Merge pull request",
                )
            }
            Way::Local { branch, base } => (
                format!(
                    "Merge {branch} into {base} in the repository on this computer? \
                     The task's worktree is removed afterwards."
                ),
                "Merge branch",
            ),
            Way::Publish => return div(),
        };
        let unsent = !self.input.read(cx).value().trim().is_empty();
        let words = if unsent {
            format!("{words} Your comment is not sent.")
        } else {
            words
        };
        let id = task.id.clone();
        div()
            .flex()
            .flex_none()
            .flex_wrap()
            .items_center()
            .justify_end()
            .gap(px(8.))
            .pl(px(24.))
            .pr(px(12.))
            .py(px(8.))
            .bg(CARD)
            .border_b_1()
            .border_color(LINE)
            .child(div().flex_1().min_w(px(200.)).child(words))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .gap(px(8.))
                    .child(ghost("cancel-merge", "Cancel").on_click(cx.listener(
                        |this, _, _, cx| {
                            this.confirming = None;
                            cx.notify();
                        },
                    )))
                    .child(primary("confirm-merge", label).on_click(cx.listener(
                        move |this, _, window, cx| this.merge(id.clone(), way.clone(), window, cx),
                    ))),
            )
    }
}

impl Render for Reviews {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = State::get(cx).now.clone();
        let id = self.selection.id.as_deref();
        let task = id.and_then(|id| now.task(id));
        let request = id.and_then(|id| self.pulls.get(id));
        let page = match (
            task.and_then(|task| Some((task, way(&now, task)?))),
            request,
        ) {
            (Some((task, way)), _) => self.page(task, way, &now, cx),
            (None, Some(page)) => div().size_full().child(page.clone()),
            (None, None) => empty(
                "Nothing to review",
                "Finished changes appear here once their checks have passed, \
                 and so do pull requests that wait for your review on GitHub.",
            ),
        };
        panel()
            .key_context("Reviews")
            .on_action(cx.listener(|this, _: &SelectUp, window, cx| this.step(-1, window, cx)))
            .on_action(cx.listener(|this, _: &SelectDown, window, cx| this.step(1, window, cx)))
            .child(self.list(&now, cx))
            .child(
                div()
                    .flex_basis(px(PAGE))
                    .flex_grow(PAGE_SHARE)
                    .flex_shrink(1.)
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(page),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // `gpui_kit::*` brings a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn rows_are_found_below_their_headings() {
        assert_eq!(place_of(1, 2, 0), 1);
        assert_eq!(place_of(0, 0, 3), 1);
        assert_eq!(place_of(1, 2, 3), 2);
        assert_eq!(place_of(2, 2, 3), 4);
    }

    #[test]
    fn a_request_for_an_agents_own_change_is_listed_once() {
        use crate::screens::github::arrange::tests::{item, task};
        let pull = |number| item("me/app", number, ItemKind::PullRequest);
        let channel = Channel {
            id: "c".into(),
            name: "app".into(),
            repo_path: "/app".into(),
            repo_slug: Some("me/app".into()),
            base_branch: "main".into(),
            main_agent: AgentKind::Claude,
            task_agent: AgentKind::Claude,
            main_model: None,
            main_effort: None,
            task_model: None,
            max_agents: 1,
            plan_approval: PlanApproval::Multiple,
            permissions: Permissions::Auto,
            auto_pr: true,
            created_at: 0,
        };
        let mut own = task("t", TaskStatus::Review);
        own.pr_number = Some(1);
        let now = Snapshot {
            channels: vec![channel],
            tasks: vec![own],
            reviews: vec!["t".into()],
            github: std::sync::Arc::new(GithubInbox {
                review_requests: vec![pull(1), pull(2)],
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(ids(&now), ["t", "me/app#2"]);
    }

    #[test]
    fn line_comments_add_up() {
        let first = about_line("", "src/a.rs", 3, false);
        assert_eq!(first, "src/a.rs:3: ");
        assert_eq!(
            about_line("src/a.rs:3: rename it\n", "src/b.rs", 7, true),
            "src/a.rs:3: rename it\nsrc/b.rs:7 (removed line): "
        );
    }
}
