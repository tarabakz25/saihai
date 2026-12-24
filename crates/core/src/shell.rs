//! Finding and running command-line tools.
//!
//! An app started from Finder gets a bare `PATH`, so the login shell is asked
//! for the real one before anything is looked up.

use anyhow::{Context as _, Result, bail};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;
use tokio::sync::OnceCell;

static PATH: OnceCell<String> = OnceCell::const_new();

const MARK: &str = "__SAIHAI_PATH__";

/// Reads `PATH` from the login shell once. Later calls do nothing.
pub async fn load_path() {
    PATH.get_or_init(full_path).await;
}

async fn full_path() -> String {
    let inherited = std::env::var("PATH").unwrap_or_default();
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
    // `env` prints PATH in the same form whatever the shell's own syntax is.
    let script = format!("echo {MARK}; /usr/bin/env; echo {MARK}");
    let output = tokio::time::timeout(
        Duration::from_secs(10),
        Command::new(shell)
            .args(["-l", "-i", "-c", &script])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await;
    let from_shell = match output {
        Ok(Ok(output)) => path_from_env(&String::from_utf8_lossy(&output.stdout)),
        _ => None,
    };
    let mut parts: Vec<String> = Vec::new();
    let home = std::env::var("HOME").unwrap_or_default();
    let usual =
        format!("{home}/.local/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin");
    for list in [from_shell.unwrap_or_default(), inherited, usual] {
        for part in list.split(':').filter(|p| !p.is_empty()) {
            if !parts.iter().any(|known| known == part) {
                parts.push(part.to_string());
            }
        }
    }
    parts.join(":")
}

fn path_from_env(output: &str) -> Option<String> {
    output
        .split(MARK)
        .nth(1)?
        .lines()
        .find_map(|line| line.strip_prefix("PATH="))
        .map(str::to_string)
}

pub fn path() -> String {
    PATH.get()
        .cloned()
        .unwrap_or_else(|| std::env::var("PATH").unwrap_or_default())
}

/// Finds an executable on the login shell's `PATH`.
pub fn find(name: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt as _;
    path()
        .split(':')
        .map(|dir| Path::new(dir).join(name))
        .find(|candidate| {
            candidate
                .metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
}

pub fn command(program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    command
        .env("PATH", path())
        .stdin(Stdio::null())
        .kill_on_drop(true);
    command
}

/// Runs a program to its end and returns what it printed.
pub async fn run<S: AsRef<OsStr>>(
    program: &str,
    args: impl IntoIterator<Item = S>,
    cwd: Option<&Path>,
    limit: Duration,
) -> Result<String> {
    let mut command = command(program);
    command.args(args);
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    let output = tokio::time::timeout(limit, command.output())
        .await
        .with_context(|| format!("{program} took longer than {} seconds", limit.as_secs()))?
        .with_context(|| format!("could not start {program}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let reason = if stderr.trim().is_empty() {
            stdout
        } else {
            stderr
        };
        bail!("{program} failed: {}", reason.trim());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_path_between_the_marks() {
        let output = format!("welcome!\nPATH=/wrong\n{MARK}\nHOME=/me\nPATH=/a:/b\n{MARK}\n");
        assert_eq!(path_from_env(&output).as_deref(), Some("/a:/b"));
        assert_eq!(path_from_env("PATH=/a"), None);
    }
}
