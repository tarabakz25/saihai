//! One task's agent: what it was asked, what it did, and what it needs.

mod aside;
mod ask;
mod editor;
mod steps;

use crate::state::*;
use crate::ui::glyph::*;
use crate::ui::log::{Log, Source};
use crate::ui::mention::{Mentions, draw_piece};
use crate::ui::parts::*;
use crate::ui::picture::{Pictures, sent, to_send};
use crate::ui::prose::Prose;
use crate::ui::side::Side;
use crate::ui::slash::SlashMenu;
use crate::ui::theme::*;
use crate::ui::usage::UsageMenu;
use crate::ui::writing::show_markdown;
use aside::{Aside, framed_diff, task_link};
use ask::AskCard;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use saihai_core::model::{Task, *};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use steps::{Body, Row, Step};

/// The column messages are read in.
const COLUMN: f32 = 760.;
/// Below this width the details take the log's place instead of a side.
const NARROW: f32 = 860.;

#[derive(Clone, Debug, PartialEq)]
enum Item {
    Row(Row),
    /// An open request, by its id.
    Ask(String),
    /// What is happening now, or why nothing is.
    Tail,
}

pub struct Thread {
    task_id: String,
    log: Entity<Log>,
    aside: Entity<Aside>,
    list: ListState,
    /// What the list was last told about.
    items: Vec<Item>,
    entries: Arc<Vec<Entry>>,
    live: Live,
    asks: Vec<Entity<AskCard>>,
    /// Steps the person opened or closed, by the first entry's number.
    opened: HashMap<i64, bool>,
    input: Entity<TextareaState>,
    slash: Entity<SlashMenu>,
    pictures: Entity<Pictures>,
    usage: Entity<UsageMenu>,
    /// The buttons whose work is under way.
    busy: HashSet<&'static str>,
    discarding: bool,
    /// In a narrow window: the details are shown instead of the log.
    details: bool,
    _typing: Subscription,
    _tick: gpui_kit::Task<()>,
}

