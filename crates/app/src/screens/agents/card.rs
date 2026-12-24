//! What a card says about its agent.

use crate::state::Route;
use crate::ui::parts::{ago, task_look};
use saihai_core::model::{Task, *};

/// Ended tasks stay on the canvas this long.
const RECENT: Millis = 12 * 60 * 60 * 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    All,
    Running,
    Waiting,
}

impl Tab {
    pub fn holds(self, task: &Task) -> bool {
        match self {
            Tab::All => true,
            Tab::Running => task.status == TaskStatus::Running,
            Tab::Waiting => task.status == TaskStatus::Waiting,
        }
    }
}

/// A channel's tasks worth a card: oldest first, so that cards keep their
/// places, and what has ended last.
pub fn tasks<'a>(now: &'a Snapshot, channel: &str, tab: Tab, at: Millis) -> Vec<&'a Task> {
    let ended = |task: &Task| matches!(task.status, TaskStatus::Done | TaskStatus::Failed);
    let recent =
        |task: &Task| tab == Tab::All && at - task.finished_at.unwrap_or(task.created_at) < RECENT;
    let mut tasks: Vec<&Task> = now
        .tasks
        .iter()
        .filter(|task| task.channel_id == channel && (!ended(task) || recent(task)))
        .collect();
    tasks.sort_by_key(|task| ended(task));
    tasks
}

/// Where a card's button leads.
#[derive(Clone, Debug, PartialEq)]
pub enum Lead {
    To(Route),
    /// An item in the inbox.
    Item(String),
}

/// A card's button. `true` when it is the person's turn.
pub fn button(now: &Snapshot, task: &Task) -> (&'static str, Lead, bool) {
    let asked = now
        .attention
        .iter()
        .rfind(|item| item.task_id.as_ref() == Some(&task.id));
    if let Some(item) = asked {
        let label = if item.body.kind() == "question" {
            "Answer"
        } else {
            "Review"
        };
        return (label, Lead::Item(item.id.clone()), true);
    }
    if let Some(item) = plan_item(now, task.plan_id.as_deref()) {
        return ("Review plan", Lead::Item(item.id.clone()), true);
    }
    let repo = now
        .channel(&task.channel_id)
        .and_then(|channel| channel.repo_slug.clone());
    if now.reviews.contains(&task.id)
        && let Some((repo, number)) = repo.zip(task.pr_number)
    {
        return ("Review", Lead::To(Route::Pull { repo, number }), true);
    }
    ("Open", Lead::To(Route::Thread(task.id.clone())), false)
}

fn plan_item<'a>(now: &'a Snapshot, plan: Option<&str>) -> Option<&'a Attention> {
    let plan = plan?;
    now.attention
        .iter()
        .find(|item| matches!(&item.body, AttentionBody::Plan { plan_id, .. } if plan_id == plan))
}

/// The plan a channel's main agent waits for, as an inbox item.
pub fn waiting_plan<'a>(now: &'a Snapshot, channel: &str) -> Option<&'a Attention> {
    now.attention
        .iter()
        .find(|item| item.channel_id == channel && matches!(item.body, AttentionBody::Plan { .. }))
}

/// The one line about what a task is doing or waiting for.
pub fn activity(now: &Snapshot, task: &Task) -> String {
    let first = |text: &str| text.trim().lines().next().unwrap_or_default().to_string();
    let asked = now
        .attention
        .iter()
        .rfind(|item| item.task_id.as_ref() == Some(&task.id));
    match asked.map(|item| &item.body) {
        Some(AttentionBody::Permission { subject, .. }) => return first(subject),
        Some(AttentionBody::Question { question, .. }) => return first(question),
        Some(AttentionBody::CiFailed { check, log, .. }) => {
            return format!("{check}: {}", first(log));
        }
        Some(AttentionBody::Plan { .. }) | None => {}
    }
    let live = task.session_id.as_ref().and_then(|id| now.live.get(id));
    match task.status {
        TaskStatus::Running | TaskStatus::Waiting => match live {
            Some(live) if !live.activity.is_empty() => first(&live.activity),
            _ => "Between two steps".into(),
        },
        TaskStatus::Pending if plan_item(now, task.plan_id.as_deref()).is_some() => {
            "Waits for your approval".into()
        }
        TaskStatus::Pending => {
            let done = |task: &&Task| matches!(task.status, TaskStatus::Review | TaskStatus::Done);
            let before = task
                .depends_on
                .iter()
                .filter_map(|id| now.task(id))
                .find(|task| !done(task));
            before.map_or("Waits for a free agent".into(), |task| {
                format!("After {}", task.title)
            })
        }
        TaskStatus::Review => match (task.pr_number, &task.error) {
            (_, Some(error)) => first(error),
            (Some(number), _) => format!("Pull request #{number}"),
            (None, None) => "Finished on its branch".into(),
        },
        TaskStatus::Done => task
            .result
            .as_ref()
            .map_or(String::new(), |result| first(&result.summary)),
        TaskStatus::Failed => first(task.error.as_deref().unwrap_or_default()),
    }
}

