//! The box a person writes to the main agent in. Typing `#` offers issues and
//! pull requests; pasting a GitHub address attaches it.

mod model;
mod model_menu;
mod voice;

use crate::state::{Route, State};
use crate::ui::glyph::*;
use crate::ui::parts::*;
use crate::ui::slash::SlashMenu;
use crate::ui::theme::*;
use crate::ui::usage::UsageMenu;
use crate::ui::writing::show_markdown;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui_kit::component::input::{
    Enter, Escape, IndentInline, InputEvent, MoveDown, MoveUp, Textarea, TextareaState,
};
use gpui_kit::component::speech::SpeechState;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
pub use model::chip_words;
use model_menu::ModelMenu;
use saihai_core::github::urls_in;
use saihai_core::model::*;
use std::ops::Range;
use std::path::Path;

/// The most items the picker offers at once.
const OFFERED: usize = 8;

pub struct Composer {
    channel_id: String,
    input: Entity<TextareaState>,
    refs: Vec<RefSnapshot>,
    picker: Option<Picker>,
    slash: Entity<SlashMenu>,
    sending: bool,
    models: ModelMenu,
    usage: Entity<UsageMenu>,
    speech: Entity<SpeechState>,
    /// What was heard so far, as it stands in the text.
    spoken: Option<String>,
    _subscriptions: [Subscription; 6],
}

struct Picker {
    /// The `#…` in the text it belongs to. Opened by the button, it has none.
    typed: Option<Range<usize>>,
    query: String,
    at: usize,
}

/// The `#…` right before the cursor, if the person is typing one.
fn typed_reference(text: &str, cursor: usize) -> Option<Range<usize>> {
    let before = text.get(..cursor)?;
    let start = before.rfind('#')?;
    let word = &before[start + 1..];
    // `C#` and `a#b` are words, not references. Japanese needs no space.
    let joined = before[..start]
        .chars()
        .next_back()
        .is_some_and(|c| c.is_ascii_alphanumeric());
    (!joined && !word.contains(char::is_whitespace) && !word.contains('#')).then_some(start..cursor)
}

/// The text without a range, and without the spaces that only set it apart:
/// between Japanese words none stays, between others one.
fn without(text: &str, range: Range<usize>) -> (String, usize) {
    let (mut before, mut after) = (&text[..range.start], &text[range.end..]);
    if before.is_empty() || before.ends_with(' ') {
        after = after.trim_start_matches(' ');
    }
    if before
        .trim_end_matches(' ')
        .chars()
        .next_back()
        .is_some_and(|c| !c.is_ascii())
    {
        before = before.trim_end_matches(' ');
    }
    (format!("{before}{after}"), before.len())
}

/// How a file is named in a message: from the repository, if it is in there.
fn path_words(path: &Path, repo: &Path) -> String {
    let inside = path.strip_prefix(repo).ok();
    let path = inside.filter(|p| !p.as_os_str().is_empty()).unwrap_or(path);
    format!("`{}`", path.display())
}

