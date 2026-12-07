// SPDX-License-Identifier: GPL-3.0-or-later
//! Genkan's window, on Aizome's kit. The kit owns the window and its
//! widgets; disk discovery, validation, Wi-Fi snapshots, page cache warming,
//! authorization and installation run on worker threads that answer with
//! messages, as the GTK interface's workers did.
//!
//! The library is the program, so tests can drive it headlessly
//! (`aizome_kit::testing::Harness`); `main.rs` only runs it.
pub mod app;
pub mod format;
pub mod media;
pub mod preview;
pub mod view;
pub mod zone;

pub use app::{Genkan, Msg, Step};

pub fn run() {
    aizome_kit::run(Genkan::new(preview::requested()));
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    /// Genkan's lockfile must keep resolving `fontique` from Sukumo's vendored
    /// copy (no remote `source =`), so a parley upgrade cannot silently drop
    /// `[patch.crates-io]` and bring back eager fontconfig sorting.
    #[test]
    fn lockfile_uses_patched_fontique() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.lock");
        let lock = format!(
            "\n{}",
            std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("reading {}: {e}", path.display()))
        );
        let fontique_blocks: Vec<&str> = lock
            .split("\n[[")
            .filter_map(|block| {
                block
                    .strip_prefix("package]]")
                    .filter(|r| r.starts_with('\n') || r.starts_with("\r\n"))
            })
            .filter(|block| {
                block
                    .lines()
                    .any(|line| line.trim() == r#"name = "fontique""#)
            })
            .collect();
        assert!(
            !fontique_blocks.is_empty(),
            "{} has no fontique package entry",
            path.display()
        );
        for block in fontique_blocks {
            assert!(
                !block
                    .lines()
                    .any(|line| line.trim_start().starts_with("source =")),
                "{} resolves fontique from a remote source instead of sukumo/vendor/fontique:\n{block}",
                path.display()
            );
        }
    }
}
