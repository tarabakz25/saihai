//! A box to comment on a pull request, or on one line of it.

use super::*;
use crate::ui::writing::show_markdown;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};

/// Path, line, and whether the line is on the removed side.
pub type Place = (String, u64, bool);

pub struct CommentBox {
    repo: String,
    number: u64,
    place: Option<Place>,
    input: Entity<TextareaState>,
    tell: bool,
    busy: bool,
}

/// The comment is sent or given up.
pub struct Done;
impl EventEmitter<Done> for CommentBox {}

/// The agent a comment can be passed on to. A finished task has none.
pub fn listener(now: &Snapshot, repo: &str, number: u64) -> Option<AgentKind> {
    let task = now.task_for(repo, number)?;
    (at_work(task) && task.session_id.is_some()).then_some(task.agent)
}

fn hint(place: &Option<Place>) -> &'static str {
    if place.is_some() {
        "Comment on this line"
    } else {
        "Comment on GitHub"
    }
}

impl CommentBox {
    pub fn new(
        repo: String,
        number: u64,
        place: Option<Place>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 8)
                .placeholder(hint(&place))
        });
        show_markdown(&input, cx);
        cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
            InputEvent::PressEnter {
                secondary: true, ..
            } => this.send(window, cx),
            InputEvent::Change => cx.notify(),
            _ => {}
        })
        .detach();
        Self {
            repo,
            number,
            place,
            input,
            tell: true,
            busy: false,
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.focus(window, cx));
    }

    pub fn is_busy(&self) -> bool {
        self.busy
    }

    pub fn text(&self, cx: &App) -> SharedString {
        self.input.read(cx).value()
    }

    pub fn write(&mut self, text: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        self.input
            .update(cx, |input, cx| input.set_value(text, window, cx));
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().trim().to_string();
        if self.busy || text.is_empty() {
            return;
        }
        self.busy = true;
        cx.notify();
        let state = State::get(cx);
        let tell = self.tell && listener(&state.now, &self.repo, self.number).is_some();
        let (engine, repo, number, place) = (
            state.engine.clone(),
            self.repo.clone(),
            self.number,
            self.place.clone(),
        );
        let this = cx.weak_entity();
        let work = async move { engine.comment(&repo, number, &text, place, tell).await };
        State::attempt(window, cx, work, move |result, window, cx| {
            let sent = result.is_ok();
            if let Err(error) = result {
                State::complain(&error, window, cx);
            }
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                if sent {
                    this.input
                        .update(cx, |input, cx| input.set_value("", window, cx));
                    cx.emit(Done);
                }
                cx.notify();
            });
        });
    }
}

impl Render for CommentBox {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let agent = listener(&State::get(cx).now, &self.repo, self.number);
        let blank = self.input.read(cx).value().trim().is_empty();
        // Under a line of code there is less room than under the page.
        let wide = self.place.is_none();
        div()
            .w_full()
            .flex()
            .gap(px(4.))
            .p(px(6.))
            .rounded(px(10.))
            .border_1()
            .border_color(LINE_CARD)
            .bg(RAISED)
            .font_family(FONT)
            .text_size(px(13.))
            .line_height(relative(1.55))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" && this.place.is_some() && blank {
                    cx.stop_propagation();
                    cx.emit(Done);
                }
            }))
            .when(!wide, |frame| frame.flex_col())
            .when(wide, |frame| frame.items_end())
            .child(
                div().min_w_0().when(wide, |space| space.flex_1()).child(
                    Textarea::new(&self.input)
                        .appearance(false)
                        .aria_label(hint(&self.place)),
                ),
            )
            .child(
                div()
                    .flex()
                    .when(!wide, |line| line.flex_wrap())
                    .items_center()
                    .gap(px(10.))
                    .pl(px(8.))
                    .children(agent.map(|agent| {
                        Checkbox::new("tell")
                            .label(format!("Also tell {}", agent.label()))
                            .checked(self.tell)
                            .on_click(cx.listener(|this, tell, _, cx| {
                                this.tell = *tell;
                                cx.notify();
                            }))
                    }))
                    .when(!wide, |line| line.child(div().flex_1()))
                    .child(key_hint("⌘↩"))
                    .when(self.place.is_some(), |line| {
                        let cancel = ghost("cancel", "Cancel").disabled(self.busy);
                        line.child(cancel.on_click(cx.listener(|_, _, _, cx| cx.emit(Done))))
                    })
                    .child(
                        while_busy(secondary("comment", "Comment"), self.busy)
                            .when(blank, |button| button.disabled(true))
                            .on_click(cx.listener(|this, _, window, cx| this.send(window, cx))),
                    ),
            )
    }
}