impl Composer {
    pub fn new(channel_id: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = State::get(cx)
            .now
            .channel(&channel_id)
            .map(|c| c.name.clone())
            .unwrap_or_default();
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder(format!("Message {name}"))
                .auto_grow(1, 10)
                .submit_on_enter(true)
        });
        show_markdown(&input, cx);
        input.update(cx, |input, cx| input.focus(window, cx));
        let slash = {
            let id = channel_id.clone();
            let agent = move |now: &Snapshot| Some((id.clone(), now.channel(&id)?.main_agent));
            cx.new(|cx| SlashMenu::new(&input, vec![SlashCommand::plan()], agent, window, cx))
        };
        let models = ModelMenu::new(window, cx);
        let usage = {
            let id = channel_id.clone();
            let whose = move |now: &Snapshot| {
                let agent = now.channel(&id)?.main_agent;
                // Another agent starts with an empty context of its own.
                let session = now.main_session(&id).filter(|s| s.agent == agent);
                Some((agent, session.cloned()))
            };
            cx.new(|cx| UsageMenu::new(&input, whose, cx))
        };
        let speech = cx.new(SpeechState::new);
        let subscriptions = [
            cx.subscribe_in(&input, window, Self::on_input),
            cx.observe_in(&State::entity(cx), window, |this, _, window, cx| {
                this.take_over(cx);
                if this.is_here(cx) {
                    this.learn_models(window, cx);
                } else if this.spoken.is_some() {
                    this.hush(cx);
                }
                cx.notify();
            }),
            cx.subscribe_in(&speech, window, Self::on_speech),
            cx.observe(&speech, |_, _, cx| cx.notify()),
            cx.observe(&slash, |_, _, cx| cx.notify()),
            cx.subscribe_in(models.search(), window, Self::on_model_search),
        ];
        let mut this = Self {
            channel_id,
            input,
            refs: vec![],
            picker: None,
            slash,
            sending: false,
            models,
            usage,
            speech,
            spoken: None,
            _subscriptions: subscriptions,
        };
        this.take_over(cx);
        this.learn_models(window, cx);
        this
    }

    fn channel<'a>(&self, cx: &'a App) -> Option<&'a Channel> {
        State::get(cx).now.channel(&self.channel_id)
    }

    fn is_here(&self, cx: &App) -> bool {
        matches!(&State::get(cx).route, Route::Channel(id) if *id == self.channel_id)
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.focus(window, cx));
    }

    /// Attaches what was chosen for this channel on another screen.
    fn take_over(&mut self, cx: &mut Context<Self>) {
        if !State::get(cx).handed_over.contains_key(&self.channel_id) {
            return;
        }
        let id = self.channel_id.clone();
        let refs = State::entity(cx).update(cx, |state, _| state.handed_over.remove(&id));
        for item in refs.into_iter().flatten() {
            self.attach(item);
        }
        cx.notify();
    }

    fn attach(&mut self, item: RefSnapshot) {
        if !self
            .refs
            .iter()
            .any(|r| r.repo == item.repo && r.number == item.number)
        {
            self.refs.push(item);
        }
    }

    fn on_input(
        &mut self,
        input: &Entity<TextareaState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => {
                let (text, cursor) = {
                    let input = input.read(cx);
                    (input.value(), input.cursor())
                };
                let typed = typed_reference(&text, cursor).filter(|_| self.repo(cx).is_some());
                match typed {
                    Some(range) => {
                        let query = text[range.start + 1..range.end].to_string();
                        self.picker = Some(Picker {
                            typed: Some(range),
                            query,
                            at: 0,
                        });
                    }
                    None if self.picker.as_ref().is_some_and(|p| p.typed.is_some()) => {
                        self.picker = None
                    }
                    None => {}
                }
                self.attach_pasted(&text, window, cx);
                cx.notify();
            }
            InputEvent::PressEnter { shift: false, .. } if self.picker.is_none() => {
                self.send(window, cx)
            }
            _ => {}
        }
    }

    /// Turns addresses of issues and pull requests in the text into chips.
    fn attach_pasted(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        // An address still being typed ends at the end of the text; wait for
        // the paste or the space that completes it.
        let found = urls_in(text);
        if found.is_empty() {
            return;
        }
        let word = text
            .split_whitespace()
            .find(|word| !urls_in(word).is_empty())
            .map(str::to_string);
        let Some(word) = word else { return };
        let (repo, number) = found[0].clone();
        let engine = State::get(cx).engine.clone();
        let this = cx.entity();
        State::attempt(
            window,
            cx,
            async move { engine.find_item(&repo, number).await },
            move |item, window, cx| {
                // Without access the address simply stays in the message.
                let Ok(item) = item else { return };
                this.update(cx, |this, cx| {
                    let text = this.input.read(cx).value();
                    if let Some(start) = text.find(&word) {
                        let (rest, _) = without(&text, start..start + word.len());
                        this.input
                            .update(cx, |input, cx| input.set_value(rest, window, cx));
                        this.attach(item.snapshot());
                        cx.notify();
                    }
                });
            },
        );
    }

    fn repo(&self, cx: &App) -> Option<String> {
        self.channel(cx)?.repo_slug.clone()
    }

    fn offered(&self, cx: &App) -> Vec<GithubItem> {
        let (Some(picker), Some(repo)) = (&self.picker, self.repo(cx)) else {
            return vec![];
        };
        let items = &State::get(cx).now.items;
        // Closed ones only when they are searched for.
        let all = !picker.query.is_empty();
        saihai_core::search(items, &picker.query, OFFERED, |item| {
            item.repo == repo && (all || item.state == ItemState::Open)
        })
        .into_iter()
        .cloned()
        .collect()
    }

    fn choose(&mut self, item: &GithubItem, window: &mut Window, cx: &mut Context<Self>) {
        let known = self
            .refs
            .iter()
            .position(|r| r.repo == item.repo && r.number == item.number);
        match (known, &self.picker) {
            // The open list works like a set of switches.
            (Some(index), Some(Picker { typed: None, .. })) => {
                self.refs.remove(index);
            }
            _ => self.attach(item.snapshot()),
        }
        if let Some(Picker {
            typed: Some(range), ..
        }) = &self.picker
        {
            let text = self.input.read(cx).value();
            let range = range.clone();
            self.picker = None;
            if text.get(range.clone()).is_some() {
                let (rest, start) = without(&text, range);
                self.input.update(cx, |input, cx| {
                    input.set_value(rest, window, cx);
                    input.set_selected_range(start..start, cx);
                });
            }
        }
        self.focus(window, cx);
        cx.notify();
    }

    fn choose_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let offered = self.offered(cx);
        let at = self.picker.as_ref().map_or(0, |p| p.at);
        match offered.get(at) {
            Some(item) => self.choose(item, window, cx),
            None => {
                self.picker = None;
                cx.notify();
            }
        }
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let count = self.offered(cx).len() as isize;
        if let Some(picker) = &mut self.picker
            && count > 0
        {
            picker.at = (picker.at as isize + by).rem_euclid(count) as usize;
            cx.notify();
        }
    }

    fn toggle_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.picker = match self.picker {
            Some(_) => None,
            None => Some(Picker {
                typed: None,
                query: String::new(),
                at: 0,
            }),
        };
        self.focus(window, cx);
        cx.notify();
    }

    /// Lets the person choose files, whose paths then stand in the message.
    /// The agent works on this Mac and reads them itself.
    fn attach_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.picker = None;
        cx.notify();
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: true,
            prompt: Some("Attach".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                let repo = this.channel(cx).map(|channel| channel.repo_path.clone());
                let repo = repo.unwrap_or_default();
                let words = paths.iter().map(|path| path_words(path, &repo));
                let words = words.collect::<Vec<_>>().join(" ");
                this.input.update(cx, |input, cx| {
                    let (text, cursor) = (input.value(), input.cursor());
                    let ahead = text.get(..cursor).unwrap_or_default();
                    let gap = if ahead.is_empty() || ahead.ends_with(char::is_whitespace) {
                        ""
                    } else {
                        " "
                    };
                    input.insert(format!("{gap}{words} "), window, cx);
                    input.focus(window, cx);
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().trim().to_string();
        if self.sending || (text.is_empty() && self.refs.is_empty()) {
            return;
        }
        self.sending = true;
        self.hush(cx);
        self.picker = None;
        let refs = std::mem::take(&mut self.refs);
        self.input
            .update(cx, |input, cx| input.set_value("", window, cx));
        let (engine, id, this) = (
            State::get(cx).engine.clone(),
            self.channel_id.clone(),
            cx.entity(),
        );
        let work = {
            let (text, refs) = (text.clone(), refs.clone());
            async move { engine.send_message(&id, &text, refs).await }
        };
        State::attempt(window, cx, work, move |result, window, cx| {
            this.update(cx, |this, cx| {
                this.sending = false;
                if result.is_err() {
                    // Nothing the person wrote is lost.
                    this.refs = refs;
                    this.input
                        .update(cx, |input, cx| input.set_value(text, window, cx));
                }
                cx.notify();
            });
            if let Err(error) = result {
                State::complain(&error, window, cx);
            }
        });
        cx.notify();
    }

    fn picker_list(&self, cx: &mut Context<Self>) -> Div {
        let offered = self.offered(cx);
        let at = self.picker.as_ref().map_or(0, |p| p.at);
        div()
            .p(px(6.))
            .flex()
            .flex_col()
            .gap(px(1.))
            .border_b_1()
            .border_color(LINE_CARD)
            .when(offered.is_empty(), |list| {
                list.child(
                    div()
                        .px(px(10.))
                        .py(px(7.))
                        .text_color(TEXT_MUTED)
                        .child("No matching issues or pull requests"),
                )
            })
            .children(offered.into_iter().enumerate().map(|(index, item)| {
                let chosen = self.refs.iter().any(|r| r.number == item.number);
                let (glyph, color) = item_look(item.kind, item.state);
                row(("offer", index), index == at)
                    .aria_label(format!("#{} {}", item.number, item.title))
                    .gap(px(10.))
                    .h(px(34.))
                    .px(px(10.))
                    .child(glyph.draw(color))
                    .child(
                        div()
                            .w(px(40.))
                            .flex_none()
                            .text_color(TEXT_MUTED)
                            .child(format!("#{}", item.number)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(item.title.clone()),
                    )
                    .when(chosen, |row| {
                        row.child(
                            div()
                                .text_size(px(12.))
                                .text_color(ACCENT)
                                .child("Selected"),
                        )
                    })
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.choose(&item, window, cx)),
                    )
            }))
            .when(
                self.picker.as_ref().is_some_and(|p| p.typed.is_none()),
                |list| {
                    list.child(div().h(px(1.)).mx(px(4.)).my(px(5.)).bg(LINE_CARD))
                        .child(
                            row("attach-files", false)
                                .aria_label("Files on this Mac")
                                .gap(px(10.))
                                .h(px(34.))
                                .px(px(10.))
                                .child(Glyph::File.draw(TEXT_SUB))
                                .child("Files on this Mac…")
                                .on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.attach_files(window, cx)
                                    }),
                                ),
                        )
                },
            )
    }

    fn chips(&self, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_wrap()
            .gap(px(6.))
            .px(px(14.))
            .pt(px(12.))
            .children(self.refs.iter().enumerate().map(|(index, item)| {
                let (_, color) = item_look(item.kind, item.state);
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .pl(px(9.))
                    .pr(px(3.))
                    .h(px(26.))
                    .max_w(px(280.))
                    .rounded(px(6.))
                    .bg(PANEL)
                    .border_1()
                    .border_color(LINE_CARD)
                    .text_color(color)
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .child(format!("#{} {}", item.number, item.title)),
                    )
                    .child(
                        icon_button(
                            ("remove-ref", index),
                            Glyph::Close,
                            format!("Remove #{}", item.number),
                        )
                        .icon(Glyph::Close.kit().size(px(11.)).text_color(TEXT_SUB))
                        .size(px(20.))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.refs.remove(index);
                            cx.notify();
                        })),
                    )
            }))
    }
}

