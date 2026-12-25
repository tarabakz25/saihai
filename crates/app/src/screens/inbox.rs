//! Everything that needs the person, and what the main agents reported.

mod asks;
mod mark;
mod notifications;
mod selection;
mod updates;
mod welcome;

pub use selection::Selection;

use crate::state::*;
use crate::ui::log::{Log, Source};
use crate::ui::parts::*;
use crate::ui::theme::*;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mark::Mark;
use saihai_core::model::*;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

gpui_kit::actions!(inbox, [SelectUp, SelectDown, Act, Finish]);

/// How long a report has to be open to count as read.
const READING: Duration = Duration::from_millis(1500);
/// Enter does nothing for this long after another item took the place of a
/// settled one, so that pressing it twice cannot allow something unseen.
const PAUSE: Duration = Duration::from_millis(600);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    NeedsYou,
    Updates,
    /// The person's notifications there.
    Github,
}

pub struct Inbox {
    tab: Tab,
    /// Shows only this channel.
    only: Option<String>,
    asks: Selection,
    updates: Selection,
    notifications: Selection,
    /// What is under way: ids of items being settled, and of other work.
    busy: HashSet<String>,
    /// Those of `busy` that were settled and are about to disappear.
    settling: HashSet<String>,
    /// The one text field, which holds the draft of the item in `shown`.
    input: Entity<InputState>,
    shown: Option<String>,
    drafts: HashMap<String, String>,
    /// The choice picked for each question.
    choices: HashMap<String, usize>,
    /// The log of the task that asks for permission.
    activity: Option<Entity<Log>>,
    /// Entries read since the tab was opened. They keep their place until then.
    just_read: HashSet<String>,
    reading: Option<gpui_kit::Task<()>>,
    moved_at: Option<Instant>,
    here: bool,
    /// The screen itself, where typing does nothing.
    focus: FocusHandle,
    list_focus: FocusHandle,
    list_scroll: UniformListScrollHandle,
    page_scroll: ScrollHandle,
    _subscriptions: [Subscription; 2],
}

fn bind_keys(cx: &mut App) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        cx.bind_keys([
            KeyBinding::new("up", SelectUp, Some("Inbox && !Input")),
            KeyBinding::new("down", SelectDown, Some("Inbox && !Input")),
            KeyBinding::new("e", Finish, Some("Inbox && !Input")),
            // Elsewhere Enter presses the focused button.
            KeyBinding::new("enter", Act, Some("InboxList")),
        ]);
    });
}

/// What waits for the person, newest first.
fn asks<'a>(now: &'a Snapshot, only: Option<&str>) -> Vec<&'a Attention> {
    let mut items: Vec<&Attention> = now
        .attention
        .iter()
        .filter(|item| only.is_none_or(|id| id == item.channel_id))
        .collect();
    items.sort_by_key(|item| std::cmp::Reverse(item.created_at));
    items
}

/// Reports, unread first and then newest first.
fn updates<'a>(
    now: &'a Snapshot,
    only: Option<&str>,
    just_read: &HashSet<String>,
) -> Vec<&'a Report> {
    let mut reports: Vec<&Report> = now
        .reports
        .iter()
        .filter(|report| only.is_none_or(|id| id == report.channel_id))
        .collect();
    reports.sort_by_key(|report| {
        (
            report.read && !just_read.contains(&report.id),
            std::cmp::Reverse(report.created_at),
        )
    });
    reports
}

/// Notifications, unread first and then newest first.
fn notifications<'a>(
    now: &'a Snapshot,
    only: Option<&str>,
    just_read: &HashSet<String>,
) -> Vec<&'a Notification> {
    let repo = only
        .and_then(|id| now.channel(id))
        .map(|channel| channel.repo_slug.as_deref().unwrap_or_default());
    let mut entries: Vec<&Notification> = now
        .github
        .notifications
        .iter()
        .filter(|entry| repo.is_none_or(|repo| repo == entry.repo))
        .collect();
    entries.sort_by_key(|entry| {
        (
            !entry.unread && !just_read.contains(&entry.id),
            std::cmp::Reverse(entry.updated_at),
        )
    });
    entries
}

