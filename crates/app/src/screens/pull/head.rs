//! What stands above every tab: where the pull request is from, what it is
//! called, and how far it is.

use super::*;

/// The tabs of the page, held together by one frame.
const TABS: [(Tab, &str); 4] = [
    (Tab::Summary, "Summary"),
    (Tab::Timeline, "Timeline"),
    (Tab::Code, "Code"),
    (Tab::Checks, "Checks"),
];

/// Something in the head that can be pressed, drawn as mere text until then.
fn quiet(id: &'static str, label: impl Into<SharedString>) -> Stateful<Div> {
    row(id, false)
        .aria_label(label)
        .flex_none()
        .gap(px(6.))
        .h(px(26.))
        .px(px(6.))
}

fn hinted(place: Stateful<Div>, hint: impl Into<SharedString>) -> Stateful<Div> {
    let hint = hint.into();
    place.tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
}

fn copy(text: String, said: &'static str, window: &mut Window, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string(text));
    window.push_notification(Notification::success(said), cx);
}

impl PullScreen {
    pub(super) fn top(&self, page: &Page, width: f32, cx: &mut Context<Self>) -> Div {
        let url = github_url(&self.repo, self.number, ItemKind::PullRequest);
        let color = page
            .item
            .map_or(TEXT_SUB, |item| item_look(item.kind, item.state).1);
        let bar = match self.embedded {
            true => div()
                .h(px(48.))
                .flex_none()
                .flex()
                .items_center()
                .gap(px(8.))
                .pl(px(24.)),
            false => {
                let (list, label) = match State::get(cx).came_from_issues() {
                    true => (Route::Issues, "Issues"),
                    false => (Route::Pulls, "Pull Requests"),
                };
                header(cx).border_b_0().gap(px(8.)).child(
                    icon_button("back", Glyph::Back, label)
                        .ml(px(-8.))
                        .on_click(move |_, _, cx| State::go(list.clone(), cx)),
                )
            }
        };
        let to = Route::Pull {
            repo: self.repo.clone(),
            number: self.number,
        };
        bar.pr(px(12.))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(TEXT_SUB)
                    .child(self.repo.clone()),
            )
            .child(
                quiet("number", "Open on GitHub")
                    .role(Role::Link)
                    .ml(px(-6.))
                    .text_color(color)
                    .child(format!("#{}", self.number))
                    .child(icon(Glyph::External, 12., color))
                    .on_click(move |_, _, cx| cx.open_url(&url)),
            )
            .child(div().flex_1())
            .when(!self.embedded && width > 640., |bar| {
                bar.children(self.steps(cx))
            })
            .children(self.second_action(page, cx))
            .children(self.main_action(page, cx))
            .child(self.more_button(page, cx))
            .when(self.embedded, |bar| {
                bar.child(
                    icon_button("expand", Glyph::Expand, "Open as a page")
                        .on_click(move |_, _, cx| State::go(to.clone(), cx)),
                )
            })
            .when(!self.embedded && page.beside, |bar| {
                bar.child(details_button(cx))
            })
    }

    /// Merging, as long as that is still to be done.
    fn main_action(&self, page: &Page, cx: &mut Context<Self>) -> Option<AnyElement> {
        let item = page.item?;
        if item.state != ItemState::Open {
            let (glyph, color) = item_look(item.kind, item.state);
            let word = if item.state == ItemState::Merged {
                "Merged"
            } else {
                "Closed"
            };
            return Some(badge(glyph, color, word).into_any_element());
        }
        let blocked = page.held.is_some() || self.busy || self.asking == Asking::Merge;
        let button = Button::new("merge")
            .custom(
                ButtonCustomVariant::new(cx)
                    .color(SEND.into())
                    .hover(SEND.alpha(0.85))
                    .active(SEND.alpha(0.7))
                    .foreground(white()),
            )
            // The variant alone would only be tinted.
            .bg(SEND)
            .text_color(white())
            .h(px(30.))
            .px(px(11.))
            .rounded(px(8.))
            .font_weight(FontWeight::SEMIBOLD)
            .icon(Glyph::Merged.kit().text_color(white()))
            .label("Merge")
            .opacity(if blocked { 0.5 } else { 1. })
            .disabled(blocked)
            .when_some(page.held.clone(), |button, reason| button.tooltip(reason))
            .on_click(cx.listener(|this, _, window, cx| this.ask(Asking::Merge, window, cx)));
        Some(button.into_any_element())
    }

    fn more_button(&self, page: &Page, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let url = github_url(&self.repo, self.number, ItemKind::PullRequest);
        let branch = self.detail.as_ref().map(|detail| detail.head_ref.clone());
        let title = page.item.map(|item| item.title.clone());
        let this = cx.weak_entity();
        icon_button("more", Glyph::More, "More").dropdown_menu_with_anchor(
            Anchor::TopRight,
            move |menu, _, _| {
                let (open, link, this) = (url.clone(), url.clone(), this.clone());
                let item = |name: &'static str| PopupMenuItem::new(name);
                menu.item(item("Open on GitHub").on_click(move |_, _, cx| cx.open_url(&open)))
                    .item(item("Copy link").on_click(move |_, window, cx| {
                        copy(link.clone(), "Link copied", window, cx)
                    }))
                    .when_some(title.clone(), |menu, title| {
                        menu.item(item("Copy title").on_click(move |_, window, cx| {
                            copy(title.clone(), "Title copied", window, cx)
                        }))
                    })
                    .when_some(branch.clone(), |menu, branch| {
                        menu.item(item("Copy branch name").on_click(move |_, window, cx| {
                            copy(branch.clone(), "Branch name copied", window, cx)
                        }))
                    })
                    .item(item("Refresh").on_click(move |_, window, cx| {
                        let _ = this.update(cx, |this, cx| this.load(window, cx));
                    }))
            },
        )
    }

    pub(super) fn head(
        &self,
        page: &Page,
        item: &GithubItem,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Div {
        let line = || {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(14.))
                .min_h(px(26.))
        };
        let who = Who::has(item, page.task, page.now.viewer.as_deref());
        let checkout = format!("gh pr checkout {}", self.number);
        let edited = match (now() - item.updated_at) / 60_000 {
            ..1 => "updated just now".into(),
            _ => format!("updated {} ago", ago(item.updated_at)),
        };
        div()
            .flex_none()
            .px(px(24.))
            .pb(px(14.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .text_size(px(18.))
                    .line_height(relative(1.45))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(item.title.clone()),
            )
            .child(
                line()
                    .child(
                        div()
                            .flex()
                            .min_w_0()
                            .items_center()
                            .gap(px(8.))
                            .children(who.map(|who| {
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(who.avatar(20., cx))
                                    .child(div().font_weight(FontWeight::MEDIUM).child(who.name))
                            }))
                            .child(div().text_color(TEXT_DIM).child("·"))
                            .child(div().truncate().text_color(TEXT_MUTED).child(edited))
                            .when(item.draft && item.state == ItemState::Open, |line| {
                                line.child(badge(Glyph::Pull, TEXT_MUTED, "Draft"))
                            })
                            .when(self.loading, |line| line.child(spinner(TEXT_MUTED))),
                    )
                    .when(width > 520., |line| {
                        line.child(hinted(
                            quiet("checkout", "Copy the command to check it out")
                                .mr(px(-6.))
                                .text_color(TEXT_SUB)
                                .child(mono(checkout.clone()))
                                .on_click(move |_, window, cx| {
                                    copy(checkout.clone(), "Command copied", window, cx)
                                }),
                            "Copy",
                        ))
                    }),
            )
            .children(self.detail.as_ref().map(|detail| {
                line()
                    .child(self.branches(detail, item))
                    .child(self.size(detail, cx))
            }))
    }

    /// Where it goes, and where it is from.
    fn branches(&self, detail: &PullDetail, item: &GithubItem) -> Div {
        let open = item.state == ItemState::Open;
        let trouble = match detail {
            _ if !open => None,
            detail if detail.mergeable == Some(false) => {
                Some(format!("It conflicts with {}", detail.base_ref))
            }
            detail if detail.behind => Some(format!("{} has newer commits", detail.base_ref)),
            _ => None,
        };
        let color = trouble.as_ref().map_or(TEXT_SUB, |_| ORANGE);
        let base = div()
            .id("base")
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .text_color(color)
            .child(mono(detail.base_ref.clone()));
        let base = match trouble {
            Some(trouble) => hinted(base.child(icon(Glyph::Warning, 14., color)), trouble),
            None => base,
        };
        div()
            .flex()
            .min_w_0()
            .items_center()
            .gap(px(8.))
            .child(base)
            .child(icon(Glyph::Into, 14., TEXT_DIM))
            .child(
                mono(detail.head_ref.clone())
                    .min_w_0()
                    .truncate()
                    .text_color(TEXT_MUTED),
            )
    }

    fn size(&self, detail: &PullDetail, cx: &mut Context<Self>) -> Stateful<Div> {
        let files = count(detail.files.len(), "file");
        quiet("size", format!("{files} changed"))
            .mr(px(-6.))
            .text_color(TEXT_SUB)
            .child(icon(Glyph::FileDiff, 14., TEXT_SUB))
            .child(files)
            .child(change_size(detail.additions, detail.deletions))
            .on_click(cx.listener(|this, _, _, cx| this.turn_to(Tab::Code, cx)))
    }

    pub(super) fn tabs(&self, cx: &mut Context<Self>) -> Div {
        let tabs = TABS.into_iter().map(|(tab, name)| {
            let on = self.tab == tab;
            row(name, false)
                .role(Role::Tab)
                .aria_label(name)
                .aria_selected(on)
                .h(px(26.))
                .px(px(12.))
                .rounded(px(6.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if on { TEXT } else { TEXT_SUB })
                .when(on, |tab| tab.bg(LINE_CARD))
                .child(name)
                .on_click(cx.listener(move |this, _, _, cx| this.turn_to(tab, cx)))
        });
        let tabs = div()
            .flex()
            .flex_none()
            .p(px(2.))
            .gap(px(2.))
            .rounded(px(8.))
            .bg(RAISED)
            .children(tabs);
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .h(px(46.))
            .px(px(24.))
            .border_y_1()
            .border_color(LINE)
            .child(tabs)
            .children(self.detail.as_ref().map(|detail| {
                let (glyph, color, said) = checks::standing_of(&detail.checks);
                quiet("checks-standing", said.clone())
                    .flex_shrink(1.)
                    .min_w_0()
                    .mr(px(-6.))
                    .text_color(TEXT_SUB)
                    .child(icon(glyph, 14., color))
                    .child(div().min_w_0().truncate().child(said))
                    .on_click(cx.listener(|this, _, _, cx| this.turn_to(Tab::Checks, cx)))
            }))
    }

    pub(super) fn turn_to(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.tab = tab;
        self.to_end = false;
        cx.notify();
    }
}

/// A state in its color, where otherwise a button would be.
fn badge(glyph: Glyph, color: Color, word: &'static str) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .h(px(24.))
        .px(px(9.))
        .rounded(px(12.))
        .bg(color.alpha(0.14))
        .text_color(color)
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .child(icon(glyph, 13., color))
        .child(word)
}
