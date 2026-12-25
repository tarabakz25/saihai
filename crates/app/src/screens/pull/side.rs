//! What is known about a pull request besides its text: who reviews it, its
//! labels, and what it belongs to. Reviewers and labels can be changed here.

use super::super::github::list::{menu_frame, option};
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Menu {
    Reviewers,
    Labels,
}

/// What a repository has to choose from.
#[derive(Default)]
pub struct Offered {
    known: Option<(Vec<String>, Vec<Label>)>,
    asking: bool,
    error: Option<String>,
}

/// How a verdict is drawn and said.
fn verdict_look(verdict: Verdict) -> (Glyph, Color, &'static str) {
    match verdict {
        Verdict::Approved => (Glyph::Check, GREEN, "Approved"),
        Verdict::ChangesRequested => (Glyph::Close, RED, "Changes requested"),
        Verdict::Commented => (Glyph::More, BLUE, "Commented"),
        Verdict::Dismissed => (Glyph::Close, TEXT_DIM, "Dismissed"),
        Verdict::Waiting => (Glyph::Dot, ORANGE, "Waiting"),
    }
}

/// A face with a ring around it and a mark at its corner, that together say
/// what they think of the change.
pub fn marked(who: &Who, verdict: Verdict, size: f32, cx: &App) -> Div {
    let (glyph, color, _) = verdict_look(verdict);
    let mark = (size * 0.55).round();
    div()
        .relative()
        .flex_none()
        .size(px(size + 6.))
        .flex()
        .items_center()
        .justify_center()
        .child(who.avatar(size, cx))
        // On its own: the border of a parent is drawn over its children, and
        // so over the mark.
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded_full()
                .border_2()
                .border_color(color),
        )
        .child(
            div()
                .absolute()
                .right(px(-4.))
                .bottom(px(-4.))
                .size(px(mark + 3.))
                .rounded_full()
                .bg(PANEL)
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .size(px(mark))
                        .rounded_full()
                        .bg(color)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon(glyph, mark * 0.8, ON_ACCENT)),
                ),
        )
}

/// What all reviewers together come to.
fn together(reviewers: &[(&str, Verdict)]) -> Option<Verdict> {
    use Verdict::*;
    let order = [ChangesRequested, Waiting, Approved, Commented, Dismissed];
    order
        .into_iter()
        .find(|verdict| reviewers.iter().any(|(_, theirs)| theirs == verdict))
}

/// A label in its own color, light enough to be read on the dark ground.
fn tag(label: &Label) -> Div {
    let color = Hsla::from(label_color(label));
    let text = Hsla {
        l: color.l.max(0.72),
        ..color
    };
    div()
        .flex_none()
        .px(px(7.))
        .h(px(22.))
        .flex()
        .items_center()
        .rounded(px(5.))
        .bg(text.opacity(0.14))
        .text_color(text)
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .child(label.name.clone())
}

/// A fact with its icon and name in front.
fn fact(glyph: Glyph, name: &'static str, value: impl IntoElement) -> Div {
    div()
        .flex()
        .gap(px(12.))
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(8.))
                .w(px(92.))
                .h(px(28.))
                .text_color(TEXT_SUB)
                .child(icon(glyph, 15., TEXT_MUTED))
                .child(name),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .min_h(px(28.))
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.))
                .child(value),
        )
}

fn wrapping() -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(8.))
        .min_w_0()
}

