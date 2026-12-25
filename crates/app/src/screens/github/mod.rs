//! What the issue and pull request screens share.

pub mod arrange;
pub mod changes;
pub mod comment;
pub mod list;

use crate::state::*;
use crate::ui::glyph::*;
use crate::ui::parts::*;
use crate::ui::prose::Prose;
use crate::ui::theme::*;
use arrange::{Key, at_work};
use gpui_kit::component::button::Button;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use saihai_core::model::{Task, *};

/// The issue to have open the next time the issue screen is looked at.
#[derive(Default)]
struct Wanted(Option<Key>);
impl Global for Wanted {}

/// Goes to the issue screen with one issue open.
pub fn open_issue(issue: Key, cx: &mut App) {
    cx.set_global(Wanted(Some(issue)));
    State::go(Route::Issues, cx);
}

pub fn take_wanted_issue(cx: &mut App) -> Option<Key> {
    if !cx.has_global::<Wanted>() {
        return None;
    }
    cx.global_mut::<Wanted>().0.take()
}

/// The width a screen has, beside the sidebar.
pub fn room(window: &Window, cx: &App) -> f32 {
    let sidebar = if State::get(cx).sidebar_open {
        240.
    } else {
        8.
    };
    f32::from(window.viewport_size().width) - sidebar - 8.
}

pub fn github_url(repo: &str, number: u64, kind: ItemKind) -> String {
    let place = if kind == ItemKind::Issue {
        "issues"
    } else {
        "pull"
    };
    format!("https://github.com/{repo}/{place}/{number}")
}

/// A text from GitHub, whose boxes can be ticked.
pub fn passage(id: impl Into<ElementId>, at: Passage, body: &str, cx: &App) -> Prose {
    let shown = State::get(cx).shown(&at, body);
    markdown(id, shown.clone()).on_tick(move |ticked, window, cx| {
        State::tick(at.clone(), shown.clone(), ticked, window, cx);
    })
}

/// What was written when an issue or pull request was opened.
pub fn opening(id: impl Into<ElementId>, item: &GithubItem, cx: &App) -> Prose {
    let at = Passage {
        repo: item.repo.clone(),
        number: item.number,
        comment: None,
    };
    passage(id, at, &item.body, cx)
}

/// What a comment on a pull request says.
pub fn said(id: String, detail: &PullDetail, comment: &Comment, cx: &App) -> Prose {
    let at = Passage {
        repo: detail.repo.clone(),
        number: detail.number,
        comment: Some(comment.id.clone()),
    };
    passage(SharedString::from(id), at, &comment.body, cx)
}

/// Who has an item in hand, or wrote something.
pub struct Who {
    pub name: String,
    face: Face,
}

enum Face {
    Agent(AgentKind),
    Person { login: String, color: Color },
}

impl Who {
    pub fn agent(agent: AgentKind) -> Self {
        Self {
            name: agent.label().into(),
            face: Face::Agent(agent),
        }
    }

    pub fn person(login: &str, viewer: Option<&str>) -> Self {
        let (name, color) = match viewer == Some(login) {
            true => ("You", ACCENT),
            false => (login, BLUE),
        };
        Self {
            name: name.into(),
            face: Face::Person {
                login: login.into(),
                color,
            },
        }
    }

    /// The agent at work on an item, or else the person it belongs to.
    pub fn has(item: &GithubItem, task: Option<&Task>, viewer: Option<&str>) -> Option<Self> {
        let made = item.kind == ItemKind::PullRequest;
        if let Some(task) = task.filter(|task| made || at_work(task)) {
            return Some(Self::agent(task.agent));
        }
        if made {
            return Some(Self::person(&item.author, viewer));
        }
        let mut who = Self::person(item.assignees.first()?, viewer);
        if item.assignees.len() > 1 {
            who.name
                .push_str(&format!(" +{}", item.assignees.len() - 1));
        }
        Some(who)
    }

