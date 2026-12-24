//! The table of issues or pull requests, with its tabs, search and menus.

use super::arrange::*;
use super::*;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState, SelectAll};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{Selectable as _, Sizable as _};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Below this the labels and names leave the table to the titles.
const WIDE: f32 = 820.;
const MENU: f32 = 240.;

pub enum ListEvent {
    Open(Key),
    /// Escape, with nothing selected.
    Leave,
    /// What is selected changed.
    Chosen,
}

/// The pull requests in the order last listed, for stepping through them.
#[derive(Default)]
pub struct PullOrder(pub Vec<Key>);
impl Global for PullOrder {}

#[derive(Default)]
enum ClosedSearch {
    #[default]
    Idle,
    Busy,
    Failed(String),
}

/// What the filter menu offers: everything the listed items have.
#[derive(Default)]
struct Offers {
    labels: Vec<Label>,
    repos: Vec<String>,
    people: Vec<String>,
}

pub struct ItemList {
    wish: Wish,
    /// The snapshot the rows were made from.
    from: Arc<Snapshot>,
    stale: bool,
    rows: Arranged,
    names: HashMap<String, String>,
    offers: Offers,
    search: Entity<InputState>,
    /// The words closed items were last fetched for.
    closed_for: Option<String>,
    closed: ClosedSearch,
    chosen: HashSet<Key>,
    anchor: Option<Key>,
    cursor: Option<Key>,
    /// Width taken by what is shown beside the list.
    pub beside: f32,
    scroll: UniformListScrollHandle,
    pub focus: FocusHandle,
    here: bool,
}

impl EventEmitter<ListEvent> for ItemList {}

impl ItemList {
    pub fn new(kind: ItemKind, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        cx.subscribe_in(
            &search,
            window,
            |this, search, event, window, cx| match event {
                InputEvent::Change => {
                    this.wish.words = search.read(cx).value().trim().to_string();
                    this.wish.closed_too = this.closed_for.as_ref() == Some(&this.wish.words);
                    this.closed = ClosedSearch::Idle;
                    this.wished(cx);
                }
                InputEvent::PressEnter { .. } => {
                    this.focus.focus(window, cx);
                    this.go(0, false, cx);
                }
                _ => {}
            },
        )
        .detach();
        cx.observe_in(&State::entity(cx), window, |this, _, window, cx| {
            this.arrive(window, cx);
            cx.notify();
        })
        .detach();
        let mut this = Self {
            wish: Wish::new(kind),
            from: Arc::default(),
            stale: true,
            rows: Arranged::default(),
            names: HashMap::new(),
            offers: Offers::default(),
            search,
            closed_for: None,
            closed: ClosedSearch::Idle,
            chosen: HashSet::new(),
            anchor: None,
            cursor: None,
            beside: 0.,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
            here: false,
        };
        this.arrive(window, cx);
        this
    }

