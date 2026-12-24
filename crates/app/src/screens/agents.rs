//! Every agent at once: the main agents, and the tasks each has under way.

mod card;
mod layout;

use crate::state::*;
use crate::ui::glyph::*;
use crate::ui::parts::*;
use crate::ui::theme::*;
use card::{Lead, Tab};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use layout::{Edge, Place, Places, View};
use saihai_core::model::{Task, *};
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

const SETTING: &str = "agents_layout";
const DOTS: f32 = 24.;
/// Smaller movements are a shaky press, not a drag.
const SLACK: f32 = 4.;

struct Drag {
    /// A card's id, or `None` for the canvas itself.
    card: Option<String>,
    from: Point<Pixels>,
    /// Where the card or the canvas was.
    start: Place,
}

pub struct Agents {
    tab: Tab,
    view: View,
    moved: Places,
    drag: Option<Drag>,
    /// The last press moved something, so letting go must not open it.
    dragged: bool,
    /// Where the canvas is in the window, known once it was drawn.
    canvas: Rc<Cell<Bounds<Pixels>>>,
    focus: FocusHandle,
    _tick: gpui_kit::Task<()>,
}

/// A line to draw, and how.
struct Line {
    edge: Edge,
    waiting: bool,
    faint: bool,
}

impl Agents {
    pub fn new(_: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&State::entity(cx), |_, _, cx| cx.notify())
            .detach();
        Self {
            tab: Tab::All,
            view: View::default(),
            moved: layout::load(State::get(cx).engine.setting(SETTING).as_deref()),
            drag: None,
            dragged: false,
            canvas: Rc::default(),
            focus: cx.focus_handle(),
            // Keeps "12m" true.
            _tick: cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(20))
                        .await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            }),
        }
    }

    fn save(&self, cx: &mut Context<Self>) {
        let state = State::get(cx);
        let now = &state.now;
        let saved = layout::save(&self.moved, |id| {
            now.channel(id).is_some() || now.task(id).is_some()
        });
        let engine = state.engine.clone();
        cx.background_spawn(async move { engine.set_setting(SETTING, &saved) })
            .detach();
    }

    fn reset(&mut self, cx: &mut Context<Self>) {
        self.view = View::default();
        self.moved.clear();
        self.save(cx);
        cx.notify();
    }

    // ---- Moving around ----

    fn grab(
        &mut self,
        card: Option<String>,
        start: Place,
        at: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.drag = Some(Drag {
            card,
            from: at,
            start,
        });
        self.dragged = false;
        cx.notify();
    }

    fn pull(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(drag) = &self.drag else { return };
        let by = [f32::from(at.x - drag.from.x), f32::from(at.y - drag.from.y)];
        if !self.dragged && by[0].abs().max(by[1].abs()) < SLACK {
            return;
        }
        self.dragged = true;
        match &drag.card {
            Some(id) => {
                let place = [
                    drag.start[0] + by[0] / self.view.zoom,
                    drag.start[1] + by[1] / self.view.zoom,
                ];
                self.moved.insert(id.clone(), place);
            }
            None => self.view.pan = [drag.start[0] + by[0], drag.start[1] + by[1]],
        }
        cx.notify();
    }

    fn let_go(&mut self, cx: &mut Context<Self>) {
        if let Some(drag) = self.drag.take() {
            if drag.card.is_some() && self.dragged {
                self.save(cx);
            }
            cx.notify();
        }
    }

    fn zoom_at(&mut self, zoom: f32, at: Point<Pixels>, cx: &mut Context<Self>) {
        let at = at - self.canvas.get().origin;
        self.view.zoom_to(zoom, [at.x.into(), at.y.into()]);
        cx.notify();
    }

    fn zoom_step(&mut self, by: f32, cx: &mut Context<Self>) {
        self.zoom_at(self.view.step(by), self.canvas.get().center(), cx);
    }

    fn scroll(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(window.line_height());
        if event.modifiers.platform {
            let zoom = self.view.zoom * (f32::from(delta.y) * 0.005).exp();
            return self.zoom_at(zoom, event.position, cx);
        }
        self.view.shift([delta.x.into(), delta.y.into()]);
        cx.notify();
    }

    fn key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        if event.keystroke.modifiers.modified() {
            return;
        }
        match event.keystroke.key.as_str() {
            "left" => self.view.shift([60., 0.]),
            "right" => self.view.shift([-60., 0.]),
            "up" => self.view.shift([0., 60.]),
            "down" => self.view.shift([0., -60.]),
            "+" | "=" => self.zoom_step(0.1, cx),
            "-" => self.zoom_step(-0.1, cx),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn z(&self, units: f32) -> Pixels {
        px(units * self.view.zoom)
    }

    // ---- Cards ----

    /// The frame both kinds of card share: placed, dragged and pressed.
    fn frame(
        &self,
        id: &str,
        place: Place,
        size: [f32; 2],
        opens: Route,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let card = id.to_string();
        let held = self
            .drag
            .as_ref()
            .is_some_and(|drag| drag.card.as_deref() == Some(id));
        div()
            .id(SharedString::from(format!("card-{id}")))
            .role(Role::Group)
            .tab_index(0)
            .absolute()
            .left(px(self.view.pan[0] + place[0] * self.view.zoom))
            .top(px(self.view.pan[1] + place[1] * self.view.zoom))
            .w(self.z(size[0]))
            .h(self.z(size[1]))
            .px(self.z(16.))
            .flex()
            .flex_col()
            .border_1()
            .rounded(self.z(12.))
            .text_size(self.z(12.))
            .overflow_hidden()
            .occlude()
            .cursor(if held {
                CursorStyle::ClosedHand
            } else {
                CursorStyle::OpenHand
            })
            .focus_visible(|style| style.border_color(ACCENT))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.grab(Some(card.clone()), place, event.position, cx);
                }),
            )
            // An occluding card would otherwise keep these from the canvas.
            .on_scroll(cx.listener(Self::scroll))
            .on_pinch(cx.listener(Self::pinch))
            .on_click(cx.listener(move |this, _, _, cx| {
                if !std::mem::take(&mut this.dragged) {
                    State::go(opens.clone(), cx);
                }
            }))
    }

    fn pinch(&mut self, event: &PinchEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.zoom_at(self.view.zoom * (1. + event.delta), event.position, cx);
    }

    fn lead(&self, label: &'static str, name: &str, to: Lead) -> Stateful<Div> {
        div()
            .id("lead")
            .role(Role::Button)
            .aria_label(format!("{label}: {name}"))
            .tab_index(0)
            .flex_none()
            .rounded(self.z(6.))
            .border_1()
            .border_color(transparent_black())
            .cursor_pointer()
            .focus_visible(|style| style.border_color(ACCENT))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                match &to {
                    Lead::To(route) => State::go(route.clone(), cx),
                    Lead::Item(id) => State::go_to_item(id.clone(), cx),
                }
            })
            .child(label)
    }

    fn main(
        &self,
        now: &Snapshot,
        channel: &Channel,
        place: Place,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let route = Route::Channel(channel.id.clone());
        let live = now
            .main_session(&channel.id)
            .and_then(|session| now.live.get(&session.id));
        let doing = live
            .filter(|live| live.busy)
            .map(|live| match live.activity.lines().next() {
                Some(activity) if !activity.is_empty() => activity.to_string(),
                _ => "Working".into(),
            });
        let running = now
            .tasks
            .iter()
            .filter(|task| task.channel_id == channel.id && task.status == TaskStatus::Running)
            .count();
        let (label, to) = match card::waiting_plan(now, &channel.id) {
            Some(item) => ("Review plan", Lead::Item(item.id.clone())),
            None => ("Open", Lead::To(route.clone())),
        };
        self.frame(&channel.id, place, layout::MAIN, route, cx)
            .aria_label(format!("Main agent of {}", channel.name))
            .py(self.z(13.))
            .justify_between()
            .bg(HOVER)
            .border_color(LINE_STRONG)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(self.z(10.))
                    .child(icon(Glyph::Channel, 16. * self.view.zoom, TEXT))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(self.z(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(channel.name.clone()),
                    )
                    .child(
                        self.lead(label, &channel.name, to)
                            .px(self.z(9.))
                            .py(self.z(2.))
                            .text_size(self.z(13.))
                            .text_color(ACCENT)
                            .hover(|style| style.bg(SELECTED)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap(self.z(10.))
                    .text_color(TEXT_SUB)
                    .items_center()
                    .child(agent_logo(channel.main_agent, 14.).size(self.z(14.)))
                    .child(match doing {
                        Some(doing) => div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(ACCENT)
                            .child(format!("{}, {doing}", channel.main_agent.label())),
                        None => div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(format!("Main agent, {}", channel.main_agent.label())),
                    })
                    .child(
                        div()
                            .flex_none()
                            .child(format!("{running} of {} running", channel.max_agents)),
                    ),
            )
    }

    fn task(
        &self,
        now: &Snapshot,
        task: &Task,
        place: Place,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let look = task_look(now, task);
        let waiting = task.status == TaskStatus::Waiting;
        let (label, to, wanted) = card::button(now, task);
        let issue = now
            .source_issue(&task.id)
            .map(|number| format!("#{number}"));
        let sized = task.additions + task.deletions > 0;
        self.frame(
            &task.id,
            place,
            layout::TASK,
            Route::Thread(task.id.clone()),
            cx,
        )
        .aria_label(card::spoken(now, task))
        .pt(self.z(13.))
        .pb(self.z(11.))
        .gap(self.z(9.))
        .bg(CARD)
        .border_color(if waiting {
            ORANGE.alpha(0.35)
        } else {
            LINE_CARD.into()
        })
        .when(!self.tab.holds(task), |card| card.opacity(0.28))
        .child(
            div()
                .flex()
                .items_center()
                .gap(self.z(8.))
                .child(icon(look.glyph, 14. * self.view.zoom, look.color))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(look.color)
                        .child(look.label),
                )
                .child(
                    div()
                        .flex_none()
                        .text_color(TEXT_MUTED)
                        .child(card::elapsed(task)),
                ),
        )
        .child(
            div()
                .text_size(self.z(14.))
                .line_height(relative(1.4))
                .font_weight(FontWeight::MEDIUM)
                .truncate()
                .child(task.title.clone()),
        )
        .child(
            div()
                .font_family(MONO)
                .text_color(TEXT_SUB)
                .truncate()
                .child(card::activity(now, task)),
        )
        .child(
            div()
                .mt_auto()
                .flex()
                .items_center()
                .gap(self.z(10.))
                .text_color(TEXT_MUTED)
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(self.z(6.))
                        .child(agent_logo(task.agent, 14.).size(self.z(14.)))
                        .child(task.agent.label()),
                )
                .children(issue.map(|issue| div().flex_none().child(issue)))
                .child(div().flex_1().when(sized, |size| {
                    size.child(change_size(task.additions, task.deletions).gap(self.z(6.)))
                }))
                .child(
                    self.lead(label, &task.title, to)
                        .h(self.z(26.))
                        .px(self.z(11.))
                        .flex()
                        .items_center()
                        .font_weight(FontWeight::SEMIBOLD)
                        .map(|button| match wanted {
                            true => button
                                .bg(ACCENT)
                                .text_color(ON_ACCENT)
                                .hover(|style| style.bg(ACCENT.alpha(0.88))),
                            false => button
                                .bg(SELECTED)
                                .text_color(TEXT)
                                .hover(|style| style.bg(LINE_CARD)),
                        }),
                ),
        )
    }

    // ---- The frame ----

    /// Dots, lines, and the pointer while something is held: it may leave
    /// the card, or the canvas, on the way.
    fn ground(&self, lines: Vec<Line>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (view, place, this) = (self.view, self.canvas.clone(), cx.entity());
        let holding = self.drag.is_some();
        canvas(
            move |bounds, _, _| place.set(bounds),
            move |bounds, _, window, _| {
                paint_dots(bounds, view, window);
                for line in &lines {
                    paint_line(bounds, view, line, window);
                }
                if !holding {
                    return;
                }
                let held = this.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        held.update(cx, |this, cx| match event.pressed_button {
                            Some(MouseButton::Left) => this.pull(event.position, cx),
                            // Let go where the window could not see it.
                            _ => this.let_go(cx),
                        });
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                        this.update(cx, |this, cx| this.let_go(cx));
                    }
                });
            },
        )
        .absolute()
        .size_full()
    }

    fn tabs(&self, counts: [usize; 3], cx: &mut Context<Self>) -> Div {
        let all = [
            ("all", Tab::All, "All"),
            ("running", Tab::Running, "Running"),
            ("waiting", Tab::Waiting, "Waiting"),
        ];
        div()
            .absolute()
            .left(px(16.))
            .top(px(14.))
            .flex()
            .gap(px(6.))
            .children(
                all.into_iter()
                    .zip(counts)
                    .map(|((id, tab, label), count)| {
                        let on = self.tab == tab;
                        div()
                            .id(id)
                            .role(Role::Tab)
                            .aria_label(format!("{label} {count}"))
                            .aria_selected(on)
                            .tab_index(0)
                            .occlude()
                            .h(px(30.))
                            .px(px(13.))
                            .flex()
                            .items_center()
                            .rounded(px(15.))
                            .border_1()
                            .border_color(if on { LINE_STRONG } else { LINE_CARD })
                            .bg(if on { SELECTED } else { PANEL })
                            .text_color(if on { TEXT } else { TEXT_SUB })
                            .font_weight(FontWeight::MEDIUM)
                            .cursor_pointer()
                            .when(!on, |tab| tab.hover(|style| style.bg(HOVER)))
                            .focus_visible(|style| style.border_color(ACCENT))
                            .child(format!("{label} {count}"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.tab = tab;
                                cx.notify();
                            }))
                    }),
            )
    }

    fn controls(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let zoom = |id: &'static str, sign: &'static str, name: &'static str| {
            ghost(id, "")
                .child(div().text_size(px(16.)).child(sign))
                .accessibility_label(name)
                .tooltip(name)
                .w(px(32.))
                .px_0()
        };
        div()
            .id("zoom")
            .occlude()
            .absolute()
            .right(px(16.))
            .bottom(px(16.))
            .flex()
            .items_center()
            .p(px(3.))
            .rounded(px(9.))
            .border_1()
            .border_color(LINE_CARD)
            .bg(RAISED)
            .child(
                zoom("zoom-out", "−", "Zoom out")
                    .on_click(cx.listener(|this, _, _, cx| this.zoom_step(-0.1, cx))),
            )
            .child(
                div()
                    .w(px(46.))
                    .text_center()
                    .text_color(TEXT_SUB)
                    .child(format!("{}%", (self.view.zoom * 100.).round())),
            )
            .child(
                zoom("zoom-in", "+", "Zoom in")
                    .on_click(cx.listener(|this, _, _, cx| this.zoom_step(0.1, cx))),
            )
            .child(
                ghost("reset", "Reset layout")
                    .on_click(cx.listener(|this, _, _, cx| this.reset(cx))),
            )
    }

    fn cards(&self, now: &Snapshot, cx: &mut Context<Self>) -> Stateful<Div> {
        let at = saihai_core::model::now();
        let channels: Vec<(&Channel, Vec<&Task>)> = now
            .channels
            .iter()
            .map(|channel| (channel, card::tasks(now, &channel.id, self.tab, at)))
            .collect();
        let ids: Vec<(&str, Vec<&str>)> = channels
            .iter()
            .map(|(channel, tasks)| {
                (
                    channel.id.as_str(),
                    tasks.iter().map(|task| task.id.as_str()).collect(),
                )
            })
            .collect();
        let places: HashMap<&str, Place> = layout::arrange(&ids, &self.moved);
        let (mut lines, mut cards) = (Vec::new(), Vec::new());
        for (channel, tasks) in &channels {
            let main = places[channel.id.as_str()];
            cards.push(self.main(now, channel, main, cx));
            for task in tasks {
                let place = places[task.id.as_str()];
                lines.push(Line {
                    edge: layout::edge(main, place),
                    waiting: task.status == TaskStatus::Waiting,
                    faint: !self.tab.holds(task),
                });
                cards.push(self.task(now, task, place, cx));
            }
        }
        // Where lines share a stretch, the brighter and the solid one shows.
        lines.sort_by_key(|line| (!line.faint, !line.waiting));
        // What is held goes above the rest.
        if let Some(Drag { card: Some(id), .. }) = &self.drag {
            let order: Vec<&str> = ids
                .iter()
                .flat_map(|(channel, tasks)| std::iter::once(*channel).chain(tasks.iter().copied()))
                .collect();
            if let Some(index) = order.iter().position(|card| card == id) {
                let held = cards.remove(index);
                cards.push(held);
            }
        }
        let count = |status| {
            now.tasks
                .iter()
                .filter(|task| task.status == status)
                .count()
        };
        let shown = channels
            .iter()
            .map(|(channel, tasks)| match self.tab {
                Tab::All => tasks.len(),
                _ => card::tasks(now, &channel.id, Tab::All, at).len(),
            })
            .sum();
        let pan = self.view.pan;
        div()
            .id("canvas")
            .role(Role::Canvas)
            .aria_label("Agents and their tasks. Arrow keys move the canvas, plus and minus zoom.")
            .track_focus(&self.focus)
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .bg(CODE)
            .cursor(if self.drag.is_some() {
                CursorStyle::ClosedHand
            } else {
                CursorStyle::OpenHand
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    this.grab(None, pan, event.position, cx)
                }),
            )
            .on_scroll(cx.listener(Self::scroll))
            .on_pinch(cx.listener(Self::pinch))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| this.key(event, cx)))
            .child(self.ground(lines, cx))
            .children(cards)
            .child(self.tabs(
                [
                    shown,
                    count(TaskStatus::Running),
                    count(TaskStatus::Waiting),
                ],
                cx,
            ))
            .child(self.controls(cx))
    }
}

