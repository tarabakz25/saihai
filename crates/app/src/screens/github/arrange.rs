//! Which issues or pull requests a list shows, in what order and groups.

use saihai_core::model::{Task, *};
use std::cmp::Reverse;
use std::collections::HashMap;

/// An item, by repository and number.
pub type Key = (String, u64);

pub fn key(item: &GithubItem) -> Key {
    (item.repo.clone(), item.number)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    All,
    Agents,
    Mine,
    Unassigned,
    Open,
    Merged,
}

impl Tab {
    pub fn of(kind: ItemKind) -> &'static [Tab] {
        match kind {
            ItemKind::Issue => &[Tab::All, Tab::Agents, Tab::Mine, Tab::Unassigned],
            ItemKind::PullRequest => &[Tab::All, Tab::Open, Tab::Merged],
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Tab::All => "All",
            Tab::Agents => "Agents",
            Tab::Mine => "Mine",
            Tab::Unassigned => "Unassigned",
            Tab::Open => "Open",
            Tab::Merged => "Merged",
        }
    }

    fn holds(self, item: &GithubItem, task: Option<&Task>, viewer: Option<&str>) -> bool {
        match self {
            Tab::All => true,
            Tab::Agents => task.is_some_and(at_work),
            Tab::Mine => viewer.is_some_and(|me| item.assignees.iter().any(|a| a == me)),
            Tab::Unassigned => item.assignees.is_empty() && !task.is_some_and(at_work),
            Tab::Open => item.state == ItemState::Open,
            Tab::Merged => item.state == ItemState::Merged,
        }
    }
}

/// An agent has this in hand, up to the merge.
pub fn at_work(task: &Task) -> bool {
    task.is_active() || task.status == TaskStatus::Review
}

/// Where an item stands, in the order the groups are shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Standing {
    Attention,
    Ready,
    Progress,
    NotStarted,
    Merged,
    Closed,
}

impl Standing {
    pub fn label(self) -> &'static str {
        match self {
            Standing::Attention => "Needs attention",
            Standing::Ready => "Ready for review",
            Standing::Progress => "In progress",
            Standing::NotStarted => "Not started",
            Standing::Merged => "Merged",
            Standing::Closed => "Closed",
        }
    }
}

pub fn standing(now: &Snapshot, item: &GithubItem, task: Option<&Task>) -> Standing {
    match item.state {
        ItemState::Merged => return Standing::Merged,
        ItemState::Closed => return Standing::Closed,
        ItemState::Open => {}
    }
    let task = task.filter(|task| at_work(task));
    if item.kind == ItemKind::Issue {
        return if task.is_some() {
            Standing::Progress
        } else {
            Standing::NotStarted
        };
    }
    match task.map(|task| task.status) {
        Some(TaskStatus::Waiting) => return Standing::Attention,
        Some(TaskStatus::Pending | TaskStatus::Running) => return Standing::Progress,
        _ => {}
    }
    // What holds a task's pull request back beyond its checks, such as a
    // conflict, is known to the engine.
    let held = task.is_some_and(|task| !now.reviews.contains(&task.id));
    match item.ci {
        CiState::Failed => Standing::Attention,
        CiState::Running => Standing::Progress,
        _ if item.draft || held => Standing::Progress,
        _ => Standing::Ready,
    }
}

/// One thing to filter by. Those of a kind widen each other; different kinds
/// narrow the list.
#[derive(Clone, Debug, PartialEq)]
pub enum Pick {
    State(ItemState),
    Label(String),
    Repo(String),
    Person(String),
    Checks(CiState),
    Agent(AgentKind),
}

impl Pick {
    fn takes(&self, item: &GithubItem, task: Option<&Task>) -> bool {
        match self {
            Pick::State(state) => item.state == *state,
            Pick::Label(name) => item.labels.iter().any(|label| label.name == *name),
            Pick::Repo(repo) => item.repo == *repo,
            Pick::Person(who) => match item.kind {
                ItemKind::Issue => item.assignees.contains(who),
                ItemKind::PullRequest => item.author == *who,
            },
            Pick::Checks(ci) => item.ci == *ci,
            Pick::Agent(agent) => task.is_some_and(|task| task.agent == *agent),
        }
    }