impl Thread {
    pub fn new(task_id: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&State::entity(cx), |_, _, cx| cx.notify())
            .detach();
        let log = cx.new(|_| Log::new(Source::Task(task_id.clone())));
        cx.observe(&log, |_, _, cx| cx.notify()).detach();
        let aside = cx.new(|cx| Aside::new(task_id.clone(), &log, cx));
        cx.observe(&aside, |_, _, cx| cx.notify()).detach();
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 8)
                .submit_on_enter(true)
                .placeholder("Message this agent directly. The main agent sees it too.")
        });
        show_markdown(&input, cx);
        let _typing = cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
            InputEvent::PressEnter { shift: false, .. } => this.send(window, cx),
            InputEvent::Change | InputEvent::Focus | InputEvent::Blur => cx.notify(),
            _ => {}
        });
        let slash = {
            let id = task_id.clone();
            let agent = move |now: &Snapshot| {
                let task = now.task(&id)?;
                Some((task.channel_id.clone(), task.agent))
            };
            cx.new(|cx| SlashMenu::new(&input, vec![], agent, window, cx))
        };
        cx.observe(&slash, |_, _, cx| cx.notify()).detach();
        // The agent works in a copy of the repository, so files are named in full.
        let pictures = cx.new(|cx| Pictures::new(&input, Default::default(), cx));
        cx.observe(&pictures, |_, _, cx| cx.notify()).detach();
        let usage = {
            let id = task_id.clone();
            let whose = move |now: &Snapshot| {
                let task = now.task(&id)?;
                let own = |s: &&Session| Some(&s.id) == task.session_id.as_ref();
                Some((task.agent, now.sessions.iter().find(own).cloned()))
            };
            cx.new(|cx| UsageMenu::new(&input, whose, cx))
        };
        let list = ListState::new(0, ListAlignment::Top, px(600.));
        list.set_follow_mode(FollowMode::Tail);
        Self {
            task_id,
            log,
            aside,
            list,
            items: vec![],
            entries: Arc::default(),
            live: Live::default(),
            asks: vec![],
            opened: HashMap::new(),
            input,
            slash,
            pictures,
            usage,
            busy: HashSet::new(),
            discarding: false,
            details: false,
            _typing,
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

    // ---- Doing things ----

    /// Runs a button's work, keeping that button from being pressed twice.
    fn act(
        &mut self,
        button: &'static str,
        work: impl Future<Output = anyhow::Result<()>> + Send + 'static,
        done: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.busy.insert(button) {
            return;
        }
        cx.notify();
        let this = cx.weak_entity();
        State::attempt(window, cx, work, move |result, window, cx| {
            let _ = this.update(cx, |this, cx| {
                this.busy.remove(button);
                if result.is_ok() {
                    done(this, window, cx);
                }
                cx.notify();
            });
            if let Err(error) = result {
                State::complain(&error, window, cx);
            }
        });
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value();
        if self.busy.contains("send") || text.trim().is_empty() {
            return;
        }
        let (engine, id, message) = (
            State::get(cx).engine.clone(),
            self.task_id.clone(),
            text.trim().to_string(),
        );
        let attached = self.pictures.read(cx).held(cx);
        let renderer = cx.svg_renderer();
        let work = async move {
            let images = to_send(&attached, renderer)?;
            engine.message_task(&id, &message, images).await
        };
        let sent = move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            this.list.set_follow_mode(FollowMode::Tail);
            // Whatever was typed meanwhile is the next message.
            if this.input.read(cx).value() == text {
                this.input
                    .update(cx, |input, cx| input.set_value("", window, cx));
                this.pictures.update(cx, |held, cx| held.clear(cx));
            }
        };
        self.act("send", work, sent, window, cx);
    }

    fn stop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (engine, id) = (State::get(cx).engine.clone(), self.task_id.clone());
        self.act(
            "stop",
            async move { engine.stop_task(&id).await },
            |_, _, _| {},
            window,
            cx,
        );
    }

    fn discard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (engine, id) = (State::get(cx).engine.clone(), self.task_id.clone());
        let work = async move { engine.discard_task(&id).await };
        self.act(
            "discard",
            work,
            |this, _, _| this.discarding = false,
            window,
            cx,
        );
    }

    fn open_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = State::get(cx);
        let Some(folder) = state
            .now
            .task(&self.task_id)
            .and_then(|task| task.worktree.clone())
        else {
            return;
        };
        let engine = state.engine.clone();
        let work = async move { editor::open(folder, engine.setting("editor")).await };
        self.act("editor", work, |_, _, _| {}, window, cx);
    }

    // ---- The list ----

    /// Tells the list what is new, so that it measures no more than that.
    fn follow(&mut self, now: &Snapshot, window: &mut Window, cx: &mut Context<Self>) {
        self.log.update(cx, |log, cx| log.refresh(cx));
        let log = self.log.read(cx);
        let (entries, live) = (log.entries.clone(), log.live(now));

        let ours = |item: &&Attention| item.task_id.as_ref() == Some(&self.task_id);
        let open: Vec<&Attention> = now.attention.iter().filter(ours).collect();
        self.asks
            .retain(|card| open.iter().any(|item| item.id == card.read(cx).item.id));
        for item in open {
            if !self
                .asks
                .iter()
                .any(|card| card.read(cx).item.id == item.id)
            {
                self.asks
                    .push(cx.new(|cx| AskCard::new(item.clone(), window, cx)));
            }
        }

        let mut items: Vec<Item> = if Arc::ptr_eq(&entries, &self.entries) {
            self.items
                .iter()
                .filter(|item| matches!(item, Item::Row(_)))
                .cloned()
                .collect()
        } else {
            steps::rows(&entries).into_iter().map(Item::Row).collect()
        };
        items.extend(
            self.asks
                .iter()
                .map(|card| Item::Ask(card.read(cx).item.id.clone())),
        );
        items.push(Item::Tail);

        let same = items.iter().zip(&self.items).take_while(|(new, old)| {
            let kept = |row: &Row| entries.get(row.range()) == self.entries.get(row.range());
            new == old && !matches!(new, Item::Row(row) if !kept(row))
        });
        let same = if Arc::ptr_eq(&entries, &self.entries) && items == self.items {
            items.len()
        } else {
            same.count()
        };
        let (before, after) = (self.items.len(), items.len());
        self.list
            .remeasure_items(same.min(before)..before.min(after));
        if before != after {
            self.list
                .splice(before.min(after)..before, after.saturating_sub(before));
            // A guess for rows not yet drawn. Without one they count as nothing,
            // and scrolling up from the end lands on the first row.
            let _ = self.list.clone().with_uniform_item_height(px(72.));
        }
        if live != self.live {
            self.list.remeasure_items(after - 1..after);
        }
        (self.items, self.entries, self.live) = (items, entries, live);
    }

    fn item(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(item) = self.items.get(index).cloned() else {
            return div().into_any_element();
        };
        let step_before = index > 0 && matches!(self.items[index - 1], Item::Row(Row::Step(_)));
        let content = match &item {
            Item::Row(Row::Entry(index)) => self.message(*index, window, cx),
            Item::Row(Row::Step(range)) => {
                let entries = self.entries.clone();
                entries
                    .get(range.clone())
                    .and_then(|entries| self.step(entries, cx))
            }
            Item::Ask(id) => {
                let card = self.asks.iter().find(|card| &card.read(cx).item.id == id);
                card.map(|card| card.clone().into_any_element())
            }
            Item::Tail => self.tail(cx),
        };
        let gap = match item {
            _ if index == 0 => 26.,
            Item::Row(Row::Step(_)) if step_before => 2.,
            _ => 20.,
        };
        let id = match &item {
            Item::Row(row) => {
                SharedString::from(format!("entry-{}", self.entries[row.range().start].seq))
            }
            Item::Ask(id) => format!("ask-{id}").into(),
            Item::Tail => "now".into(),
        };
        let last = index + 1 == self.items.len();
        div()
            .id(id)
            .w_full()
            .flex()
            .justify_center()
            .when_some(content, |line, content| {
                line.pt(px(gap))
                    .child(div().w_full().max_w(px(COLUMN)).px(px(24.)).child(content))
            })
            .when(last, |line| line.pb(px(18.)))
            .into_any_element()
    }

    fn message(&self, index: usize, _: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let entry = self.entries.get(index)?;
        Some(match &entry.event {
            Event::Brief { text } => {
                let from = if index == 0 {
                    "Request from main agent"
                } else {
                    "Message from main agent"
                };
                request(from, text.clone()).into_any_element()
            }
            Event::Agent { text } => prose("text", text.clone()).into_any_element(),
            Event::Human { text, refs, images } => div()
                .flex()
                .flex_col()
                .items_end()
                .gap(px(8.))
                .when(!images.is_empty(), |said| {
                    said.child(sent(entry.seq, images))
                })
                .when(
                    !Mentions::new(images).are_all(text) || !refs.is_empty(),
                    |said| {
                        said.child(
                            div()
                                .max_w(relative(0.78))
                                .flex()
                                .flex_col()
                                .gap(px(8.))
                                .px(px(15.))
                                .py(px(11.))
                                .rounded(px(12.))
                                .bg(SELECTED)
                                .when(!refs.is_empty(), |bubble| {
                                    let refs = refs.iter().map(|item| reference(item, cx));
                                    bubble
                                        .child(div().flex().flex_wrap().gap(px(6.)).children(refs))
                                })
                                // Two spaces, or Markdown runs the lines together.
                                .child(prose("text", text.replace('\n', "  \n")).mentions(images)),
                        )
                    },
                )
                .into_any_element(),
            Event::Notice { text } => notice(text).into_any_element(),
            Event::Error { text } => problem(text.clone()).into_any_element(),
            // These belong to a main agent's conversation.
            Event::Plan { .. } | Event::Report { .. } | Event::Tool(_) => return None,
        })
    }

    fn step(&self, entries: &[Entry], cx: &mut Context<Self>) -> Option<AnyElement> {
        let step = steps::step(entries)?;
        let (seq, at) = (entries.first()?.seq, entries.last()?.at);
        let openable = step.body != Body::Nothing;
        let open = openable
            && self
                .opened
                .get(&seq)
                .copied()
                .unwrap_or_else(|| step.starts_open());
        let arrow = if open {
            Glyph::ArrowDown
        } else {
            Glyph::ArrowRight
        };
        let line = row("step", false)
            .aria_label(step.label.clone())
            .gap(px(10.))
            .min_h(px(34.))
            .px(px(10.))
            .text_color(TEXT_SUB)
            .child(
                arrow
                    .draw(TEXT_SUB)
                    .when(!openable, |arrow| arrow.invisible()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .gap(px(12.))
                    .child(div().min_w_0().truncate().child(step.label.clone()))
                    .children(outcome(&step)),
            )
            .child(match step.state {
                ToolState::Running => spinner(ACCENT),
                _ => div()
                    .text_size(px(12.))
                    .text_color(TEXT_MUTED)
                    .child(ago(at))
                    .into_any_element(),
            })
            .when(!openable, |line| line.cursor_default().tab_stop(false))
            .when(openable, |line| {
                line.role(Role::Button)
                    .aria_expanded(open)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.opened.insert(seq, !open);
                        // Opening something is a wish to read it, not to be carried off.
                        this.list.pause_following_tail();
                        this.remeasure(seq);
                        cx.notify();
                    }))
            });
        let step = div().mx(px(-10.)).child(line).when(open, |shown| {
            shown.child(
                div()
                    .ml(px(30.))
                    .mr(px(10.))
                    .mt(px(4.))
                    .mb(px(10.))
                    .child(step_body(&step.body)),
            )
        });
        Some(step.into_any_element())
    }

    fn remeasure(&self, seq: i64) {
        let starts_here = |item: &Item| match item {
            Item::Row(row) => self
                .entries
                .get(row.range().start)
                .is_some_and(|entry| entry.seq == seq),
            _ => false,
        };
        if let Some(index) = self.items.iter().position(starts_here) {
            self.list.remeasure_items(index..index + 1);
        }
    }

    /// The end of the log: the words being written, or what holds things up.
    fn tail(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let now = State::get(cx).now.clone();
        let task = now.task(&self.task_id)?;
        let column = div().flex().flex_col().gap(px(20.));
        if task.session_id.is_none() && task.status == TaskStatus::Pending {
            let asked = request("Request from main agent", task.prompt.clone());
            return Some(
                column
                    .child(asked)
                    .child(waiting(&now, task))
                    .into_any_element(),
            );
        }
        if !self.log.read(cx).loaded {
            return Some(
                div()
                    .text_color(TEXT_MUTED)
                    .child("Reading the log…")
                    .into_any_element(),
            );
        }
        let never_started = self.entries.is_empty();
        let told = matches!(self.entries.last().map(|entry| &entry.event), Some(Event::Error { text }) if Some(text) == task.error.as_ref());
        let error = task
            .error
            .clone()
            .filter(|_| !told && task.status != TaskStatus::Running);
        let live = &self.live;
        if !never_started && live.partial.is_empty() && !live.busy && error.is_none() {
            return None;
        }
        let end = column
            .when(never_started, |end| {
                end.child(request("Request from main agent", task.prompt.clone()))
            })
            .when(!live.partial.is_empty(), |end| {
                end.child(prose("partial", live.partial.clone()))
            })
            .when(live.busy, |end| {
                let doing = if live.activity.is_empty() {
                    "Working"
                } else {
                    &live.activity
                };
                end.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .text_color(TEXT_SUB)
                        .child(spinner(ACCENT))
                        .child(div().flex_1().min_w_0().truncate().child(doing.to_string())),
                )
            })
            .when_some(error, |end, error| end.child(problem(error)));
        Some(end.into_any_element())
    }

    // ---- The frame ----

    fn button(&self, id: &'static str, button: Button) -> Button {
        while_busy(button, self.busy.contains(id))
    }

    fn bar(&self, now: &Snapshot, task: &Task, narrow: bool, cx: &mut Context<Self>) -> Div {
        let look = task_look(now, task);
        let channel = now
            .channel(&task.channel_id)
            .map(|channel| channel.name.clone())
            .unwrap_or_default();
        let to = Route::Channel(task.channel_id.clone());
        let kept = task.worktree.is_some();
        header(cx)
            .pr(px(12.))
            .gap(px(8.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .id("channel")
                            .role(Role::Link)
                            .aria_label(channel.clone())
                            .tab_index(0)
                            .flex_none()
                            .max_w(px(180.))
                            .truncate()
                            .text_color(TEXT_SUB)
                            .cursor_pointer()
                            .hover(|style| style.text_color(TEXT))
                            .focus_visible(|style| style.text_color(ACCENT))
                            .child(channel)
                            .on_click(move |_, _, cx| State::go(to.clone(), cx)),
                    )
                    .child(div().text_color(TEXT_DIM).child("/"))
                    .child(title(task.title.clone()).min_w_0())
                    .child(div().flex_none().text_color(look.color).child(look.label)),
            )
            .when(narrow, |bar| {
                bar.child(
                    tab("details", "Details", self.details)
                        .h(px(32.))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.details = !this.details;
                            cx.notify();
                        })),
                )
            })
            .when(kept, |bar| {
                bar.child(
                    self.button("editor", secondary("editor", "Open in editor"))
                        .on_click(cx.listener(|this, _, window, cx| this.open_editor(window, cx))),
                )
            })
            .when(task.is_active(), |bar| {
                bar.child(
                    self.button("stop", secondary("stop", "Stop"))
                        .on_click(cx.listener(|this, _, window, cx| this.stop(window, cx))),
                )
            })
            .when(!task.is_active() && kept, |bar| {
                bar.child(
                    secondary("ask-discard", "Discard")
                        .disabled(self.discarding)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.discarding = true;
                            cx.notify();
                        })),
                )
            })
            .when(!narrow, |bar| bar.child(details_button(cx)))
    }

    /// Asks once more, because the work cannot be brought back.
    fn confirmation(&self, task: &Task, cx: &mut Context<Self>) -> Div {
        let text = match task.pr_number {
            Some(number) => format!(
                "Delete this task's worktree and local branch? Work that was not pushed is lost. Pull request #{number} stays open."
            ),
            None => "Delete this task's worktree and branch? Its changes are lost.".into(),
        };
        div()
            .flex_none()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .pl(px(24.))
            .pr(px(12.))
            .py(px(8.))
            .bg(RAISED)
            .border_b_1()
            .border_color(LINE)
            .child(div().flex_1().min_w(px(240.)).child(text))
            .child(
                self.button(
                    "discard",
                    secondary("discard", "Discard the work").text_color(RED),
                )
                .on_click(cx.listener(|this, _, window, cx| this.discard(window, cx))),
            )
            .child(
                secondary("keep", "Keep it")
                    .disabled(self.busy.contains("discard"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.discarding = false;
                        cx.notify();
                    })),
            )
    }

    fn composer(&self, task: &Task, window: &Window, cx: &mut Context<Self>) -> Div {
        let pictures = !self.pictures.read(cx).held(cx).is_empty();
        let empty = self.input.read(cx).value().trim().is_empty();
        let focused = self.input.read(cx).focus_handle(cx).is_focused(window);
        let sending = self.busy.contains("send");
        div().flex_none().w_full().flex().justify_center().child(
            div()
                .w_full()
                .max_w(px(COLUMN))
                .px(px(24.))
                .pb(px(12.))
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .rounded(px(12.))
                        .overflow_hidden()
                        .bg(RAISED)
                        .border_1()
                        .border_color(if focused { LINE_STRONG } else { LINE_CARD })
                        .map(|frame| SlashMenu::around(&self.slash, frame, cx))
                        .map(|frame| Pictures::around(&self.pictures, frame))
                        .when(pictures, |frame| frame.child(self.pictures.clone()))
                        .child(
                            div()
                                .flex()
                                .items_end()
                                .gap(px(8.))
                                .pl(px(14.))
                                .p(px(7.))
                                .child(
                                    div().flex_1().min_w_0().child(
                                        Textarea::new(&self.input)
                                            .appearance(false)
                                            .on_paste(Pictures::paste(&self.pictures))
                                            .token(draw_piece)
                                            .on_token_click(Pictures::open(&self.pictures))
                                            .aria_label("Message this agent")
                                            .text_size(px(14.)),
                                    ),
                                )
                                .child(icon_button("attach", Glyph::Clip, "Attach files").on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.pictures.update(cx, |held, cx| held.choose(window, cx))
                                    }),
                                ))
                                .child(self.usage.clone())
                                .child(
                                    send_button("send", "Send", !empty && !sending, cx)
                                        .loading(sending)
                                        .on_click(
                                            cx.listener(|this, _, window, cx| {
                                                this.send(window, cx)
                                            }),
                                        ),
                                ),
                        ),
                )
                .child(
                    div()
                        .px(px(2.))
                        .text_size(px(12.))
                        .text_color(TEXT_MUTED)
                        .child(consequence(task)),
                ),
        )
    }

    fn activity(&self, task: &Task, window: &Window, cx: &mut Context<Self>) -> Div {
        let behind =
            !self.list.is_following_tail() && self.list.is_scrolled_to_end() == Some(false);
        let reachable = task.session_id.is_some() || task.status == TaskStatus::Pending;
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        list(self.list.clone(), cx.processor(Self::item)).size_full(),
                    )
                    .vertical_scrollbar(&self.list)
                    .when(behind, |log| {
                        log.child(
                            div().absolute().bottom(px(8.)).left_0().right_0().flex().justify_center().child(
                                secondary("latest", "Jump to latest").h(px(28.)).on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.list.set_follow_mode(FollowMode::Tail);
                                        cx.notify();
                                    },
                                )),
                            ),
                        )
                    }),
            )
            .map(|column| match reachable {
                true => column.child(self.composer(task, window, cx)),
                false => column.child(
                    div()
                        .p(px(20.))
                        .text_center()
                        .text_color(TEXT_MUTED)
                        .child("This task ended before an agent started on it. Ask the main agent for a new one."),
                ),
            })
    }
}