/// Working time, from the start to the end or to now.
pub fn elapsed(task: &Task) -> String {
    match (task.started_at, task.finished_at) {
        (Some(start), Some(end)) => ago(now() - (end - start).max(0)),
        (Some(start), None) => ago(start),
        (None, _) => String::new(),
    }
}

/// "Running: fix the table, 3m", for people who hear the canvas.
pub fn spoken(now: &Snapshot, task: &Task) -> String {
    format!("{}: {}", task_look(now, task).label, task.title)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(tasks: &[(&str, &str, Option<Millis>)]) -> Snapshot {
        // Built from JSON so that new fields of a task need no change here.
        let task = |(id, status, finished): &(&str, &str, Option<Millis>)| -> Task {
            serde_json::from_value(serde_json::json!({
                "id": id, "channel_id": "c", "plan_id": null, "title": id, "prompt": "", "status": status,
                "agent": "codex", "read_only": false, "depends_on": [], "files": [], "refs": [],
                "session_id": null, "worktree": null, "branch": null, "base_commit": null, "port": null,
                "result": null, "pr_number": null, "fix_attempts": 0, "additions": 0, "deletions": 0,
                "error": null, "reported": false, "created_at": 0, "started_at": null, "finished_at": finished,
            }))
            .unwrap()
        };
        Snapshot {
            tasks: tasks.iter().map(task).collect(),
            ..Default::default()
        }
    }

    fn ask(id: &str, task: Option<&str>, body: AttentionBody) -> Attention {
        Attention {
            id: id.into(),
            channel_id: "c".into(),
            task_id: task.map(Into::into),
            body,
            created_at: 0,
            resolved_at: None,
        }
    }

    #[test]
    fn shows_what_ended_lately_only_under_all() {
        let at = RECENT * 2;
        let now = snapshot(&[
            ("old", "done", Some(1)),
            ("fresh", "failed", Some(at - 5)),
            ("running", "running", None),
            ("review", "review", Some(1)),
        ]);
        let ids = |tab| {
            tasks(&now, "c", tab, at)
                .iter()
                .map(|task| task.id.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(Tab::All), ["running", "review", "fresh"]);
        assert_eq!(ids(Tab::Waiting), ["running", "review"]);
        assert!(tasks(&now, "other", Tab::All, at).is_empty());
    }

    #[test]
    fn a_question_leads_to_the_inbox() {
        let mut now = snapshot(&[("t", "waiting", None), ("u", "running", None)]);
        let question = AttentionBody::Question {
            question: "A or B?\nmore".into(),
            detail: String::new(),
            choices: vec![],
        };
        now.attention = vec![ask("q", Some("t"), question)];
        assert_eq!(
            button(&now, &now.tasks[0]),
            ("Answer", Lead::Item("q".into()), true)
        );
        assert_eq!(activity(&now, &now.tasks[0]), "A or B?");
        assert_eq!(
            button(&now, &now.tasks[1]),
            ("Open", Lead::To(Route::Thread("u".into())), false)
        );
    }

    #[test]
    fn says_what_a_queued_task_waits_for() {
        let mut now = snapshot(&[("a", "running", None), ("b", "pending", None)]);
        assert_eq!(activity(&now, &now.tasks[1]), "Waits for a free agent");
        now.tasks[1].depends_on = vec!["a".into()];
        assert_eq!(activity(&now, &now.tasks[1]), "After a");
        now.tasks[1].plan_id = Some("p".into());
        now.attention = vec![ask(
            "i",
            None,
            AttentionBody::Plan {
                plan_id: "p".into(),
                title: String::new(),
            },
        )];
        assert_eq!(activity(&now, &now.tasks[1]), "Waits for your approval");
        assert_eq!(button(&now, &now.tasks[1]).0, "Review plan");
    }
}
