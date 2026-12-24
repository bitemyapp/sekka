//! Tasuke 助: Sekka's private assistant, in a native Aizome
//! window. See `apps/tasuke/DESIGN.md` for the whole of it.

// Built without the agent, what would be sent to it is made and not used.
#![cfg_attr(not(feature = "live"), allow(unused_variables))]

pub mod agent;
pub mod app;
pub mod approval;
pub mod attachments;
mod build_info;
pub mod compare;
pub mod diff;
pub mod fixture;
pub mod fold;
pub mod git;
pub mod issues;
mod links;
#[cfg(feature = "live")]
pub mod hud;
#[cfg(feature = "live")]
pub mod live;
pub mod markdown;
pub mod memory;
pub mod models;
pub mod prompt;
pub mod script;
pub mod server;
pub mod shortcuts;
pub mod thumb;
pub mod time;
pub mod transcript;
pub mod ui;
pub mod widgets;
