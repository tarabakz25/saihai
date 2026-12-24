//! Getting the ACP adapters.
//!
//! The adapters are npm packages pinned to one version each and installed
//! into the app's own folder. They drive the `claude` and `codex` commands
//! the person already has, with the login those commands already hold.

use crate::model::AgentKind;
use crate::shell;
use anyhow::{Context as _, Result, ensure};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub struct Adapter {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

struct Package {
    name: &'static str,
    version: &'static str,
    /// The command it drives, and the variable that names it.
    command: &'static str,
    variable: &'static str,
    /// Replaces the whole adapter command, for tests and local builds.
    override_variable: &'static str,
}

fn package(kind: AgentKind) -> Package {
    match kind {
        AgentKind::Claude => Package {
            name: "@agentclientprotocol/claude-agent-acp",
            version: "0.119.2",
            command: "claude",
            variable: "CLAUDE_CODE_EXECUTABLE",
            override_variable: "SAIHAI_CLAUDE_ACP",
        },
        AgentKind::Codex => Package {
            name: "@agentclientprotocol/codex-acp",
            version: "2.18.0",
            command: "codex",
            variable: "CODEX_PATH",
            override_variable: "SAIHAI_CODEX_ACP",
        },
    }
}

/// Finds the adapter, installing it first if this version is missing.
pub async fn adapter(kind: AgentKind, home: &Path) -> Result<Adapter> {
    let package = package(kind);
    if let Ok(line) = std::env::var(package.override_variable) {
        let mut words = line.split_whitespace().map(str::to_string);
        let program = words.next().context("the adapter override is empty")?;
        return Ok(Adapter {
            program: program.into(),
            args: words.collect(),
            env: vec![],
        });
    }

    let command = shell::find(package.command).with_context(|| {
        format!(
            "{} is not installed. Install the {} command and sign in to it once.",
            kind.label(),
            package.command
        )
    })?;
    let node = shell::find("node").context("Node.js 22 or newer is needed to run the agents")?;

    let short = package.name.rsplit('/').next().unwrap_or(package.name);
    let dir = home
        .join("adapters")
        .join(format!("{short}-{}", package.version));
    let entry = dir
        .join("node_modules")
        .join(package.name)
        .join("dist/index.js");
    if !entry.exists() {
        install(&package, &dir).await?;
        ensure!(entry.exists(), "{} did not install correctly", package.name);
    }
    Ok(Adapter {
        program: node,
        args: vec![entry.to_string_lossy().into_owned()],
        env: vec![(
            package.variable.into(),
            command.to_string_lossy().into_owned(),
        )],
    })
}

/// Installs beside the final folder and moves it into place, so that an
/// interrupted install is never mistaken for a complete one.
async fn install(package: &Package, dir: &Path) -> Result<()> {
    // Two agents starting at once must not install over each other.
    static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = ONE_AT_A_TIME.lock().await;
    if dir.exists() {
        return Ok(());
    }
    shell::find("npm").context("npm is needed once, to fetch the agent adapter")?;
    let staging = dir.with_extension("partial");
    if staging.exists() {
        std::fs::remove_dir_all(&staging)?;
    }
    std::fs::create_dir_all(&staging)?;
    std::fs::write(staging.join("package.json"), "{\"private\":true}")?;
    let spec = format!("{}@{}", package.name, package.version);
    tracing::info!(%spec, "installing the agent adapter");
    shell::run(
        "npm",
        // Optional packages are the agents themselves, which are already here.
        [
            "install",
            "--omit=optional",
            "--no-audit",
            "--no-fund",
            "--save-exact",
            &spec,
        ],
        Some(&staging),
        Duration::from_secs(300),
    )
    .await
    .with_context(|| format!("could not install {spec}"))?;
    std::fs::rename(&staging, dir)?;
    Ok(())
}