    /// The picture GitHub has of them, or the first letter until it is here.
    pub fn avatar(&self, size: f32, cx: &App) -> Div {
        let round = div()
            .size(px(size))
            .flex_none()
            .rounded_full()
            .flex()
            .items_center()
            .justify_center();
        match &self.face {
            Face::Agent(agent) => round.child(agent_logo(*agent, size * 0.85)),
            Face::Person { login, color } => {
                let (first, color) = (initial(login), *color);
                let letter = move || {
                    div()
                        .size_full()
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(color)
                        .text_color(ON_ACCENT)
                        .text_size(px(9.))
                        .line_height(relative(1.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(first.clone())
                };
                match State::get(cx).engine.face(login) {
                    Some(picture) => round.child(
                        img(picture)
                            .size(px(size))
                            .rounded_full()
                            .with_fallback(move || letter().into_any_element()),
                    ),
                    None => round.child(letter()),
                }
            }
        }
    }
}

fn initial(login: &str) -> String {
    login.chars().take(1).flat_map(char::to_uppercase).collect()
}

/// How an item's state is drawn at the head of its row.
pub fn look(now: &Snapshot, item: &GithubItem, task: Option<&Task>) -> TaskLook {
    let look = |glyph, color, label| TaskLook {
        glyph,
        color,
        label,
    };
    if item.state != ItemState::Open {
        let (glyph, color) = item_look(item.kind, item.state);
        return look(
            glyph,
            color,
            if item.state == ItemState::Merged {
                "Merged"
            } else {
                "Closed"
            },
        );
    }
    match (item.kind, item.ci) {
        (ItemKind::Issue, _) => match task.filter(|task| at_work(task)) {
            Some(task) => task_look(now, task),
            None => look(Glyph::Queued, TEXT_MUTED, "Not started"),
        },
        (_, CiState::Failed) => look(Glyph::Failed, RED, "Checks failed"),
        (_, CiState::Running) => look(Glyph::Running, ACCENT, "Checks running"),
        (_, CiState::Passed) => look(Glyph::Done, GREEN, "Checks passed"),
        (_, CiState::None) => look(Glyph::Queued, TEXT_MUTED, "No checks"),
    }
}

/// An icon that says what it means when pointed at.
pub fn state_icon(id: impl Into<ElementId>, look: &TaskLook) -> Stateful<Div> {
    let label = look.label;
    div()
        .id(id)
        .role(Role::Image)
        .aria_label(label)
        .flex_none()
        .child(icon(look.glyph, 15., look.color))
        .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
}

/// A label's own color, as GitHub has it.
pub fn label_color(label: &Label) -> Color {
    u32::from_str_radix(&label.color, 16).map_or(TEXT_MUTED, Color)
}

pub fn pill(label: &Label) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .h(px(24.))
        .px(px(9.))
        .rounded(px(12.))
        .border_1()
        .border_color(LINE_CARD)
        .text_size(px(12.))
        .text_color(TEXT_SUB)
        .whitespace_nowrap()
        .child(div().size(px(7.)).rounded_full().bg(label_color(label)))
        .child(label.name.clone())
}

/// A tab as these screens draw it: round, with a line around it.
pub fn round_tab(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
) -> Stateful<Div> {
    let label = label.into();
    div()
        .id(id)
        .role(Role::Tab)
        .aria_label(label.clone())
        .aria_selected(selected)
        .tab_index(0)
        .flex()
        .flex_none()
        .items_center()
        .h(px(30.))
        .px(px(13.))
        .rounded(px(15.))
        .border_1()
        .border_color(if selected { LINE_STRONG } else { LINE_CARD })
        .focus_visible(|style| style.border_color(ACCENT))
        .font_weight(FontWeight::MEDIUM)
        .text_color(if selected { TEXT } else { TEXT_SUB })
        .whitespace_nowrap()
        .cursor_pointer()
        .when(selected, |tab| tab.bg(SELECTED))
        .when(!selected, |tab| tab.hover(|style| style.bg(HOVER)))
        .child(label)
}

/// Something about the whole screen that the person should know, with what
/// they can do about it.
pub fn strip(
    color: Color,
    text: impl Into<SharedString>,
    actions: impl IntoIterator<Item = Button>,
) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(10.))
        .min_h(px(44.))
        .py(px(6.))
        .pl(px(24.))
        .pr(px(14.))
        .bg(CARD)
        .border_b_1()
        .border_color(LINE)
        .child(icon(Glyph::Waiting, 14., color))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_color(TEXT_SOFT)
                .child(text.into()),
        )
        .children(actions)
}

pub const SIGN_IN: &str =
    "Not signed in to GitHub. Run `gh auth login` in a terminal, then try again.";

pub fn signed_out(now: &Snapshot) -> bool {
    now.tools.checked && !now.tools.github
}

/// A link to a task's thread, with how it is going.
pub fn thread_link(id: impl Into<ElementId>, now: &Snapshot, task: &Task) -> Stateful<Div> {
    let look = task_look(now, task);
    let to = Route::Thread(task.id.clone());
    row(id, false)
        .role(Role::Link)
        .aria_label(format!("Open thread {}", task.title))
        .gap(px(8.))
        .min_w_0()
        .child(look.glyph.draw(look.color))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(ACCENT)
                .child(task.title.clone()),
        )
        .on_click(move |_, _, cx| State::go(to.clone(), cx))
}
