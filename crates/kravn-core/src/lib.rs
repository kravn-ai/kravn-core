pub mod agent;
pub mod agents;
pub mod attach;
pub mod context;
pub mod detect;
pub mod files;
pub mod history;
pub mod host;
pub mod hub;
pub mod import;
pub mod login;
pub mod mcp;
pub mod memory;
pub mod os;
pub mod outside;
pub mod peers;
pub mod place;
pub mod plans;
pub mod process;
pub mod providers;
pub mod rules;
pub mod schema;
pub mod skills;
pub mod snapshots;
pub mod workflow;
pub mod worktree;
pub mod guard;

#[cfg(test)]
#[path = "../tests/support/mod.rs"]
mod support;
