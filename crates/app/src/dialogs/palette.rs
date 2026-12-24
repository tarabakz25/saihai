//! One input over everything: commands, screens, channels, tasks, the inbox,
//! issues and pull requests.

use super::form::{TOP, surface};
use crate::state::*;
use crate::ui::glyph::*;
use crate::ui::parts::*;
use crate::ui::theme::*;
use gpui_kit::component::input::{Backspace, Input, InputEvent, InputState, MoveDown, MoveUp};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use saihai_core::model::{Task, *};
use saihai_core::search;
use std::sync::Arc;

/// Lines shown of one kind. Past this it is quicker to type another letter.
const MOST: usize = 30;

/// What pressing a line does.
#[derive(Clone, Debug, PartialEq)]
enum Does {
    Go(Route),
    Attention(String),
    Show(Overlay),
    ToggleSidebar,
    Sync,
    Back,
    CloseWindow,
    Quit,
    /// Asks what to do with an issue.
    Issue {
        repo: String,
        number: u64,
    },
    Send {
        channel: String,
        repo: String,
        number: u64,
    },
    Browse(String),
    /// Leaves the choices for an issue.
    Results,
}

#[derive(Clone, Debug, PartialEq)]
struct Line {
    glyph: Glyph,
    color: Color,
    label: SharedString,
    hint: SharedString,
    keys: &'static str,
    does: Does,
}

#[derive(Debug, PartialEq)]
struct Group {
    name: SharedString,
    lines: Vec<Line>,
    /// There is more than is shown.
    more: bool,
}

pub struct Palette {
    input: Entity<InputState>,
    /// The issue being asked about, and what had been typed to find it.
    issue: Option<(GithubItem, SharedString)>,
    groups: Vec<Group>,
    at: usize,
    /// What the lines were made from.
    seen: Arc<Snapshot>,
    scroll: ScrollHandle,
    _changes: [Subscription; 2],
}

// ---- Finding ----

/// Lower case, with full-width letters and signs as the plain ones they stand
/// for, since a Japanese keyboard types either.
fn plain(text: &str) -> String {
    let narrow = |c: char| match c {
        '\u{ff01}'..='\u{ff5e}' => char::from_u32(c as u32 - 0xfee0).unwrap_or(c),
        '\u{3000}' => ' ',
        _ => c,
    };
    text.chars()
        .map(narrow)
        .flat_map(char::to_lowercase)
        .collect()
}

/// How well a line fits what was typed; lower is better. Every word must be
/// somewhere in its label or its hint, in any order.
fn fit(query: &str, label: &str, hint: &str) -> Option<u32> {
    let (label, hint) = (plain(label), plain(hint));
    let word = |word: &str| match label.find(word) {
        Some(0) if label.len() == word.len() => Some(0),
        Some(0) => Some(1),
        Some(at) if !label[..at].ends_with(char::is_alphanumeric) => Some(2),
        Some(_) => Some(3),
        None => hint.contains(word).then_some(5),
    };
    query.split_whitespace().map(word).sum()
}

/// The lines that fit, best first, in the order given among equals.
fn matching(
    name: &'static str,
    query: &str,
    lines: impl IntoIterator<Item = Line>,
) -> (u32, Group) {
    let mut found: Vec<(u32, Line)> = lines
        .into_iter()
        .filter_map(|line| Some((fit(query, &line.label, &line.hint)?, line)))
        .collect();
    found.sort_by_key(|(score, _)| *score);
    let best = found.first().map_or(u32::MAX, |(score, _)| *score);
    let more = found.len() > MOST;
    let lines = found.into_iter().take(MOST).map(|(_, line)| line).collect();
    (
        best,
        Group {
            name: name.into(),
            lines,
            more,
        },
    )
}

