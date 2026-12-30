//! What every screen shares: the engine, its latest snapshot, and where the
//! person is.

use crate::ui::picture::Picture;
use crate::ui::prose::Ticked;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::notification::Notification;
use gpui_kit::*;
use saihai_core::Engine;
use saihai_core::model::{Notification as GithubNotification, *};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

gpui_kit::actions!(
    saihai,
    [
        OpenPalette,
        ToggleSidebar,
        ToggleDetails,
        NewInstruction,
        NewIssue,
        AddChannel,
        GoInbox,
        GoReviews,
        GoAgents,
        GoIssues,
        GoPulls,
        GoBack,
        SyncNow,
        CloseOverlay,
        CloseWindow,
        Quit,
        About
    ]
);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Route {
    Inbox,
    Reviews,
    Agents,
    Channel(String),
    /// One task's agent, by task id.
    Thread(String),
    Issues,
    Pulls,
    Pull {
        repo: String,
        number: u64,
    },
}

/// Something drawn over the screens. Escape closes it.
#[derive(Clone, Debug, PartialEq)]
pub enum Overlay {
    Palette,
    AddChannel,
    /// `None` lets the person choose the channel.
    NewIssue {
        channel: Option<String>,
    },
    ChannelSettings {
        channel: String,
    },
    /// An image from a message.
    Picture(Picture),
}

pub struct State {
    pub engine: Arc<Engine>,
    pub runtime: tokio::runtime::Handle,
    pub now: Arc<Snapshot>,
    pub route: Route,
    /// What the inbox should have selected, when something points there.
    pub inbox_item: Option<String>,
    pub overlay: Option<Overlay>,
    pub sidebar_open: bool,
    /// What is shown to the right of a conversation or a thread.
    pub details_open: bool,
    /// The panes somebody made wider or narrower, by name.
    pub widths: HashMap<String, f32>,
    /// Saves the widths once they have settled.
    saving_widths: Option<gpui_kit::Task<()>>,
    /// The sync button was just pressed. GitHub can be faster than the eye.
    sync_pressed: Option<gpui_kit::Task<()>>,
    /// Items chosen elsewhere for a channel's next message.
    pub handed_over: HashMap<String, Vec<RefSnapshot>>,
    before: Vec<Route>,
    /// Texts with boxes the person ticked, until GitHub's answer is here.
    ticked: HashMap<Passage, Ticking>,
}

/// A text as it will be.
struct Ticking {
    text: SharedString,
    /// What it was before each change.
    was: Vec<SharedString>,
    under_way: usize,
}

struct Shared(Entity<State>);
impl Global for Shared {}

impl State {
    pub fn install(engine: Arc<Engine>, runtime: tokio::runtime::Handle, cx: &mut App) {
        let mut changes = engine.watch();
        let now = changes.borrow_and_update().clone();
        let state = cx.new(|_| State {
            sidebar_open: engine.setting("sidebar").as_deref() != Some("closed"),
            details_open: engine.setting("details").as_deref() != Some("closed"),
            widths: engine
                .setting("widths")
                .and_then(|json| serde_json::from_str(&json).ok())
                .unwrap_or_default(),
            saving_widths: None,
            sync_pressed: None,
            engine,
            runtime,
            now,
            route: Route::Inbox,
            inbox_item: None,
            overlay: None,
            handed_over: HashMap::new(),
            before: Vec::new(),
            ticked: HashMap::new(),
        });
        cx.set_global(Shared(state.clone()));
        cx.spawn(async move |cx| {
            while changes.changed().await.is_ok() {
                let now = changes.borrow_and_update().clone();
                cx.update(|cx| {
                    state.update(cx, |state, cx| {
                        let before = std::mem::replace(&mut state.now, now);
                        state.announce(&before, cx);
                        state.leave_what_is_gone();
                        let now = state.now.clone();
                        state.settle_ticks(|at| match at.comment {
                            None => now.item(&at.repo, at.number).map(|item| &*item.body),
                            Some(_) => None,
                        });
                        cx.notify();
                    })
                });
            }
        })
        .detach();
    }

    pub fn entity(cx: &App) -> Entity<State> {
        cx.global::<Shared>().0.clone()
    }

    pub fn get(cx: &App) -> &State {
        cx.global::<Shared>().0.read(cx)
    }

    // ---- Moving around ----

