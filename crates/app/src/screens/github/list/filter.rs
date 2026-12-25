//! The filter menu: what to filter by, and beside it the choices of the line
//! the person is on. Choices stay open, as switches.

use super::*;

const PARTS: f32 = 220.;
const CHOICES: f32 = 240.;
const LINE_HEIGHT: f32 = 32.;
/// From the top of the menu to where the choices of its first line begin, so
/// that the first choice is level with the line.
const ABOVE: f32 = 45.;
/// A pointer on its way to the choices may cross other lines.
const CROSSING: std::time::Duration = std::time::Duration::from_millis(120);

/// What a list can be filtered by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    State,
    Checks,
    Person,
    Agent,
    Labels,
    Repo,
}

impl Part {
    fn of(kind: ItemKind) -> &'static [Part] {
        match kind {
            ItemKind::Issue => &[
                Part::State,
                Part::Person,
                Part::Agent,
                Part::Labels,
                Part::Repo,
            ],
            ItemKind::PullRequest => &[
                Part::Checks,
                Part::Person,
                Part::Agent,
                Part::Labels,
                Part::Repo,
            ],
        }
    }

    fn look(self, kind: ItemKind) -> (Glyph, &'static str) {
        match self {
            Part::State => (Glyph::Status, "State"),
            Part::Checks => (Glyph::Check, "Checks"),
            Part::Person if kind == ItemKind::Issue => (Glyph::Person, "Assignee"),
            Part::Person => (Glyph::Person, "Author"),
            Part::Agent => (Glyph::Agents, "Agent"),
            Part::Labels => (Glyph::Label, "Labels"),
            Part::Repo => (Glyph::Folder, "Repository"),
        }
    }
}

enum Mark {
    Dot(Color),
    Face(Who),
}

struct Choice {
    pick: Pick,
    label: String,
    mark: Option<Mark>,
}

/// The menu while it is open.
#[derive(Default)]
pub struct Filtering {
    pub open: bool,
    /// The line whose choices are shown.
    part: Option<usize>,
    /// The choice the arrow keys are at.
    choice: Option<usize>,
    /// The line under the pointer, whose choices are shown after a moment.
    crossing: Option<(usize, gpui_kit::Task<()>)>,
}

impl ItemList {
    pub fn show_filter(&mut self, open: bool, cx: &mut Context<Self>) {
        self.filtering = Filtering {
            open,
            ..Default::default()
        };
        cx.notify();
    }

    fn choices(&self, part: Part) -> Vec<Choice> {
        let plain = |pick, label: &str| Choice {
            pick,
            label: label.into(),
            mark: None,
        };
        match part {
            Part::State => vec![
                plain(Pick::State(ItemState::Open), "Open"),
                plain(Pick::State(ItemState::Closed), "Closed"),
            ],
            Part::Checks => [CiState::Failed, CiState::Running, CiState::Passed]
                .map(|state| {
                    let (label, color) = super::super::ci(state);
                    Choice {
                        pick: Pick::Checks(state),
                        label: label.into(),
                        mark: Some(Mark::Dot(color)),
                    }
                })
                .into(),
            Part::Person => {
                let person = |login: &String| {
                    let who = Who::person(login, self.from.viewer.as_deref());
                    Choice {
                        pick: Pick::Person(login.clone()),
                        label: who.name.clone(),
                        mark: Some(Mark::Face(who)),
                    }
                };
                self.offers.people.iter().map(person).collect()
            }
            Part::Agent => {
                let agent = |agent: &AgentKind| Choice {
                    pick: Pick::Agent(*agent),
                    label: agent.label().into(),
                    mark: Some(Mark::Face(Who::agent(*agent))),
                };
                AgentKind::ALL.iter().map(agent).collect()
            }
            Part::Labels => {
                let label = |label: &Label| Choice {
                    pick: Pick::Label(label.name.clone()),
                    label: label.name.clone(),
                    mark: Some(Mark::Dot(label_color(label))),
                };
                self.offers.labels.iter().map(label).collect()
            }
            Part::Repo => {
                let repo = |repo: &String| plain(Pick::Repo(repo.clone()), &self.name(repo));
                self.offers.repos.iter().map(repo).collect()
            }
        }
    }

    /// What is chosen in a part, in a few words.
    fn chosen_in(&self, part: Part) -> Option<String> {
        let mut on = self.choices(part);
        on.retain(|choice| self.wish.picks.contains(&choice.pick));
        match on.as_slice() {
            [] => None,
            [one] => Some(one.label.clone()),
            many => Some(many.len().to_string()),
        }
    }

    fn flip(&mut self, pick: Pick, cx: &mut Context<Self>) {
        self.wish.flip(pick);
        self.wished(cx);
    }

    fn show_part(&mut self, part: usize, cx: &mut Context<Self>) {
        self.filtering.crossing = None;
        if self.filtering.part != Some(part) {
            self.filtering.part = Some(part);
            self.filtering.choice = None;
            cx.notify();
        }
    }