/// Everything that fits, with the group that holds the best line first.
fn results(now: &Snapshot, here: Option<&str>, query: &str) -> Vec<Group> {
    let query = plain(query);
    let mut groups = vec![
        matching("Actions", &query, actions(now, here)),
        matching("Go to", &query, screens(now)),
        matching("Inbox", &query, inbox(now)),
        matching("Threads", &query, threads(now)),
        matching("Channels", &query, now.channels.iter().map(channel_line)),
        items(now, &query),
    ];
    groups.retain(|(_, group)| !group.lines.is_empty());
    groups.sort_by_key(|(best, _)| *best);
    groups.into_iter().map(|(_, group)| group).collect()
}

fn items(now: &Snapshot, query: &str) -> (u32, Group) {
    let found = search(&now.items, query, MOST + 1, |_| true);
    let mut lines: Vec<Line> = found.into_iter().map(|item| item_line(now, item)).collect();
    // Found by a label or a person, it fits as loosely as by a hint.
    let best = lines
        .first()
        .map_or(u32::MAX, |line| fit(query, &line.label, "").unwrap_or(5));
    let more = lines.len() > MOST;
    lines.truncate(MOST);
    (
        best,
        Group {
            name: "Issues and pull requests".into(),
            lines,
            more,
        },
    )
}

/// What is most likely wanted, before anything is typed.
fn beginning(now: &Snapshot, here: Option<&str>) -> Vec<Group> {
    let mut lines: Vec<Line> = actions(now, here)
        .into_iter()
        .filter(|line| match &line.does {
            Does::Go(Route::Channel(id)) => here.is_none_or(|here| here == id),
            Does::Show(Overlay::NewIssue { .. }) => !now.channels.is_empty(),
            Does::Show(Overlay::AddChannel) => now.channels.is_empty(),
            _ => false,
        })
        .collect();
    lines.extend(
        screens(now)
            .into_iter()
            .filter(|line| matches!(line.does, Does::Go(Route::Inbox | Route::Agents))),
    );
    let active = |line: &Line| match &line.does {
        Does::Go(Route::Thread(id)) => now
            .task(id)
            .is_some_and(|task| matches!(task.status, TaskStatus::Waiting | TaskStatus::Running)),
        _ => false,
    };
    lines.extend(threads(now).into_iter().filter(active).take(3));
    vec![Group {
        name: "".into(),
        lines,
        more: false,
    }]
}

/// What can be done with an issue, which has no screen of its own.
fn issue_choices(now: &Snapshot, item: &GithubItem) -> Vec<Group> {
    let (repo, number) = (&item.repo, item.number);
    let mut lines = Vec::new();
    for channel in now
        .channels
        .iter()
        .filter(|channel| channel.repo_slug.as_ref() == Some(repo))
    {
        let does = Does::Send {
            channel: channel.id.clone(),
            repo: repo.clone(),
            number,
        };
        lines.push(line(
            Glyph::Send,
            format!("Send to {}'s agent", channel.name),
            "",
            does,
        ));
    }
    if let Some(task) = now.task_for(repo, number) {
        let thread = thread_line(now, task);
        lines.push(Line {
            label: format!("Open its thread: {}", thread.label).into(),
            ..thread
        });
    }
    let url = format!("https://github.com/{repo}/issues/{number}");
    lines.push(line(
        Glyph::External,
        "Open on GitHub",
        "",
        Does::Browse(url),
    ));
    lines.push(line(Glyph::Back, "Back to results", "", Does::Results));
    vec![Group {
        name: format!("#{number} {}", item.title).into(),
        lines,
        more: false,
    }]
}

// ---- Lines ----

fn line(
    glyph: Glyph,
    label: impl Into<SharedString>,
    hint: impl Into<SharedString>,
    does: Does,
) -> Line {
    Line {
        glyph,
        color: TEXT_SUB,
        label: label.into(),
        hint: hint.into(),
        keys: "",
        does,
    }
}

impl Line {
    fn keys(self, keys: &'static str) -> Self {
        Self { keys, ..self }
    }
}