impl PullScreen {
    pub(super) fn facts(&self, page: &Page, item: &GithubItem, cx: &mut Context<Self>) -> Div {
        let (now, open) = (&page.now, item.state == ItemState::Open);
        let detail = self.detail.as_deref();
        let words = |text: String, color: Color| div().min_w_0().text_color(color).child(text);
        let merge = match (&page.held, item.state) {
            (_, ItemState::Merged) => words("Merged".into(), MAUVE),
            (_, ItemState::Closed) => words("Closed".into(), RED),
            (Some(reason), _) => words(reason.clone(), ORANGE),
            (None, _) if detail.is_some_and(|detail| detail.mergeable.is_none()) => {
                words("GitHub is checking for conflicts".into(), TEXT_MUTED)
            }
            _ => words("Ready to merge".into(), GREEN),
        };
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
        let assigned = item.assignees.iter().map(|login| {
            let who = Who::person(login, now.viewer.as_deref());
            let face = who.avatar(20., cx);
            named_face(
                SharedString::from(format!("assignee-{login}")),
                face,
                who.name,
            )
        });
        let assigned: Vec<_> = assigned.collect();
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .children(detail.map(|detail| self.reviewers(detail, item, open, cx)))
            .child(self.labels(item, cx))
            .children(
                (!item.assignees.is_empty())
                    .then(|| fact(Glyph::Person, "Assignees", wrapping().children(assigned))),
            )
            .children((detail.is_some() || !open).then(|| fact(Glyph::Merged, "Merge", merge)))
            .children(
                (issue_links.len() > 0)
                    .then(|| fact(Glyph::Issue, "Issue", wrapping().children(issue_links))),
            )
            .children(page.task.map(|task| {
                let link = thread_link("thread", now, task);
                fact(Glyph::Channel, "Thread", link)
            }))
            .child(fact(
                Glyph::Pull,
                "Opened",
                words(format!("{} ago", ago(item.created_at)), TEXT),
            ))
    }

