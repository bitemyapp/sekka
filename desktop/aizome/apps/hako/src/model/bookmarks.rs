//! The folders the person added to the sidebar, kept in GTK's bookmarks
//! file, which other programs read and write too: a `URI[ label]` a line.
//! Every line Hako doesn't mean to change is kept byte for byte.

use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use super::places::{Place, PlaceKind};
use super::uri;

/// Held over each read and each change, so that two changes at once can't
/// lose one.
static FILE: Mutex<()> = Mutex::new(());

/// What the file listed when read.
#[derive(Clone, Debug)]
pub struct Listed {
    /// Higher for a later read, whichever arrives first.
    pub order: u64,
    /// The folders bookmarked that are there now.
    pub places: Vec<Place>,
    /// The folder to watch for changes: the file's (where the file is a
    /// link, the link's), or, until there is one, the folder above.
    pub watch: Option<PathBuf>,
}

/// Read `file` and look for the folders in it (none, if there's no file).
pub fn read(file: &Path) -> Listed {
    static READS: AtomicU64 = AtomicU64::new(0);
    let (order, text) = {
        let _held = FILE.lock().unwrap_or_else(PoisonError::into_inner);
        (READS.fetch_add(1, Ordering::Relaxed) + 1, std::fs::read(file))
    };
    let text = text.unwrap_or_else(|e| {
        if e.kind() != io::ErrorKind::NotFound {
            log::warn!("{}: {e}", file.display());
        }
        Vec::new()
    });
    let mut places: Vec<Place> = Vec::new();
    for line in text.split(|&b| b == b'\n') {
        let Some((path, label)) = bookmark(line) else { continue };
        if !path.is_dir() || places.iter().any(|p| p.path == path) {
            continue;
        }
        let name = label.unwrap_or_else(|| {
            path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string())
        });
        places.push(Place { name, path, kind: PlaceKind::Folder });
    }
    let dir = file.parent();
    let watch = dir.filter(|d| d.is_dir()).or_else(|| dir.and_then(Path::parent)).map(Path::to_path_buf);
    Listed { order, places, watch }
}

/// The folder a line bookmarks and its label, if it's a `file:` address.
fn bookmark(line: &[u8]) -> Option<(PathBuf, Option<String>)> {
    let line = line.trim_ascii_end();
    let (address, label) = match line.iter().position(|&b| b == b' ') {
        Some(i) => (&line[..i], Some(&line[i + 1..])),
        None => (line, None),
    };
    let path = uri::path_of(std::str::from_utf8(address).ok()?)?;
    let label = label.filter(|l| !l.is_empty()).map(|l| String::from_utf8_lossy(l).into_owned());
    Some((path, label))
}

/// Bookmark `folder`, on a line of its own at the end.
pub fn add(file: &Path, folder: &Path) -> io::Result<()> {
    change(file, |text| {
        let mut out = text.to_vec();
        if text.split(|&b| b == b'\n').any(|l| bookmark(l).is_some_and(|(p, _)| p == folder)) {
            return out;
        }
        // A file that didn't end its last line still doesn't.
        let open = !out.is_empty() && !out.ends_with(b"\n");
        if open {
            out.push(b'\n');
        }
        out.extend_from_slice(uri::file_uri(folder).as_bytes());
        if !open {
            out.push(b'\n');
        }
        out
    })
}

/// Drop the lines that bookmark `folder`.
pub fn remove(file: &Path, folder: &Path) -> io::Result<()> {
    change(file, |text| {
        let mut out = Vec::with_capacity(text.len());
        for line in text.split_inclusive(|&b| b == b'\n') {
            if bookmark(line).is_none_or(|(p, _)| p != folder) {
                out.extend_from_slice(line);
            } else if !line.ends_with(b"\n") && out.ends_with(b"\n") {
                out.pop();
            }
        }
        out
    })
}

/// Read the file again, edit it, and put the result in its place whole:
/// written beside it, with its permissions, then renamed over it. A link is
/// followed, and stays.
fn change(file: &Path, edit: impl FnOnce(&[u8]) -> Vec<u8>) -> io::Result<()> {
    let _held = FILE.lock().unwrap_or_else(PoisonError::into_inner);
    let real = followed(file)?;
    let (old, permissions) = match std::fs::read(&real) {
        Ok(old) => (old, Some(std::fs::metadata(&real)?.permissions())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (Vec::new(), None),
        Err(e) => return Err(e),
    };
    let new = edit(&old);
    if new == old {
        return Ok(());
    }
    // A rename would replace a file its owner made read-only.
    if permissions.as_ref().is_some_and(std::fs::Permissions::readonly) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let dir = real.parent().ok_or(io::ErrorKind::InvalidInput)?;
    std::fs::create_dir_all(dir)?;
    let mut name = std::ffi::OsStr::from_bytes(b".").to_os_string();
    name.push(real.file_name().ok_or(io::ErrorKind::InvalidInput)?);
    name.push(format!(".hako-{}", std::process::id()));
    let beside = dir.join(name);
    let written = std::fs::File::create(&beside).and_then(|mut f| {
        if let Some(p) = permissions {
            f.set_permissions(p)?;
        }
        f.write_all(&new)?;
        f.sync_all()?;
        std::fs::rename(&beside, &real)
    });
    if written.is_err() {
        let _ = std::fs::remove_file(&beside);
    }
    written
}

/// Where `file` leads, link after link; the last one needn't exist.
fn followed(file: &Path) -> io::Result<PathBuf> {
    let mut at = file.to_path_buf();
    // As many as the kernel follows.
    for _ in 0..40 {
        match std::fs::read_link(&at) {
            Ok(to) => at = at.parent().unwrap_or(Path::new("/")).join(to),
            Err(e) if matches!(e.kind(), io::ErrorKind::InvalidInput | io::ErrorKind::NotFound) => return Ok(at),
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::from_raw_os_error(libc::ELOOP))
}