/// `here` is the channel on screen; it comes first and owns the shortcuts.
fn actions(now: &Snapshot, here: Option<&str>) -> Vec<Line> {
    let mut channels: Vec<&Channel> = now.channels.iter().collect();
    channels.sort_by_key(|channel| here != Some(channel.id.as_str()));
    let mut lines = Vec::new();
    for (n, channel) in channels.iter().enumerate() {
        let does = Does::Go(Route::Channel(channel.id.clone()));
        let label = format!("New instruction to {}", channel.name);
        let owns = here.is_some() && n == 0;
        lines.push(line(Glyph::Plus, label, "", does).keys(if owns { "⌘N" } else { "" }));
    }
    let issue = Overlay::NewIssue {
        channel: here.map(Into::into),
    };
    lines.push(line(Glyph::Issue, "New issue", "", Does::Show(issue)).keys("⌘I"));
    lines.push(line(
        Glyph::Plus,
        "Add channel",
        "",
        Does::Show(Overlay::AddChannel),
    ));
    lines.push(line(Glyph::Sidebar, "Toggle sidebar", "", Does::ToggleSidebar).keys("⌘B"));
    lines.push(line(Glyph::Refresh, "Sync with GitHub now", "", Does::Sync).keys("⌘R"));
    lines.push(line(Glyph::Back, "Go back", "", Does::Back).keys("⌘["));
    for channel in channels {
        let does = Does::Show(Overlay::ChannelSettings {
            channel: channel.id.clone(),
        });
        lines.push(line(
            Glyph::Settings,
            format!("Settings of {}", channel.name),
            "",
            does,
        ));
    }
    lines.push(line(Glyph::Close, "Close window", "", Does::CloseWindow).keys("⌘W"));
    lines.push(line(Glyph::Stop, "Quit Saihai", "", Does::Quit).keys("⌘Q"));
    lines
}

fn screens(now: &Snapshot) -> Vec<Line> {
    let some = |n: usize, what: &str| {
        if n == 0 {
            String::new()
        } else {
            format!("{n} {what}")
        }
    };
    let waiting = now.attention.len() + now.reports.iter().filter(|report| !report.read).count();
    let go = |glyph, label: &'static str, hint, route, keys| {
        line(glyph, label, hint, Does::Go(route)).keys(keys)
    };
    vec![
        go(
            Glyph::Inbox,
            "Inbox",
            some(waiting, "waiting"),
            Route::Inbox,
            "⌘1",
        ),
        go(
            Glyph::Reviews,
            "Reviews",
            some(now.reviews.len(), "ready"),
            Route::Reviews,
            "⌘2",
        ),
        go(
            Glyph::Agents,
            "Agents",
            some(now.running(), "running"),
            Route::Agents,
            "⌘3",
        ),
        go(Glyph::Issue, "Issue", String::new(), Route::Issues, "⌘4"),
        go(
            Glyph::Pull,
            "Pull Request",
            String::new(),
            Route::Pulls,
            "⌘5",
        ),
    ]
}

fn channel_name(now: &Snapshot, id: &str) -> SharedString {
    now.channel(id)
        .map(|channel| channel.name.clone())
        .unwrap_or_default()
        .into()
}

fn channel_line(channel: &Channel) -> Line {
    line(
        Glyph::Channel,
        channel.name.clone(),
        "",
        Does::Go(Route::Channel(channel.id.clone())),
    )
}

fn inbox(now: &Snapshot) -> Vec<Line> {
    let waiting = now.attention.iter().rev().map(|item| {
        let hint = channel_name(now, &item.channel_id);
        Line {
            color: ORANGE,
            ..line(
                Glyph::Waiting,
                item.body.title(),
                hint,
                Does::Attention(item.id.clone()),
            )
        }
    });
    let reports = now
        .reports
        .iter()
        .rev()
        .filter(|report| !report.read)
        .map(|report| {
            let hint = channel_name(now, &report.channel_id);
            line(
                Glyph::File,
                format!("Report: {}", report.title),
                hint,
                Does::Attention(report.id.clone()),
            )
        });
    waiting.chain(reports).collect()
}

