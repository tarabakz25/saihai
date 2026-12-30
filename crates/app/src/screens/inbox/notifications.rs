//! Pages for the person's notifications on GitHub.

use super::{Inbox, Tab, heading, lead, notifications};
use crate::screens::github::{Who, open_issue, opening, pill};
use crate::state::*;
use crate::ui::glyph::*;
use crate::ui::parts::*;
use crate::ui::theme::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use saihai_core::model::*;

/// "owner/name #7, Review requested"
pub fn place(entry: &Notification) -> String {
    let number = entry.number.map_or(String::new(), |n| format!(" #{n}"));
    format!("{}{number}, {}", entry.repo, reason(&entry.reason))
}

/// Whether the app has screens for this repository.
pub fn is_here(now: &Snapshot, repo: &str) -> bool {
    now.follows(repo)
}

pub fn open_name(now: &Snapshot, entry: &Notification) -> &'static str {
    match entry.kind().filter(|_| is_here(now, &entry.repo)) {
        Some(ItemKind::PullRequest) => "Open pull request",
        Some(ItemKind::Issue) => "Open issue",
        None => "Open on GitHub",
    }
}

fn open(now: &Snapshot, entry: &Notification, cx: &mut App) {
    let kind = entry.kind().filter(|_| is_here(now, &entry.repo));
    let repo = entry.repo.clone();
    match (kind, entry.number) {
        (Some(ItemKind::PullRequest), Some(number)) => State::go(Route::Pull { repo, number }, cx),
        (Some(ItemKind::Issue), Some(number)) => open_issue((repo, number), cx),
        _ => cx.open_url(&entry.url),
    }
}

impl Inbox {
    pub(super) fn open_notification(&mut self, entry: &Notification, cx: &mut Context<Self>) {
        let now = State::get(cx).now.clone();
        self.mark_notification_read(entry.id.clone(), cx);
        open(&now, entry, cx);
    }

    pub(super) fn mark_notification_read(&mut self, id: String, cx: &mut Context<Self>) {
        let state = State::get(cx);
        let mut all = state.now.github.notifications.iter();
        if !all.any(|entry| entry.id == id && entry.unread) {
            return;
        }
        self.just_read.insert(id.clone());
        let engine = state.engine.clone();
        state.runtime.spawn(async move {
            if let Err(error) = engine.mark_notification_read(&id).await {
                tracing::warn!(%error, "could not mark a notification as read");
            }
        });
    }

    /// E: done with this notification, on to the next unread one.
    pub(super) fn finish_notification(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.notifications.id.clone() else {
            return;
        };
        let now = State::get(cx).now.clone();
        let next = notifications(&now, self.only.as_deref(), &self.just_read)
            .into_iter()
            .find(|entry| entry.unread && entry.id != id && !self.just_read.contains(&entry.id))
            .map(|entry| entry.id.clone());
        self.mark_notification_read(id, cx);
        if let Some(next) = next {
            self.notifications.pick(next);
            self.follow(true, window, cx);
        }
    }

    /// Gets the issue or pull request that the open notification is about,
    /// if its repository has a channel and it is not here yet.
    pub(super) fn fetch_subject(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Tab::Github, Some(id)) = (self.tab, self.notifications.id.as_ref()) else {
            return;
        };
        let state = State::get(cx);
        let mut all = state.now.github.notifications.iter();
        let Some(entry) = all.find(|entry| entry.id == *id) else {
            return;
        };
        let (Some(number), repo) = (entry.number, entry.repo.clone()) else {
            return;
        };
        if !is_here(&state.now, &repo) || state.now.item(&repo, number).is_some() {
            return;
        }
        let engine = state.engine.clone();
        let work = async move { engine.find_item(&repo, number).await };
        // Without it the page only says less.
        State::attempt(window, cx, work, |_, _, _| {});
    }

    /// Why the notifications may be out of date.
    pub(super) fn github_trouble(&self, now: &Snapshot) -> Option<Div> {
        if self.tab != Tab::Github {
            return None;
        }
        let words = if now.tools.checked && !now.tools.github {
            "Not signed in to GitHub. Run `gh auth login` in a terminal.".to_string()
        } else {
            let error = now.github.error.as_ref()?;
            format!("Could not read your notifications: {error}")
        };
        Some(
            div()
                .flex()
                .flex_none()
                .gap(px(8.))
                .px(px(18.))
                .pb(px(8.))
                .text_size(px(12.))
                .text_color(TEXT_SUB)
                .child(div().pt(px(2.)).child(Glyph::Waiting.draw(ORANGE)))
                .child(div().flex_1().min_w_0().child(words)),
        )
    }

    pub(super) fn notification_page(
        &self,
        now: &Snapshot,
        entry: &Notification,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let url = entry.url.clone();
        let link =
            ghost("open-source", "Open on GitHub").on_click(move |_, _, cx| cx.open_url(&url));
        let item = entry.number.and_then(|n| known(now, &entry.repo, n));
        let button = is_here(now, &entry.repo) && entry.kind().is_some();
        let whole = entry.clone();
        let body = div()
            .child(heading(entry.title.clone()))
            .when_some(item, |page, item| page.child(about(item, now, cx)))
            .when(button, |page| {
                page.child(
                    div().flex().child(
                        primary("open-notification", open_name(now, entry))
                            .h(px(34.))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_notification(&whole, cx)
                            })),
                    ),
                )
            })
            .when_some(item, |page, item| page.children(words(item, cx)))
            .when(item.is_none(), |page| {
                page.child(lead("Open it on GitHub to read the rest."))
            });
        let about = entry
            .number
            .map_or(subject(entry), |number| format!("#{number}"));
        let about = format!("{about}, {}", reason(&entry.reason));
        self.frame([entry.repo.clone(), about], link, body)
    }
}

/// An issue or pull request as last seen, here or among the review requests.
fn known<'a>(now: &'a Snapshot, repo: &str, number: u64) -> Option<&'a GithubItem> {
    let mut requests = now.github.review_requests.iter();
    now.item(repo, number)
        .or_else(|| requests.find(|item| item.repo == repo && item.number == number))
}

/// What a notification without a number is about.
fn subject(entry: &Notification) -> String {
    match entry.subject.as_str() {
        "CheckSuite" | "WorkflowRun" => "Actions".into(),
        other => other.into(),
    }
}

/// Who opened an issue or a pull request, when, and its labels.
pub fn about(item: &GithubItem, now: &Snapshot, cx: &App) -> Div {
    let who = Who::person(&item.author, now.viewer.as_deref());
    let (glyph, color) = item_look(item.kind, item.state);
    let state = match item.state {
        ItemState::Open if item.draft => "Draft",
        ItemState::Open => "Open",
        ItemState::Closed => "Closed",
        ItemState::Merged => "Merged",
    };
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(8.))
        .text_color(TEXT_SUB)
        .child(glyph.draw(color))
        .child(div().text_color(color).child(state))
        .child(who.avatar(20., cx))
        .child(format!(
            "{} opened it {} ago",
            who.name,
            ago(item.created_at)
        ))
        .children(item.labels.iter().map(pill))
}

/// What was written when it was opened.
pub fn words(item: &GithubItem, cx: &App) -> Option<AnyElement> {
    if item.body.trim().is_empty() {
        return None;
    }
    let id = SharedString::from(format!("item-{}-{}", item.repo, item.number));
    let text = opening(id, item, cx)
        .text_size(px(14.))
        .line_height(relative(1.75))
        .text_color(TEXT_SOFT);
    Some(text.into_any_element())
}