fn channel_name(now: &Snapshot, id: &str) -> String {
    now.channel(id)
        .map(|channel| channel.name.clone())
        .unwrap_or_default()
}

/// Who asks, for the second line of a row and the top of the page.
fn asker(now: &Snapshot, item: &Attention) -> String {
    if let AttentionBody::CiFailed { number, .. } = &item.body {
        return format!("PR #{number}");
    }
    let task = item.task_id.as_deref().and_then(|id| now.task(id));
    task.map_or("Main agent".into(), |task| task.title.clone())
}

impl Inbox {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        bind_keys(cx);
        let input = cx.new(|cx| InputState::new(window, cx));
        let subscriptions = [
            cx.observe_in(&State::entity(cx), window, |this, _, window, cx| {
                this.state_changed(window, cx);
                cx.notify();
            }),
            cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
                match event {
                    InputEvent::Change => cx.notify(),
                    // Without text, Enter in the field must not allow anything.
                    InputEvent::PressEnter { .. } if !this.draft(cx).is_empty() => {
                        this.act(window, cx)
                    }
                    _ => {}
                }
            }),
        ];
        let mut inbox = Self {
            tab: Tab::NeedsYou,
            only: None,
            asks: Selection::default(),
            updates: Selection::default(),
            notifications: Selection::default(),
            busy: HashSet::new(),
            settling: HashSet::new(),
            input,
            shown: None,
            drafts: HashMap::new(),
            choices: HashMap::new(),
            activity: None,
            just_read: HashSet::new(),
            reading: None,
            moved_at: None,
            here: false,
            focus: cx.focus_handle(),
            list_focus: cx.focus_handle(),
            list_scroll: UniformListScrollHandle::new(),
            page_scroll: ScrollHandle::new(),
            _subscriptions: subscriptions,
        };
        inbox.state_changed(window, cx);
        inbox
    }

    // ---- Following the engine ----

    fn state_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = State::get(cx);
        let here = state.route == Route::Inbox;
        let arrived = here && !self.here;
        let covered = state.overlay.is_some();
        self.here = here;
        if !here {
            self.reading = None;
            self.just_read.clear();
        }
        self.forget_what_is_gone(cx);
        let linked = here && self.open_linked(cx);
        self.follow(arrived || linked, window, cx);
        self.forget_settled(cx);
        if (arrived || linked) && !covered {
            self.list_focus.focus(window, cx);
        }
    }

    fn forget_what_is_gone(&mut self, cx: &App) {
        let now = &State::get(cx).now;
        let open: HashSet<&str> = now.attention.iter().map(|item| item.id.as_str()).collect();
        self.drafts.retain(|id, _| open.contains(id.as_str()));
        self.choices.retain(|id, _| open.contains(id.as_str()));
        if self
            .only
            .as_deref()
            .is_some_and(|id| now.channel(id).is_none())
        {
            self.only = None;
        }
    }

    /// Settled items stay busy until they are gone from the list.
    fn forget_settled(&mut self, cx: &App) {
        let now = &State::get(cx).now;
        let settled = std::mem::take(&mut self.settling);
        for id in settled {
            if now.attention.iter().any(|item| item.id == id) {
                self.settling.insert(id);
            } else {
                self.busy.remove(&id);
            }
        }
    }

    /// Selects the item something else linked to.
    fn open_linked(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(id) = State::entity(cx).update(cx, |state, _| state.inbox_item.take()) else {
            return false;
        };
        let now = State::get(cx).now.clone();
        if now.attention.iter().any(|item| item.id == id) {
            self.tab = Tab::NeedsYou;
            self.asks.pick(id);
        } else if now.reports.iter().any(|report| report.id == id) {
            self.tab = Tab::Updates;
            self.updates.pick(id);
        } else {
            return false;
        }
        self.only = None;
        true
    }

    /// Applies an operation to the selection of the open tab and its rows.
    fn select<T>(&mut self, cx: &App, change: impl FnOnce(&mut Selection, &[&str]) -> T) -> T {
        let now = &State::get(cx).now;
        let only = self.only.as_deref();
        match self.tab {
            Tab::NeedsYou => {
                let rows: Vec<&str> = asks(now, only)
                    .iter()
                    .map(|item| item.id.as_str())
                    .collect();
                change(&mut self.asks, &rows)
            }
            Tab::Updates => {
                let rows: Vec<&str> = updates(now, only, &self.just_read)
                    .iter()
                    .map(|r| r.id.as_str())
                    .collect();
                change(&mut self.updates, &rows)
            }
            Tab::Github => {
                let rows: Vec<&str> = notifications(now, only, &self.just_read)
                    .iter()
                    .map(|n| n.id.as_str())
                    .collect();
                change(&mut self.notifications, &rows)
            }
        }
    }

    fn selected(&self) -> Option<&str> {
        match self.tab {
            Tab::NeedsYou => self.asks.id.as_deref(),
            Tab::Updates => self.updates.id.as_deref(),
            Tab::Github => self.notifications.id.as_deref(),
        }
    }

    /// Keeps the page in step with the selection. `by_person` tells whether
    /// the person went there, so that they are reading it now.
    fn follow(&mut self, by_person: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.select(cx, |selection, rows| selection.follow(rows));
        let selected = self.selected().map(str::to_string);
        if selected != self.shown {
            if !by_person {
                self.moved_at = Some(Instant::now());
                self.leave_field(window, cx);
            }
            self.show(selected, window, cx);
        }
        if by_person {
            self.start_reading(window, cx);
            self.fetch_subject(window, cx);
        }
    }

    /// Words meant for an item that is gone must not reach the next one.
    fn leave_field(&self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.input.focus_handle(cx).is_focused(window) {
            return;
        }
        let settled = self.shown.as_ref().is_some_and(|id| self.busy.contains(id));
        let next = if settled {
            &self.list_focus
        } else {
            &self.focus
        };
        next.focus(window, cx);
    }

    fn show(&mut self, id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let draft = self.input.read(cx).value().to_string();
        let open = |id: &String| {
            State::get(cx)
                .now
                .attention
                .iter()
                .any(|item| &item.id == id)
        };
        if let Some(before) = self.shown.take().filter(open) {
            self.drafts.insert(before, draft);
        }
        let text = id
            .as_ref()
            .and_then(|id| self.drafts.get(id))
            .cloned()
            .unwrap_or_default();
        self.input
            .update(cx, |input, cx| input.set_value(text, window, cx));
        self.activity = id.as_ref().and_then(|id| {
            let item = State::get(cx)
                .now
                .attention
                .iter()
                .find(|item| &item.id == id)?;
            let task = item
                .task_id
                .clone()
                .filter(|_| item.body.kind() == "permission")?;
            let log = cx.new(|_| Log::new(Source::Task(task)));
            cx.observe(&log, |_, _, cx| cx.notify()).detach();
            Some(log)
        });
        self.reading = None;
        self.shown = id;
        self.page_scroll.set_offset(Point::default());
        let at = match self.tab {
            Tab::NeedsYou => self.asks.at(),
            Tab::Updates => self.updates.at(),
            Tab::Github => self.notifications.at(),
        };
        self.list_scroll.scroll_to_item(at, ScrollStrategy::Nearest);
        cx.notify();
    }

    // ---- What the person does ----

    fn pick(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        match self.tab {
            Tab::NeedsYou => self.asks.pick(id),
            Tab::Updates => {
                self.updates.pick(id.clone());
                self.mark_read(id, cx);
            }
            Tab::Github => {
                self.notifications.pick(id.clone());
                self.mark_read(id, cx);
            }
        }
        self.follow(true, window, cx);
        self.list_focus.focus(window, cx);
    }

    fn step(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        if self.select(cx, |selection, rows| selection.step(rows, by)) {
            self.follow(true, window, cx);
        }
    }

    fn open_tab(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab != tab {
            self.tab = tab;
            self.just_read.clear();
            self.follow(true, window, cx);
        }
        self.list_focus.focus(window, cx);
    }

    fn show_only(&mut self, channel: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.only = channel;
        self.follow(true, window, cx);
        cx.notify();
    }

    /// Enter in the list: the main button of the page.
    fn enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.moved_at.is_none_or(|at| at.elapsed() > PAUSE) {
            self.act(window, cx);
        }
    }

    fn act(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = State::get(cx).now.clone();
        let Some(id) = self.selected() else {
            return;
        };
        match self.tab {
            Tab::NeedsYou => {
                if let Some(item) = now.attention.iter().find(|item| item.id == id) {
                    self.settle_as_suggested(item, window, cx);
                }
            }
            Tab::Updates => {
                if let Some(report) = now.reports.iter().find(|report| report.id == id) {
                    self.open_report(report, cx);
                }
            }
            Tab::Github => {
                let mut all = now.github.notifications.iter();
                if let Some(notification) = all.find(|n| n.id == id) {
                    self.open_notification(notification, cx);
                }
            }
        }
    }

    // ---- Work on the engine ----

    fn draft(&self, cx: &App) -> String {
        self.input.read(cx).value().trim().to_string()
    }

    fn finished(&mut self, key: &str) {
        self.busy.remove(key);
    }

    /// Runs something once at a time. A failure is shown to the person.
    fn work(
        &mut self,
        key: String,
        work: impl Future<Output = anyhow::Result<()>> + Send + 'static,
        done: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.busy.insert(key.clone()) {
            return;
        }
        cx.notify();
        let this = cx.weak_entity();
        State::attempt(window, cx, work, move |result, window, cx| {
            let failed = result.is_err();
            let _ = this.update(cx, |this, cx| {
                if failed {
                    this.finished(&key);
                } else {
                    done(this, cx);
                }
                cx.notify();
            });
            if let Err(error) = result {
                State::complain(&error, window, cx);
            }
        });
    }

    // ---- The list ----

    fn row_of(
        &self,
        id: String,
        mark: Mark,
        words: [String; 2],
        at: Millis,
        unread: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let selected = self.selected() == Some(id.as_str());
        let seen = self.tab != Tab::NeedsYou && !unread;
        let [first, second] = words;
        let line = row(SharedString::from(format!("item-{id}")), selected)
            // The list as a whole takes the keyboard.
            .tab_index(-1)
            .role(Role::ListBoxOption)
            .aria_selected(selected)
            .aria_label(format!("{first}, {second}"))
            .items_start()
            .gap(px(12.))
            .h(px(62.))
            .px(px(12.))
            .py(px(11.))
            .rounded(px(8.))
            .child(mark.draw().mt(px(1.)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if seen { TEXT_SUB } else { TEXT })
                            .child(first),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(TEXT_MUTED)
                            .child(second),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(6.))
                    .text_size(px(12.))
                    .text_color(TEXT_MUTED)
                    .when(unread, |end| {
                        end.child(div().size(px(6.)).rounded_full().bg(ACCENT))
                    })
                    .child(ago(at)),
            )
            .on_click(cx.listener(move |this, _, window, cx| this.pick(id.clone(), window, cx)));
        div().h(px(64.)).px(px(8.)).child(line)
    }

    fn rows(&self, range: std::ops::Range<usize>, cx: &mut Context<Self>) -> Vec<Div> {
        let now = State::get(cx).now.clone();
        let only = self.only.as_deref();
        match self.tab {
            Tab::NeedsYou => {
                let items = asks(&now, only);
                let items = items.get(range).unwrap_or_default();
                let row = |item: &&Attention| {
                    let who = format!(
                        "{} / {}",
                        channel_name(&now, &item.channel_id),
                        asker(&now, item)
                    );
                    let words = [one_line(&item.body.title()), who];
                    self.row_of(
                        item.id.clone(),
                        Mark::of(&item.body),
                        words,
                        item.created_at,
                        false,
                        cx,
                    )
                };
                items.iter().map(row).collect()
            }
            Tab::Updates => {
                let reports = updates(&now, only, &self.just_read);
                let reports = reports.get(range).unwrap_or_default();
                let row = |report: &&Report| {
                    let who = format!("{} / Main agent", channel_name(&now, &report.channel_id));
                    let words = [one_line(&report.title), who];
                    self.row_of(
                        report.id.clone(),
                        Mark::Report,
                        words,
                        report.created_at,
                        !report.read,
                        cx,
                    )
                };
                reports.iter().map(row).collect()
            }
            Tab::Github => {
                let entries = notifications(&now, only, &self.just_read);
                let entries = entries.get(range).unwrap_or_default();
                let row = |entry: &&Notification| {
                    let words = [one_line(&entry.title), notifications::place(entry)];
                    let (id, mark) = (entry.id.clone(), Mark::about(entry));
                    self.row_of(id, mark, words, entry.updated_at, entry.unread, cx)
                };
                entries.iter().map(row).collect()
            }
        }
    }

    fn filter(&self, now: &Snapshot, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mark = if self.only.is_some() {
            Mark::Filtering
        } else {
            Mark::Filter
        };
        let mut channels = vec![(None, "All channels".to_string())];
        channels.extend(
            now.channels
                .iter()
                .map(|c| (Some(c.id.clone()), c.name.clone())),
        );
        let (only, this) = (self.only.clone(), cx.weak_entity());
        component::button::Button::new("filter")
            .map(component::button::ButtonVariants::ghost)
            .size(px(32.))
            .accessibility_label("Filter by channel")
            .tooltip("Filter by channel")
            .child(mark.draw())
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                channels.iter().fold(menu, |menu, (id, name)| {
                    let (id, this) = (id.clone(), this.clone());
                    let item = PopupMenuItem::new(name.clone()).checked(id == only);
                    menu.item(item.on_click(move |_, window, cx| {
                        let _ = this.update(cx, |this, cx| this.show_only(id.clone(), window, cx));
                    }))
                })
            })
    }

    fn list(&self, now: &Snapshot, cx: &mut Context<Self>) -> Div {
        let only = self.only.as_deref();
        let waiting = asks(now, only).len();
        let reports = now
            .reports
            .iter()
            .filter(|report| only.is_none_or(|id| id == report.channel_id));
        let (unread, all) = reports.fold((0, 0), |(unread, all), report| {
            (unread + usize::from(!report.read), all + 1)
        });
        let entries = notifications(now, only, &self.just_read);
        let new = entries.iter().filter(|n| n.unread).count();
        let count = match self.tab {
            Tab::NeedsYou => waiting,
            Tab::Updates => all,
            Tab::Github => entries.len(),
        };
        let pill = |id: &'static str, label: String, this: Tab, cx: &mut Context<Self>| {
            let on = self.tab == this;
            tab(id, label, on)
                .px(px(12.))
                .rounded(px(15.))
                .border_1()
                .border_color(if on { LINE_STRONG } else { LINE_CARD })
                .on_click(cx.listener(move |inbox, _, window, cx| inbox.open_tab(this, window, cx)))
        };
        let hint = |text: String| div().flex_none().child(text);
        let action = self.action_name(now, cx);
        div()
            .flex_basis(px(340.))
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
                    .pr(px(8.))
                    .child(title("Inbox").flex_1().min_w_0())
                    .when(now.channels.len() > 1, |bar| {
                        bar.child(self.filter(now, cx))
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .gap(px(6.))
                    .pt(px(12.))
                    .px(px(12.))
                    .pb(px(8.))
                    .child(pill(
                        "needs-you",
                        format!("Needs you {waiting}"),
                        Tab::NeedsYou,
                        cx,
                    ))
                    .child(pill(
                        "updates",
                        format!("Updates {unread}"),
                        Tab::Updates,
                        cx,
                    ))
                    .child(pill("github", format!("GitHub {new}"), Tab::Github, cx)),
            )
            .children(self.github_trouble(now))
            .child(
                div()
                    .id("inbox-list")
                    .track_focus(&self.list_focus)
                    .tab_index(0)
                    .key_context("InboxList")
                    .role(Role::ListBox)
                    .aria_label(match self.tab {
                        Tab::NeedsYou => "Needs you",
                        Tab::Updates => "Updates",
                        Tab::Github => "GitHub notifications",
                    })
                    .on_action(cx.listener(|this, _: &Act, window, cx| this.enter(window, cx)))
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(
                        uniform_list(
                            "inbox-rows",
                            count,
                            cx.processor(|this, range, _, cx| this.rows(range, cx)),
                        )
                        .track_scroll(&self.list_scroll)
                        .size_full(),
                    )
                    .vertical_scrollbar(&self.list_scroll),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .overflow_hidden()
                    .gap(px(16.))
                    .px(px(18.))
                    .py(px(10.))
                    .border_t_1()
                    .border_color(LINE)
                    .text_size(px(12.))
                    .text_color(TEXT_MUTED)
                    .child(hint("↑↓ Navigate".into()))
                    .when_some(action, |bar, action| bar.child(hint(format!("⏎ {action}"))))
                    .when(self.tab != Tab::NeedsYou, |bar| {
                        bar.child(hint("E Done".into()))
                    }),
            )
    }

    /// The name of what Enter does, for the hint below the list.
    fn action_name(&self, now: &Snapshot, cx: &App) -> Option<String> {
        let id = self.selected()?;
        match self.tab {
            Tab::NeedsYou => {
                let item = now.attention.iter().find(|item| item.id == id)?;
                Some(asks::suggested_name(&item.body, self.draft(cx).is_empty()).into())
            }
            Tab::Updates => {
                let report = now.reports.iter().find(|report| report.id == id)?;
                Some(updates::open_name(now, report).into())
            }
            Tab::Github => {
                let mut all = now.github.notifications.iter();
                let notification = all.find(|n| n.id == id)?;
                Some(notifications::open_name(now, notification).into())
            }
        }
    }

    fn page(&self, now: &Snapshot, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let id = self.selected();
        let content = match self.tab {
            Tab::NeedsYou => {
                let item = now
                    .attention
                    .iter()
                    .find(|item| Some(item.id.as_str()) == id);
                item.map(|item| self.ask_page(now, item, window, cx))
            }
            Tab::Updates => {
                let report = now
                    .reports
                    .iter()
                    .find(|report| Some(report.id.as_str()) == id);
                report.map(|report| self.report_page(now, report, cx))
            }
            Tab::Github => {
                let mut all = now.github.notifications.iter();
                let notification = all.find(|n| Some(n.id.as_str()) == id);
                notification.map(|entry| self.notification_page(now, entry, cx))
            }
        };
        let nothing = || match self.tab {
            Tab::NeedsYou => empty(
                "Nothing needs you right now",
                "New approvals and questions appear here.",
            ),
            Tab::Updates => empty("No updates yet", "Reports from your agents appear here."),
            Tab::Github => empty(
                "No notifications",
                "What GitHub notified you about in the last 14 days appears here.",
            ),
        };
        content.unwrap_or_else(|| nothing().into_any_element())
    }

    /// A page: who it is about and where to see more, above what scrolls.
    fn frame(&self, whose: [String; 2], link: component::button::Button, body: Div) -> AnyElement {
        let [channel, about] = whose;
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                page_bar()
                    .child(crumbs(channel, about))
                    .child(link.flex_none().text_color(TEXT_SUB)),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(
                        div()
                            .id("inbox-page")
                            .size_full()
                            .track_scroll(&self.page_scroll)
                            .overflow_y_scroll()
                            .child(
                                body.max_w(px(680.))
                                    .px(px(28.))
                                    .py(px(40.))
                                    .flex()
                                    .flex_col()
                                    .gap(px(22.)),
                            ),
                    )
                    .vertical_scrollbar(&self.page_scroll),
            )
            .into_any_element()
    }

    fn field(&self, label: &'static str, busy: bool) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .text_color(TEXT_SUB)
            .child(label)
            .child(
                Input::new(&self.input)
                    .aria_label(label)
                    .disabled(busy)
                    // `h` of the input itself is only for text of several lines.
                    .min_h(px(38.))
                    .bg(RAISED)
                    .text_size(px(13.))
                    .text_color(TEXT),
            )
    }
}