    /// The keys work as soon as the screen is shown.
    fn arrive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let route = match self.wish.kind {
            ItemKind::Issue => Route::Issues,
            ItemKind::PullRequest => Route::Pulls,
        };
        let here = State::get(cx).route == route;
        if here && !self.here {
            self.focus.focus(window, cx);
        }
        self.here = here;
    }

    // ---- Keeping the rows ----

    /// Follows the engine, but only does work when the list could differ.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let now = State::get(cx).now.clone();
        if !Arc::ptr_eq(&now, &self.from) {
            let old = &self.from;
            self.stale |= !Arc::ptr_eq(&now.items, &old.items)
                || now.links != old.links
                || now.tasks != old.tasks
                || now.reviews != old.reviews
                || now.attention != old.attention
                || now.plans != old.plans
                || now.channels != old.channels
                || now.viewer != old.viewer;
            // The rows point into this one, whose lists are the same.
            self.from = now;
        }
        if !std::mem::take(&mut self.stale) {
            return;
        }
        let now = self.from.clone();
        self.rows = arrange(&now, &self.wish);
        self.offers = offers(&now, &self.wish);
        self.names = short_names(self.offers.repos.iter().map(String::as_str));
        self.chosen
            .retain(|(repo, number)| now.item(repo, *number).is_some());
        if self.wish.kind == ItemKind::PullRequest {
            cx.set_global(PullOrder(
                self.rows.keys.iter().flatten().cloned().collect(),
            ));
        }
    }

    fn wished(&mut self, cx: &mut Context<Self>) {
        self.stale = true;
        cx.notify();
    }

    fn name(&self, repo: &str) -> String {
        self.names
            .get(repo)
            .cloned()
            .unwrap_or_else(|| repo.to_string())
    }

    // ---- Selecting ----

    /// What is selected, in a steady order.
    pub fn chosen(&self) -> Vec<Key> {
        let mut chosen: Vec<Key> = self.chosen.iter().cloned().collect();
        chosen.sort();
        chosen
    }

    /// Selected items the filters now hide.
    pub fn hidden(&self) -> usize {
        let shown = self
            .rows
            .keys
            .iter()
            .flatten()
            .filter(|key| self.chosen.contains(key))
            .count();
        self.chosen.len() - shown
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.chosen.clear();
        self.anchor = None;
        cx.emit(ListEvent::Chosen);
        cx.notify();
    }

    fn choose(&mut self, key: Key, range: bool, cx: &mut Context<Self>) {
        if self.wish.kind != ItemKind::Issue {
            return;
        }
        match self.anchor.clone().filter(|_| range) {
            Some(anchor) => self
                .chosen
                .extend(span(&self.rows.keys, &anchor, &key).cloned()),
            None => {
                if !self.chosen.remove(&key) {
                    self.chosen.insert(key.clone());
                }
                self.anchor = Some(key.clone());
            }
        }
        self.cursor = Some(key);
        cx.emit(ListEvent::Chosen);
        cx.notify();
    }

    fn choose_all(&mut self, cx: &mut Context<Self>) {
        if self.wish.kind == ItemKind::Issue {
            self.chosen.extend(self.rows.keys.iter().flatten().cloned());
            cx.emit(ListEvent::Chosen);
            cx.notify();
        }
    }

    fn go(&mut self, steps: isize, extend: bool, cx: &mut Context<Self>) {
        let from = self.cursor.clone();
        let Some(to) = step(&self.rows.keys, from.as_ref(), steps) else {
            return;
        };
        if extend && self.wish.kind == ItemKind::Issue {
            let anchor = self
                .anchor
                .get_or_insert_with(|| from.unwrap_or_else(|| to.clone()));
            self.chosen
                .extend(span(&self.rows.keys, anchor, &to).cloned());
            cx.emit(ListEvent::Chosen);
        }
        if let Some(row) = self
            .rows
            .keys
            .iter()
            .position(|key| key.as_ref() == Some(&to))
        {
            self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        }
        self.cursor = Some(to);
        cx.notify();
    }

    /// Marks one item, for a screen that opened it by itself.
    pub fn point_at(&mut self, key: Key, cx: &mut Context<Self>) {
        self.cursor = Some(key);
        cx.notify();
    }

    fn open(&mut self, key: Key, cx: &mut Context<Self>) {
        self.cursor = Some(key.clone());
        cx.emit(ListEvent::Open(key));
        cx.notify();
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let (key, held) = (event.keystroke.key.as_str(), event.keystroke.modifiers);
        match key {
            "up" => self.go(-1, held.shift, cx),
            "down" => self.go(1, held.shift, cx),
            "enter" => match self.cursor.clone() {
                Some(key) => self.open(key, cx),
                None => return,
            },
            "space" => match self.cursor.clone() {
                Some(key) => self.choose(key, held.shift, cx),
                None => return,
            },
            "a" if held.platform => self.choose_all(cx),
            "f" if held.platform => self
                .search
                .update(cx, |search, cx| search.focus(window, cx)),
            "escape" if !self.chosen.is_empty() => self.clear(cx),
            "escape" => cx.emit(ListEvent::Leave),
            _ => return,
        }
        cx.stop_propagation();
    }

    // ---- Closed items ----

    fn search_closed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let words = self.wish.words.clone();
        let picked: Vec<String> = self
            .wish
            .picks
            .iter()
            .filter_map(|pick| {
                if let Pick::Repo(repo) = pick {
                    Some(repo.clone())
                } else {
                    None
                }
            })
            .collect();
        let state = State::get(cx);
        let all = || {
            state
                .now
                .channels
                .iter()
                .filter_map(|channel| channel.repo_slug.clone())
        };
        let repos: HashSet<String> = if picked.is_empty() {
            all().collect()
        } else {
            picked.into_iter().collect()
        };
        let engine = state.engine.clone();
        self.closed = ClosedSearch::Busy;
        cx.notify();
        let this = cx.weak_entity();
        let asked = words.clone();
        let work = async move {
            for repo in repos {
                engine.search_closed(&repo, &words).await?;
            }
            Ok(())
        };
        State::attempt(window, cx, work, move |result, _, cx| {
            let _ = this.update(cx, |this, cx| {
                // The person has typed on since.
                if this.wish.words != asked {
                    return;
                }
                match result {
                    Ok(()) => {
                        this.closed = ClosedSearch::Idle;
                        this.closed_for = Some(asked);
                        this.wish.closed_too = true;
                        this.wished(cx);
                    }
                    Err(error) => {
                        this.closed = ClosedSearch::Failed(format!("{error:#}"));
                        cx.notify();
                    }
                }
            });
        });
    }

    fn closed_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        if self.wish.words.is_empty() {
            return None;
        }
        let bar = |text: String, color: Color| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(8.))
                .px(px(24.))
                .pb(px(6.))
                .child(div().min_w_0().truncate().text_color(color).child(text))
        };
        let search = |label: &'static str, busy: bool| {
            while_busy(ghost("closed-too", label), busy)
                .text_color(ACCENT)
                .on_click(cx.listener(|this, _, window, cx| this.search_closed(window, cx)))
        };
        Some(match &self.closed {
            ClosedSearch::Failed(error) => {
                bar(format!("Could not search closed items: {error}"), ORANGE)
                    .child(search("Try again", false))
            }
            _ if self.wish.closed_too => bar("Closed items are included.".into(), TEXT_MUTED),
            ClosedSearch::Busy => {
                bar("Searching GitHub".into(), TEXT_MUTED).child(search("Search closed too", true))
            }
            ClosedSearch::Idle => bar("Searching what is open here.".into(), TEXT_MUTED)
                .child(search("Search closed too", false)),
        })
    }

    // ---- Menus ----

    fn menu(
        &self,
        id: &'static str,
        mark: AnyElement,
        label: &'static str,
        active: bool,
        content: fn(&mut Self, &mut Context<Self>) -> Div,
        cx: &mut Context<Self>,
    ) -> Popover {
        let this = cx.entity();
        let button = Button::new(id)
            .outline()
            .child(mark)
            .size(px(32.))
            .rounded(px(16.))
            .border_color(LINE_CARD)
            .bg(if active { LINE_CARD } else { RAISED })
            .selected(active)
            .accessibility_label(label)
            .tooltip(label);
        Popover::new(SharedString::from(format!("{id}-menu")))
            .anchor(Anchor::TopRight)
            .appearance(false)
            .trigger(button)
            .content(move |_, window, cx| {
                div()
                    .id("menu")
                    .w(px(MENU))
                    .max_h(window.viewport_size().height - px(120.))
                    .overflow_y_scroll()
                    .p(px(6.))
                    .rounded(px(11.))
                    .border_1()
                    .border_color(LINE_STRONG)
                    .bg(RAISED)
                    .shadow_lg()
                    .child(this.update(cx, content))
            })
    }

    fn filter_menu(&mut self, cx: &mut Context<Self>) -> Div {
        let names = &self.names;
        let viewer = self.from.viewer.as_deref();
        let mut menu = div().flex().flex_col();
        let mut section = |heading: &'static str, choices: Vec<(Pick, String, Option<Color>)>| {
            if choices.is_empty() {
                return;
            }
            let options = choices.into_iter().map(|(pick, label, dot)| {
                let on = self.wish.picks.contains(&pick);
                option(format!("{heading}-{label}"), label, dot, on).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.wish.flip(pick.clone());
                        this.wished(cx);
                    },
                ))
            });
            menu.extend([menu_heading(heading).into_any_element()]);
            menu.extend(options.map(IntoElement::into_any_element));
        };
        let labels = self.offers.labels.iter();
        let labels = labels
            .map(|l| {
                (
                    Pick::Label(l.name.clone()),
                    l.name.clone(),
                    Some(label_color(l)),
                )
            })
            .collect();
        let repos = self.offers.repos.iter();
        let repos = repos
            .map(|r| {
                (
                    Pick::Repo(r.clone()),
                    names.get(r).unwrap_or(r).clone(),
                    None,
                )
            })
            .collect();
        let people = self.offers.people.iter();
        let people = people
            .map(|p| (Pick::Person(p.clone()), Who::person(p, viewer).name, None))
            .collect();
        let agents = AgentKind::ALL
            .iter()
            .map(|a| (Pick::Agent(*a), a.label().to_string(), None))
            .collect();
        if self.wish.kind == ItemKind::Issue {
            let state = |state, label: &str| (Pick::State(state), label.to_string(), None);
            section(
                "State",
                vec![
                    state(ItemState::Open, "Open"),
                    state(ItemState::Closed, "Closed"),
                ],
            );
            section("Label", labels);
            section("Repository", repos);
            section("Assignee", people);
        } else {
            let check = |ci| {
                (
                    Pick::Checks(ci),
                    super::ci(ci).0.to_string(),
                    Some(super::ci(ci).1),
                )
            };
            section(
                "Checks",
                [CiState::Failed, CiState::Running, CiState::Passed]
                    .map(check)
                    .to_vec(),
            );
            section("Label", labels);
            section("Repository", repos);
            section("Author", people);
        }
        section("Agent", agents);
        if self.wish.picks != Wish::usual(self.wish.kind) {
            menu = menu.child(divider()).child(
                option("reset-filter".into(), "Reset filters".into(), None, false).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.wish.picks = Wish::usual(this.wish.kind);
                        this.wished(cx);
                    }),
                ),
            );
        }
        menu
    }

    fn sort_menu(&mut self, cx: &mut Context<Self>) -> Div {
        let sorts = Sort::ALL.map(|sort| {
            option(
                format!("sort-{}", sort.label()),
                sort.label().into(),
                None,
                self.wish.sort == sort,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.wish.sort = sort;
                this.wish.backwards = false;
                this.wished(cx);
            }))
        });
        let groups = GroupBy::ALL.map(|group| {
            option(
                format!("group-{}", group.label()),
                group.label().into(),
                None,
                self.wish.group == group,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.wish.group = group;
                this.wish.folded.clear();
                this.wished(cx);
            }))
        });
        let directions = match self.wish.sort {
            Sort::Edited => ["Newest", "Oldest"],
            Sort::Id => ["Lowest", "Highest"],
            _ => ["A to Z", "Z to A"],
        };
        let directions =
            [(directions[0], false), (directions[1], true)].map(|(label, backwards)| {
                let on = self.wish.backwards == backwards;
                row(label, false)
                    .role(Role::RadioButton)
                    .aria_label(label)
                    .aria_toggled(on.into())
                    .flex_1()
                    .justify_center()
                    .h(px(30.))
                    .border_1()
                    .border_color(if on { LINE_STRONG } else { LINE_CARD })
                    .when(on, |button| button.bg(LINE_CARD))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.wish.backwards = backwards;
                        this.wished(cx);
                    }))
            });
        div()
            .flex()
            .flex_col()
            .child(menu_heading("Sort by"))
            .children(sorts)
            .child(
                div()
                    .flex()
                    .gap(px(4.))
                    .px(px(4.))
                    .pt(px(2.))
                    .pb(px(4.))
                    .children(directions),
            )
            .child(divider())
            .child(menu_heading("Group by"))
            .children(groups)
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> Div {
        let tabs = Tab::of(self.wish.kind)
            .iter()
            .zip(&self.rows.counts)
            .map(|(tab, count)| {
                let tab = *tab;
                round_tab(
                    tab.label(),
                    format!("{} {count}", tab.label()),
                    self.wish.tab == tab,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.wish.tab = tab;
                    this.wished(cx);
                }))
            });
        let filtered = self.wish.picks != Wish::usual(self.wish.kind);
        div()
            .flex_none()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .min_h(px(47.))
            .px(px(14.))
            .pt(px(9.))
            .pb(px(6.))
            .children(tabs)
            .child(
                div()
                    .flex_1()
                    .min_w(px(110.))
                    .max_w(px(220.))
                    .ml_auto()
                    .h(px(32.))
                    .rounded(px(16.))
                    .border_1()
                    .border_color(LINE_CARD)
                    .bg(RAISED)
                    .pl(px(10.))
                    .pr(px(4.))
                    .flex()
                    .items_center()
                    // Down leaves the search for the list.
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                        if event.keystroke.key == "down" {
                            this.focus.focus(window, cx);
                            this.go(0, false, cx);
                        }
                    }))
                    .child(icon(Glyph::Search, 14., TEXT_MUTED))
                    .child(
                        Input::new(&self.search)
                            .small()
                            .appearance(false)
                            .cleanable(true)
                            .aria_label("Search"),
                    ),
            )
            .child(self.menu(
                "filter",
                filter_mark(),
                "Filter",
                filtered,
                Self::filter_menu,
                cx,
            ))
            .child(self.menu(
                "sort",
                Glyph::Settings.draw(TEXT).into_any_element(),
                "Sort and group",
                false,
                Self::sort_menu,
                cx,
            ))
    }

    // ---- Rows ----

    fn group_row(
        &self,
        name: &str,
        count: usize,
        open: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let shown = if self.wish.group == GroupBy::Repo {
            self.name(name)
        } else {
            name.to_string()
        };
        let folded = name.to_string();
        div()
            .h(px(44.))
            .pt(px(6.))
            .child(
                div()
                    .id(SharedString::from(format!("group-{name}")))
                    .role(Role::Button)
                    .aria_label(shown.clone())
                    .aria_expanded(open)
                    .h(px(38.))
                    .px(px(14.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .rounded(px(8.))
                    .bg(RAISED)
                    .hover(|style| style.bg(HOVER))
                    .cursor_pointer()
                    .font_weight(FontWeight::MEDIUM)
                    .child(
                        (if open {
                            Glyph::ArrowDown
                        } else {
                            Glyph::ArrowRight
                        })
                        .draw(TEXT_MUTED),
                    )
                    .child(shown)
                    .child(
                        div()
                            .text_color(TEXT_MUTED)
                            .font_weight(FontWeight::NORMAL)
                            .child(count.to_string()),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        match this.wish.folded.iter().position(|name| *name == folded) {
                            Some(at) => drop(this.wish.folded.remove(at)),
                            None => this.wish.folded.push(folded.clone()),
                        }
                        this.wished(cx);
                    })),
            )
            .into_any_element()
    }

    fn item_row(
        &self,
        at: usize,
        item: &GithubItem,
        task: Option<&Task>,
        wide: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let issues = self.wish.kind == ItemKind::Issue;
        let key = key(item);
        let (chosen, current) = (
            self.chosen.contains(&key),
            self.cursor.as_ref() == Some(&key),
        );
        let look = look(&self.from, item, task);
        let name = self.name(&item.repo);
        let check = key.clone();
        div()
            .id(at)
            .role(Role::Row)
            .aria_label(format!("{name} #{} {}", item.number, item.title))
            .aria_selected(chosen)
            .w_full()
            .h(px(44.))
            .flex()
            .items_center()
            .rounded(px(7.))
            .cursor_pointer()
            .border_1()
            .border_color(transparent_black())
            .when(current, |row| row.border_color(LINE_STRONG))
            .when(chosen, |row| row.bg(HOVER))
            .when(!chosen, |row| row.hover(|style| style.bg(CARD)))
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                let held = event.modifiers();
                if held.shift || held.platform {
                    this.choose(key.clone(), held.shift, cx);
                } else {
                    this.open(key.clone(), cx);
                }
            }))
            .when(issues, |row| {
                row.child(
                    div()
                        .id("choose")
                        .flex_none()
                        .w(px(46.))
                        .h_full()
                        .flex()
                        .items_center()
                        .pl(px(21.))
                        .child(
                            Checkbox::new("checkbox")
                                .checked(chosen)
                                .tab_stop(false)
                                .accessibility_label(format!("Select {name} #{}", item.number)),
                        )
                        // The whole cell takes the click, so that a near miss
                        // does not open the issue.
                        .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            this.choose(check.clone(), event.modifiers().shift, cx);
                        })),
                )
            })
            .child(
                div()
                    .flex_none()
                    .when(wide, |cell| {
                        cell.w(relative(if issues { 0.14 } else { 0.17 }))
                    })
                    .when(!wide, |cell| cell.w(px(140.)))
                    .pl(px(if issues { 8. } else { 23. }))
                    .pr(px(8.))
                    .flex()
                    .gap(px(5.))
                    .text_color(TEXT_MUTED)
                    .whitespace_nowrap()
                    .child(div().min_w_0().truncate().child(name))
                    .child(div().flex_none().child(format!("#{}", item.number))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(state_icon("state", &look))
                    .child(div().min_w_0().truncate().child(item.title.clone()))
                    .when(item.draft, |cell| {
                        cell.child(
                            div()
                                .flex_none()
                                .text_color(TEXT_MUTED)
                                .font_weight(FontWeight::NORMAL)
                                .child("Draft"),
                        )
                    }),
            )
            .when(wide, |row| {
                row.child(
                    div()
                        .flex_none()
                        .w(relative(0.18))
                        .px(px(8.))
                        .flex()
                        .justify_end()
                        .gap(px(5.))
                        .overflow_hidden()
                        .children(item.labels.iter().take(3).map(pill)),
                )
            })
            .child(self.who_cell(item, task, wide, cx))
            .child(
                div()
                    .flex_none()
                    .w(px(if wide { 76. } else { 58. }))
                    .pr(px(if wide { 23. } else { 12. }))
                    .text_right()
                    .text_color(TEXT_MUTED)
                    .child(ago(item.updated_at)),
            )
            .into_any_element()
    }

    /// Who has it. An agent's name leads to its thread.
    fn who_cell(
        &self,
        item: &GithubItem,
        task: Option<&Task>,
        wide: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let who = Who::has(item, task, self.from.viewer.as_deref());
        let cell = div()
            .flex_none()
            .when(wide, |cell| cell.w(relative(0.13)))
            .px(px(8.))
            .flex()
            .items_center()
            .gap(px(8.))
            .text_color(TEXT_SUB)
            .whitespace_nowrap();
        let Some(who) = who else {
            let none = div()
                .size(px(20.))
                .flex_none()
                .rounded_full()
                .border_1()
                .border_dashed();
            return cell
                .child(none.border_color(LINE_STRONG))
                .into_any_element();
        };
        let cell = cell.child(who.avatar(20.)).when(wide, |cell| {
            cell.child(div().min_w_0().truncate().child(who.name.clone()))
        });
        let Some(task) = task.filter(|task| item.kind == ItemKind::PullRequest || at_work(task))
        else {
            return cell.into_any_element();
        };
        let to = Route::Thread(task.id.clone());
        let hint = format!(
            "{}: {}. Open thread",
            who.name,
            task_look(&self.from, task).label
        );
        cell.id("agent")
            .role(Role::Link)
            .aria_label(hint.clone())
            .h_full()
            .hover(|style| style.text_color(ACCENT))
            .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.stop_propagation();
                State::go(to.clone(), cx);
            }))
            .into_any_element()
    }

    fn table(&self, wide: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = uniform_list(
            "rows",
            self.rows.entries.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                let now = this.from.clone();
                range
                    .filter_map(|at| {
                        Some(match this.rows.entries.get(at)? {
                            ListRow::Group { name, count, open } => {
                                this.group_row(name, *count, *open, cx)
                            }
                            ListRow::Item { item, task } => {
                                let task = task.and_then(|task| now.tasks.get(task));
                                this.item_row(at, now.items.get(*item)?, task, wide, cx)
                            }
                        })
                    })
                    .collect()
            }),
        );
        div()
            .id("table")
            .role(Role::Grid)
            .aria_label(if self.wish.kind == ItemKind::Issue {
                "Issues"
            } else {
                "Pull requests"
            })
            .track_focus(&self.focus)
            .tab_index(0)
            .on_key_down(cx.listener(Self::on_key))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| this.choose_all(cx)))
            .flex_1()
            .min_h_0()
            .px(px(8.))
            .relative()
            .child(rows.size_full().pb(px(14.)).track_scroll(&self.scroll))
            .vertical_scrollbar(&self.scroll)
    }

    /// Why there is nothing to list.
    fn nothing(&self, cx: &mut Context<Self>) -> Div {
        let what = if self.wish.kind == ItemKind::Issue {
            "issues"
        } else {
            "pull requests"
        };
        let any = self
            .from
            .items
            .iter()
            .any(|item| item.kind == self.wish.kind);
        let page = div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .pb(px(64.))
            .gap(px(14.));
        let words =
            |heading: &str, detail: String| empty(heading.to_string(), detail).flex_none().p_0();
        if self.from.channels.is_empty() {
            return page
                .child(words(
                    "No repositories yet",
                    format!("Add a channel to see its {what} here."),
                ))
                .child(
                    primary("add-channel", "Add channel")
                        .on_click(|_, _, cx| State::show(Some(Overlay::AddChannel), cx)),
                );
        }
        if self
            .from
            .channels
            .iter()
            .all(|channel| channel.repo_slug.is_none())
        {
            let detail = format!(
                "None of your channels has a GitHub remote, so there are no {what} to show."
            );
            return page.child(words("Not on GitHub", detail));
        }
        if !any {
            let synced = self.from.sync.values().any(|sync| sync.synced_at.is_some());
            let detail = if synced {
                "GitHub has none that are open."
            } else {
                "They appear after the first sync with GitHub."
            };
            return page.child(words(&format!("No {what}"), detail.into()));
        }
        if self.wish.tab == Tab::Mine && self.from.viewer.is_none() {
            return page.child(words(
                "Not signed in to GitHub",
                format!("Sign in to see the {what} assigned to you."),
            ));
        }
        page.child(
            div()
                .text_color(TEXT_SUB)
                .child("Nothing matches these filters."),
        )
        .child(
            secondary("clear-filters", "Clear filters").on_click(cx.listener(
                |this, _, window, cx| {
                    this.search
                        .update(cx, |search, cx| search.set_value("", window, cx));
                    let kept = Wish {
                        sort: this.wish.sort,
                        group: this.wish.group,
                        ..Wish::new(this.wish.kind)
                    };
                    this.wish = Wish {
                        backwards: this.wish.backwards,
                        ..kept
                    };
                    this.wished(cx);
                },
            )),
        )
    }
}

