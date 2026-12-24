//! Making a new file.

use std::ffi::OsStr;
use std::fs::{File, OpenOptions, Permissions};
use std::io;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use super::{names, sys};

/// Make a file in `dir`, empty or a copy of `template`, named `name` (or
/// `name 2`… where that is taken), and say where. Nothing is replaced, and
/// nothing appears half-made: a copy is written under a temporary name and
/// renamed once it's whole, and one that fails is removed. A copy has the
/// template's permissions, and its owner can always write it, though a
/// template may be read-only.
pub fn new_file(dir: &Path, name: &OsStr, template: Option<&Path>) -> io::Result<PathBuf> {
    let Some(template) = template else {
        return under_free_name(dir, name, |path| create(path, 0o666).map(drop));
    };
    // Opened first, so that nothing is made where it can't be read. Without
    // blocking: it may have turned into a pipe since it was listed.
    let from = OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(template)?;
    let meta = from.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "the template isn't a file"));
    }
    let part = dir.join(names::partial_name(name));
    // Private until it has the template's permissions.
    let to = create(&part, 0o600)?;
    fill(from, to, meta.permissions().mode())
        .and_then(|()| under_free_name(dir, name, |path| sys::rename_noreplace(&part, path)))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&part);
        })
}

fn create(path: &Path, mode: u32) -> io::Result<File> {
    OpenOptions::new().write(true).create_new(true).mode(mode).open(path)
}

/// Have `put` make `name`, or the next free one, and say which it was.
fn under_free_name(dir: &Path, name: &OsStr, put: impl Fn(&Path) -> io::Result<()>) -> io::Result<PathBuf> {
    loop {
        let path = dir.join(names::free_name(dir, name, false));
        match put(&path) {
            // Taken since it was looked for.
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            done => return done.map(|()| path),
        }
    }
}

fn fill(mut from: File, mut to: File, mode: u32) -> io::Result<()> {
    sys::copy_contents(&mut from, &mut to, &mut |_| Ok(()))?;
    // Without set-user and set-group.
    to.set_permissions(Permissions::from_mode(mode & 0o1777 | 0o600))
}
