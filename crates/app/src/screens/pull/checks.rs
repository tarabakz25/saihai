//! The checks of a pull request, and the logs of those that failed.

use super::*;

/// "2m 14s"
fn duration(seconds: i64) -> String {
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3600 => format!("{}m {:02}s", seconds / 60, seconds % 60),
        _ => format!("{}h {:02}m", seconds / 3600, seconds / 60 % 60),
    }
}

/// How the checks stand together, in a few words.
pub fn standing_of(checks: &[Check]) -> (Glyph, Color, String) {
    let all = checks.len();
    let count = |state| checks.iter().filter(|check| check.state == state).count();
    match (count(CiState::Running), count(CiState::Failed)) {
        _ if all == 0 => (Glyph::Queued, TEXT_MUTED, "No checks".into()),
        (0, 0) => (Glyph::Done, GREEN, super::count(all, "check") + " passed"),
        (0, failed) => (Glyph::Failed, RED, format!("{failed} of {all} failed")),
        (running, 0) => (
            Glyph::Running,
            ORANGE,
            format!("{running} of {all} running"),
        ),
        (running, failed) => (
            Glyph::Failed,
            RED,
            format!("{failed} failed, {running} running"),
        ),
    }
}

impl PullScreen {
    pub(super) fn checks(&self, detail: &PullDetail, cx: &mut Context<Self>) -> AnyElement {
        let last = detail.checks.len().saturating_sub(1);
        let rows = detail.checks.iter().enumerate().map(|(at, check)| {
            div()
                .when(at < last, |row| row.border_b_1().border_color(LINE))
                .child(self.check(at, check, cx))
        });
        div()
            .id("checks")
            .size_full()
            .overflow_y_scroll()
            .px(px(24.))
            .py(px(20.))
            .map(|page| match detail.checks.is_empty() {
                true => page.child(
                    div()
                        .text_color(TEXT_MUTED)
                        .child("No checks run on this pull request."),
                ),
                false => page.child(
                    div()
                        .max_w(px(760.))
                        .border_1()
                        .border_color(LINE)
                        .rounded(px(9.))
                        .overflow_hidden()
                        .children(rows),
                ),
            })
            .into_any_element()
    }

    fn check(&self, at: usize, check: &Check, cx: &mut Context<Self>) -> Div {
        let (glyph, color, state) = match check.state {
            CiState::Passed => (Glyph::Done, GREEN, "Passed"),
            CiState::Failed => (Glyph::Failed, RED, "Failed"),
            CiState::Running => (Glyph::Running, ACCENT, "Running"),
            CiState::None => (Glyph::Queued, TEXT_MUTED, "Not run"),
        };
        let log = check.log.as_ref().filter(|log| !log.trim().is_empty());
        let open =
            log.is_some() && ((check.state == CiState::Failed) != self.turned.contains(&check.id));
        let id = check.id;
        // Shown as selected, a row has no hover: without a log there is nothing to press.
        let line = row(("check", at), log.is_none())
            .flex_1()
            .min_w_0()
            .gap(px(11.))
            .h(px(32.))
            .px(px(6.))
            .child(icon(glyph, 14., color))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .child(check.name.clone()),
            )
            .child(div().flex_none().text_color(color).child(state))
            .child(
                div()
                    .flex_none()
                    .w(px(62.))
                    .text_right()
                    .text_color(TEXT_MUTED)
                    .child(check.seconds.map(duration).unwrap_or_default()),
            )
            .child(div().w(px(10.)).flex_none().when(log.is_some(), |space| {
                space.child(
                    (if open {
                        Glyph::ArrowDown
                    } else {
                        Glyph::ArrowRight
                    })
                    .draw(TEXT_MUTED),
                )
            }));
        let line = match log {
            Some(_) => line
                .role(Role::Button)
                .aria_label(format!("Log of {}", check.name))
                .aria_expanded(open)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !this.turned.remove(&id) {
                        this.turned.insert(id);
                    }
                    cx.notify();
                })),
            None => line
                .role(Role::ListItem)
                .bg(transparent_black())
                .tab_stop(false)
                .cursor_default(),
        };
        div()
            .px(px(10.))
            .py(px(6.))
            .child(
                div().flex().items_center().gap(px(4.)).child(line).child(
                    match check.url.clone() {
                        Some(url) => icon_button(
                            ("check-link", at),
                            Glyph::External,
                            format!("Open {} on GitHub", check.name),
                        )
                        .on_click(move |_, _, cx| cx.open_url(&url))
                        .into_any_element(),
                        None => div().w(px(32.)).flex_none().into_any_element(),
                    },
                ),
            )
            .children(log.filter(|_| open).map(|log| {
                div()
                    .id(("log", at))
                    .mt(px(4.))
                    .mb(px(6.))
                    .ml(px(31.))
                    .mr(px(6.))
                    .px(px(14.))
                    .py(px(10.))
                    .rounded(px(7.))
                    .bg(CODE)
                    .overflow_x_scroll()
                    .child(
                        mono(log.clone())
                            .whitespace_nowrap()
                            .line_height(relative(1.7))
                            .text_color(if check.state == CiState::Failed {
                                RED
                            } else {
                                TEXT_SUB
                            }),
                    )
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // Not the attribute of the same name from GPUI.
    use std::prelude::v1::test;

    #[test]
    fn writes_durations() {
        assert_eq!([8, 134, 3720].map(duration), ["8s", "2m 14s", "1h 02m"]);
    }

    #[test]
    fn says_how_the_checks_stand() {
        let said = |states: &[CiState]| {
            let check = |state: &CiState| Check {
                id: 1,
                name: String::new(),
                state: *state,
                seconds: None,
                log: None,
                url: None,
            };
            let checks: Vec<Check> = states.iter().map(check).collect();
            standing_of(&checks).2
        };
        assert_eq!(said(&[]), "No checks");
        assert_eq!(said(&[CiState::Passed]), "1 check passed");
        assert_eq!(said(&[CiState::Passed, CiState::Running]), "1 of 2 running");
        assert_eq!(said(&[CiState::Failed, CiState::Passed]), "1 of 2 failed");
        assert_eq!(
            said(&[CiState::Failed, CiState::Running]),
            "1 failed, 1 running"
        );
    }
}