/// Every task, the ones that need someone first, then the newest.
fn threads(now: &Snapshot) -> Vec<Line> {
    let mut tasks: Vec<&Task> = now.tasks.iter().collect();
    tasks.sort_by_key(|task| {
        let rank = match task.status {
            TaskStatus::Waiting => 0,
            TaskStatus::Running => 1,
            TaskStatus::Review => 2,
            TaskStatus::Pending => 3,
            TaskStatus::Done | TaskStatus::Failed => 4,
        };
        (rank, std::cmp::Reverse(task.created_at))
    });
    tasks
        .into_iter()
        .map(|task| thread_line(now, task))
        .collect()
}

fn thread_line(now: &Snapshot, task: &Task) -> Line {
    let look = task_look(now, task);
    let does = Does::Go(Route::Thread(task.id.clone()));
    Line {
        color: look.color,
        ..line(
            look.glyph,
            task.title.clone(),
            channel_name(now, &task.channel_id),
            does,
        )
    }
}

fn item_line(now: &Snapshot, item: &GithubItem) -> Line {
    let (glyph, color) = item_look(item.kind, item.state);
    let channel = now
        .channels
        .iter()
        .find(|channel| channel.repo_slug.as_ref() == Some(&item.repo));
    let hint = channel.map_or_else(|| item.repo.clone(), |channel| channel.name.clone());
    let (repo, number) = (item.repo.clone(), item.number);
    let does = match item.kind {
        ItemKind::Issue => Does::Issue { repo, number },
        ItemKind::PullRequest => Does::Go(Route::Pull { repo, number }),
    };
    Line {
        color,
        ..line(
            glyph,
            format!("#{} {}", item.number, item.title),
            hint,
            does,
        )
    }
}

// ---- The dialog ----

/// The channel on screen, or the only one there is.
fn channel_here(state: &State) -> Option<&str> {
    match &state.route {
        Route::Channel(id) => Some(id),
        Route::Thread(id) => state.now.task(id).map(|task| task.channel_id.as_str()),
        _ => match state.now.channels.as_slice() {
            [only] => Some(&only.id),
            _ => None,
        },
    }
}

/// Whether the same words could find something else in `new`. Text streaming
/// from agents makes new snapshots all the time without changing any of this.
fn differs(old: &Snapshot, new: &Snapshot) -> bool {
    !Arc::ptr_eq(&old.items, &new.items)
        || old.channels != new.channels
        || old.attention.len() != new.attention.len()
        || old.reports.len() != new.reports.len()
        || old.tasks.len() != new.tasks.len()
        || old
            .tasks
            .iter()
            .zip(&new.tasks)
            .any(|(old, new)| old.status != new.status || old.title != new.title)
}