    fn over_part(&mut self, part: usize, over: bool, cx: &mut Context<Self>) {
        if !over {
            // The next line may have said already that the pointer is there.
            self.filtering.crossing.take_if(|(at, _)| *at == part);
            return;
        }
        self.filtering.crossing = None;
        if self.filtering.part.is_none() {
            return self.show_part(part, cx);
        }
        let show = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(CROSSING).await;
            let _ = this.update(cx, |this, cx| this.show_part(part, cx));
        });
        self.filtering.crossing = Some((part, show));
    }

    /// Up and down move, right goes to the choices and left comes back.
    fn on_filter_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let parts = Part::of(self.wish.kind);
        let part = self.filtering.part.and_then(|at| parts.get(at));
        let choices = part.map_or(vec![], |part| self.choices(*part));
        let moved = |at: Option<usize>, count: usize, by: isize| match at {
            _ if count == 0 => None,
            None => Some(if by > 0 { 0 } else { count - 1 }),
            Some(at) => Some((at as isize + by).rem_euclid(count as isize) as usize),
        };
        let menu = &mut self.filtering;
        let key = event.keystroke.key.as_str();
        match (key, menu.choice) {
            ("up" | "down", at) => {
                let by = if key == "up" { -1 } else { 1 };
                match at {
                    Some(_) => menu.choice = moved(at, choices.len(), by),
                    None => menu.part = moved(menu.part, parts.len(), by),
                }
                cx.notify();
            }
            ("right" | "enter" | "space", None) if part.is_some() => {
                menu.choice = moved(None, choices.len(), 1);
                cx.notify();
            }
            ("enter" | "space", Some(at)) => {
                if let Some(choice) = choices.get(at) {
                    self.flip(choice.pick.clone(), cx);
                }
            }
            ("left", _) => {
                menu.choice = None;
                cx.notify();
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    pub(super) fn filter_button(&self, cx: &mut Context<Self>) -> Popover {
        let filtered = self.wish.picks != Wish::usual(self.wish.kind);
        let (this, that) = (cx.entity(), cx.entity());
        Popover::new("filter-menu")
            .anchor(Anchor::TopRight)
            .appearance(false)
            .track_focus(&self.menu_focus)
            .open(self.filtering.open)
            .on_open_change(move |open, _, cx| {
                that.update(cx, |this, cx| this.show_filter(*open, cx));
            })
            .trigger(menu_button("filter", filter_mark(), "Filter", filtered))
            .content(move |_, window, cx| {
                let height = f32::from(window.viewport_size().height);
                this.update(cx, |this, cx| this.filter_menu(height, cx))
            })
    }

    fn filter_menu(&self, height: f32, cx: &mut Context<Self>) -> Div {
        let kind = self.wish.kind;
        let lines = Part::of(kind).iter().enumerate().map(|(at, part)| {
            let (glyph, name) = part.look(kind);
            let shown = self.filtering.part == Some(at);
            let chosen = self.chosen_in(*part);
            row(name, false)
                .role(Role::MenuItem)
                .aria_label(name)
                .aria_expanded(shown)
                .tab_index(-1)
                .flex_none()
                .gap(px(10.))
                .h(px(LINE_HEIGHT))
                .px(px(9.))
                .rounded(px(6.))
                .when(shown, |line| line.bg(SELECTED))
                .child(icon(glyph, 16., TEXT_SUB))
                .child(div().flex_none().child(name))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_right()
                        .text_color(TEXT_MUTED)
                        .children(chosen),
                )
                .child(Glyph::ArrowRight.draw(TEXT_MUTED))
                .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                    this.over_part(at, *over, cx);
                }))
                .on_click(cx.listener(move |this, _, _, cx| this.show_part(at, cx)))
        });
        let changed = self.wish.picks != Wish::usual(kind);
        let menu = menu_frame("filter-parts", PARTS, height - 120.)
            .on_any_mouse_down(keep_press)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .h(px(LINE_HEIGHT))
                    .px(px(9.))
                    .text_color(TEXT_MUTED)
                    .child("Add filter…")
                    .child(key_hint("F")),
            )
            .child(divider())
            .children(lines)
            .when(changed, |menu| {
                menu.child(divider()).child(
                    option("reset-filter".into(), "Reset filters".into(), None, false).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.wish.picks = Wish::usual(this.wish.kind);
                            this.wished(cx);
                        }),
                    ),
                )
            });
        let part = self.filtering.part;
        div()
            .flex()
            .items_start()
            .justify_end()
            .gap(px(4.))
            .track_focus(&self.menu_focus)
            .on_key_down(cx.listener(Self::on_filter_key))
            // The two frames differ in height. What is left free around them
            // looks like the screen behind, so a press there closes as well.
            .on_any_mouse_down(cx.listener(|this, _, _, cx| {
                this.show_filter(false, cx);
                cx.stop_propagation();
            }))
            .children(part.map(|at| self.choice_menu(at, height, cx)))
            .child(menu)
    }

    fn choice_menu(&self, at: usize, height: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        let part = Part::of(self.wish.kind)[at];
        let choices = self.choices(part);
        let above = ABOVE + at as f32 * LINE_HEIGHT;
        let none = choices.is_empty();
        let lines = choices.into_iter().enumerate().map(|(at, choice)| {
            let on = self.wish.picks.contains(&choice.pick);
            let mark = choice.mark.map(|mark| match mark {
                Mark::Dot(color) => div()
                    .size(px(8.))
                    .flex_none()
                    .rounded_full()
                    .bg(color)
                    .into_any_element(),
                Mark::Face(who) => who.avatar(16., cx).into_any_element(),
            });
            let pick = choice.pick;
            option(format!("choice-{at}"), choice.label, mark, on)
                .when(self.filtering.choice == Some(at), |line| line.bg(SELECTED))
                .on_click(cx.listener(move |this, _, _, cx| this.flip(pick.clone(), cx)))
        });
        // Its place, so that another part does not start scrolled.
        menu_frame(("filter-choices", at), CHOICES, height - 120. - above)
            .mt(px(above))
            .on_any_mouse_down(keep_press)
            // On its way here the pointer left another line.
            .on_hover(cx.listener(|this, over: &bool, _, _| {
                if *over {
                    this.filtering.crossing = None;
                }
            }))
            .when(none, |menu| {
                menu.child(
                    div()
                        .px(px(9.))
                        .py(px(7.))
                        .text_color(TEXT_MUTED)
                        .child("Nothing to choose from"),
                )
            })
            .children(lines)
    }
}