fn paint_dots(bounds: Bounds<Pixels>, view: View, window: &mut Window) {
    let gap = DOTS * view.zoom;
    let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let first = [view.pan[0].rem_euclid(gap), view.pan[1].rem_euclid(gap)];
    let mut y = first[1];
    while y < height {
        let mut x = first[0];
        while x < width {
            let dot = Bounds::new(bounds.origin + point(px(x), px(y)), size(px(1.5), px(1.5)));
            window.paint_quad(fill(dot, LINE.alpha(1.)));
            x += gap;
        }
        y += gap;
    }
}

fn paint_line(bounds: Bounds<Pixels>, view: View, line: &Line, window: &mut Window) {
    let at = |x: f32, y: f32| {
        bounds.origin
            + point(
                px(view.pan[0] + x * view.zoom),
                px(view.pan[1] + y * view.zoom),
            )
    };
    let mut path = PathBuilder::stroke(px(1.5 * view.zoom));
    if line.waiting {
        path = path.dash_array(&[px(4. * view.zoom), px(4. * view.zoom)]);
    }
    match line.edge {
        Edge::Corner {
            from: [x, y],
            to: [end, turn],
        } => {
            path.move_to(at(x, y));
            path.line_to(at(x, turn - layout::BEND));
            path.curve_to(at(x + layout::BEND, turn), at(x, turn));
            path.line_to(at(end, turn));
        }
        Edge::Straight { from, to } => {
            path.move_to(at(from[0], from[1]));
            path.line_to(at(to[0], to[1]));
        }
    }
    let color = if line.waiting { ORANGE } else { ACCENT };
    if let Ok(path) = path.build() {
        // Opaque, or shared stretches would add up.
        let color = CODE
            .alpha(1.)
            .blend(color.alpha(if line.faint { 0.13 } else { 0.45 }));
        window.paint_path(path, color);
    }
}

