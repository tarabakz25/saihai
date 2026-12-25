//! What every screen shares: the engine, its latest snapshot, and where the
//! person is.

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
    /// Items chosen elsewhere for a channel's next message.
    pub handed_over: HashMap<String, Vec<RefSnapshot>>,
    before: Vec<Route>,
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
            engine,
            runtime,
            now,
            route: Route::Inbox,
            inbox_item: None,
            overlay: None,
            handed_over: HashMap::new(),
            before: Vec::new(),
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