/// What a message does to an agent in this state.
fn consequence(task: &Task) -> &'static str {
    match task.status {
        TaskStatus::Pending => {
            "Added to the request before the agent starts. The main agent is told."
        }
        TaskStatus::Running | TaskStatus::Waiting => {
            "Interrupts what the agent is doing. The main agent is told what you wrote."
        }
        _ => "Starts this agent again. The main agent is told what you wrote.",
    }
}

fn prose(id: &'static str, text: String) -> Prose {
    markdown(id, text)
        .text_size(px(14.))
        .line_height(relative(1.75))
}

fn request(from: &'static str, text: String) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .px(px(16.))
        .py(px(14.))
        .bg(CARD)
        .border_1()
        .border_color(LINE)
        .rounded(px(10.))
        .child(div().text_size(px(12.)).text_color(TEXT_MUTED).child(from))
        .child(prose("request", text))
}

fn notice(text: &str) -> Div {
    let mark = if text.starts_with("Allowed") {
        Some((Glyph::Check, GREEN))
    } else if text.starts_with("Declined") {
        Some((Glyph::Close, RED))
    } else {
        None
    };
    div()
        .flex()
        .gap(px(10.))
        .text_color(TEXT_SUB)
        .when_some(mark, |line, (glyph, color)| {
            line.child(div().pt(px(3.)).child(icon(glyph, 14., color)))
        })
        .child(div().flex_1().min_w_0().child(text.to_string()))
}

