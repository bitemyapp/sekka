//! The files in the person's Templates folder, which new documents are
//! copied from.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::{entry, places};
use crate::fsops::names;

/// As many as a menu can usefully hold.
const LIMIT: usize = 50;

/// What the folder held when read.
#[derive(Clone, Debug)]
pub struct Listed {
    /// Higher for a later read, whichever arrives first.
    pub order: u64,
    /// The templates, by name.
    pub files: Vec<PathBuf>,
    /// The folder to watch for changes: the templates', or, until there is
    /// one, the folder above.
    pub watch: Option<PathBuf>,
}

/// List the templates of `home`: its files and links to files (a link into
/// a store is how some are installed), hidden ones apart.
pub fn read(home: &Path) -> Listed {
    static READS: AtomicU64 = AtomicU64::new(0);
    let order = READS.fetch_add(1, Ordering::Relaxed) + 1;
    let Some(dir) = places::templates_dir(home) else { return Listed { order, files: Vec::new(), watch: None } };
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| !names::is_hidden_name(&e.file_name()))
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    files.sort_by_cached_key(|p| entry::natural_key(&names::display(p.file_name().unwrap_or_default())));
    files.truncate(LIMIT);
    let watch = Some(dir.as_path()).filter(|d| d.is_dir()).or_else(|| dir.parent()).map(Path::to_path_buf);
    Listed { order, files, watch }
}
