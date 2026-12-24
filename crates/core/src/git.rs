//! Worktrees, branches and diffs, through the `git` command.

use crate::model::FileDiff;
use crate::shell;
use anyhow::{Context as _, Result};
use std::path::{Path, PathBuf};
use std::time::Duration;

const LOCAL: Duration = Duration::from_secs(60);
const NETWORK: Duration = Duration::from_secs(180);
/// Commit hooks may run a whole test suite.
const COMMIT: Duration = Duration::from_secs(600);

async fn git(dir: &Path, args: &[&str]) -> Result<String> {
    shell::run("git", args, Some(dir), LOCAL).await
}

/// Like [`git`], for commands that talk to a remote. Never prompts.
async fn git_remote(dir: &Path, args: &[&str]) -> Result<String> {
    let mut command = shell::command("git");
    command
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0");
    // The variable would win over an ssh command the person has set up.
    let own_ssh = std::env::var_os("GIT_SSH_COMMAND").is_some()
        || git(dir, &["config", "--get", "core.sshCommand"])
            .await
            .is_ok();
    if !own_ssh {
        command.env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes");
    }
    let output = tokio::time::timeout(NETWORK, command.output())
        .await
        .context("git took too long to answer")??;
    anyhow::ensure!(
        output.status.success(),
        "git {} failed: {}",
        args.first().unwrap_or(&""),
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The top of the working tree that contains `path`.
pub async fn root(path: &Path) -> Result<PathBuf> {
    let out = git(path, &["rev-parse", "--show-toplevel"])
        .await
        .with_context(|| format!("{} is not a Git repository", path.display()))?;
    Ok(PathBuf::from(out.trim()))
}

/// Clones beside the final folder and moves it into place, so that an
/// interrupted clone is never mistaken for a repository.
pub async fn clone(slug: &str, into: &Path) -> Result<()> {
    let parent = into.parent().context("nowhere to clone to")?;
    std::fs::create_dir_all(parent)?;
    let staging = parent.join(format!(".{}", uuid::Uuid::new_v4().simple()));
    let url = format!("https://github.com/{slug}.git");
    let cloned = git_remote(parent, &["clone", &url, &staging.to_string_lossy()]).await;
    if let Err(error) = cloned {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(error);
    }
    std::fs::rename(&staging, into)?;
    Ok(())
}

pub async fn has_remote(repo: &Path) -> bool {
    git(repo, &["remote", "get-url", "origin"]).await.is_ok()
}

/// `owner/name` of the `origin` remote. The address is tried as it is written
/// and as Git expands it, since `url.<base>.insteadOf` can hide either form.
pub async fn github_remote(repo: &Path) -> Option<String> {
    for args in [
        ["config", "--get", "remote.origin.url"],
        ["remote", "get-url", "origin"],
    ] {
        if let Ok(url) = git(repo, &args).await
            && let Some(slug) = github_slug(url.trim())
        {
            return Some(slug);
        }
    }
    None
}

/// `owner/name` from any of the forms GitHub remotes come in.
pub fn github_slug(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("https://github.com/")
        .or_else(|| url.strip_prefix("http://github.com/"))
        .or_else(|| url.strip_prefix("git@github.com:"))
        .or_else(|| url.strip_prefix("ssh://git@github.com/"))
        .or_else(|| url.split_once("@github.com/").map(|(_, rest)| rest))?;
    let mut parts = rest.trim_end_matches('/').split('/');
    let (owner, name) = (parts.next()?, parts.next()?);
    let name = name.strip_suffix(".git").unwrap_or(name);
    let plain = |s: &str| {
        !matches!(s, "" | "." | "..")
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    (plain(owner) && plain(name)).then(|| format!("{owner}/{name}"))
}

/// The branch that finished work goes to.
pub async fn default_branch(repo: &Path) -> Result<String> {
    if let Ok(head) = git(
        repo,
        &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"],
    )
    .await
        && let Some(name) = head.trim().strip_prefix("origin/")
    {
        return Ok(name.to_string());
    }
    for name in ["main", "master"] {
        let reference = format!("refs/heads/{name}");
        if git(repo, &["show-ref", "--verify", "--quiet", &reference])
            .await
            .is_ok()
        {
            return Ok(name.to_string());
        }
    }
    let head = git(repo, &["symbolic-ref", "--short", "HEAD"]).await?;
    Ok(head.trim().to_string())
}

/// The newest commit of `branch`, from the remote when it can be reached.
/// `keep_local` prefers the local branch while it holds everything the remote
/// has, for repositories where finished work is merged on this machine.
pub async fn base_commit(repo: &Path, branch: &str, keep_local: bool) -> Result<String> {
    let commit_of = async |reference: String| {
        let reference = format!("{reference}^{{commit}}");
        git(repo, &["rev-parse", "--verify", "--quiet", &reference])
            .await
            .map(|commit| commit.trim().to_string())
    };
    let local = commit_of(format!("refs/heads/{branch}")).await;
    if has_remote(repo).await {
        let spec = format!("+refs/heads/{branch}:refs/remotes/origin/{branch}");
        if let Err(error) = git_remote(repo, &["fetch", "--quiet", "origin", &spec]).await {
            tracing::warn!(%error, "working from the last fetched commit");
        }
        if let Ok(remote) = commit_of(format!("refs/remotes/origin/{branch}")).await {
            return Ok(match local {
                Ok(local) if keep_local && is_ancestor(repo, &remote, &local).await => local,
                _ => remote,
            });
        }
    }
    local.with_context(|| format!("the branch {branch} has no commits yet"))
}

pub async fn is_ancestor(repo: &Path, older: &str, newer: &str) -> bool {
    git(repo, &["merge-base", "--is-ancestor", older, newer])
        .await
        .is_ok()
}

pub async fn add_worktree(repo: &Path, path: &Path, branch: &str, commit: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let path = path.to_string_lossy();
    git(
        repo,
        &["worktree", "add", "--quiet", "-b", branch, &path, commit],
    )
    .await?;
    Ok(())
}

pub async fn remove_worktree(repo: &Path, path: &Path, branch: Option<&str>) -> Result<()> {
    if path.exists()
        && let Err(error) = git(
            repo,
            &["worktree", "remove", "--force", &path.to_string_lossy()],
        )
        .await
    {
        // An agent that was still writing can leave a half-removed folder,
        // which Git then no longer recognises.
        tracing::warn!(%error, "removing a worktree by hand");
        std::fs::remove_dir_all(path)?;
    }
    git(repo, &["worktree", "prune"]).await?;
    if let Some(branch) = branch {
        // The branch may already be gone, or never have been made.
        let _ = git(repo, &["branch", "-D", branch]).await;
    }
    Ok(())
}

/// Commits everything in the worktree. False when there was nothing to commit.
pub async fn commit_all(worktree: &Path, message: &str) -> Result<bool> {
    let unmerged = git(
        worktree,
        &["diff", "--name-only", "--diff-filter=U", "-z", "--relative"],
    )
    .await?;
    for name in unmerged.split('\0').filter(|name| !name.is_empty()) {
        // Staging the file would tell Git that the conflict is settled.
        let text = std::fs::read(worktree.join(name)).unwrap_or_default();
        let text = String::from_utf8_lossy(&text);
        let has = |mark: &str| text.lines().any(|line| line.starts_with(mark));
        anyhow::ensure!(
            !(has("<<<<<<< ") && has(">>>>>>> ")),
            "{name} still has conflict markers"
        );
    }
    git(worktree, &["add", "--all"]).await?;
    let merging = git(
        worktree,
        &["rev-parse", "--verify", "--quiet", "MERGE_HEAD"],
    )
    .await
    .is_ok();
    // A merge settled in favour of this side changes nothing, and still has
    // to be concluded.
    if !merging
        && git(worktree, &["diff", "--cached", "--quiet"])
            .await
            .is_ok()
    {
        return Ok(false);
    }
    shell::run(
        "git",
        ["commit", "--quiet", "-m", message],
        Some(worktree),
        COMMIT,
    )
    .await?;
    Ok(true)
}

/// Commits whatever is there, finished or not, so that removing the worktree
/// loses nothing.
pub async fn save_work(worktree: &Path) -> Result<()> {
    git(worktree, &["add", "--all"]).await?;
    if git(worktree, &["diff", "--cached", "--quiet"])
        .await
        .is_err()
    {
        let message = "Unfinished work, saved by Saihai";
        git(
            worktree,
            &["commit", "--quiet", "--no-verify", "-m", message],
        )
        .await?;
    }
    Ok(())
}

pub async fn push(worktree: &Path, branch: &str) -> Result<()> {
    let spec = format!("HEAD:refs/heads/{branch}");
    git_remote(worktree, &["push", "--quiet", "origin", &spec]).await?;
    Ok(())
}

pub async fn has_commits_since(worktree: &Path, base: &str) -> Result<bool> {
    let range = format!("{base}..HEAD");
    let count = git(worktree, &["rev-list", "--count", &range]).await?;
    Ok(count.trim() != "0")
}

/// Everything the worktree changes compared with `base`, new files included.
pub async fn diff(worktree: &Path, base: &str) -> Result<Vec<FileDiff>> {
    // Untracked files only show up once the index knows them. That is noted in
    // a copy: the agent may be using the real one, and marking a file there
    // would also settle a conflict.
    let index = git(worktree, &["rev-parse", "--git-path", "index"]).await?;
    let index = worktree.join(index.trim());
    let copy = index.with_file_name(format!("saihai-{}", uuid::Uuid::new_v4().simple()));
    if index.exists() {
        std::fs::copy(&index, &copy)?;
    }
    let with_copy = async |args: &[&str]| {
        let mut command = shell::command("git");
        command
            .args(args)
            .current_dir(worktree)
            .env("GIT_INDEX_FILE", &copy);
        let output = tokio::time::timeout(LOCAL, command.output())
            .await
            .context("git took too long")??;
        anyhow::ensure!(
            output.status.success(),
            "git failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    };
    let out = async {
        with_copy(&["add", "--all", "--intent-to-add"]).await?;
        // Spelled out because the person's own settings can change them all.
        with_copy(&[
            "-c",
            "core.quotePath=false",
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "-M",
            base,
        ])
        .await
    }
    .await;
    let _ = std::fs::remove_file(&copy);
    Ok(parse_diff(&out?))
}

pub async fn head(dir: &Path) -> Result<String> {
    Ok(git(dir, &["rev-parse", "HEAD"]).await?.trim().to_string())
}

/// Merges `target` into the worktree. False leaves the conflicts in place for
/// somebody to resolve; the next commit then completes the merge.
pub async fn merge_into_worktree(worktree: &Path, target: &str) -> Result<bool> {
    let merge = git(worktree, &["merge", "--ff", "--no-edit", "--quiet", target]).await;
    let Err(error) = merge else { return Ok(true) };
    let conflicts = git(worktree, &["diff", "--name-only", "--diff-filter=U"]).await?;
    if conflicts.trim().is_empty() {
        return Err(error);
    }
    Ok(false)
}

/// Merges a finished branch into the base branch of a repository that has no
/// remote. Refuses to touch a checkout with local changes.
pub async fn merge_locally(repo: &Path, branch: &str, base: &str, message: &str) -> Result<()> {
    let head = git(repo, &["symbolic-ref", "--short", "HEAD"]).await?;
    anyhow::ensure!(
        head.trim() == base,
        "check out {base} in {} before merging",
        repo.display()
    );
    let status = git(repo, &["status", "--porcelain", "--untracked-files=no"]).await?;
    anyhow::ensure!(
        status.trim().is_empty(),
        "{} has uncommitted changes; commit or stash them first",
        repo.display()
    );
    if let Err(error) = git(
        repo,
        &["merge", "--no-ff", "--quiet", "-m", message, branch],
    )
    .await
    {
        let _ = git(repo, &["merge", "--abort"]).await;
        return Err(error);
    }
    Ok(())
}

/// Splits `git diff` output into files.
pub fn parse_diff(text: &str) -> Vec<FileDiff> {
    let mut files: Vec<FileDiff> = Vec::new();
    let mut in_hunk = false;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            let path = rest.rsplit_once(" b/").map_or(rest, |(_, path)| path);
            files.push(FileDiff {
                path: path.trim_end_matches('"').to_string(),
                additions: 0,
                deletions: 0,
                patch: String::new(),
            });
            in_hunk = false;
            continue;
        }
        let Some(file) = files.last_mut() else {
            continue;
        };
        if line.starts_with("@@") {
            in_hunk = true;
        } else if in_hunk {
            match line.as_bytes().first() {
                Some(b'+') => file.additions += 1,
                Some(b'-') => file.deletions += 1,
                _ => {}
            }
        } else if line.starts_with("Binary files") {
            file.patch.push_str("Binary file\n");
            continue;
        } else if let Some(path) = ["--- a/", "+++ b/", "rename to "]
            .iter()
            .find_map(|mark| line.strip_prefix(mark))
        {
            // Clearer than the first line, which joins both names by a space.
            file.path = path.trim_end_matches('\t').to_string();
        }
        if in_hunk {
            file.patch.push_str(line);
            file.patch.push('\n');
        }
    }
    files
}

/// A short, branch-safe version of a title. Empty for a title without ASCII.
pub fn slug(title: &str) -> String {
    let mut out = String::new();
    for c in title.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
        if out.len() >= 32 {
            break;
        }
    }
    out.trim_end_matches('-').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_github_remotes() {
        for url in [
            "https://github.com/me/app",
            "https://github.com/me/app.git",
            "git@github.com:me/app.git",
            "ssh://git@github.com/me/app.git",
            "https://token@github.com/me/app/",
        ] {
            assert_eq!(github_slug(url).as_deref(), Some("me/app"), "{url}");
        }
        assert_eq!(github_slug("https://gitlab.com/me/app"), None);
        assert_eq!(github_slug("https://github.com/me"), None);
        assert_eq!(github_slug("https://github.com/../.."), None);
        assert_eq!(github_slug("https://github.com/me/a?b"), None);
    }

    #[test]
    fn splits_a_diff_by_file() {
        let files = parse_diff(
            "diff --git a/src/a.rs b/src/a.rs\nindex 1..2 100644\n--- a/src/a.rs\n+++ b/src/a.rs\n\
             @@ -1,2 +1,2 @@\n fn a() {\n-old\n+new\n+--- not a header\n\
             diff --git a/x.png b/x.png\nBinary files a/x.png and b/x.png differ\n",
        );
        assert_eq!(files.len(), 2);
        assert_eq!((files[0].additions, files[0].deletions), (2, 1));
        assert!(files[0].patch.starts_with("@@ -1,2 +1,2 @@\n fn a() {"));
        assert_eq!(files[1].path, "x.png");
        assert_eq!(files[1].patch, "Binary file\n");
    }

    #[test]
    fn reads_awkward_file_names() {
        let files = parse_diff(
            "diff --git a/x b/y b/x b/y\n--- a/x b/y\t\n+++ b/x b/y\t\n@@ -1 +1 @@\n-a\n+b\n\
             diff --git a/old b/new\nsimilarity index 100%\nrename from old\nrename to new\n\
             diff --git a/gone b/gone\n--- a/gone\n+++ /dev/null\n@@ -1 +0,0 @@\n-a\n",
        );
        let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["x b/y", "new", "gone"]);
    }

    #[test]
    fn makes_branch_names() {
        assert_eq!(slug("Fix the IME Enter bug!"), "fix-the-ime-enter-bug");
        assert_eq!(slug("差分同期"), "");
        assert!(slug(&"long name ".repeat(20)).len() <= 32);
    }
}