impl Render for ItemList {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh(cx);
        let wide = room(window, cx) - self.beside >= WIDE;
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(self.toolbar(cx))
            .children(self.closed_bar(cx))
            .map(|list| match self.rows.entries.is_empty() {
                true => list.child(
                    // Keeps the keys working.
                    self.nothing(cx)
                        .track_focus(&self.focus)
                        .on_key_down(cx.listener(Self::on_key)),
                ),
                false => list.child(self.table(wide, cx)),
            })
    }
}

fn offers(now: &Snapshot, wish: &Wish) -> Offers {
    let mut labels: HashMap<&str, &Label> = HashMap::new();
    let mut repos: HashSet<&str> = now
        .channels
        .iter()
        .filter_map(|c| c.repo_slug.as_deref())
        .collect();
    let mut people: HashSet<&str> = HashSet::new();
    for item in now.items.iter().filter(|item| item.kind == wish.kind) {
        repos.insert(&item.repo);
        labels.extend(item.labels.iter().map(|label| (label.name.as_str(), label)));
        match item.kind {
            ItemKind::Issue => people.extend(item.assignees.iter().map(String::as_str)),
            ItemKind::PullRequest => drop(people.insert(&item.author)),
        }
    }
    let sorted = |set: HashSet<&str>| {
        let mut all: Vec<String> = set.into_iter().map(str::to_string).collect();
        all.sort();
        all
    };
    let mut labels: Vec<Label> = labels.into_values().cloned().collect();
    labels.sort_by(|a, b| a.name.cmp(&b.name));
    Offers {
        labels,
        repos: sorted(repos),
        people: sorted(people),
    }
}