    fn same_kind(&self, other: &Pick) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(other)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sort {
    Id,
    Title,
    Label,
    Assignee,
    Edited,
}

impl Sort {
    pub const ALL: [Sort; 5] = [
        Sort::Id,
        Sort::Title,
        Sort::Label,
        Sort::Assignee,
        Sort::Edited,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Sort::Id => "ID",
            Sort::Title => "Title",
            Sort::Label => "Label",
            Sort::Assignee => "Assignee",
            Sort::Edited => "Edited",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupBy {
    Standing,
    Repo,
    Nothing,
}

impl GroupBy {
    pub const ALL: [GroupBy; 3] = [GroupBy::Standing, GroupBy::Repo, GroupBy::Nothing];

    pub fn label(self) -> &'static str {
        match self {
            GroupBy::Standing => "Status",
            GroupBy::Repo => "Repository",
            GroupBy::Nothing => "No grouping",
        }
    }
}

/// How the person wants the list.
#[derive(Clone, Debug, PartialEq)]
pub struct Wish {
    pub kind: ItemKind,
    pub tab: Tab,
    pub words: String,
    pub picks: Vec<Pick>,
    /// Closed items were asked for, whatever the state filter says.
    pub closed_too: bool,
    pub sort: Sort,
    pub backwards: bool,
    pub group: GroupBy,
    pub folded: Vec<String>,
}

impl Wish {
    pub fn new(kind: ItemKind) -> Self {
        Self {
            kind,
            tab: Tab::All,
            words: String::new(),
            picks: Self::usual(kind),
            closed_too: false,
            sort: Sort::Edited,
            backwards: false,
            group: GroupBy::Standing,
            folded: vec![],
        }
    }

    /// The filter before the person touches it. Merged pull requests are
    /// worth seeing; closed issues are not.
    pub fn usual(kind: ItemKind) -> Vec<Pick> {
        match kind {
            ItemKind::Issue => vec![Pick::State(ItemState::Open)],
            ItemKind::PullRequest => vec![],
        }
    }

    pub fn flip(&mut self, pick: Pick) {
        match self.picks.iter().position(|p| *p == pick) {
            Some(at) => drop(self.picks.remove(at)),
            None => self.picks.push(pick),
        }
    }