impl Palette {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Type a command or search"));
        input.update(cx, |input, cx| input.focus(window, cx));
        let state = State::entity(cx);
        let mut this = Self {
            _changes: [
                cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
                    InputEvent::Change => this.start_over(cx),
                    InputEvent::PressEnter { .. } => this.press(this.at, window, cx),
                    _ => {}
                }),
                cx.observe(&state, |this, state, cx| {
                    let now = state.read(cx).now.clone();
                    if differs(&this.seen, &now) {
                        this.find(cx);
                        this.at = this.at.min(this.lines().count().saturating_sub(1));
                        cx.notify();
                    }
                }),
            ],
            input,
            issue: None,
            groups: Vec::new(),
            at: 0,
            seen: state.read(cx).now.clone(),
            scroll: ScrollHandle::new(),
        };
        this.find(cx);
        this
    }

    fn find(&mut self, cx: &App) {
        let state = State::get(cx);
        self.seen = state.now.clone();
        let (now, here) = (&*state.now, channel_here(state));
        let query = self.input.read(cx).value();
        self.groups = match &self.issue {
            Some((item, _)) => issue_choices(now, item),
            None if query.trim().is_empty() => beginning(now, here),
            None => results(now, here, &query),
        };
        if self.issue.is_some() && !query.trim().is_empty() {
            let query = plain(&query);
            for group in &mut self.groups {
                group
                    .lines
                    .retain(|line| fit(&query, &line.label, &line.hint).is_some());
            }
            self.groups.retain(|group| !group.lines.is_empty());
        }
    }

    fn start_over(&mut self, cx: &mut Context<Self>) {
        self.find(cx);
        self.at = 0;
        self.scroll.set_offset(Point::default());
        cx.notify();
    }

    fn lines(&self) -> impl Iterator<Item = &Line> {
        self.groups.iter().flat_map(|group| &group.lines)
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let count = self.lines().count() as isize;
        if count == 0 {
            return;
        }
        self.at = (self.at as isize + by).rem_euclid(count) as usize;
        self.scroll.scroll_to_item(child_of(&self.groups, self.at));
        cx.notify();
    }

    fn set_text(&mut self, text: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| {
            input.set_value(text, window, cx);
            input.focus(window, cx);
        });
        self.start_over(cx);
    }

    fn leave_issue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((_, typed)) = self.issue.take() {
            self.set_text(typed, window, cx);
        }
    }

    fn press(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(line) = self.lines().nth(at) else {
            return;
        };
        let now = State::get(cx).now.clone();
        match line.does.clone() {
            Does::Go(route) => State::go(route, cx),
            Does::Attention(id) => State::go_to_item(id, cx),
            Does::Show(overlay) => State::show(Some(overlay), cx),
            Does::Issue { repo, number } => {
                if let Some(item) = now.item(&repo, number) {
                    self.issue = Some((item.clone(), self.input.read(cx).value()));
                    self.set_text("".into(), window, cx);
                }
            }
            Does::Results => self.leave_issue(window, cx),
            Does::Send {
                channel,
                repo,
                number,
            } => {
                let refs = now
                    .item(&repo, number)
                    .map(GithubItem::snapshot)
                    .into_iter()
                    .collect();
                State::hand_over(&channel, refs, cx);
            }
            does => {
                State::show(None, cx);
                match does {
                    Does::ToggleSidebar => State::toggle_sidebar(cx),
                    Does::Sync => State::get(cx).engine.sync_now(),
                    Does::Back => State::back(cx),
                    Does::Browse(url) => cx.open_url(&url),
                    Does::CloseWindow => window.remove_window(),
                    // Later, as an action cannot reach a window that is being updated.
                    Does::Quit => cx.defer(|cx| cx.dispatch_action(&Quit)),
                    _ => {}
                }
            }
        }
    }

    fn render_line(&self, n: usize, line: &Line, cx: &mut Context<Self>) -> AnyElement {
        let selected = n == self.at;
        div()
            .id(("line", n))
            .role(Role::ListBoxOption)
            .aria_label(line.label.clone())
            .aria_selected(selected)
            .flex()
            .flex_none()
            .items_center()
            .gap(px(12.))
            .h(px(33.))
            .px(px(9.))
            .rounded(px(7.))
            .cursor_pointer()
            .when(selected, |row| row.bg(SELECTED))
            .child(
                div()
                    .size(px(16.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(line.glyph.draw(line.color)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(line.label.clone()),
            )
            .when(!line.hint.is_empty(), |row| {
                row.child(
                    div()
                        .max_w(px(150.))
                        .truncate()
                        .text_size(px(12.))
                        .text_color(TEXT_MUTED)
                        .child(line.hint.clone()),
                )
            })
            .when(!line.keys.is_empty(), |row| {
                row.child(
                    div()
                        .flex_none()
                        .text_size(px(12.))
                        .text_color(TEXT_MUTED)
                        .child(line.keys),
                )
            })
            // Not on hover: the list also moves under a pointer at rest.
            .on_mouse_move(cx.listener(move |this, _, _, cx| {
                if this.at != n {
                    this.at = n;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, _, window, cx| this.press(n, window, cx)))
            .into_any_element()
    }
}

/// Where a line is among the headings, lines and notes that are drawn.
fn child_of(groups: &[Group], line: usize) -> usize {
    let (mut before, mut child) = (0, 0);
    for group in groups {
        child += usize::from(!group.name.is_empty());
        if line < before + group.lines.len() {
            // The first line brings its heading along.
            return if line == 0 { 0 } else { child + line - before };
        }
        before += group.lines.len();
        child += group.lines.len() + usize::from(group.more);
    }
    child
}

impl Render for Palette {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut children = Vec::new();
        let mut n = 0;
        let note = |text: SharedString| {
            div()
                .flex_none()
                .px(px(9.))
                .pt(px(8.))
                .pb(px(4.))
                .text_size(px(12.))
                .text_color(TEXT_MUTED)
                .truncate()
                .child(text)
        };
        for group in &self.groups {
            if !group.name.is_empty() {
                children.push(note(group.name.clone()).into_any_element());
            }
            for line in &group.lines {
                children.push(self.render_line(n, line, cx));
                n += 1;
            }
            if group.more {
                children.push(
                    note("There are more. Type more to narrow them down.".into())
                        .into_any_element(),
                );
            }
        }
        if children.is_empty() {
            children.push(
                div()
                    .py(px(22.))
                    .px(px(10.))
                    .text_center()
                    .text_color(TEXT_SUB)
                    .child("No results. Try an issue number or a thread name.")
                    .into_any_element(),
            );
        }
        let half = window.viewport_size().height / 2.;
        let label = "Search commands, threads, issues and pull requests";
        div()
            // The design has it just above the middle of the window.
            .child(
                div()
                    .h((half - px(118. + TOP)).max(px(0.)))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| State::show(None, cx)),
            )
            .child(
                surface(480.)
                    .role(Role::Dialog)
                    .aria_label("Command palette")
                    .capture_action(cx.listener(|this, _: &MoveUp, _, cx| this.step(-1, cx)))
                    .capture_action(cx.listener(|this, _: &MoveDown, _, cx| this.step(1, cx)))
                    .capture_action(cx.listener(|this, _: &Backspace, window, cx| {
                        if this.issue.is_some() && this.input.read(cx).value().is_empty() {
                            this.leave_issue(window, cx);
                            cx.stop_propagation();
                        }
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .px(px(15.))
                            .border_b_1()
                            .border_color(LINE)
                            .child(icon(Glyph::Search, 15., TEXT_MUTED))
                            .child(
                                // Its own `h` is for several lines only.
                                Styled::h(
                                    Input::new(&self.input).appearance(false).aria_label(label),
                                    px(44.),
                                )
                                .flex_1()
                                .px(px(0.))
                                .text_size(px(14.)),
                            ),
                    )
                    .child(
                        div()
                            .id("lines")
                            .role(Role::ListBox)
                            .aria_label("Results")
                            .max_h(px(312.).min(half + px(40.)))
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .flex()
                            .flex_col()
                            .p(px(6.))
                            .children(children),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use std::prelude::v1::test;

    fn item(number: u64, kind: ItemKind, title: &str) -> GithubItem {
        GithubItem {
            repo: "me/app".into(),
            number,
            kind,
            state: ItemState::Open,
            title: title.into(),
            body: String::new(),
            author: "me".into(),
            assignees: vec![],
            labels: vec![],
            created_at: 0,
            updated_at: 0,
            draft: false,
            ci: CiState::None,
        }
    }

    fn channel(id: &str) -> Channel {
        Channel {
            id: id.into(),
            name: id.into(),
            repo_path: "/app".into(),
            repo_slug: Some(format!("me/{id}")),
            base_branch: "main".into(),
            main_agent: AgentKind::Claude,
            task_agent: AgentKind::Codex,
            main_model: None,
            task_model: None,
            max_agents: 3,
            plan_approval: PlanApproval::Multiple,
            auto_pr: true,
            created_at: 0,
        }
    }

    fn snapshot() -> Snapshot {
        Snapshot {
            channels: vec![channel("app"), channel("web")],
            items: Arc::new(vec![
                item(42, ItemKind::Issue, "GitHubとの差分同期を実装する"),
                item(142, ItemKind::PullRequest, "変換中のEnterで送信しない"),
                item(420, ItemKind::Issue, "42を表示する"),
            ]),
            ..Default::default()
        }
    }

    fn found(query: &str) -> Vec<String> {
        let groups = results(&snapshot(), Some("app"), query);
        groups
            .iter()
            .flat_map(|group| &group.lines)
            .map(|line| line.label.to_string())
            .collect()
    }

    #[test]
    fn closer_fits_come_first() {
        assert_eq!(fit("inbox", "Inbox", ""), Some(0));
        assert_eq!(fit("in", "Inbox", ""), Some(1));
        assert_eq!(fit("issue", "New issue", ""), Some(2));
        assert_eq!(fit("box", "Inbox", ""), Some(3));
        assert_eq!(fit("app", "Inbox", "my-app"), Some(5));
        assert_eq!(fit("nothing", "Inbox", "app"), None);
    }

    #[test]
    fn every_word_must_fit_in_any_order() {
        assert_eq!(fit("issue new", "New issue", ""), Some(3));
        assert_eq!(fit("同期 app", "差分同期の実装", "app"), Some(8));
        assert_eq!(fit("同期 web", "差分同期の実装", "app"), None);
    }

    #[test]
    fn japanese_is_found_inside_and_full_width_is_the_same() {
        assert!(fit("同期", "差分同期の実装", "").is_some());
        assert_eq!(plain("ＣＩ　＃４２"), "ci #42");
        assert!(fit(&plain("ｃｉ"), "macOSのCI修正", "").is_some());
    }

    #[test]
    fn a_number_finds_an_issue_or_pull_request() {
        assert_eq!(found("#42")[0], "#42 GitHubとの差分同期を実装する");
        assert_eq!(found("＃142"), ["#142 変換中のEnterで送信しない"]);
        assert_eq!(found("差分"), ["#42 GitHubとの差分同期を実装する"]);
    }

    #[test]
    fn the_group_with_the_best_line_leads() {
        assert_eq!(results(&snapshot(), None, "app")[0].name, "Channels");
        assert_eq!(results(&snapshot(), None, "new")[0].name, "Actions");
        assert!(results(&snapshot(), None, "見つからない").is_empty());
    }

    #[test]
    fn it_begins_with_the_channel_on_screen() {
        let now = snapshot();
        let labels = |here| -> Vec<String> {
            beginning(&now, here)[0]
                .lines
                .iter()
                .map(|line| line.label.to_string())
                .collect()
        };
        assert_eq!(
            labels(Some("web")),
            ["New instruction to web", "New issue", "Inbox", "Agents"]
        );
        assert_eq!(
            labels(None)[..2],
            ["New instruction to app", "New instruction to web"]
        );
    }

    #[test]
    fn an_issue_can_be_sent_to_its_channel_only() {
        let now = snapshot();
        let choices = issue_choices(&now, &now.items[0]);
        let does: Vec<&Does> = choices[0].lines.iter().map(|line| &line.does).collect();
        assert_eq!(
            does[0],
            &Does::Send {
                channel: "app".into(),
                repo: "me/app".into(),
                number: 42
            }
        );
        assert_eq!(
            does[1],
            &Does::Browse("https://github.com/me/app/issues/42".into())
        );
        assert_eq!(does.len(), 3);
    }

    #[test]
    fn headings_and_notes_count_when_scrolling() {
        let one = || line(Glyph::Plus, "", "", Does::Sync);
        let group = |name: &'static str, lines, more| Group {
            name: name.into(),
            lines,
            more,
        };
        let groups = [
            group("A", vec![one(), one()], true),
            group("B", vec![one()], false),
        ];
        assert_eq!([0, 1, 2].map(|n| child_of(&groups, n)), [0, 2, 5]);
        assert_eq!(child_of(&[group("", vec![one(), one()], false)], 1), 1);
    }

    #[test]
    fn thousands_of_items_are_cut_short() {
        let items = (0..5000)
            .map(|n| item(n, ItemKind::Issue, "同じ題名"))
            .collect();
        let now = Snapshot {
            items: Arc::new(items),
            ..Default::default()
        };
        let groups = results(&now, None, "題名");
        assert_eq!((groups[0].lines.len(), groups[0].more), (MOST, true));
    }
}