impl Render for Composer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let open = self.picker.is_some();
        let state = State::get(cx);
        let session = state.now.main_session(&self.channel_id);
        let busy = session
            .and_then(|s| state.now.live.get(&s.id))
            .is_some_and(|live| live.busy);
        let empty = self.input.read(cx).value().trim().is_empty() && self.refs.is_empty();
        let on_github = self.repo(cx).is_some();
        div()
            .border_1()
            .border_color(LINE_STRONG)
            .rounded(px(12.))
            .bg(RAISED)
            .overflow_hidden()
            .map(|frame| SlashMenu::around(&self.slash, frame, cx))
            // The input would take these keys for itself.
            .when(open, |frame| {
                frame
                    .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                        this.step(-1, cx);
                        cx.stop_propagation();
                    }))
                    .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                        this.step(1, cx);
                        cx.stop_propagation();
                    }))
                    .capture_action(cx.listener(|this, _: &Enter, window, cx| {
                        this.choose_current(window, cx);
                        cx.stop_propagation();
                    }))
                    .capture_action(cx.listener(|this, _: &IndentInline, window, cx| {
                        this.choose_current(window, cx);
                        cx.stop_propagation();
                    }))
                    .capture_action(cx.listener(|this, _: &Escape, _, cx| {
                        this.picker = None;
                        cx.stop_propagation();
                        cx.notify();
                    }))
                    .child(self.picker_list(cx))
            })
            .when(!self.refs.is_empty(), |frame| frame.child(self.chips(cx)))
            .child(
                div().px(px(4.)).pt(px(6.)).child(
                    Textarea::new(&self.input)
                        .appearance(false)
                        .text_size(px(14.))
                        .aria_label("Message the main agent"),
                ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .px(px(8.))
                    .pb(px(8.))
                    .child(
                        icon_button(
                            "attach",
                            Glyph::Clip,
                            "Attach issues, pull requests or files",
                        )
                        .aria_expanded(open)
                        .when(open, |button| button.bg(SELECTED))
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                if on_github {
                                    this.toggle_picker(window, cx)
                                } else {
                                    this.attach_files(window, cx)
                                }
                            },
                        )),
                    )
                    .child(div().flex_1())
                    .when(busy, |bar| {
                        bar.child(
                            icon_button("stop", Glyph::Stop, "Stop the main agent").on_click(
                                cx.listener(|this, _, window, cx| {
                                    if let Err(error) =
                                        State::get(cx).engine.stop_main(&this.channel_id)
                                    {
                                        State::complain(&error, window, cx);
                                    }
                                }),
                            ),
                        )
                    })
                    .children(self.model_chip(cx))
                    .child(self.usage.clone())
                    .child(self.voice_button(cx))
                    .child(
                        Button::new("send")
                            .custom(
                                ButtonCustomVariant::new(cx)
                                    .color(SEND.into())
                                    .hover(SEND.alpha(0.85))
                                    .active(SEND.alpha(0.7))
                                    .foreground(white()),
                            )
                            // The variant alone would only be tinted.
                            .bg(SEND)
                            .accessibility_label("Send")
                            .tooltip("Send")
                            .icon(Glyph::Send.kit().size(px(16.)).text_color(white()))
                            .size(px(32.))
                            .p_0()
                            .ml(px(4.))
                            .rounded(px(16.))
                            .opacity(if empty { 0.45 } else { 1. })
                            .on_click(cx.listener(|this, _, window, cx| this.send(window, cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn finds_the_reference_being_typed() {
        let at_end = |text: &str| typed_reference(text, text.len()).map(|r| text[r].to_string());
        assert_eq!(at_end("#").as_deref(), Some("#"));
        assert_eq!(at_end("まとめて#差分").as_deref(), Some("#差分"));
        assert_eq!(at_end("see #42").as_deref(), Some("#42"));
        assert_eq!(at_end("see #42 and"), None);
        assert_eq!(at_end("C#"), None);
        assert_eq!(typed_reference("#4 more", 2), Some(0..2));
    }

    #[test]
    fn files_are_named_from_the_repository() {
        let words = |path: &str| path_words(Path::new(path), Path::new("/code/app"));
        assert_eq!(words("/code/app/src/a.rs"), "`src/a.rs`");
        assert_eq!(words("/code/app"), "`/code/app`");
        assert_eq!(words("/Users/me/a shot.png"), "`/Users/me/a shot.png`");
    }

    #[test]
    fn removes_a_reference_with_its_space() {
        assert_eq!(without("see #42 now", 4..7), ("see now".into(), 4));
        assert_eq!(without("#42 now", 0..3), ("now".into(), 0));
        assert_eq!(without("まず#42を", 6..9), ("まずを".into(), 6));
        assert_eq!(without("まず #42 を", 7..10), ("まずを".into(), 6));
    }
}
