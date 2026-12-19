//! Compatibility re-exports for T3 Code import; implementation now lives in
//! [`crate::import::t3code`] alongside Claude Code, Codex, and Antigravity.

pub use crate::import::t3code::{
    SOURCE_NAME, T3CodePreview, T3CodeProjectPreview, default_db_path, import, inspect, is_available,
};
pub use crate::import::{ImportOptions, ImportReport, ThreadScope};
