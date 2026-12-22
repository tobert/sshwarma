//! sshwarma: a small shared text world for friends and their agents, over SSH
//!
//! This library provides the core types and database for sshwarma.
//! The main binary is in `main.rs`, admin CLI in `bin/sshwarma-admin.rs`.

pub mod actions;
pub mod config;
pub mod interp;
pub mod lua;
pub mod mcp;
pub mod paths;
pub mod ssh;
pub mod state;
pub mod ui;
pub mod village;

#[cfg(feature = "testing")]
pub mod testing;