    fn reviewers(
        &self,
        detail: &PullDetail,
        item: &GithubItem,
        open: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let viewer = State::get(cx).now.viewer.clone();
        let reviewers = detail.reviewers(&item.author);
        let word = match together(&reviewers) {
            Some(verdict) => {
                let (_, color, word) = verdict_look(verdict);
                div().text_color(color).child(word)
            }
            None => div().text_color(TEXT_MUTED).child("None"),
        };
        let faces = reviewers.iter().map(|(login, verdict)| {
            let who = Who::person(login, viewer.as_deref());
            let said = format!("{}: {}", who.name, verdict_look(*verdict).2);
            let face = marked(&who, *verdict, 22., cx);
            named_face(SharedString::from(format!("reviewer-{login}")), face, said)
        });
        let value = wrapping()
            .gap(px(10.))
            .children(faces)
            // Together, so that the button never ends up on a line of its own.
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(word)
                    .when(open, |line| {
                        line.child(self.chooser(
                            Menu::Reviewers,
                            Glyph::PersonAdd,
                            "Ask for a review",
                            cx,
                        ))
                    }),
            );
        fact(Glyph::People, "Reviewers", value)
    }

    fn labels(&self, item: &GithubItem, cx: &mut Context<Self>) -> Div {
        let value = wrapping()
            .gap(px(6.))
            .when(item.labels.is_empty(), |line| {
                line.child(div().text_color(TEXT_MUTED).child("None"))
            })
            .children(item.labels.iter().map(tag))
            .child(self.chooser(Menu::Labels, Glyph::Label, "Change labels", cx));
        fact(Glyph::Label, "Labels", value)
    }

    // ---- Changing them ----

    fn chooser(
        &self,
        menu: Menu,
        glyph: Glyph,
        label: &'static str,
        cx: &mut Context<Self>,
    ) -> Popover {
        let open = self.menu == Some(menu);
        let (this, that) = (cx.entity(), cx.entity());
        Popover::new(label)
            .anchor(Anchor::TopRight)
            .appearance(false)
            .open(open)
            .on_open_change(move |open, window, cx| {
                that.update(cx, |this, cx| {
                    this.menu = open.then_some(menu);
                    if *open {
                        this.learn_offers(window, cx);
                    }
                    cx.notify();
                });
            })
            .trigger(
                icon_button(label, glyph, label)
                    .size(px(26.))
                    .selected(open),
            )
            .content(move |_, window, cx| {
                let height = f32::from(window.viewport_size().height);
                this.update(cx, |this, cx| this.choices(menu, height, cx))
            })
    }

    fn learn_offers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.offered.asking || self.offered.known.is_some() {
            return;
        }
        self.offered.asking = true;
        let (engine, repo) = (State::get(cx).engine.clone(), self.repo.clone());
        let this = cx.weak_entity();
        let work = async move { engine.people_and_labels(&repo).await };
        State::attempt(window, cx, work, move |result, _, cx| {
            let _ = this.update(cx, |this, cx| {
                let (known, error) = match result {
                    Ok(known) => (Some(known), None),
                    Err(error) => (None, Some(format!("{error:#}"))),
                };
                this.offered = Offered {
                    known,
                    asking: false,
                    error,
                };
                cx.notify();
            });
        });
    }

    fn choices(&self, menu: Menu, height: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        let now = State::get(cx).now.clone();
        let item = item_of(&now, &self.repo, self.number);
        let author = item.map_or("", |item| item.author.as_str());
        let frame = menu_frame("choices", 250., (height - 260.).min(380.));
        let Some((people, labels)) = &self.offered.known else {
            let said = match &self.offered.error {
                Some(error) => format!("Could not read what there is: {error}"),
                None => "Reading…".into(),
            };
            let said = div().px(px(9.)).py(px(7.)).child(said);
            return frame.child(said.text_color(TEXT_MUTED));
        };
        let lines: Vec<Stateful<Div>> = match menu {
            Menu::Reviewers => {
                let asked = self.detail.as_ref().map_or(&[][..], |d| &d.requested);
                let people = people.iter().filter(|login| *login != author);
                people
                    .map(|login| {
                        let who = Who::person(login, now.viewer.as_deref());
                        let face = who.avatar(18., cx).into_any_element();
                        let on = asked.contains(login);
                        self.choice(menu, login, who.name, face, on, cx)
                    })
                    .collect()
            }
            Menu::Labels => labels
                .iter()
                .map(|label| {
                    let dot = div().size(px(9.)).flex_none().rounded_full();
                    let dot = dot.bg(label_color(label)).into_any_element();
                    let on = item
                        .is_some_and(|item| item.labels.iter().any(|own| own.name == label.name));
                    self.choice(menu, &label.name, label.name.clone(), dot, on, cx)
                })
                .collect(),
        };
        if lines.is_empty() {
            let nobody = div().px(px(9.)).py(px(7.)).text_color(TEXT_MUTED);
            return frame.child(nobody.child("Nothing to choose from"));
        }
        frame.children(lines)
    }

    fn choice(
        &self,
        menu: Menu,
        name: &str,
        shown: String,
        mark: AnyElement,
        on: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let key = name.to_string();
        let busy = self.changing.as_ref() == Some(&key);
        option(format!("choice-{name}"), shown, Some(mark), on && !busy)
            .when(busy, |line| line.child(spinner(TEXT_MUTED)))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.change(menu, key.clone(), !on, window, cx)
            }))
    }

    fn change(
        &mut self,
        menu: Menu,
        name: String,
        on: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // One after the other, so that the last answer is the latest state.
        if self.changing.is_some() {
            return;
        }
        self.changing = Some(name.clone());
        cx.notify();
        let (engine, repo, number) = (
            State::get(cx).engine.clone(),
            self.repo.clone(),
            self.number,
        );
        let work = async move {
            match menu {
                Menu::Reviewers => engine.ask_review(&repo, number, &name, on).await,
                Menu::Labels => engine.set_label(&repo, number, &name, on).await,
            }
        };
        let this = cx.weak_entity();
        State::attempt(window, cx, work, move |result, window, cx| {
            if let Err(error) = &result {
                State::complain(error, window, cx);
            }
            let _ = this.update(cx, |this, cx| {
                this.changing = None;
                if let Ok(detail) = result {
                    this.receive(detail, cx);
                }
                cx.notify();
            });
        });
    }
}

/// A picture that says who it is when pointed at.
fn named_face(id: SharedString, face: Div, said: String) -> Stateful<Div> {
    let said = SharedString::from(said);
    div()
        .id(id)
        .role(Role::Image)
        .aria_label(said.clone())
        .flex_none()
        .child(face)
        .tooltip(move |window, cx| Tooltip::new(said.clone()).build(window, cx))
}

#[cfg(test)]
mod tests {
    use super::*;
    // Not the attribute of the same name from GPUI.
    use std::prelude::v1::test;

    #[test]
    fn a_no_outweighs_every_yes() {
        use Verdict::*;
        assert_eq!(together(&[]), None);
        let all = [("a", Approved), ("b", ChangesRequested), ("c", Waiting)];
        assert_eq!(together(&all), Some(ChangesRequested));
        assert_eq!(together(&all[..1]), Some(Approved));
        assert_eq!(together(&[all[0], all[2]]), Some(Waiting));
    }
}