/// The bar above the right half of a screen.
pub fn page_bar() -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.))
        .h(px(48.))
        .pl(px(28.))
        .pr(px(12.))
        .border_b_1()
        .border_color(LINE)
        .text_color(TEXT_SUB)
}

/// "channel / what it is about"
pub fn crumbs(channel: impl Into<SharedString>, about: impl IntoElement) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .flex()
        .gap(px(5.))
        .child(
            div()
                .flex_none()
                .max_w(relative(0.75))
                .truncate()
                .child(channel.into()),
        )
        .child(div().flex_none().text_color(TEXT_DIM).child("/"))
        .child(div().min_w_0().truncate().child(about))
}

pub fn heading(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(20.))
        .line_height(relative(1.4))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text.into())
}

/// The paragraph under a heading.
fn lead(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(14.))
        .line_height(relative(1.75))
        .text_color(TEXT_SOFT)
        .child(text.into())
}

impl Render for Inbox {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(log) = &self.activity {
            log.update(cx, |log, cx| log.refresh(cx));
        }
        let now = State::get(cx).now.clone();
        let screen = panel();
        if now.channels.is_empty() {
            return screen
                .flex_col()
                // The list is where shortcuts start from, and it is not here yet.
                .track_focus(&self.list_focus)
                .child(header(cx).child(title("Inbox")))
                .child(self.welcome(&now.tools, cx));
        }
        screen
            .key_context("Inbox")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &SelectUp, window, cx| this.step(-1, window, cx)))
            .on_action(cx.listener(|this, _: &SelectDown, window, cx| this.step(1, window, cx)))
            .on_action(cx.listener(|this, _: &Finish, window, cx| this.finish(window, cx)))
            .child(self.list(&now, cx))
            .child(
                div()
                    .flex_basis(px(520.))
                    .flex_grow(2.2)
                    .flex_shrink(1.)
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(self.page(&now, window, cx)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // `gpui_kit::*` brings a `test` of its own.
    use core::prelude::v1::test;

    fn report(id: &str, channel: &str, created_at: Millis, read: bool) -> Report {
        Report {
            id: id.into(),
            channel_id: channel.into(),
            title: String::new(),
            body: String::new(),
            task_ids: vec![],
            decisions: vec![],
            out_of_scope: vec![],
            created_at,
            read,
        }
    }

    #[test]
    fn unread_reports_come_first() {
        let now = Snapshot {
            reports: vec![
                report("a", "x", 1, false),
                report("b", "y", 2, true),
                report("c", "x", 3, true),
            ],
            ..Default::default()
        };
        let ids = |only, just_read: &[&str]| -> Vec<String> {
            let just_read = just_read.iter().map(|id| id.to_string()).collect();
            updates(&now, only, &just_read)
                .iter()
                .map(|r| r.id.clone())
                .collect()
        };
        assert_eq!(ids(None, &[]), ["a", "c", "b"]);
        // One read a moment ago does not jump away.
        assert_eq!(ids(None, &["c"]), ["c", "a", "b"]);
        assert_eq!(ids(Some("x"), &[]), ["a", "c"]);
    }
}