    pub fn go(route: Route, cx: &mut App) {
        Self::entity(cx).update(cx, |state, cx| {
            state.overlay = None;
            if state.route != route {
                let from = std::mem::replace(&mut state.route, route);
                state.before.push(from);
                if state.before.len() > 50 {
                    state.before.remove(0);
                }
                state.keep_fresh();
            }
            cx.notify();
        });
    }

    pub fn back(cx: &mut App) {
        Self::entity(cx).update(cx, |state, cx| {
            if let Some(route) = state.before.pop() {
                state.route = route;
                state.keep_fresh();
                cx.notify();
            }
        });
    }

    /// Whether the pull request on screen was opened from an issue.
    pub fn came_from_issues(&self) -> bool {
        let mut before = self.before.iter().rev();
        before.find(|route| !matches!(route, Route::Pull { .. })) == Some(&Route::Issues)
    }

    /// Opens the inbox at one item.
    pub fn go_to_item(attention_id: String, cx: &mut App) {
        Self::entity(cx).update(cx, |state, _| state.inbox_item = Some(attention_id));
        Self::go(Route::Inbox, cx);
    }

    pub fn show(overlay: Option<Overlay>, cx: &mut App) {
        Self::entity(cx).update(cx, |state, cx| {
            state.overlay = overlay;
            cx.notify();
        });
    }

    pub fn toggle_sidebar(cx: &mut App) {
        Self::entity(cx).update(cx, |state, cx| {
            state.sidebar_open = !state.sidebar_open;
            let saved = if state.sidebar_open { "open" } else { "closed" };
            state.engine.set_setting("sidebar", saved);
            cx.notify();
        });
    }

    pub fn toggle_details(cx: &mut App) {
        Self::entity(cx).update(cx, |state, cx| {
            state.details_open = !state.details_open;
            let saved = if state.details_open { "open" } else { "closed" };
            state.engine.set_setting("details", saved);
            cx.notify();
        });
    }

    /// Keeps the width of a pane, or gives it back its usual one.
    pub fn set_width(name: &str, width: Option<f32>, cx: &mut App) {
        Self::entity(cx).update(cx, |state, cx| {
            let before = match width {
                Some(width) => state.widths.insert(name.to_string(), width),
                None => state.widths.remove(name),
            };
            if before == width {
                return;
            }
            state.saving_widths = Some(cx.spawn(async move |state, cx| {
                let pause = std::time::Duration::from_millis(300);
                cx.background_executor().timer(pause).await;
                let _ = state.update(cx, |state, _| {
                    if let Ok(json) = serde_json::to_string(&state.widths) {
                        state.engine.set_setting("widths", &json);
                    }
                });
            }));
            cx.notify();
        });
    }

    /// Reads everything from GitHub again.
    pub fn sync(cx: &mut App) {
        Self::entity(cx).update(cx, |state, cx| {
            state.engine.sync_now();
            state.sync_pressed = Some(cx.spawn(async move |state, cx| {
                let shown = std::time::Duration::from_millis(700);
                cx.background_executor().timer(shown).await;
                let _ = state.update(cx, |state, cx| {
                    state.sync_pressed = None;
                    cx.notify();
                });
            }));
            cx.notify();
        });
    }

    pub fn syncing(&self) -> bool {
        self.now.syncing || self.sync_pressed.is_some()
    }

    /// Attaches items to a channel's next message and goes there.
    pub fn hand_over(channel_id: &str, refs: Vec<RefSnapshot>, cx: &mut App) {
        Self::entity(cx).update(cx, |state, _| {
            state
                .handed_over
                .entry(channel_id.to_string())
                .or_default()
                .extend(refs);
        });
        Self::go(Route::Channel(channel_id.to_string()), cx);
    }

    /// Tells the engine which repositories are on screen.
    fn keep_fresh(&self) {
        let slug = |channel: &Channel| channel.repo_slug.clone();
        let repos: HashSet<String> = match &self.route {
            Route::Issues | Route::Pulls | Route::Reviews => {
                self.now.channels.iter().filter_map(slug).collect()
            }
            Route::Channel(id) => self.now.channel(id).and_then(slug).into_iter().collect(),
            Route::Thread(id) => {
                let channel = self
                    .now
                    .task(id)
                    .and_then(|task| self.now.channel(&task.channel_id));
                channel.and_then(slug).into_iter().collect()
            }
            Route::Pull { repo, .. } => HashSet::from([repo.clone()]),
            Route::Inbox | Route::Agents => HashSet::new(),
        };
        self.engine.set_visible(repos);
    }

