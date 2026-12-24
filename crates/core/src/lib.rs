//! The Saihai engine.
//!
//! One channel is one repository with one main agent. The person talks to the
//! main agent; it plans, and the engine runs coding agents in worktrees of
//! their own. State comes from events the engine receives, never from what an
//! agent says about itself.

pub mod agent;
mod engine;
pub mod git;
pub mod github;
pub mod mcp;
pub mod model;
mod prompts;
pub mod shell;
pub mod store;

pub use engine::{Engine, EngineOptions, NewChannel, search};