    fn takes(&self, item: &GithubItem, task: Option<&Task>) -> bool {
        if item.kind != self.kind {
            return false;
        }
        let picked = self.picks.iter().all(|pick| {
            (self.closed_too && matches!(pick, Pick::State(_)))
                || self
                    .picks
                    .iter()
                    .any(|other| other.same_kind(pick) && other.takes(item, task))
        });
        picked && matches(item, &self.words)
    }
}

/// Every word is in the title, a label or the repository, or begins the number.
fn matches(item: &GithubItem, words: &str) -> bool {
    let number = item.number.to_string();
    let title = item.title.to_lowercase();
    words.to_lowercase().split_whitespace().all(|word| {
        title.contains(word)
            || number.starts_with(word.trim_start_matches('#'))
            || item.repo.to_lowercase().contains(word)
            || item
                .labels
                .iter()
                .any(|label| label.name.to_lowercase().contains(word))
    })
}

#[derive(Clone, Debug, PartialEq)]
pub enum ListRow {
    Group {
        name: String,
        count: usize,
        open: bool,
    },
    /// Places in the snapshot's items and tasks.
    Item { item: usize, task: Option<usize> },
}

#[derive(Default)]
pub struct Arranged {
    pub entries: Vec<ListRow>,
    /// What each entry is, for moving through the list.
    pub keys: Vec<Option<Key>>,
    /// How many items each tab holds.
    pub counts: Vec<usize>,
}

/// The task of every linked item: the last one, as the engine has it.
fn tasks_by_item(now: &Snapshot) -> HashMap<(&str, u64), usize> {
    let places: HashMap<&str, usize> = now
        .tasks
        .iter()
        .enumerate()
        .map(|(at, task)| (task.id.as_str(), at))
        .collect();
    now.links
        .iter()
        .filter_map(|link| {
            Some((
                (link.repo.as_str(), link.number),
                *places.get(link.task_id.as_str())?,
            ))
        })
        .collect()
}

/// The rank and name of a group, and the places of its items and their tasks.
type Group = ((usize, String), Vec<(usize, Option<usize>)>);

pub fn arrange(now: &Snapshot, wish: &Wish) -> Arranged {
    let tasks = tasks_by_item(now);
    let tabs = Tab::of(wish.kind);
    let mut counts = vec![0; tabs.len()];
    let mut found: Vec<(usize, Option<usize>)> = Vec::new();
    for (at, item) in now.items.iter().enumerate() {
        let place = tasks.get(&(item.repo.as_str(), item.number)).copied();
        let task = place.map(|place| &now.tasks[place]);
        if !now.follows(&item.repo) || !wish.takes(item, task) {
            continue;
        }
        for (tab, count) in tabs.iter().zip(&mut counts) {
            if tab.holds(item, task, now.viewer.as_deref()) {
                *count += 1;
                if *tab == wish.tab {
                    found.push((at, place));
                }
            }
        }
    }
    sort(now, wish, &mut found);

    let group = |(at, place): &(usize, Option<usize>)| {
        let item = &now.items[*at];
        match wish.group {
            GroupBy::Standing => {
                let standing = standing(now, item, place.map(|place| &now.tasks[place]));
                (standing as usize, standing.label().to_string())
            }
            GroupBy::Repo => (0, item.repo.clone()),
            GroupBy::Nothing => (0, String::new()),
        }
    };
    let mut groups: Vec<Group> = Vec::new();
    for row in found {
        let name = group(&row);
        match groups.iter_mut().find(|(known, _)| *known == name) {
            Some((_, rows)) => rows.push(row),
            None => groups.push((name, vec![row])),
        }
    }
    groups.sort_by(|(a, _), (b, _)| a.cmp(b));

    let mut arranged = Arranged {
        counts,
        ..Default::default()
    };
    for ((_, name), rows) in groups {
        let open = !wish.folded.contains(&name);
        if wish.group != GroupBy::Nothing {
            arranged.entries.push(ListRow::Group {
                name,
                count: rows.len(),
                open,
            });
            arranged.keys.push(None);
        }
        if open || wish.group == GroupBy::Nothing {
            for (item, task) in rows {
                arranged.entries.push(ListRow::Item { item, task });
                arranged.keys.push(Some(key(&now.items[item])));
            }
        }
    }
    arranged
}

fn sort(now: &Snapshot, wish: &Wish, found: &mut [(usize, Option<usize>)]) {
    let item = |row: &(usize, Option<usize>)| &now.items[row.0];
    match wish.sort {
        Sort::Id => found.sort_by_key(|row| key(item(row))),
        Sort::Title => found.sort_by_cached_key(|row| item(row).title.to_lowercase()),
        // Those without come last.
        Sort::Label => found.sort_by_cached_key(|row| {
            let label = item(row)
                .labels
                .first()
                .map(|label| label.name.to_lowercase());
            (label.is_none(), label)
        }),
        Sort::Assignee => found.sort_by_cached_key(|row| {
            let who = match row
                .1
                .map(|place| &now.tasks[place])
                .filter(|task| at_work(task))
            {
                Some(task) => Some(task.agent.label().to_lowercase()),
                None => item(row).assignees.first().map(|who| who.to_lowercase()),
            };
            (who.is_none(), who)
        }),
        Sort::Edited => found.sort_by_key(|row| Reverse(item(row).updated_at)),
    }
    if wish.backwards {
        found.reverse();
    }
}

/// The items from one to the other, in list order, both included.
pub fn span<'a>(keys: &'a [Option<Key>], one: &Key, other: &Key) -> impl Iterator<Item = &'a Key> {
    let place = |key: &Key| keys.iter().position(|k| k.as_ref() == Some(key));
    let range = match (place(one), place(other)) {
        (Some(a), Some(b)) => a.min(b)..a.max(b) + 1,
        // One of them is hidden now, so only the one just pressed counts.
        (None, Some(b)) => b..b + 1,
        _ => 0..0,
    };
    keys[range].iter().flatten()
}

/// The item `steps` away, stopping at either end.
pub fn step(keys: &[Option<Key>], from: Option<&Key>, steps: isize) -> Option<Key> {
    let items: Vec<&Key> = keys.iter().flatten().collect();
    let last = items.len().checked_sub(1)?;
    let at = from.and_then(|from| items.iter().position(|key| *key == from));
    let to = match at {
        Some(at) => at.saturating_add_signed(steps).min(last),
        None if steps < 0 => last,
        None => 0,
    };
    Some(items[to].clone())
}

