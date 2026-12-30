//! The window: the sidebar, the current screen, and what is drawn over them.

use crate::sidebar::Sidebar;
use crate::state::*;
use crate::ui::parts;
use crate::ui::theme::*;
use crate::{dialogs, screens};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::HashMap;

pub struct Shell {
    sidebar: Entity<Sidebar>,
    /// Screens stay as they were left: scrolled, filtered, half written.
    screens: HashMap<Route, AnyView>,
    overlay: Option<(Overlay, AnyView)>,
    focus: FocusHandle,
    /// Where typing went before an overlay took it.
    focus_before: Option<FocusHandle>,
    _changes: Subscription,
    _focus_lost: Subscription,
}

pub fn open(cx: &mut App) {
    let bounds = Bounds::centered(None, size(px(1440.), px(900.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(860.), px(560.))),
        titlebar: Some(TitlebarOptions {
            title: Some("Saihai".into()),
            appears_transparent: true,
            traffic_light_position: Some(point(px(16.), px(22.))),
        }),
        app_id: Some("com.tarabakz25.saihai".into()),
        ..Default::default()
    };
    gpui_kit::open_window(options, cx, |window, cx| {
        cx.new(|cx| Shell::new(window, cx))
    })
    .detach_and_log_err(cx);
}

/// All there is to show when the engine itself cannot start.
pub fn open_failure(reason: String, cx: &mut App) {
    struct Failure(String);
    impl Render for Failure {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .flex()
                .bg(BACKDROP)
                .text_color(TEXT)
                .child(parts::empty("Saihai could not start", self.0.clone()))
        }
    }
    let bounds = Bounds::centered(None, size(px(520.), px(240.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        ..Default::default()
    };
    gpui_kit::open_window(options, cx, |_, cx| cx.new(|_| Failure(reason))).detach_and_log_err(cx);
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.bind_keys([KeyBinding::new("cmd-q", Quit, None)]);
}

/// Menus, and keys that work everywhere.
pub fn bind(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-k", OpenPalette, None),
        KeyBinding::new("cmd-t", OpenPalette, None),
        KeyBinding::new("cmd-b", ToggleSidebar, None),
        KeyBinding::new("cmd-alt-b", ToggleDetails, None),
        KeyBinding::new("cmd-n", NewInstruction, None),
        KeyBinding::new("cmd-i", NewIssue, None),
        KeyBinding::new("cmd-1", GoInbox, None),
        KeyBinding::new("cmd-2", GoReviews, None),
        KeyBinding::new("cmd-3", GoAgents, None),
        KeyBinding::new("cmd-4", GoIssues, None),
        KeyBinding::new("cmd-5", GoPulls, None),
        KeyBinding::new("cmd-[", GoBack, None),
        KeyBinding::new("cmd-r", SyncNow, None),
        KeyBinding::new("escape", CloseOverlay, Some("Overlay")),
        KeyBinding::new("cmd-w", CloseWindow, None),
        KeyBinding::new("cmd-q", Quit, None),
    ]);
    cx.on_action(quit);
    cx.on_action(|_: &About, cx| cx.open_url("https://github.com/tarabakz25/saihai"));
    cx.set_menus([
        Menu::new("Saihai").items([
            MenuItem::action("Saihai on GitHub", About),
            MenuItem::separator(),
            MenuItem::action("Quit Saihai", Quit),
        ]),
        Menu::new("File").items([
            MenuItem::action("New Instruction…", NewInstruction),
            MenuItem::action("New Issue…", NewIssue),
            MenuItem::action("Add Channel…", AddChannel),
            MenuItem::separator(),
            MenuItem::action("Close Window", CloseWindow),
        ]),
        Menu::new("Edit").items([
            MenuItem::os_action("Undo", component::input::Undo, OsAction::Undo),
            MenuItem::os_action("Redo", component::input::Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("Cut", component::input::Cut, OsAction::Cut),
            MenuItem::os_action("Copy", component::input::Copy, OsAction::Copy),
            MenuItem::os_action("Paste", component::input::Paste, OsAction::Paste),
            MenuItem::os_action(
                "Select All",
                component::input::SelectAll,
                OsAction::SelectAll,
            ),
        ]),
        Menu::new("Go").items([
            MenuItem::action("Command Palette…", OpenPalette),
            MenuItem::action("Back", GoBack),
            MenuItem::separator(),
            MenuItem::action("Inbox", GoInbox),
            MenuItem::action("Reviews", GoReviews),
            MenuItem::action("Agents", GoAgents),
            MenuItem::action("Issues", GoIssues),
            MenuItem::action("Pull Requests", GoPulls),
            MenuItem::separator(),
            MenuItem::action("Toggle Sidebar", ToggleSidebar),
            MenuItem::action("Toggle Details", ToggleDetails),
            MenuItem::action("Sync with GitHub Now", SyncNow),
        ]),
    ]);
}

/// Quitting ends the agents, so ask first when some are at work.
fn quit(_: &Quit, cx: &mut App) {
    // The window the shortcut came from is still busy handling it.
    cx.defer(ask_to_quit);
}

fn ask_to_quit(cx: &mut App) {
    let running = State::get(cx).now.running();
    let window = cx.active_window().or_else(|| cx.windows().first().copied());
    let Some(window) = window.filter(|_| running > 0) else {
        return cx.quit();
    };
    let title = format!(
        "Quit while {} running?",
        parts::count(running, "agent") + if running == 1 { " is" } else { " are" }
    );
    let detail = "They stop now and continue where they left off the next time you open Saihai. \
                  Closing the window instead keeps them running.";
    let asked = window.update(cx, |_, window, cx| {
        window.prompt(
            PromptLevel::Warning,
            &title,
            Some(detail),
            &["Quit", "Cancel"],
            cx,
        )
    });
    match asked {
        Ok(answer) => cx
            .spawn(async move |cx| {
                if answer.await == Ok(0) {
                    cx.update(|cx| cx.quit());
                }
            })
            .detach(),
        Err(error) => tracing::warn!(%error, "could not ask before quitting"),
    }
}