    fn leave_what_is_gone(&mut self) {
        let gone = match &self.route {
            Route::Channel(id) => self.now.channel(id).is_none(),
            Route::Thread(id) => self.now.task(id).is_none(),
            _ => false,
        };
        if gone {
            self.route = Route::Inbox;
        }
    }

    // ---- Doing things ----

    /// Runs work on the engine's runtime, then `done` on the UI thread. An
    /// error is shown to the person instead.
    pub fn run<T: Send + 'static>(
        window: &mut Window,
        cx: &mut App,
        work: impl Future<Output = anyhow::Result<T>> + Send + 'static,
        done: impl FnOnce(T, &mut Window, &mut App) + 'static,
    ) {
        Self::attempt(window, cx, work, move |result, window, cx| match result {
            Ok(value) => done(value, window, cx),
            Err(error) => Self::complain(&error, window, cx),
        });
    }

    /// Like [`State::run`], for callers that deal with the error themselves.
    pub fn attempt<T: Send + 'static>(
        window: &mut Window,
        cx: &mut App,
        work: impl Future<Output = anyhow::Result<T>> + Send + 'static,
        done: impl FnOnce(anyhow::Result<T>, &mut Window, &mut App) + 'static,
    ) {
        let work = Self::get(cx).runtime.spawn(work);
        window
            .spawn(cx, async move |cx| {
                let result = work
                    .await
                    .unwrap_or_else(|error| Err(anyhow::anyhow!("{error}")));
                let _ = cx.update(|window, cx| done(result, window, cx));
            })
            .detach();
    }

    pub fn complain(error: &anyhow::Error, window: &mut Window, cx: &mut App) {
        tracing::warn!(
            error = format!("{error:#}"),
            "something the person asked for failed"
        );
        window.push_notification(Notification::error(explain(error)), cx);
    }

    /// A text from GitHub, with the boxes the person has just ticked.
    pub fn shown(&self, at: &Passage, body: &str) -> SharedString {
        let ticking = self.ticked.get(at);
        let ticking = ticking.filter(|t| t.under_way > 0 || t.was.iter().any(|was| was == body));
        ticking.map_or_else(|| body.to_string().into(), |t| t.text.clone())
    }

    /// Forgets ticks once the new text itself has arrived.
    pub fn settle_ticks<'a>(&mut self, body: impl Fn(&Passage) -> Option<&'a str>) {
        self.ticked.retain(|at, ticking| {
            let known = |body: &str| ticking.was.iter().any(|was| was == body);
            ticking.under_way > 0 || body(at).is_none_or(known)
        });
    }

    /// Ticks or clears a box on GitHub. `seen` is the text it was pressed in.
    pub fn tick(
        at: Passage,
        seen: SharedString,
        ticked: &Ticked,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (marker, checked) = (ticked.marker.clone(), ticked.checked);
        let Some(text) = with_box(&seen, marker.clone(), checked) else {
            return;
        };
        if text == *seen {
            return;
        }
        let state = Self::entity(cx);
        let engine = state.update(cx, |state, cx| {
            let ticking = state.ticked.entry(at.clone()).or_insert_with(|| Ticking {
                text: SharedString::default(),
                was: vec![],
                under_way: 0,
            });
            ticking.text = text.into();
            ticking.was.push(seen.clone());
            ticking.under_way += 1;
            cx.notify();
            state.engine.clone()
        });
        let place = at.clone();
        let work = async move { engine.tick(&place, &seen, marker, checked).await };
        Self::attempt(window, cx, work, move |result, window, cx| {
            state.update(cx, |state, cx| {
                if let Some(ticking) = state.ticked.get_mut(&at) {
                    ticking.under_way -= 1;
                    if result.is_err() && ticking.under_way == 0 {
                        state.ticked.remove(&at);
                    }
                }
                cx.notify();
            });
            if let Err(error) = result {
                Self::complain(&error, window, cx);
            }
        });
    }

    /// Settles something in the inbox.
    pub fn resolve(id: String, how: Resolution, window: &mut Window, cx: &mut App) {
        let engine = Self::get(cx).engine.clone();
        Self::run(
            window,
            cx,
            async move { engine.resolve(&id, how).await },
            |(), _, _| {},
        );
    }

    /// Tells the person about what newly needs them while they look elsewhere.
    fn announce(&self, before: &Snapshot, cx: &mut Context<Self>) {
        if cx.active_window().is_some() {
            return;
        }
        let post = |cx: &mut Context<Self>, tag: String, title: String, body: String| {
            cx.show_system_notification(SystemNotification {
                tag: tag.into(),
                title: title.into(),
                body: body.into(),
                actions: vec![],
            });
        };
        let channel = |id: &str| {
            self.now
                .channel(id)
                .map(|c| c.name.clone())
                .unwrap_or_default()
        };
        for item in &self.now.attention {
            if !before.attention.iter().any(|old| old.id == item.id) {
                post(
                    cx,
                    item.id.clone(),
                    channel(&item.channel_id),
                    item.body.title(),
                );
            }
        }
        for id in &self.now.reviews {
            if !before.reviews.contains(id)
                && let Some(task) = self.now.task(id)
            {
                let body = format!("Ready for review: {}", task.title);
                post(cx, format!("review-{id}"), channel(&task.channel_id), body);
            }
        }
        let news = github_news(&before.github, &self.now.github);
        if news.len() > GITHUB_NEWS {
            let body = format!("{} new notifications", news.len());
            post(cx, "github".into(), "GitHub".into(), body);
            return;
        }
        for entry in news {
            let body = format!("{}: {}", reason(&entry.reason), entry.title);
            post(cx, format!("github-{}", entry.id), entry.repo.clone(), body);
        }
    }
}

