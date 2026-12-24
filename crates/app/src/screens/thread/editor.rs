//! Opening a worktree in the editor the person uses.

use anyhow::{Context as _, Result, ensure};
use saihai_core::shell;
use std::path::{Path, PathBuf};
use std::time::Duration;

const KNOWN: [&str; 3] = ["code", "cursor", "zed"];

/// `chosen` is the person's own setting: a command, or an app.
pub async fn open(folder: PathBuf, chosen: Option<String>) -> Result<()> {
    ensure!(
        folder.is_dir(),
        "the worktree is no longer at {}",
        folder.display()
    );
    let mut words = command(chosen.as_deref(), shell::find)?;
    words.push(folder.to_string_lossy().into_owned());
    shell::run(
        &words[0],
        &words[1..],
        Some(Path::new("/")),
        Duration::from_secs(20),
    )
    .await?;
    Ok(())
}

fn command(chosen: Option<&str>, find: impl Fn(&str) -> Option<PathBuf>) -> Result<Vec<String>> {
    let found = |name: &str| find(name).map(|path| path.to_string_lossy().into_owned());
    let Some(chosen) = chosen.map(str::trim).filter(|chosen| !chosen.is_empty()) else {
        // Finder shows the folder when there is no editor.
        let program = KNOWN.iter().find_map(|name| found(name));
        return Ok(vec![program.unwrap_or_else(|| "/usr/bin/open".into())]);
    };
    if chosen.ends_with(".app") {
        return Ok(vec!["/usr/bin/open".into(), "-a".into(), chosen.into()]);
    }
    if let Some(program) = found(chosen) {
        return Ok(vec![program]);
    }
    let mut words = chosen.split_whitespace().map(str::to_string);
    let name = words.next().unwrap_or_default();
    let program = found(&name).with_context(|| format!("your editor, {name}, was not found"))?;
    Ok(std::iter::once(program).chain(words).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with<'a>(installed: &'a [&str]) -> impl Fn(&str) -> Option<PathBuf> + 'a {
        |name| {
            installed
                .contains(&name)
                .then(|| Path::new("/bin").join(name))
        }
    }

    #[test]
    fn prefers_the_setting_then_what_is_installed() {
        assert_eq!(
            command(Some("subl -n"), with(&["subl", "code"])).unwrap(),
            ["/bin/subl", "-n"]
        );
        assert_eq!(
            command(Some("Nova.app"), with(&[])).unwrap(),
            ["/usr/bin/open", "-a", "Nova.app"]
        );
        assert_eq!(
            command(None, with(&["zed", "cursor"])).unwrap(),
            ["/bin/cursor"]
        );
        assert_eq!(command(Some(" "), with(&[])).unwrap(), ["/usr/bin/open"]);
        assert!(command(Some("subl"), with(&["code"])).is_err());
    }
}
