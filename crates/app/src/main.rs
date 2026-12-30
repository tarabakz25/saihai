//! Saihai: one agent per repository, and the coding agents it directs.

mod dialogs;
mod screens;
mod shell;
mod sidebar;
mod state;
mod ui;

use gpui_kit::base::{ReduceMotionPreference, set_reduce_motion_preference};
use saihai_core::{Engine, EngineOptions};
use state::*;

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("SAIHAI_LOG")
                .unwrap_or_else(|_| "warn,saihai=info,saihai_core=info".into()),
        )
        .with_writer(std::io::stderr)
        .init();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("engine")
        .build()
        .expect("the system refused to start threads");
    let mut options = EngineOptions::new(EngineOptions::default_home());
    options.paused = cfg!(feature = "driver") && std::env::var_os("SAIHAI_PAUSED").is_some();
    let engine = runtime.block_on(Engine::start(options));
    let handle = runtime.handle().clone();

    let app = gpui_kit::application().with_assets(ui::glyph::Assets);
    app.on_reopen(|cx| {
        if cx.windows().is_empty() {
            shell::open(cx);
        }
        cx.activate(true);
    });
    app.run(move |cx| {
        gpui_kit::init(cx);
        // What moves here shows that something is going on, and looks stuck
        // when it stands still. So the system's setting is not followed.
        set_reduce_motion_preference(ReduceMotionPreference::Allow, cx);
        ui::theme::install(cx);
        match engine {
            Ok(engine) => State::install(engine, handle, cx),
            Err(error) => {
                eprintln!("Saihai could not start: {error:#}");
                shell::open_failure(format!("{error:#}"), cx);
                return;
            }
        }
        shell::bind(cx);
        shell::open(cx);
        cx.activate(true);
    });
    // Agents are child processes; they end with the runtime.
    runtime.shutdown_timeout(std::time::Duration::from_secs(2));
}