/// More notifications than this at once are only counted.
const GITHUB_NEWS: usize = 3;

/// What came up on GitHub between two looks at it.
fn github_news<'a>(before: &GithubInbox, now: &'a GithubInbox) -> Vec<&'a GithubNotification> {
    // The first look finds what has been there all along.
    if !before.read || before.notifications == now.notifications {
        return vec![];
    }
    let known: HashMap<&str, Millis> = before
        .notifications
        .iter()
        .map(|n| (n.id.as_str(), n.updated_at))
        .collect();
    let latest = before.notifications.first().map_or(0, |n| n.updated_at);
    now.notifications
        .iter()
        .filter(|n| n.unread)
        .filter(|n| match known.get(n.id.as_str()) {
            Some(at) => n.updated_at > *at,
            // Older ones move up when others leave the list.
            None => n.updated_at > latest,
        })
        .collect()
}

/// Why GitHub tells the person about something.
pub fn reason(reason: &str) -> &'static str {
    match reason {
        "approval_requested" => "Approval requested",
        "assign" => "Assigned to you",
        "author" => "You opened this",
        "ci_activity" => "Workflow run",
        "comment" => "You commented here",
        "invitation" => "Invitation",
        "mention" => "You were mentioned",
        "review_requested" => "Review requested",
        "security_alert" => "Security alert",
        "state_change" => "You changed its state",
        "team_mention" => "Your team was mentioned",
        _ => "Watching",
    }
}

/// An error as a sentence: a capital first, a full stop last.
pub fn explain(error: &anyhow::Error) -> SharedString {
    let text = format!("{error:#}");
    let mut chars = text.trim().chars();
    let first: String = chars
        .next()
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_default();
    let ended = text.trim().ends_with(['.', '!', '?', '。']);
    format!("{first}{}{}", chars.as_str(), if ended { "" } else { "." }).into()
}

#[cfg(test)]
mod tests {
    use super::{GithubInbox, GithubNotification, explain, github_news};
    use core::prelude::v1::test;

    #[test]
    fn errors_read_as_sentences() {
        let said = |text: &'static str| explain(&anyhow::anyhow!(text)).to_string();
        assert_eq!(said("choose a repository"), "Choose a repository.");
        assert_eq!(said("Really?"), "Really?");
        assert_eq!(said(""), ".");
    }

    #[test]
    fn only_what_is_new_on_github_is_announced() {
        let entry = |id: &str, updated_at, unread| GithubNotification {
            id: id.into(),
            repo: "me/app".into(),
            subject: "Issue".into(),
            title: String::new(),
            number: None,
            reason: "mention".into(),
            url: String::new(),
            updated_at,
            unread,
        };
        let inbox = |notifications| GithubInbox {
            notifications,
            read: true,
            ..Default::default()
        };
        let before = inbox(vec![entry("a", 5, true), entry("b", 3, false)]);
        let now = inbox(vec![
            entry("b", 9, true),
            entry("c", 8, true),
            entry("d", 7, false),
            entry("a", 5, true),
            entry("old", 1, true),
        ]);
        let news = |before, now| -> Vec<String> {
            let news = github_news(before, now);
            news.iter().map(|n| n.id.clone()).collect()
        };
        assert_eq!(news(&before, &now), ["b", "c"]);
        assert!(news(&GithubInbox::default(), &now).is_empty());
    }
}
