//! How a log reads: one row per message, and one per tool use, with looking
//! around folded together.

use saihai_core::model::{Entry, Event, FileDiff, ToolState, ToolUse};
use std::ops::Range;

/// One row, as the entries it stands for.
#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    Entry(usize),
    Step(Range<usize>),
}

impl Row {
    pub fn range(&self) -> Range<usize> {
        match self {
            Row::Entry(index) => *index..index + 1,
            Row::Step(range) => range.clone(),
        }
    }
}

pub fn rows(entries: &[Entry]) -> Vec<Row> {
    let mut rows: Vec<Row> = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let Event::Tool(tool) = &entry.event else {
            rows.push(Row::Entry(index));
            continue;
        };
        match rows.last_mut() {
            Some(Row::Step(range)) if folds(&entries[range.start], tool) => range.end = index + 1,
            _ => rows.push(Row::Step(index..index + 1)),
        }
    }
    rows
}

fn folds(first: &Entry, tool: &ToolUse) -> bool {
    let looks = matches!(tool.kind.as_str(), "read" | "search" | "fetch");
    looks
        && tool.state != ToolState::Failed
        && matches!(&first.event, Event::Tool(first) if first.kind == tool.kind && first.state != ToolState::Failed)
}

/// What a step shows once it is opened.
#[derive(Debug, PartialEq)]
pub enum Body<'a> {
    Nothing,
    Lines(Vec<&'a str>),
    Files(Vec<&'a FileDiff>),
    Output { command: &'a str, text: &'a str },
}

#[derive(Debug, PartialEq)]
pub struct Step<'a> {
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
    let (label, body, tests) = match first.kind.as_str() {
        "read" => {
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
        "search" | "fetch" if tools.len() > 1 => {
            let count = tools.len();
            let label = if first.kind == "search" {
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
        "edit" if !first.diffs.is_empty() => {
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
        "execute" => {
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
        kind => {
            let label = if first.title.trim().is_empty() {
                kind
            } else {
                line(&first.title)
            };
            (label.to_string(), output(), None)
        }
    };
    Some(Step {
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

/// The path in "Read src/lib.rs (1 - 50)".
fn place(title: &str) -> &str {
    let title = line(title);
    let path = title.strip_prefix("Read ").unwrap_or(title);
    path.split_once(" (")
        .map_or(path, |(path, _)| path)
        .trim_matches('`')
}

/// Reads "12 passed; 0 failed" and its like from what a test command printed.
fn test_counts(command: &str, output: &str) -> Option<(u64, u64)> {
    if !command.contains("test") && !command.contains("jest") && !command.contains("spec") {
        return None;
    }
    let count = |line: &str, names: [&str; 2]| -> Option<u64> {
        let words: Vec<&str> = line
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect();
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
        Entry { seq, at: 0, event }
    }

    fn said(seq: i64) -> Entry {
        Entry {
            seq,
            at: 0,
            event: Event::Agent { text: "…".into() },
        }
    }

    #[test]
    fn folds_only_neighbouring_reads() {
        let log = [
            tool(1, "read", "Read a.rs", ""),
            tool(2, "read", "Read b.rs (1 - 50)", ""),
            tool(3, "execute", "cargo build", ""),
            tool(4, "execute", "cargo run", ""),
            said(5),
            tool(6, "read", "Read a.rs", ""),
        ];
        let rows = rows(&log);
        assert_eq!(
            rows,
            [
                Row::Step(0..2),
                Row::Step(2..3),
                Row::Step(3..4),
                Row::Entry(4),
                Row::Step(5..6)
            ]
        );
        let reads = step(&log[rows[0].range()]).unwrap();
        assert_eq!(reads.label, "Read 2 files");
        assert_eq!(reads.body, Body::Lines(vec!["a.rs", "b.rs"]));
        assert_eq!(step(&log[5..6]).unwrap().label, "Read a.rs");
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
        assert_eq!(rows(&log).len(), 2);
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
        assert_eq!(test_counts("cat notes.md", "3 passed"), None);
        assert_eq!(test_counts("cargo test", "error: could not compile"), None);
    }
}