impl Shell {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        Self {
            sidebar: cx.new(Sidebar::new),
            screens: HashMap::new(),
            overlay: None,
            focus,
            focus_before: None,
            _changes: cx.observe_in(&State::entity(cx), window, |this, _, window, cx| {
                this.follow_overlay(window, cx);
                cx.notify();
            }),
            // A field that goes away with its screen would take the shortcuts along.
            _focus_lost: cx.on_focus_lost(window, |this, window, cx| this.focus.focus(window, cx)),
        }
    }

    fn follow_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let wanted = State::get(cx).overlay.clone();
        if wanted.as_ref() == self.overlay.as_ref().map(|(overlay, _)| overlay) {
            return;
        }
        match wanted {
            Some(overlay) => {
                if self.overlay.is_none() {
                    self.focus_before = window.focused(cx);
                }
                let view = dialogs::build(&overlay, window, cx);
                self.overlay = Some((overlay, view));
            }
            None => {
                self.overlay = None;
                let focus = self
                    .focus_before
                    .take()
                    .unwrap_or_else(|| self.focus.clone());
                focus.focus(window, cx);
            }
        }
    }

    fn screen(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyView {
        let route = State::get(cx).route.clone();
        if let Some(view) = self.screens.get(&route) {
            return view.clone();
        }
        let view = screens::build(&route, window, cx);
        self.screens.insert(route, view.clone());
        view
    }

    /// Where a new instruction or issue goes when nothing else says so.
    fn channel_here(cx: &App) -> Option<String> {
        let state = State::get(cx);
        match &state.route {
            Route::Channel(id) => Some(id.clone()),
            Route::Thread(id) => state.now.task(id).map(|task| task.channel_id.clone()),
            _ => match state.now.channels.as_slice() {
                [only] => Some(only.id.clone()),
                _ => None,
            },
        }
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let screen = self.screen(window, cx);
        let state = State::get(cx);
        let sidebar_open = state.sidebar_open;
        let go = |route: Route| move |cx: &mut App| State::go(route.clone(), cx);
        let (inbox, reviews, agents, issues, pulls) = (
            go(Route::Inbox),
            go(Route::Reviews),
            go(Route::Agents),
            go(Route::Issues),
            go(Route::Pulls),
        );
        div()
            .track_focus(&self.focus)
            .key_context("Shell")
            .size_full()
            .relative()
            .flex()
            .bg(BACKDROP)
            .text_color(TEXT)
            .font_family(FONT)
            .text_size(px(13.))
            .line_height(relative(1.55))
            .on_action(|_: &OpenPalette, _, cx| {
                let open = State::get(cx).overlay == Some(Overlay::Palette);
                State::show((!open).then_some(Overlay::Palette), cx);
            })
            .on_action(|_: &ToggleSidebar, _, cx| State::toggle_sidebar(cx))
            .on_action(|_: &ToggleDetails, _, cx| State::toggle_details(cx))
            .on_action(|_: &CloseOverlay, _, cx| State::show(None, cx))
            .on_action(|_: &AddChannel, _, cx| State::show(Some(Overlay::AddChannel), cx))
            .on_action(|_: &NewIssue, _, cx| {
                let channel = Self::channel_here(cx);
                State::show(Some(Overlay::NewIssue { channel }), cx);
            })
            .on_action(|_: &NewInstruction, _, cx| match Self::channel_here(cx) {
                Some(id) => State::go(Route::Channel(id), cx),
                None => State::show(Some(Overlay::Palette), cx),
            })
            .on_action(move |_: &GoInbox, _, cx| inbox(cx))
            .on_action(move |_: &GoReviews, _, cx| reviews(cx))
            .on_action(move |_: &GoAgents, _, cx| agents(cx))
            .on_action(move |_: &GoIssues, _, cx| issues(cx))
            .on_action(move |_: &GoPulls, _, cx| pulls(cx))
            .on_action(|_: &GoBack, _, cx| State::back(cx))
            .on_action(|_: &SyncNow, _, cx| State::sync(cx))
            .on_action(|_: &CloseWindow, window, _| window.remove_window())
            .when(sidebar_open, |shell| {
                shell.child(
                    div()
                        .w(px(240.))
                        .h_full()
                        .flex_none()
                        .child(self.sidebar.clone()),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .py(px(8.))
                    .pr(px(8.))
                    .when(!sidebar_open, |main| main.pl(px(8.)))
                    .child(screen),
            )
            .when_some(self.overlay.as_ref(), |shell, (overlay, view)| {
                let picture = matches!(overlay, Overlay::Picture(_));
                shell.child(
                    div()
                        .id("overlay")
                        .key_context("Overlay")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .flex()
                        .justify_center()
                        .map(|backdrop| match picture {
                            true => backdrop.items_center().bg(BACKDROP.alpha(0.86)),
                            false => backdrop.items_start().pt(px(110.)).bg(BACKDROP.alpha(0.62)),
                        })
                        .on_mouse_down(MouseButton::Left, |_, _, cx| State::show(None, cx))
                        .child(
                            div()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .child(view.clone()),
                        ),
                )
            })
    }
}