fn problem(text: String) -> Div {
    div()
        .flex()
        .gap(px(10.))
        .child(div().pt(px(3.)).child(Glyph::Failed.draw(RED)))
        .child(div().flex_1().min_w_0().text_color(TEXT_SOFT).child(text))
}

/// How a step ended, beside its name.
fn outcome(step: &Step) -> Vec<AnyElement> {
    let word = |text: String, color| {
        div()
            .flex_none()
            .text_color(color)
            .child(text)
            .into_any_element()
    };
    let mut parts = Vec::new();
    if let Some((added, removed)) = step.size() {
        parts.push(change_size(added, removed).into_any_element());
    }
    if let Some((passed, failed)) = step.tests {
        if passed > 0 || failed == 0 {
            parts.push(word(format!("{passed} passed"), GREEN));
        }
        if failed > 0 {
            parts.push(word(format!("{failed} failed"), RED));
        }
    } else if step.state == ToolState::Failed {
        parts.push(word("Failed".into(), RED));
    }
    parts
}

fn step_body(body: &Body) -> AnyElement {
    let output = |text: &str| {
        div()
            .id("output")
            .px(px(14.))
            .py(px(10.))
            .bg(CODE)
            .border_1()
            .border_color(LINE)
            .rounded(px(8.))
            .overflow_x_scroll()
            .restrict_scroll_to_axis()
            .whitespace_nowrap()
            .children(
                text.lines()
                    .map(|line| div().min_h(px(20.)).child(line.to_string()))
                    .collect::<Vec<_>>(),
            )
    };
    let lines = div()
        .flex()
        .flex_col()
        .text_color(TEXT_MUTED)
        .font_family(MONO)
        .text_size(px(12.))
        .line_height(px(21.));
    match body {
        Body::Nothing => div().into_any_element(),
        Body::Lines(all) => lines
            .children(
                all.iter()
                    .map(|line| div().truncate().child(line.to_string())),
            )
            .into_any_element(),
        Body::Files(files) => div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .children(files.iter().enumerate().map(|(index, file)| {
                div()
                    .when(files.len() > 1, |part| {
                        part.child(mono(file.path.clone()).text_color(TEXT_MUTED).pb(px(4.)))
                    })
                    .child(framed_diff(index, file))
            }))
            .into_any_element(),
        Body::Output { command, text } => lines
            .gap(px(8.))
            .when(!command.is_empty(), |shown| {
                shown.child(div().child(command.to_string()))
            })
            .when(!text.is_empty(), |shown| shown.child(output(text)))
            .into_any_element(),
    }
}

