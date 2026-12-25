//! The engine as a whole: real Git repositories, the real MCP server over
//! HTTP, a pretend GitHub, and agents that the tests move step by step.

mod acp;
mod decisions;
mod flow;
mod hub;
mod inbox;
mod mcp;
mod pull_requests;
mod quota;
mod restart;
mod world;