impl Render for Agents {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = State::get(cx).now.clone();
        let count = |status| {
            now.tasks
                .iter()
                .filter(|task| task.status == status)
                .count()
        };
        let summary = format!(
            "{} running, {} waiting for you",
            count(TaskStatus::Running),
            count(TaskStatus::Waiting)
        );
        let none = now.channels.is_empty();
        panel()
            .flex_col()
            .child(
                header(cx)
                    .pr(px(14.))
                    .gap(px(10.))
                    .child(title("Agents"))
                    .child(div().flex_1().min_w_0().truncate().text_color(TEXT_MUTED).when(!none, |line| line.child(summary)))
                    .when(!none, |bar| {
                        bar.child(
                            ghost("new-instruction", "New instruction")
                                .icon(Glyph::Plus.kit())
                                .h(px(32.))
                                .text_color(TEXT_SUB)
                                .on_click(|_, window, cx| window.dispatch_action(Box::new(NewInstruction), cx)),
                        )
                    }),
            )
            .map(|panel| match none {
                false => panel.child(self.cards(&now, cx)),
                true => panel.child(
                    empty("No agents yet", "Add a channel for a repository. Its main agent and the tasks it starts show up here.")
                        .child(
                            primary("add-first", "Add channel")
                                .mt(px(10.))
                                .on_click(|_, _, cx| State::show(Some(Overlay::AddChannel), cx)),
                        ),
                ),
            })
    }
}