/// Why a task has not started.
fn waiting(now: &Snapshot, task: &Task) -> Div {
    let line = |text: String| div().text_color(TEXT_SUB).child(text);
    let column = div().flex().flex_col().items_start().gap(px(12.));
    let plan = now
        .plans
        .iter()
        .find(|plan| Some(&plan.id) == task.plan_id.as_ref());
    if let Some(plan) = plan.filter(|plan| plan.status == PlanStatus::Pending) {
        let asked = now
            .attention
            .iter()
            .find(|item| matches!(&item.body, AttentionBody::Plan { plan_id, .. } if plan_id == &plan.id))
            .map(|item| item.id.clone());
        return column
            .child(line(format!(
                "Starts once you approve the plan “{}”.",
                plan.title
            )))
            .when_some(asked, |column, id| {
                column.child(
                    primary("review-plan", "Review plan")
                        .on_click(move |_, _, cx| State::go_to_item(id.clone(), cx)),
                )
            });
    }
    let first = blockers(now, task);
    if first.is_empty() {
        let text =
            "Starts by itself when an agent is free and no other task is changing the same files.";
        return column.child(line(text.into()));
    }
    column
        .child(line("Starts when these are done:".into()))
        .child(
            div()
                .w_full()
                .mx(px(-8.))
                .children(first.into_iter().map(|task| task_link(now, task))),
        )
}

