//! Apps: the ones connected to the shell socket with their menus, and the
//! installed ones from their desktop entries.

pub mod catalog;
pub mod registry;
pub mod server;

/// Exact application IDs, allowing a desktop filename and case differences.
pub(crate) fn same_app_id(a: &str, b: &str) -> bool {
    let a = a.trim().to_ascii_lowercase();
    let b = b.trim().to_ascii_lowercase();
    let a = a.strip_suffix(".desktop").unwrap_or(&a);
    let b = b.strip_suffix(".desktop").unwrap_or(&b);
    !a.is_empty() && a == b
}

/// Resolve a window or pinned app ID to its desktop entry's app ID when the
/// application index unambiguously identifies it (desktop ID or explicit
/// `StartupWMClass`). Unindexed or ambiguous IDs stay unchanged.
pub(crate) fn canonical_app_id<'a>(id: &'a str, index: Option<&'a aizome_sys::apps::AppIndex>) -> &'a str {
    index.map_or(id, |i| i.canonical_app_id(id))
}

/// Whether two non-empty app IDs refer to the same application: identical
/// strings, or both unambiguously resolve to the same installed desktop entry.
pub(crate) fn same_app_identity(a: &str, b: &str, index: Option<&aizome_sys::apps::AppIndex>) -> bool {
    match index {
        Some(i) => i.same_app_identity(a, b),
        None => !a.is_empty() && a == b,
    }
}

#[cfg(test)]
pub(crate) fn test_index(entries: &[(&str, &str)]) -> std::sync::Arc<aizome_sys::apps::AppIndex> {
    use aizome_sys::apps::{AppIndex, Locale, XdgDirs};
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let root = std::env::temp_dir().join(format!(
        "aizome-shell-apps-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let dir = root.join("usr/share/applications");
    std::fs::create_dir_all(&dir).unwrap();
    for (id, extra) in entries {
        std::fs::write(
            dir.join(format!("{id}.desktop")),
            format!("[Desktop Entry]\nType=Application\nName={id}\nExec=/bin/false\n{extra}\n"),
        )
        .unwrap();
    }
    let index = AppIndex::load_with(XdgDirs::rooted(&root), Locale::default());
    std::fs::remove_dir_all(root).unwrap();
    std::sync::Arc::new(index)
}
