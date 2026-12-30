//! How a log reads: one row per message, and one per tool use, with looking
//! around folded together. What led to an answer folds away once it is there.

use saihai_core::model::{Entry, Event, FileDiff, Millis, ToolState, ToolUse};
use std::collections::HashMap;
use std::ops::Range;

/// One row, as the entries it stands for.
#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    Entry(usize),
    Step {
        range: Range<usize>,
        /// Shown below the line for several commands.
        inner: bool,
        /// The agent is still at work here. A step that says it is running
        /// anywhere else was cut off.
        live: bool,
    },
    /// Several commands in a row. Their steps follow when it is open.
    Commands {
        range: Range<usize>,
        open: bool,
    },
    /// All it took to get to an answer. The rows follow when it is open.
    Worked {
        range: Range<usize>,
        /// Not known for logs written before turns were timed.
        time: Option<Millis>,
        ended: Millis,
        open: bool,
    },
}

impl Row {
    pub fn range(&self) -> Range<usize> {
        match self {
            Row::Entry(index) => *index..index + 1,
            Row::Step { range, .. } | Row::Commands { range, .. } | Row::Worked { range, .. } => {
                range.clone()
            }
        }
    }

    /// What names the row while the log grows, given the first entry it
    /// stands for. Several sessions can make up one log, so the number of an
    /// entry alone does not.
    pub fn key(&self, first: &Entry) -> Key {
        let part = match self {
            Row::Entry(_) => Part::Entry,
            Row::Step { .. } => Part::Step,
            Row::Commands { .. } => Part::Commands,
            Row::Worked { .. } => Part::Worked,
        };
        Key(part, first.at, first.seq)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Part {
    Entry,
    Step,
    Commands,
    Worked,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Key(Part, Millis, i64);

/// What the person opened or closed.
pub type Opened = HashMap<Key, bool>;

fn is_open(opened: &Opened, part: Part, first: &Entry) -> bool {
    opened.get(&Key(part, first.at, first.seq)) == Some(&true)
}

/// The rows of a log. `since` is when its agent got to work, while it is.
pub fn rows(entries: &[Entry], since: Option<Millis>, opened: &Opened) -> Vec<Row> {
    // Something said meanwhile may only be read after the turn, so it does not
    // end the work before it. Work from before the turn is over, even if
    // nobody wrote down when it ended.
    let live = |part: &Range<usize>| match (since, entries[part.clone()].last()) {
        (Some(since), Some(last)) => last.at >= since,
        _ => false,
    };
    let mut rows = Vec::new();
    let mut start = 0;
    for (index, entry) in entries.iter().enumerate() {
        let asked = is_asked(&entry.event);
        if asked || matches!(entry.event, Event::TurnEnded { .. }) {
            let part = start..index;
            let live = asked && live(&part);
            turn(entries, part, live, opened, &mut rows);
            start = index + 1;
        }
        if asked {
            rows.push(Row::Entry(index));
        }
    }
    let part = start..entries.len();
    let live = live(&part);
    turn(entries, part, live, opened, &mut rows);
    rows
}

fn is_asked(event: &Event) -> bool {
    matches!(event, Event::Human { .. } | Event::Brief { .. })
}

fn is_work(event: &Event) -> bool {
    matches!(event, Event::Tool(_) | Event::Thought { .. })
}

/// Adds the rows of what an agent did in one go.
fn turn(entries: &[Entry], turn: Range<usize>, live: bool, opened: &Opened, rows: &mut Vec<Row>) {
    let find = |range: Range<usize>, wanted: fn(&Event) -> bool| {
        let mut found = range.filter(|index| wanted(&entries[*index].event));
        (found.next(), found.next_back())
    };
    let is_said = |event: &Event| matches!(event, Event::Agent { .. });
    let (Some(first), last) = find(turn.clone(), is_work) else {
        return plain(entries, turn, live, opened, rows);
    };
    if live {
        return plain(entries, turn, live, opened, rows);
    }
    let end = last.unwrap_or(first) + 1;
    let start = find(turn.start..first, is_said).0.unwrap_or(first);
    // Without words after the work, the last ones before are the answer.
    let answer = match find(end..turn.end, is_said) {
        (None, _) => (start..end).rfind(|index| is_said(&entries[*index].event)),
        _ => None,
    };

    plain(entries, turn.start..start, live, opened, rows);
    let time = lasted(entries, &turn);
    let open = is_open(opened, Part::Worked, &entries[start]);
    rows.push(Row::Worked {
        range: start..end,
        time,
        ended: entries[turn.end - usize::from(time.is_none())].at,
        open,
    });
    if open {
        plain(entries, start..end, live, opened, rows);
    } else {
        let stays = |index: &usize| {
            Some(*index) == answer
                || matches!(
                    entries[*index].event,
                    Event::Plan { .. } | Event::Report { .. } | Event::Error { .. }
                )
        };
        rows.extend((start..end).filter(stays).map(Row::Entry));
    }
    plain(entries, end..turn.end, live, opened, rows);
}

/// How long the agent took, when the log tells.
fn lasted(entries: &[Entry], turn: &Range<usize>) -> Option<Millis> {
    let closing = entries.get(turn.end)?;
    let asked = turn.start.checked_sub(1).map(|index| &entries[index]);
    let asked = asked.filter(|entry| is_asked(&entry.event));
    let began = entries[turn.end..]
        .iter()
        .find_map(|entry| match entry.event {
            Event::TurnEnded { began } => Some(began),
            _ => None,
        })?;
    // Something said in the middle of a turn divides it in two, and only the
    // second part has the end in it.
    let same = !is_asked(&closing.event) || began <= entries[turn.start].at;
    let began = began.max(asked.map_or(0, |entry| entry.at));
    same.then(|| (closing.at - began).max(0))
}

/// Adds rows for all of these entries.
fn plain(entries: &[Entry], range: Range<usize>, live: bool, opened: &Opened, rows: &mut Vec<Row>) {
    let mut steps: Vec<Row> = Vec::new();
    for index in range {
        let step = Row::Step {
            range: index..index + 1,
            inner: false,
            live,
        };
        match &entries[index].event {
            Event::TurnEnded { .. } => {}
            Event::Thought { .. } => steps.push(step),
            Event::Tool(tool) => match steps.last_mut() {
                Some(Row::Step { range, .. }) if folds(&entries[range.start], tool) => {
                    range.end = index + 1;
                }
                _ => steps.push(step),
            },
            _ => steps.push(Row::Entry(index)),
        }
    }
    let ran = |row: &Row| matches!(row, Row::Step { range, .. } if is_plain_command(&entries[range.start].event));
    for steps in steps.chunk_by(|one, next| ran(one) && ran(next)) {
        if let [first, .., last] = steps {
            let range = first.range().start..last.range().end;
            let open = is_open(opened, Part::Commands, &entries[range.start]);
            rows.push(Row::Commands { range, open });
            if open {
                rows.extend(steps.iter().map(|step| Row::Step {
                    range: step.range(),
                    inner: true,
                    live,
                }));
            }
        } else {
            rows.extend_from_slice(steps);
        }
    }
}

fn folds(first: &Entry, tool: &ToolUse) -> bool {
    let kind = kind(tool);
    matches!(kind, Kind::Read | Kind::Search | Kind::Fetch)
        && tool.state != ToolState::Failed
        && matches!(&first.event, Event::Tool(first) if self::kind(first) == kind && first.state != ToolState::Failed)
}

/// A command that went well and ran no tests.
fn is_plain_command(event: &Event) -> bool {
    let Event::Tool(tool) = event else {
        return false;
    };
    kind(tool) == Kind::Command
        && tool.state == ToolState::Done
        && !runs_tests(&tool.title)
        && test_counts(&tool.title, &tool.detail).is_none()
}

/// Whether a command is there to run tests, going by its words. Not all test
/// runners say how many there were in a way that can be read.
fn runs_tests(command: &str) -> bool {
    const RUNNERS: [&str; 10] = [
        "test", "tests", "--test", "nextest", "jest", "vitest", "mocha", "pytest", "rspec", "ctest",
    ];
    script(command).split_whitespace().any(|word| {
        let name = word.rsplit('/').next().unwrap_or(word);
        // "npm run test:unit"
        RUNNERS.contains(&name) || name.starts_with("test:")
    })
}

/// What sort of thing a step is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Thought,
    Read,
    Search,
    Fetch,
    Edit,
    Command,
    Skill,
    /// One of the app's own tools.
    Own,
    Other,
}

fn kind(tool: &ToolUse) -> Kind {
    if skill(tool).is_some() {
        return Kind::Skill;
    }
    match tool.kind.as_str() {
        // The way Codex calls it.
        "read" if tool.title.starts_with("List files") => Kind::Search,
        "read" => Kind::Read,
        "search" => Kind::Search,
        "fetch" => Kind::Fetch,
        "edit" => Kind::Edit,
        "execute" => Kind::Command,
        _ if own(&tool.title).is_some() => Kind::Own,
        _ => Kind::Other,
    }
}

/// The skill a tool use looks into. Claude Code has a tool for that, others
/// read the file it is in.
fn skill(tool: &ToolUse) -> Option<&str> {
    if tool.kind == "read" {
        let folder = place(&tool.title).strip_suffix("/SKILL.md")?;
        return folder.rsplit('/').next();
    }
    let name = tool.title.strip_prefix("Load skill")?;
    Some(name.trim_start_matches(':').trim())
}

/// What the app's own tools do, when done and while at it.
fn own(title: &str) -> Option<(&'static str, &'static str)> {
    let name = title
        .strip_prefix("saihai: ")
        .or_else(|| title.strip_prefix("mcp__saihai__"))?;
    Some(match name {
        "propose_plan" => ("Proposed a plan", "Proposing a plan"),
        "spawn_task" => ("Started a task", "Starting a task"),
        "message_task" => ("Wrote to a task", "Writing to a task"),
        "get_task" => ("Looked at a task", "Looking at a task"),
        "search_github" => ("Searched GitHub", "Searching GitHub"),
        "report" => ("Reported", "Reporting"),
        "ask_human" => ("Asked you", "Asking you"),
        "submit_result" => ("Handed in the result", "Handing in the result"),
        _ => return None,
    })
}

/// What a step shows once it is opened.
#[derive(Debug, PartialEq)]
pub enum Body<'a> {
    Nothing,
    Lines(Vec<&'a str>),
    Files(Vec<&'a FileDiff>),
    Output {
        command: &'a str,
        text: &'a str,
    },
    /// Markdown.
    Words(&'a str),
}

#[derive(Debug, PartialEq)]
pub struct Step<'a> {
    pub kind: Kind,
    pub label: String,
    /// Tests that passed and failed, when it ran some.
    pub tests: Option<(u64, u64)>,
    pub state: ToolState,
    pub body: Body<'a>,
}

impl Step<'_> {
    /// Lines added and removed.
    pub fn size(&self) -> Option<(u64, u64)> {
        let Body::Files(files) = &self.body else {
            return None;
        };
        Some(
            files
                .iter()
                .fold((0, 0), |(a, d), f| (a + f.additions, d + f.deletions)),
        )
    }

    /// Short changes are worth seeing without being asked for.
    pub fn starts_open(&self) -> bool {
        let Body::Files(files) = &self.body else {
            return false;
        };
        files.iter().map(|f| f.patch.lines().count()).sum::<usize>() <= 16
    }
}

pub fn step(entries: &[Entry]) -> Option<Step<'_>> {
    if let Event::Thought { text } = &entries.first()?.event {
        let text = text.trim();
        let first = text.lines().next().unwrap_or_default();
        return Some(Step {
            kind: Kind::Thought,
            label: first.replace(['*', '`'], ""),
            tests: None,
            state: ToolState::Done,
            // What fits on the line is all there already.
            body: match first.len() == text.len() && text.len() <= 90 {
                true => Body::Nothing,
                false => Body::Words(text),
            },
        });
    }
    let tools: Vec<&ToolUse> = entries
        .iter()
        .filter_map(|entry| match &entry.event {
            Event::Tool(tool) => Some(tool),
            _ => None,
        })
        .collect();
    let first = *tools.first()?;
    let state = tools.last()?.state.clone();
    let done = state != ToolState::Running;
    let output = || match first.detail.trim() {
        "" => Body::Nothing,
        text => Body::Output { command: "", text },
    };
    let kind = kind(first);
    let (label, body, tests) = match kind {
        Kind::Skill => {
            let verb = if done { "Used" } else { "Loading" };
            let label = match skill(first).unwrap_or_default() {
                "" => format!("{verb} a skill"),
                name => format!("{verb} skill {name}"),
            };
            (label, output(), None)
        }
        Kind::Own => {
            let (did, does) = own(&first.title)?;
            ((if done { did } else { does }).into(), output(), None)
        }
        Kind::Read => {
            let mut paths: Vec<&str> = tools.iter().map(|tool| place(&tool.title)).collect();
            let mut seen = Vec::new();
            paths.retain(|path| {
                !seen.contains(path) && {
                    seen.push(*path);
                    true
                }
            });
            match paths.as_slice() {
                [path] => (format!("Read {path}"), output(), None),
                _ => (
                    format!("Read {} files", paths.len()),
                    Body::Lines(paths),
                    None,
                ),
            }
        }
        Kind::Search | Kind::Fetch if tools.len() > 1 => {
            let count = tools.len();
            let label = if kind == Kind::Search {
                format!("Searched {count} times")
            } else {
                format!("Fetched {count} pages")
            };
            (
                label,
                Body::Lines(tools.iter().map(|tool| line(&tool.title)).collect()),
                None,
            )
        }
        Kind::Edit if !first.diffs.is_empty() => {
            let whole = first.title.starts_with("Write") || first.title.starts_with("Create");
            let verb = match (whole, done) {
                (true, true) => "Wrote",
                (true, false) => "Writing",
                (false, true) => "Edited",
                (false, false) => "Editing",
            };
            let what = match first.diffs.as_slice() {
                [file] => file.path.clone(),
                files => format!("{} files", files.len()),
            };
            (
                format!("{verb} {what}"),
                Body::Files(first.diffs.iter().collect()),
                None,
            )
        }
        Kind::Command => {
            let tests = test_counts(&first.title, &first.detail);
            let label = match tests {
                Some(_) => "Ran tests".to_string(),
                None => format!(
                    "{} {}",
                    if done { "Ran" } else { "Running" },
                    line(&first.title)
                ),
            };
            (
                label,
                Body::Output {
                    command: script(&first.title),
                    text: first.detail.trim(),
                },
                tests,
            )
        }
        _ => {
            let label = if first.title.trim().is_empty() {
                &first.kind
            } else {
                line(&first.title)
            };
            (label.replace('`', ""), output(), None)
        }
    };
    Some(Step {
        kind,
        label,
        tests,
        state,
        body,
    })
}

fn line(text: &str) -> &str {
    script(text).trim().lines().next().unwrap_or_default()
}

/// The script in `/bin/zsh -lc "..."`, which Codex writes around every command.
/// Good enough to read; what is asked permission for shows the whole of it.
fn script(command: &str) -> &str {
    let Some((_, script)) = command.split_once("sh -lc ") else {
        return command;
    };
    ['\'', '"']
        .iter()
        .find_map(|quote| script.strip_prefix(*quote)?.strip_suffix(*quote))
        .unwrap_or(script)
}

/// The path in "Read src/lib.rs (1 - 50)", or in "Read file 'src/lib.rs'".
fn place(title: &str) -> &str {
    let title = line(title);
    let path = title.strip_prefix("Read ").unwrap_or(title);
    let quoted = path.strip_prefix("file '");
    if let Some(path) = quoted.and_then(|rest| rest.strip_suffix('\'')) {
        return path;
    }
    path.split_once(" (")
        .map_or(path, |(path, _)| path)
        .trim_matches('`')
}

/// Reads "12 passed; 0 failed", "# pass 12" and their like from what a test
/// command printed.
fn test_counts(command: &str, output: &str) -> Option<(u64, u64)> {
    if !command.contains("test") && !command.contains("jest") && !command.contains("spec") {
        return None;
    }
    let count = |line: &str, names: [&str; 2]| -> Option<u64> {
        let words: Vec<&str> = line
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect();
        // Node, as TAP and otherwise.
        if let [name, number] = words.as_slice()
            && names.contains(name)
        {
            return number.parse().ok();
        }
        words
            .windows(2)
            .rev()
            .find(|pair| names.contains(&pair[1]))
            .and_then(|pair| pair[0].parse().ok())
    };
    let (passed, failed) = (["passed", "pass"], ["failed", "fail"]);
    // Cargo prints one such line for every test binary.
    let cargo: Vec<&str> = output
        .lines()
        .filter(|line| line.starts_with("test result:"))
        .collect();
    if !cargo.is_empty() {
        let sum = |names| cargo.iter().filter_map(|line| count(line, names)).sum();
        return Some((sum(passed), sum(failed)));
    }
    let last = |names| output.lines().rev().find_map(|line| count(line, names));
    match (last(passed), last(failed)) {
        (None, None) => None,
        (passed, failed) => Some((passed.unwrap_or(0), failed.unwrap_or(0))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_are_shown_without_their_shell() {
        assert_eq!(line("/bin/zsh -lc 'cargo test'"), "cargo test");
        assert_eq!(line("/bin/zsh -lc \"echo $HOME\""), "echo $HOME");
        assert_eq!(line("bash -lc ls"), "ls");
        assert_eq!(line("cargo test"), "cargo test");
    }

    fn tool(seq: i64, kind: &str, title: &str, detail: &str) -> Entry {
        let event = Event::Tool(ToolUse {
            id: seq.to_string(),
            title: title.into(),
            kind: kind.into(),
            state: ToolState::Done,
            detail: detail.into(),
            diffs: vec![],
        });
        entry(seq, event)
    }

    fn said(seq: i64) -> Entry {
        entry(seq, Event::Agent { text: "…".into() })
    }

    fn entry(seq: i64, event: Event) -> Entry {
        Entry {
            seq,
            at: seq * 1000,
            event,
        }
    }

    fn asked(seq: i64) -> Entry {
        let event = Event::Human {
            text: "Do it".into(),
            refs: vec![],
            images: vec![],
        };
        entry(seq, event)
    }

    fn ended(seq: i64, began: i64) -> Entry {
        let began = began * 1000;
        entry(seq, Event::TurnEnded { began })
    }

    /// In short: `3` an entry, `3-5` a step, `$3-5` commands, `Worked 3-5 9s`.
    fn drawn(entries: &[Entry], since: Option<Millis>, opened: &Opened) -> Vec<String> {
        let short = |row: &Row| {
            let range = row.range();
            let range = format!("{}-{}", range.start, range.end);
            match row {
                Row::Entry(index) => index.to_string(),
                Row::Step { inner, .. } => format!("{}{range}", if *inner { "." } else { "" }),
                Row::Commands { .. } => format!("${range}"),
                Row::Worked { time, .. } => match time {
                    Some(time) => format!("Worked {range} {}s", time / 1000),
                    None => format!("Worked {range}"),
                },
            }
        };
        rows(entries, since, opened).iter().map(short).collect()
    }

    fn at_work(entries: &[Entry]) -> Vec<String> {
        drawn(entries, Some(0), &Opened::new())
    }

    fn done(entries: &[Entry]) -> Vec<String> {
        drawn(entries, None, &Opened::new())
    }

    #[test]
    fn folds_only_neighbouring_reads() {
        let log = [
            tool(1, "read", "Read a.rs", ""),
            tool(2, "read", "Read b.rs (1 - 50)", ""),
            tool(3, "edit", "Write c.rs", ""),
            said(4),
            tool(5, "read", "Read a.rs", ""),
        ];
        assert_eq!(at_work(&log), ["0-2", "2-3", "3", "4-5"]);
        let reads = step(&log[..2]).unwrap();
        assert_eq!(reads.label, "Read 2 files");
        assert_eq!(reads.body, Body::Lines(vec!["a.rs", "b.rs"]));
        assert_eq!(step(&log[4..]).unwrap().label, "Read a.rs");
    }

    #[test]
    fn commands_that_went_well_are_counted() {
        let mut log = [
            tool(1, "execute", "ls", ""),
            tool(2, "execute", "cargo build", ""),
            tool(3, "execute", "cargo test", "12 passed; 0 failed"),
            tool(4, "execute", "ls", ""),
        ];
        assert_eq!(at_work(&log), ["$0-2", "2-3", "3-4"]);
        let all = rows(&log, Some(0), &Opened::new());
        let opened = Opened::from([(all[0].key(&log[0]), true)]);
        let open = drawn(&log, Some(0), &opened);
        assert_eq!(open, ["$0-2", ".0-1", ".1-2", "2-3", "3-4"]);
        let Event::Tool(second) = &mut log[1].event else {
            unreachable!()
        };
        second.state = ToolState::Running;
        assert_eq!(at_work(&log), ["0-1", "1-2", "2-3", "3-4"]);
    }

    #[test]
    fn work_folds_away_once_the_answer_is_there() {
        let mut log = vec![
            asked(1),
            said(2),
            tool(3, "read", "Read a.rs", ""),
            entry(
                4,
                Event::Plan {
                    plan_id: "p".into(),
                },
            ),
            entry(5, Event::Thought { text: "Hm".into() }),
            said(6),
        ];
        assert_eq!(at_work(&log), ["0", "1", "2-3", "3", "4-5", "5"]);
        // Nobody wrote down that it ended, as when the app was closed.
        assert_eq!(done(&log), ["0", "Worked 1-5", "3", "5"]);
        log.push(ended(7, 2));
        assert_eq!(at_work(&log), ["0", "Worked 1-5 5s", "3", "5"]);
        let all = rows(&log, None, &Opened::new());
        let opened = Opened::from([(all[1].key(&log[1]), true)]);
        let open = drawn(&log, None, &opened);
        assert_eq!(open, ["0", "Worked 1-5 5s", "1", "2-3", "3", "4-5", "5"]);
        // The next turn may begin by itself, with the results of a task.
        log.push(tool(9, "read", "Read a.rs", ""));
        assert_eq!(at_work(&log).last().unwrap(), "7-8");
    }

    #[test]
    fn an_answer_is_never_folded_away() {
        let read = |seq| tool(seq, "read", "Read a.rs", "");
        let last_words = [asked(1), said(2), read(3), said(4), read(5), ended(6, 1)];
        assert_eq!(done(&last_words), ["0", "Worked 1-5 5s", "3"]);
        let only_words = [asked(1), said(2), said(3), ended(4, 1)];
        assert_eq!(done(&only_words), ["0", "1", "2"]);
    }

    #[test]
    fn a_message_in_the_middle_divides_the_time() {
        let read = |seq| tool(seq, "read", "Read a.rs", "");
        let log = [asked(1), read(2), asked(5), read(6), said(8), ended(9, 1)];
        let rows = ["0", "Worked 1-2 4s", "2", "Worked 3-4 4s", "4"];
        assert_eq!(done(&log), rows);
        // Here the first turn never said when it ended.
        let log = [asked(1), read(2), asked(50), read(51), ended(52, 50)];
        assert_eq!(done(&log), ["0", "Worked 1-2", "2", "Worked 3-4 2s"]);
    }

    #[test]
    fn a_message_does_not_end_the_work_under_way() {
        let read = |seq| tool(seq, "read", "Read a.rs", "");
        // The first turn never said when it ended, but the second began later.
        let mut log = vec![asked(1), read(2), asked(3), read(4), asked(5)];
        let at_work = |log: &[Entry]| drawn(log, Some(3000), &Opened::new());
        assert_eq!(at_work(&log), ["0", "Worked 1-2", "2", "3-4", "4"]);
        log.push(read(6));
        assert_eq!(at_work(&log), ["0", "Worked 1-2", "2", "3-4", "4", "5-6"]);
        log.push(ended(7, 3));
        let rows = done(&log);
        assert_eq!(rows[3..], ["Worked 3-4 2s", "4", "Worked 5-6 2s"]);
    }

    #[test]
    fn tests_stand_alone_even_when_they_cannot_be_counted() {
        for command in [
            "node --test",
            "npm run test:unit",
            "npx jest",
            "go test ./...",
        ] {
            let log = [
                tool(1, "execute", command, "ok"),
                tool(2, "execute", "git status", ""),
            ];
            assert_eq!(at_work(&log), ["0-1", "1-2"], "{command}");
        }
        let log = [
            tool(1, "execute", "cat tests/latest.rs", ""),
            tool(2, "execute", "git status", ""),
        ];
        assert_eq!(at_work(&log), ["$0-2"]);
    }

    #[test]
    fn skills_and_own_tools_are_named() {
        let label = |kind, title| {
            let log = [tool(1, kind, title, "")];
            let step = step(&log).unwrap();
            (step.kind, step.label)
        };
        let skill = |name: &str| (Kind::Skill, format!("Used skill {name}"));
        assert_eq!(label("other", "Load skill: web-perf"), skill("web-perf"));
        let file = "Read file '/me/.codex/skills/web-perf/SKILL.md'";
        assert_eq!(label("read", file), skill("web-perf"));
        let own = (Kind::Own, "Proposed a plan".to_string());
        assert_eq!(label("other", "saihai: propose_plan"), own);
        assert_eq!(label("other", "mcp__saihai__propose_plan"), own);
        let other = (Kind::Other, "notion: search".to_string());
        assert_eq!(label("other", "notion: search"), other);
        let find = (Kind::Search, "Find *.rs".to_string());
        assert_eq!(label("search", "Find `*.rs`"), find);
    }

    #[test]
    fn a_failed_read_stands_alone() {
        let mut log = [
            tool(1, "read", "Read a.rs", ""),
            tool(2, "read", "Read b.rs", ""),
        ];
        let Event::Tool(second) = &mut log[1].event else {
            unreachable!()
        };
        second.state = ToolState::Failed;
        assert_eq!(at_work(&log).len(), 2);
    }

    #[test]
    fn the_same_file_read_twice_is_one_file() {
        let log = [
            tool(1, "read", "Read a.rs (1 - 50)", ""),
            tool(2, "read", "Read a.rs (50 - 90)", ""),
        ];
        assert_eq!(step(&log).unwrap().label, "Read a.rs");
    }

    #[test]
    fn names_edits_by_what_they_did() {
        let mut log = [tool(1, "edit", "Write src/a.rs", "")];
        let Event::Tool(edit) = &mut log[0].event else {
            unreachable!()
        };
        edit.diffs = vec![FileDiff::between("src/a.rs", "", "one\ntwo\n")];
        let step = step(&log).unwrap();
        assert_eq!(step.label, "Wrote src/a.rs");
        assert_eq!(step.size(), Some((2, 0)));
        assert!(step.starts_open());
    }

    #[test]
    fn counts_tests_of_several_runners() {
        let cargo =
            "test result: ok. 12 passed; 0 failed\n\ntest result: FAILED. 3 passed; 1 failed";
        assert_eq!(test_counts("cargo test", cargo), Some((15, 1)));
        assert_eq!(
            test_counts("bun test", " 7 pass\n 2 fail\nRan 9 tests"),
            Some((7, 2))
        );
        let jest = "Test Suites: 1 failed, 2 passed, 3 total\nTests: 4 failed, 20 passed, 24 total";
        assert_eq!(test_counts("npx jest", jest), Some((20, 4)));
        let tap = "ok 1 - adds\n1..1\n# tests 1\n# pass 1\n# fail 0\n# skipped 0";
        assert_eq!(test_counts("node --test", tap), Some((1, 0)));
        assert_eq!(test_counts("cat notes.md", "3 passed"), None);
        assert_eq!(test_counts("cargo test", "error: could not compile"), None);
    }
}