/// The tasks this one still waits for.
fn blockers<'a>(now: &'a Snapshot, task: &Task) -> Vec<&'a Task> {
    let done = |task: &&Task| matches!(task.status, TaskStatus::Review | TaskStatus::Done);
    task.depends_on
        .iter()
        .filter_map(|id| now.task(id))
        .filter(|task| !done(task))
        .collect()
}

impl Render for Thread {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = State::get(cx);
        let (now, sidebar, details) = (
            state.now.clone(),
            if state.sidebar_open { 240. } else { 8. },
            state.details_open,
        );
        let Some(task) = now.task(&self.task_id) else {
            return panel().child(empty("This task is gone", "Its channel was removed."));
        };
        self.follow(&now, window, cx);
        let width = f32::from(window.viewport_size().width) - sidebar - 8.;
        let narrow = width < NARROW;
        // What an agent changed needs more room than what it is about.
        let beside = if self.aside.read(cx).is_wide() {
            Side {
                name: "thread-wide",
                usual: (width * 0.46).min(620.),
                least: 300.,
            }
        } else {
            Side {
                name: "thread",
                usual: 300.,
                least: 240.,
            }
        };
        self.discarding &= !task.is_active() && task.worktree.is_some();
        panel()
            .flex_col()
            .child(self.bar(&now, task, narrow, cx))
            .when(self.discarding, |panel| {
                panel.child(self.confirmation(task, cx))
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .when(!(narrow && self.details), |body| {
                        body.child(self.activity(task, window, cx))
                    })
                    .when(narrow && self.details, |body| {
                        body.child(div().size_full().child(self.aside.clone()))
                    })
                    .when(!narrow && details, |body| {
                        body.child(beside.frame(width, self.aside.clone(), cx))
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::blockers;
    use saihai_core::model::{Task, *};

    fn task(id: &str, status: TaskStatus, depends_on: &[&str]) -> Task {
        Task {
            id: id.into(),
            channel_id: "c".into(),
            plan_id: None,
            title: id.into(),
            prompt: String::new(),
            status,
            agent: AgentKind::Codex,
            read_only: false,
            depends_on: depends_on.iter().map(|id| id.to_string()).collect(),
            files: vec![],
            refs: vec![],
            session_id: None,
            worktree: None,
            branch: None,
            base_commit: None,
            port: None,
            result: None,
            pr_number: None,
            fix_attempts: 0,
            additions: 0,
            deletions: 0,
            error: None,
            reported: false,
            created_at: 0,
            started_at: None,
            finished_at: None,
        }
    }

    #[test]
    fn waits_only_for_what_is_not_done() {
        let now = Snapshot {
            tasks: vec![
                task("a", TaskStatus::Running, &[]),
                task("b", TaskStatus::Review, &[]),
                task("c", TaskStatus::Pending, &["a", "b", "gone"]),
            ],
            ..Default::default()
        };
        let ids: Vec<_> = blockers(&now, &now.tasks[2])
            .iter()
            .map(|task| task.id.as_str())
            .collect();
        assert_eq!(ids, ["a"]);
    }
}
