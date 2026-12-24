//! `aizome-shiori --thumbnail SIZE INPUT OUTPUT`: a PNG of a document's
//! first page on white, its longer side SIZE pixels, for file managers to
//! show in place of an icon. It runs before anything of the interface and
//! ends when the picture is written, confined as the worker is (`worker.rs`)
//! but with less memory: a picture isn't worth much of it.
//!
//! It exits with 0 when done, `NEEDS_PASSWORD` for a locked document,
//! `UNREADABLE` when the file or its first page can't be read or drawn, and
//! `FAILED` for wrong arguments or an OUTPUT it can't write. Whatever the
//! failure, it says why in a line on stderr and leaves nothing at OUTPUT.

use std::any::Any;
use std::ffi::OsString;
use std::io::{self, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

use crate::protocol::{OpenError, TileKey};
use crate::worker::{Doc, confine};

/// The document wants a password. Neither this nor `UNREADABLE` is 1, 2 or
/// 101, which shells, usage errors and panics end with: a caller tells these
/// two apart from each other and from everything else.
pub const NEEDS_PASSWORD: i32 = 3;
/// The file isn't a PDF that can be read, or its first page can't be drawn.
pub const UNREADABLE: i32 = 4;
/// The arguments are wrong, or OUTPUT can't be written.
pub const FAILED: i32 = 5;

/// The most memory it may map.
const ADDRESS_SPACE: u64 = 1 << 30;

/// The largest SIZE: far more than any icon.
const MOST_PIXELS: u32 = 2048;

/// Page sides in points outside these are a damaged or hostile document's,
/// not a page's (Acrobat stops at 14,400; maps go further).
const SIDES: std::ops::RangeInclusive<f64> = 0.01..=1_000_000.0;

/// The whole of the mode, given the arguments after `--thumbnail`; its exit
/// status.
pub fn run(args: &[OsString]) -> i32 {
    let parsed = match args {
        [size, input, output] => size
            .to_str()
            .and_then(|s| s.parse().ok())
            .filter(|s| (1..=MOST_PIXELS).contains(s))
            .map(|s| (s, Path::new(input), Path::new(output))),
        _ => None,
    };
    let Some((size, input, output)) = parsed else {
        return fail(FAILED, &format!("usage: aizome-shiori --thumbnail SIZE(1..={MOST_PIXELS}) INPUT OUTPUT"));
    };
    confine(ADDRESS_SPACE);
    // A panic is reported below, in one line, not by the default hook.
    std::panic::set_hook(Box::new(|_| {}));
    let png = match catch_unwind(AssertUnwindSafe(|| first_page(input, size))) {
        Ok(Ok(png)) => png,
        Ok(Err((status, why))) => return fail(status, &format!("{input:?}: {why}")),
        Err(panic) => return fail(UNREADABLE, &format!("{input:?}: reading it panicked: {}", message(&*panic))),
    };
    match write_whole(output, &png) {
        Ok(()) => 0,
        Err(e) => fail(FAILED, &format!("{output:?}: {e}")),
    }
}

fn fail(status: i32, why: &str) -> i32 {
    eprintln!("aizome-shiori: {}", why.replace('\n', " "));
    status
}

fn message(panic: &(dyn Any + Send)) -> &str {
    panic.downcast_ref::<&str>().copied().or_else(|| panic.downcast_ref::<String>().map(String::as_str)).unwrap_or("?")
}

/// Page one of `input` as PNG bytes, or the exit status and reason.
fn first_page(input: &Path, size: u32) -> Result<Vec<u8>, (i32, String)> {
    let unreadable = |why: &str| (UNREADABLE, why.to_owned());
    let mut doc = Doc::load(input, None).map_err(|e| match e {
        OpenError::Password { .. } => (NEEDS_PASSWORD, "it needs a password".to_owned()),
        OpenError::Io(why) | OpenError::Format(why) | OpenError::Worker(why) => (UNREADABLE, why),
    })?;
    let page = doc.pdf.pages().first().ok_or_else(|| unreadable("it has no pages"))?;
    // Asked of the box itself: `render_dimensions` puts A4 in the place of
    // an empty one.
    let area = page.intersected_crop_box();
    if !SIDES.contains(&area.width()) || !SIDES.contains(&area.height()) {
        return Err(unreadable("its first page has an impossible size"));
    }
    let (w, h) = page.render_dimensions();
    let scale = f64::from(size) / f64::from(w.max(h));
    let side = |points: f32| ((f64::from(points) * scale).round() as u32).clamp(1, size);
    let (w, h) = (side(w), side(h));
    let key = TileKey { page: 0, size: (w, h), at: (0, 0), w, h };
    let pixmap = doc.draw(&key).ok_or_else(|| unreadable("its first page couldn't be drawn"))?;
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, w, h);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .and_then(|mut writer| {
            writer.write_image_data(pixmap.data_as_u8_slice())?;
            writer.finish()
        })
        .map_err(|e| (FAILED, e.to_string()))?;
    Ok(out)
}

/// Write `bytes` to `output` in one step, through a file beside it, so a
/// full disk or a kill leaves no half a picture there.
fn write_whole(output: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut part = output.as_os_str().to_owned();
    part.push(format!(".{}.part", std::process::id()));
    let part = Path::new(&part);
    let mut file = std::fs::File::create_new(part)?;
    let written = file.write_all(bytes).and_then(|()| std::fs::rename(part, output));
    if written.is_err() {
        let _ = std::fs::remove_file(part);
    }
    written
}
