//! What happened on a pull request, and what was said.

use super::side::marked;
use super::*;

/// Older entries wait behind a button, to keep the page light.
const SHOWN: usize = 40;

struct Happened<'a> {
    who: &'a str,
    what: String,
    at: Millis,
    said: Option<&'a Comment>,
    verdict: Option<Verdict>,
}

/// Comments and reviews together, the oldest first.
fn happenings(detail: &PullDetail) -> Vec<Happened<'_>> {
    let verdict = |id: &str| {
        let review = detail.reviews.iter().find(|review| review.id == id)?;
        Some(review.verdict).filter(|verdict| *verdict != Verdict::Commented)
    };
    let word = |verdict| match verdict {
        Verdict::Approved => "approved these changes",
        Verdict::ChangesRequested => "requested changes",
        Verdict::Dismissed => "reviewed, which was dismissed",
        Verdict::Commented | Verdict::Waiting => "reviewed",
    };
    let mut all: Vec<Happened> = Vec::new();
    for comment in &detail.comments {
        let verdict = verdict(&comment.id);
        let what = match (&comment.place, verdict) {
            (Some(place), _) => format!("commented on {place}"),
            (None, Some(verdict)) => word(verdict).into(),
            (None, None) if comment.id.starts_with("review-") => "reviewed".into(),
            (None, None) => "commented".into(),
        };
        all.push(Happened {
            who: &comment.author,
            what,
            at: comment.created_at,
            said: Some(comment),
            verdict,
        });
    }
    for review in &detail.reviews {
        // Without words, a mere remark only holds comments on lines.
        let silent = review.verdict != Verdict::Commented
            && !detail.comments.iter().any(|c| c.id == review.id);
        if silent {
            all.push(Happened {
                who: &review.author,
                what: word(review.verdict).into(),
                at: review.created_at,
                said: None,
                verdict: Some(review.verdict),
            });
        }
    }
    all.sort_by_key(|happened| happened.at);
    all
}

/// One thing somebody did, and what they said.
fn entry(face: AnyElement, name: String, what: String, at: Millis, said: Option<Div>) -> Div {
    div().flex().gap(px(11.)).child(face).child(
        div()
            .flex_1()
            .min_w_0()
            .pt(px(2.))
            .child(
                div()
                    .flex()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex_none()
                            .font_weight(FontWeight::MEDIUM)
                            .child(name),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(TEXT_SUB)
                            .child(what),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(12.))
                            .text_color(TEXT_MUTED)
                            .child(ago(at)),
                    ),
            )
            .children(said),
    )
}

fn bubble(detail: &PullDetail, comment: &Comment, cx: &App) -> Div {
    div()
        .mt(px(7.))
        .px(px(14.))
        .py(px(10.))
        .rounded(px(9.))
        .border_1()
        .border_color(LINE)
        .bg(CARD)
        .line_height(relative(1.7))
        .child(said(comment.id.clone(), detail, comment, cx))
}

impl PullScreen {
    pub(super) fn timeline(
        &self,
        page: &Page,
        item: &GithubItem,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let viewer = page.now.viewer.as_deref();
        let maker = page.task.map_or_else(
            || Who::person(&item.author, viewer),
            |task| Who::agent(task.agent),
        );
        let face = |face: Div| {
            let place = div().flex().flex_none().w(px(26.)).justify_center();
            place.child(face).into_any_element()
        };
        let mut entries = vec![
            entry(
                face(maker.avatar(22., cx)),
                maker.name,
                "opened this pull request".into(),
                item.created_at,
                None,
            )
            .into_any_element(),
        ];
        let all = self
            .detail
            .as_ref()
            .map_or(vec![], |detail| happenings(detail));
        let skipped = match self.all_activity {
            true => 0,
            false => all.len().saturating_sub(SHOWN),
        };
        if skipped > 0 {
            entries.push(
                ghost(
                    "earlier",
                    format!("Show {}", count(skipped, "earlier event")),
                )
                .text_color(ACCENT)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.all_activity = true;
                    cx.notify();
                }))
                .into_any_element(),
            );
        }
        entries.extend(all.into_iter().skip(skipped).map(|happened| {
            let who = Who::person(happened.who, viewer);
            let picture = match happened.verdict {
                Some(verdict) => marked(&who, verdict, 20., cx),
                None => who.avatar(22., cx),
            };
            let said = happened.said.zip(self.detail.as_deref());
            let said = said.map(|(comment, detail)| bubble(detail, comment, cx));
            entry(face(picture), who.name, happened.what, happened.at, said).into_any_element()
        }));
        if let Some(task) = page.task.filter(|task| task.is_active()) {
            let look = task_look(&page.now, task);
            entries.push(
                div()
                    .flex()
                    .items_center()
                    .gap(px(11.))
                    .child(face(Who::agent(task.agent).avatar(22., cx)))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .child(task.agent.label()),
                    )
                    .child(div().text_color(look.color).child(look.label))
                    .into_any_element(),
            );
        }
        div()
            .id("timeline")
            .size_full()
            .track_scroll(&self.timeline)
            .overflow_y_scroll()
            .px(px(24.))
            .py(px(20.))
            .child(
                div()
                    .max_w(px(COLUMN))
                    .flex()
                    .flex_col()
                    .gap(px(16.))
                    .children(entries),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::detail;
    use super::*;
    // Not the attribute of the same name from GPUI.
    use std::prelude::v1::test;

    #[test]
    fn reviews_stand_among_the_comments() {
        let review = |id: &str, verdict, created_at| Review {
            id: id.into(),
            author: "ann".into(),
            verdict,
            created_at,
        };
        let comment = |id: &str, place: Option<&str>, created_at| Comment {
            id: id.into(),
            author: "ann".into(),
            trusted: true,
            body: "words".into(),
            place: place.map(Into::into),
            created_at,
        };
        let detail = PullDetail {
            comments: vec![
                comment("issue-1", None, 1),
                comment("review-1", None, 3),
                comment("inline-1", Some("a.rs:2"), 4),
            ],
            reviews: vec![
                review("review-1", Verdict::ChangesRequested, 3),
                // It only holds the comment on a line.
                review("review-2", Verdict::Commented, 4),
                review("review-3", Verdict::Approved, 2),
            ],
            ..detail(&[])
        };
        let said: Vec<(String, bool)> = happenings(&detail)
            .into_iter()
            .map(|happened| (happened.what, happened.said.is_some()))
            .collect();
        let expected = [
            ("commented", true),
            ("approved these changes", false),
            ("requested changes", true),
            ("commented on a.rs:2", true),
        ];
        assert_eq!(said, expected.map(|(what, said)| (what.to_string(), said)));
    }
}