/// A repository without its owner, unless another has the same name.
pub fn short_names<'a>(repos: impl Iterator<Item = &'a str>) -> HashMap<String, String> {
    let mut all: Vec<&str> = repos.collect();
    all.sort_unstable();
    all.dedup();
    let short = |repo: &str| repo.rsplit('/').next().unwrap_or(repo).to_string();
    all.iter()
        .map(|repo| {
            let shared = all
                .iter()
                .any(|other| other != repo && short(other) == short(repo));
            (
                repo.to_string(),
                if shared {
                    repo.to_string()
                } else {
                    short(repo)
                },
            )
        })
        .collect()
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::sync::Arc;

    pub fn item(repo: &str, number: u64, kind: ItemKind) -> GithubItem {
        GithubItem {
            repo: repo.into(),
            number,
            kind,
            state: ItemState::Open,
            title: format!("Item {number}"),
            body: String::new(),
            author: "ann".into(),
            assignees: vec![],
            labels: vec![],
            created_at: 0,
            updated_at: number as Millis,
            draft: false,
            ci: CiState::None,
        }
    }

    /// A channel for `me/<id>`.
    pub fn channel(id: &str) -> Channel {
        Channel {
            id: id.into(),
            name: id.into(),
            repo_path: "/app".into(),
            repo_slug: Some(format!("me/{id}")),
            base_branch: "main".into(),
            main_agent: AgentKind::Claude,
            task_agent: AgentKind::Codex,
            main_model: None,
            main_effort: None,
            task_model: None,
            max_agents: 3,
            plan_approval: PlanApproval::Multiple,
            permissions: Permissions::Auto,
            auto_pr: true,
            created_at: 0,
        }
    }

    pub fn task(id: &str, status: TaskStatus) -> Task {
        Task {
            id: id.into(),
            channel_id: "c".into(),
            plan_id: None,
            title: id.into(),
            prompt: String::new(),
            status,
            agent: AgentKind::Codex,
            read_only: false,
            depends_on: vec![],
            files: vec![],
            refs: vec![],
            session_id: Some(format!("s-{id}")),
            worktree: None,
            branch: Some(format!("saihai/{id}")),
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

    pub fn link(task: &str, repo: &str, number: u64, relation: LinkRelation) -> TaskLink {
        TaskLink {
            task_id: task.into(),
            repo: repo.into(),
            number,
            relation,
        }
    }

    fn issues() -> Snapshot {
        let mut items: Vec<_> = (1..=4)
            .map(|n| item("me/app", n, ItemKind::Issue))
            .collect();
        items[0].assignees = vec!["me".into()];
        items[1].labels = vec![Label {
            name: "Bug".into(),
            color: String::new(),
        }];
        items[3].state = ItemState::Closed;
        items.push(item("me/web", 9, ItemKind::Issue));
        items.push(item("me/app", 5, ItemKind::PullRequest));
        Snapshot {
            channels: vec![channel("app"), channel("web")],
            items: Arc::new(items),
            tasks: vec![task("t", TaskStatus::Running)],
            links: vec![link("t", "me/app", 3, LinkRelation::Source)],
            viewer: Some("me".into()),
            ..Default::default()
        }
    }

    fn numbers(arranged: &Arranged) -> Vec<u64> {
        arranged.keys.iter().flatten().map(|key| key.1).collect()
    }

    #[test]
    fn open_issues_by_standing_newest_first() {
        let arranged = arrange(&issues(), &Wish::new(ItemKind::Issue));
        assert_eq!(numbers(&arranged), [3, 9, 2, 1]);
        assert_eq!(
            arranged.entries[0],
            ListRow::Group {
                name: "In progress".into(),
                count: 1,
                open: true
            }
        );
        assert_eq!(
            arranged.entries[2],
            ListRow::Group {
                name: "Not started".into(),
                count: 3,
                open: true
            }
        );
        // All, Agents, Mine, Unassigned
        assert_eq!(arranged.counts, [4, 1, 1, 2]);
    }

    #[test]
    fn picks_of_a_kind_widen_and_kinds_narrow() {
        let now = issues();
        let mut wish = Wish::new(ItemKind::Issue);
        wish.flip(Pick::Repo("me/app".into()));
        assert_eq!(numbers(&arrange(&now, &wish)), [3, 2, 1]);
        wish.flip(Pick::Repo("me/web".into()));
        assert_eq!(numbers(&arrange(&now, &wish)), [3, 9, 2, 1]);
        wish.flip(Pick::Label("Bug".into()));
        assert_eq!(numbers(&arrange(&now, &wish)), [2]);
        wish.flip(Pick::Label("Bug".into()));
        wish.flip(Pick::Person("me".into()));
        assert_eq!(numbers(&arrange(&now, &wish)), [1]);
    }

    #[test]
    fn searches_titles_numbers_labels_and_repositories() {
        let now = issues();
        let find = |words: &str| {
            let wish = Wish {
                words: words.into(),
                ..Wish::new(ItemKind::Issue)
            };
            numbers(&arrange(&now, &wish))
        };
        assert_eq!(find("#3"), [3]);
        assert_eq!(find("bug"), [2]);
        assert_eq!(find("WEB item"), [9]);
        assert_eq!(find("item 4"), [] as [u64; 0]);
        let closed = Wish {
            words: "item 4".into(),
            closed_too: true,
            ..Wish::new(ItemKind::Issue)
        };
        assert_eq!(numbers(&arrange(&now, &closed)), [4]);
    }

    #[test]
    fn folded_groups_keep_their_count() {
        let mut wish = Wish::new(ItemKind::Issue);
        wish.group = GroupBy::Repo;
        wish.folded = vec!["me/app".into()];
        let arranged = arrange(&issues(), &wish);
        assert_eq!(
            arranged.entries[0],
            ListRow::Group {
                name: "me/app".into(),
                count: 3,
                open: false
            }
        );
        assert_eq!(numbers(&arranged), [9]);
        wish.group = GroupBy::Nothing;
        wish.sort = Sort::Id;
        assert_eq!(numbers(&arrange(&issues(), &wish)), [1, 2, 3, 9]);
        wish.backwards = true;
        assert_eq!(numbers(&arrange(&issues(), &wish)), [9, 3, 2, 1]);
    }

    #[test]
    fn a_pull_request_stands_where_its_agent_and_checks_leave_it() {
        let pull = |ci| GithubItem {
            ci,
            ..item("me/app", 5, ItemKind::PullRequest)
        };
        let mut now = Snapshot::default();
        assert_eq!(
            standing(&now, &pull(CiState::Passed), None),
            Standing::Ready
        );
        assert_eq!(
            standing(&now, &pull(CiState::Failed), None),
            Standing::Attention
        );
        let draft = GithubItem {
            draft: true,
            ..pull(CiState::Passed)
        };
        assert_eq!(standing(&now, &draft, None), Standing::Progress);
        // The agent is already fixing the failure.
        let running = task("t", TaskStatus::Running);
        assert_eq!(
            standing(&now, &pull(CiState::Failed), Some(&running)),
            Standing::Progress
        );
        let review = task("t", TaskStatus::Review);
        assert_eq!(
            standing(&now, &pull(CiState::Passed), Some(&review)),
            Standing::Progress
        );
        now.reviews = vec!["t".into()];
        assert_eq!(
            standing(&now, &pull(CiState::Passed), Some(&review)),
            Standing::Ready
        );
    }

    #[test]
    fn moves_and_spans_over_group_headings() {
        let key = |n| Some(("r".to_string(), n));
        let keys = [None, key(1), key(2), None, key(3)];
        assert_eq!(step(&keys, None, 1), key(1));
        assert_eq!(step(&keys, key(2).as_ref(), 1), key(3));
        assert_eq!(step(&keys, key(3).as_ref(), 1), key(3));
        assert_eq!(step(&[None], None, 1), None);
        let numbers = |a: u64, b: u64| -> Vec<u64> {
            span(&keys, &key(a).unwrap(), &key(b).unwrap())
                .map(|k| k.1)
                .collect()
        };
        assert_eq!(numbers(3, 2), [2, 3]);
        assert_eq!(numbers(8, 2), [2]);
    }

    #[test]
    fn owners_show_only_when_names_clash() {
        let names = short_names(["a/app", "b/app", "a/web", "a/web"].into_iter());
        assert_eq!(names["a/app"], "a/app");
        assert_eq!(names["a/web"], "web");
    }
}