/// Three lines, each shorter than the one above.
fn filter_mark() -> AnyElement {
    let line = |width: f32| div().w(px(width)).h(px(1.5)).rounded_full().bg(TEXT);
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(2.))
        .children([12.5, 8.5, 4.5].map(line))
        .into_any_element()
}

fn menu_heading(text: &'static str) -> Div {
    div()
        .px(px(9.))
        .pt(px(8.))
        .pb(px(4.))
        .text_size(px(12.))
        .text_color(TEXT_MUTED)
        .child(text)
}

fn divider() -> Div {
    div()
        .flex_none()
        .h(px(1.))
        .mx(px(3.))
        .my(px(6.))
        .bg(LINE_CARD)
}

fn option(id: String, label: String, dot: Option<Color>, on: bool) -> Stateful<Div> {
    row(SharedString::from(id), false)
        .role(Role::MenuItemCheckBox)
        .aria_label(label.clone())
        .aria_toggled(on.into())
        .flex_none()
        .gap(px(9.))
        .h(px(32.))
        .px(px(9.))
        .rounded(px(6.))
        .children(dot.map(|dot| div().size(px(8.)).flex_none().rounded_full().bg(dot)))
        .child(div().flex_1().min_w_0().truncate().child(label))
        .when(on, |option| option.child(icon(Glyph::Check, 14., ACCENT)))
}

// ---- The bar above, and what went wrong with GitHub ----

/// The top of a list screen: its name, how fresh it is, and `more`.
pub fn list_header(name: &'static str, more: impl IntoIterator<Item = Button>, cx: &App) -> Div {
    let now = &State::get(cx).now;
    let synced = now.sync.values().filter_map(|sync| sync.synced_at).max();
    let text = match synced {
        Some(at) => format!("Synced {} ago", ago(at)),
        None => "Not synced yet".into(),
    };
    header(cx)
        .child(title(name).flex_1().min_w_0())
        .child(
            div()
                .flex_none()
                .text_size(px(12.))
                .text_color(TEXT_MUTED)
                .child(text),
        )
        .child(
            icon_button("sync", Glyph::Refresh, "Sync with GitHub now ⌘R")
                .on_click(|_, _, cx| State::get(cx).engine.sync_now()),
        )
        .children(more)
}

pub fn sync_strip(cx: &App) -> Option<Div> {
    let now = &State::get(cx).now;
    let again = || {
        secondary("sync-again", "Try again").on_click(|_, _, cx| State::get(cx).engine.sync_now())
    };
    if signed_out(now) {
        return Some(strip(ORANGE, SIGN_IN, [again()]));
    }
    let failed: Vec<(&String, &String)> = now
        .sync
        .iter()
        .filter_map(|(repo, sync)| Some((repo, sync.error.as_ref()?)))
        .collect();
    let (repo, error) = failed.first()?;
    let place = if failed.len() == 1 {
        repo.to_string()
    } else {
        count(failed.len(), "repository").replace("repositorys", "repositories")
    };
    Some(strip(
        ORANGE,
        format!("Could not sync {place}: {error}. This is the last saved copy."),
        [again()],
    ))
}
