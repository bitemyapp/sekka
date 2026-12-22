//! Thumbnails by the freedesktop.org Thumbnail Managing Standard (0.9),
//! shared with every other program that keeps them:
//!
//! - in `$XDG_CACHE_HOME/thumbnails/normal` (at most 128 pixels square)
//!   and `large` (256), each named by the MD5 of the file's URI, as a PNG
//!   whose text chunks say whose thumbnail it is (`Thumb::URI`) and of
//!   which version (`Thumb::MTime`, the file's modification time, and
//!   `Thumb::Size`); a thumbnail whose file has changed since is made
//!   again;
//! - written beside and renamed into place, readable only by the person
//!   (the folders `0700`, the files `0600`);
//! - a file that can't be made into a picture gets a mark in
//!   `fail/aizome-hako`, so it isn't tried again until it changes.
//!
//! Thumbnails are made only of regular files with something in them, not
//! of files in the thumbnail folders themselves, nor of very large images
//! or PDFs. Hako decodes images itself; video, music and PDFs are drawn by
//! other programs ([`super::thumbnailer`]), and not on network filesystems.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{self, BufReader, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

#[cfg(feature = "gui")]
use super::thumbnailer::{self, Programs};
use super::uri::file_uri;

/// The sizes, in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ThumbSize {
    Normal,
    Large,
}

impl ThumbSize {
    pub fn pixels(self) -> u32 {
        match self {
            ThumbSize::Normal => 128,
            ThumbSize::Large => 256,
        }
    }

    fn dir(self) -> &'static str {
        match self {
            ThumbSize::Normal => "normal",
            ThumbSize::Large => "large",
        }
    }
}

/// Images larger than this many bytes aren't thumbnailed.
pub const MAX_FILE: u64 = 64 << 20;
/// Nor of more pixels than this.
pub const MAX_PIXELS: u64 = 80_000_000;

const PROGRAM: &str = "aizome-hako";

/// A thumbnail cache.
#[derive(Clone, Debug)]
pub struct Thumbnails {
    pub root: PathBuf,
}

impl Thumbnails {
    /// The person's: `$XDG_CACHE_HOME/thumbnails`.
    pub fn from_env() -> Thumbnails {
        Thumbnails { root: crate::xdg_dir("XDG_CACHE_HOME", ".cache").join("thumbnails") }
    }

    fn name(uri: &str) -> String {
        format!("{:x}.png", md5::compute(uri.as_bytes()))
    }

    /// Where `uri`'s thumbnail of `size` is (or would be).
    pub fn path(&self, uri: &str, size: ThumbSize) -> PathBuf {
        self.root.join(size.dir()).join(Self::name(uri))
    }

    fn fail_path(&self, uri: &str) -> PathBuf {
        self.root.join("fail").join(PROGRAM).join(Self::name(uri))
    }

    /// Whether a file is one of the cache's own.
    pub fn is_cached_file(&self, file: &Path) -> bool {
        file.starts_with(&self.root)
    }

    /// A thumbnail of `file` (modified at `mtime`, `file_size` bytes long)
    /// that's up to date, if there is one.
    pub fn lookup(&self, file: &Path, mtime: i64, file_size: u64, size: ThumbSize) -> Option<PathBuf> {
        let uri = file_uri(file);
        let p = self.path(&uri, size);
        is_valid(&p, &uri, mtime, file_size).then_some(p)
    }

    /// Whether making `file`'s thumbnail failed since it last changed.
    pub fn failed(&self, file: &Path, mtime: i64, file_size: u64) -> bool {
        let uri = file_uri(file);
        is_valid(&self.fail_path(&uri), &uri, mtime, file_size)
    }

    /// Keep a thumbnail made from straight RGBA pixels (scaled down to
    /// fit `size`).
    #[allow(clippy::too_many_arguments)]
    pub fn save(
        &self,
        file: &Path,
        mtime: i64,
        file_size: u64,
        mime: &str,
        rgba: &[u8],
        width: u32,
        height: u32,
        size: ThumbSize,
    ) -> io::Result<PathBuf> {
        let uri = file_uri(file);
        let (px, w, h) = scale_to_fit(rgba, width, height, size.pixels());
        let p = self.path(&uri, size);
        let mut text = vec![
            ("Thumb::URI", uri.clone()),
            ("Thumb::MTime", mtime.to_string()),
            ("Thumb::Size", file_size.to_string()),
            ("Software", "Aizome Hako".to_owned()),
        ];
        // The original's size, which for other kinds isn't the picture's.
        if maker(mime) == Some(Maker::Image) {
            text.push(("Thumb::Image::Width", width.to_string()));
            text.push(("Thumb::Image::Height", height.to_string()));
        }
        if !mime.is_empty() {
            text.push(("Thumb::Mime", mime.to_owned()));
        }
        write_png(&p, &px, w, h, &text)?;
        Ok(p)
    }

    /// Mark `file` as failing (until it changes).
    pub fn save_failure(&self, file: &Path, mtime: i64, file_size: u64) -> io::Result<()> {
        let uri = file_uri(file);
        write_png(
            &self.fail_path(&uri),
            &[0, 0, 0, 0],
            1,
            1,
            &[
                ("Thumb::URI", uri.clone()),
                ("Thumb::MTime", mtime.to_string()),
                ("Thumb::Size", file_size.to_string()),
                ("Software", "Aizome Hako".into()),
            ],
        )
    }
}

/// Whether the PNG at `p` is `uri`'s at `mtime` and `file_size`. The size
/// tells apart two writes within one second; a thumbnail that doesn't say
/// it (another program's needn't) goes by the time alone.
fn is_valid(p: &Path, uri: &str, mtime: i64, file_size: u64) -> bool {
    let text = read_text(p);
    text.get("Thumb::URI").is_some_and(|u| u == uri)
        && text.get("Thumb::MTime").and_then(|m| m.parse::<i64>().ok()) == Some(mtime)
        && text.get("Thumb::Size").is_none_or(|s| s.parse() == Ok(file_size))
}

/// Open `file` to read it, only if it's a regular file (or a link to one):
/// a pipe would hang its reader, and a device may never end. What's asked
/// is the file opened, which can't be swapped for another afterwards.
pub fn open_regular(file: &Path) -> io::Result<(fs::File, fs::Metadata)> {
    // Non-blocking, so that opening a pipe doesn't wait for its writer.
    let f = OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(file)?;
    let meta = f.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a regular file"));
    }
    Ok((f, meta))
}

/// The bytes of a file opened by [`open_regular`], at most `limit`.
pub fn read_at_most(f: fs::File, limit: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    f.take(limit).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// A PNG's text chunks (those before its pixels).
pub fn read_text(p: &Path) -> HashMap<String, String> {
    let Ok(f) = fs::File::open(p) else { return HashMap::new() };
    let Ok(reader) = png::Decoder::new(BufReader::new(f)).read_info() else { return HashMap::new() };
    let info = reader.info();
    let mut out: HashMap<String, String> =
        info.uncompressed_latin1_text.iter().map(|c| (c.keyword.clone(), c.text.clone())).collect();
    for c in &info.utf8_text {
        if let Ok(t) = c.get_text() {
            out.insert(c.keyword.clone(), t);
        }
    }
    out
}

/// Write a PNG beside `p`, private, and rename it into place.
fn write_png(p: &Path, rgba: &[u8], w: u32, h: u32, text: &[(&str, String)]) -> io::Result<()> {
    let dir = p.parent().unwrap_or(Path::new("/"));
    fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let tmp = dir.join(format!(
        ".{}.{}",
        p.file_name().unwrap_or_default().to_string_lossy(),
        crate::fsops::sys::random_word()
    ));
    let result = (|| -> io::Result<()> {
        let mut bytes = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut bytes, w, h);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            for (k, v) in text {
                enc.add_text_chunk((*k).to_owned(), v.clone()).map_err(io::Error::other)?;
            }
            let mut writer = enc.write_header().map_err(io::Error::other)?;
            writer.write_image_data(rgba).map_err(io::Error::other)?;
            writer.finish().map_err(io::Error::other)?;
        }
        let mut f = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
        f.write_all(&bytes)?;
        Ok(())
    })();
    match result {
        Ok(()) => fs::rename(&tmp, p),
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            Err(e)
        }
    }
}

/// Straight RGBA pixels scaled down (by averaging boxes of them, alpha
/// weighted) to fit `max` square; never up.
pub fn scale_to_fit(rgba: &[u8], w: u32, h: u32, max: u32) -> (Vec<u8>, u32, u32) {
    if w <= max && h <= max {
        return (rgba.to_vec(), w, h);
    }
    let k = (max as f64 / w as f64).min(max as f64 / h as f64);
    let (nw, nh) = (((w as f64 * k).round() as u32).max(1), ((h as f64 * k).round() as u32).max(1));
    let mut out = vec![0u8; (nw * nh * 4) as usize];
    for y in 0..nh {
        let (y0, y1) =
            ((y as u64 * h as u64 / nh as u64) as u32, (((y + 1) as u64 * h as u64).div_ceil(nh as u64)) as u32);
        for x in 0..nw {
            let (x0, x1) =
                ((x as u64 * w as u64 / nw as u64) as u32, (((x + 1) as u64 * w as u64).div_ceil(nw as u64)) as u32);
            let (mut r, mut g, mut b, mut a, mut n) = (0u64, 0u64, 0u64, 0u64, 0u64);
            for sy in y0..y1.min(h) {
                let row = (sy * w) as usize * 4;
                for sx in x0..x1.min(w) {
                    let i = row + sx as usize * 4;
                    let al = rgba[i + 3] as u64;
                    r += rgba[i] as u64 * al;
                    g += rgba[i + 1] as u64 * al;
                    b += rgba[i + 2] as u64 * al;
                    a += al;
                    n += 1;
                }
            }
            let o = ((y * nw + x) * 4) as usize;
            if let (Some(r), Some(g), Some(b)) = (r.checked_div(a), g.checked_div(a), b.checked_div(a)) {
                out[o] = r as u8;
                out[o + 1] = g as u8;
                out[o + 2] = b as u8;
            }
            out[o + 3] = (a / n.max(1)) as u8;
        }
    }
    (out, nw, nh)
}

/// Who draws the picture of a kind of file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Maker {
    /// Hako's own codecs.
    Image,
    /// `ffmpegthumbnailer`.
    Video,
    /// `ffmpegthumbnailer` too: the cover, if the file has one. Also the
    /// containers that may hold sound alone.
    Music,
    /// `aizome-shiori`.
    Pdf,
}

impl Maker {
    /// The largest file a picture is made of.
    pub fn size_limit(self) -> u64 {
        match self {
            Maker::Image => MAX_FILE,
            // Read only as far as the frame wants.
            Maker::Video | Maker::Music => u64::MAX,
            // Shiori reads the whole file.
            Maker::Pdf => 256 << 20,
        }
    }
}

/// Who draws files of `mime`, if anyone.
pub fn maker(mime: &str) -> Option<Maker> {
    Some(match mime {
        "image/png"
        | "image/jpeg"
        | "image/gif"
        | "image/webp"
        | "image/bmp"
        | "image/tiff"
        | "image/x-icon"
        | "image/vnd.microsoft.icon"
        | "image/apng" => Maker::Image,
        "application/pdf" => Maker::Pdf,
        // Playlists name other files.
        "audio/x-mpegurl" | "audio/x-scpls" | "audio/x-ms-asx" | "audio/x-iriver-pla" | "audio/x-amzxml"
        | "video/vnd.mpegurl" => return None,
        "application/ogg"
        | "application/annodex"
        | "application/x-matroska"
        | "application/mxf"
        | "application/vnd.ms-asf"
        | "application/vnd.rn-realmedia" => Maker::Music,
        m if m.starts_with("video/") => Maker::Video,
        m if m.starts_with("audio/") => Maker::Music,
        _ => return None,
    })
}

/// Whether Hako makes thumbnails of files of `mime`.
pub fn can_thumbnail(mime: &str) -> bool {
    maker(mime).is_some()
}

/// Why there is no thumbnail.
#[derive(Debug)]
pub enum NoThumbnail {
    /// Nothing went wrong: none is made of such a file (not a regular one,
    /// empty, too large, on a network filesystem, one of the cache's own),
    /// or it's marked as failing.
    NotMade,
    /// The file has no picture to show (music without a cover, a locked
    /// PDF). It's marked, without a warning.
    NoPicture,
    /// The file couldn't be made into a picture: it's marked, unless it
    /// changed while that was tried.
    Failed(String),
    /// Trying didn't finish, which may not be the file's fault (it took too
    /// long, was stopped, or wrote nothing): nothing is marked.
    Unfinished(String),
    /// The program that draws such files isn't there: said once, and
    /// nothing is marked.
    Missing(&'static str),
    /// Not the file's fault (it couldn't be opened or read, the program
    /// couldn't be started, or the cache couldn't be written): nothing is
    /// marked.
    Io(io::Error),
}

impl From<io::Error> for NoThumbnail {
    fn from(e: io::Error) -> NoThumbnail {
        NoThumbnail::Io(e)
    }
}

/// Make (or find) `file`'s thumbnails: the large one's path. Failures are
/// logged. It waits for the program that draws it, so not for the thread
/// that draws the windows.
#[cfg(feature = "gui")]
pub fn make(cache: &Thumbnails, programs: &Programs, file: &Path, mime: &str) -> Result<PathBuf, NoThumbnail> {
    let made = make_quietly(cache, programs, file, mime);
    if let Err(why) = &made {
        log_failure(file, why);
    }
    made
}

/// A picture of a video, music file or PDF at `size` pixels a side, not
/// kept: what Quick Look shows. Waits as [`make`] does.
#[cfg(feature = "gui")]
pub fn draw_uncached(
    cache: &Thumbnails,
    programs: &Programs,
    file: &Path,
    mime: &str,
    size: u32,
) -> Result<aizome_kit::Image, NoThumbnail> {
    let drawn = (|| {
        let maker = maker(mime).filter(|&m| m != Maker::Image).ok_or(NoThumbnail::NotMade)?;
        let (opened, meta) = open_to_draw(file)?;
        draw(cache, programs, file, opened, &meta, maker, size)
    })();
    if let Err(why) = &drawn {
        log_failure(file, why);
    }
    drawn
}

#[cfg(feature = "gui")]
fn log_failure(file: &Path, why: &NoThumbnail) {
    use std::sync::Mutex;
    static MISSING: Mutex<Vec<&str>> = Mutex::new(Vec::new());
    match why {
        NoThumbnail::NotMade | NoThumbnail::NoPicture => {}
        NoThumbnail::Failed(why) | NoThumbnail::Unfinished(why) => {
            log::warn!("thumbnail of {}: {why}", file.display());
        }
        NoThumbnail::Missing(program) => {
            let mut said = MISSING.lock().unwrap_or_else(|e| e.into_inner());
            if !said.contains(program) {
                said.push(program);
                log::warn!("{program} isn't installed: no thumbnails of what it draws");
            }
        }
        NoThumbnail::Io(e) => log::warn!("thumbnail of {}: {e}", file.display()),
    }
}

#[cfg(feature = "gui")]
fn open_to_draw(file: &Path) -> Result<(fs::File, fs::Metadata), NoThumbnail> {
    match open_regular(file) {
        Err(e) if e.kind() == io::ErrorKind::InvalidInput => Err(NoThumbnail::NotMade),
        opened => Ok(opened?),
    }
}

/// Draw the picture, if one may be made of the file, and mark the file if
/// it's one that has none.
#[cfg(feature = "gui")]
fn draw(
    cache: &Thumbnails,
    programs: &Programs,
    file: &Path,
    opened: fs::File,
    meta: &fs::Metadata,
    maker: Maker,
    size: u32,
) -> Result<aizome_kit::Image, NoThumbnail> {
    use std::os::unix::fs::MetadataExt;
    let (mtime, len) = (meta.mtime(), meta.len());
    if cache.is_cached_file(file)
        || len == 0
        || len > maker.size_limit()
        || cache.failed(file, mtime, len)
        || (maker != Maker::Image && thumbnailer::on_network(&opened))
    {
        return Err(NoThumbnail::NotMade);
    }
    let decode = |bytes: Vec<u8>| {
        let img = aizome_kit::Image::decode(bytes)?;
        let (w, h) = img.pixel_size();
        (u64::from(w) * u64::from(h) <= MAX_PIXELS).then_some(img)
    };
    let drawn = match maker {
        Maker::Image => decode(read_at_most(opened, MAX_FILE)?)
            .ok_or_else(|| NoThumbnail::Failed("not a picture that can be decoded, or too large".into())),
        _ => thumbnailer::draw(programs, maker, file, size, &cache.root).and_then(|png| {
            decode(png).ok_or_else(|| NoThumbnail::Unfinished("the picture drawn can't be decoded".into()))
        }),
    };
    if matches!(drawn, Err(NoThumbnail::NoPicture | NoThumbnail::Failed(_)))
        // A file that changed meanwhile (a download still arriving) isn't
        // the one that failed: no mark, so it's tried again.
        && fs::metadata(file).is_ok_and(|m| m.mtime() == mtime && m.len() == len)
    {
        cache.save_failure(file, mtime, len)?;
    }
    drawn
}

#[cfg(feature = "gui")]
fn make_quietly(cache: &Thumbnails, programs: &Programs, file: &Path, mime: &str) -> Result<PathBuf, NoThumbnail> {
    use std::os::unix::fs::MetadataExt;
    let maker = maker(mime).ok_or(NoThumbnail::NotMade)?;
    let (opened, meta) = open_to_draw(file)?;
    if let Some(p) = cache.lookup(file, meta.mtime(), meta.len(), ThumbSize::Large) {
        return Ok(p);
    }
    let img = draw(cache, programs, file, opened, &meta, maker, ThumbSize::Large.pixels())?;
    let (w, h) = img.pixel_size();
    let px = img.to_rgba8().ok_or_else(|| NoThumbnail::Failed("the picture can't be decoded".into()))?;
    let (mtime, len) = (meta.mtime(), meta.len());
    let large = cache.save(file, mtime, len, mime, &px, w, h, ThumbSize::Large)?;
    let _ = cache.save(file, mtime, len, mime, &px, w, h, ThumbSize::Normal);
    Ok(large)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsops::testing::TempDir;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    #[test]
    fn names_by_the_md5_of_the_uri() {
        let c = Thumbnails { root: PathBuf::from("/c/thumbnails") };
        // The spec's own example.
        let p = c.path("file:///home/jens/photos/me.png", ThumbSize::Normal);
        assert_eq!(p, PathBuf::from("/c/thumbnails/normal/c6ee772d9e49320e97ec29a7eb5b1697.png"));
    }

    #[test]
    fn saves_finds_and_invalidates() {
        let t = TempDir::new("thumbs");
        let c = Thumbnails { root: t.join("cache/thumbnails") };
        let file = t.file("pic.png", "not really a png");
        let mtime = fs::metadata(&file).unwrap().mtime();
        // A 300 × 150 gradient.
        let (w, h) = (300u32, 150u32);
        let px: Vec<u8> = (0..w * h).flat_map(|i| [(i % w) as u8, (i / w) as u8, 128, 255]).collect();
        let saved = c.save(&file, mtime, 16, "image/png", &px, w, h, ThumbSize::Large).unwrap();
        assert_eq!(c.lookup(&file, mtime, 16, ThumbSize::Large), Some(saved.clone()));
        assert_eq!(c.lookup(&file, mtime + 1, 16, ThumbSize::Large), None, "a changed file's thumbnail is stale");
        assert_eq!(c.lookup(&file, mtime, 16, ThumbSize::Normal), None);
        let text = read_text(&saved);
        assert_eq!(text.get("Thumb::Size").map(String::as_str), Some("16"));
        assert_eq!(fs::metadata(&saved).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::metadata(saved.parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);
        let img = png::Decoder::new(BufReader::new(fs::File::open(&saved).unwrap())).read_info().unwrap();
        assert_eq!((img.info().width, img.info().height), (256, 128));
        assert!(!c.failed(&file, mtime, 16));
        c.save_failure(&file, mtime, 16).unwrap();
        assert!(c.failed(&file, mtime, 16));
        assert!(!c.failed(&file, mtime + 5, 16));
    }

    #[test]
    fn scales_by_averaging() {
        // 4 × 2: left half black, right half white; to 2 × 1.
        let px: Vec<u8> = (0..8).flat_map(|i| if i % 4 < 2 { [0, 0, 0, 255] } else { [255, 255, 255, 255] }).collect();
        let (out, w, h) = scale_to_fit(&px, 4, 2, 2);
        assert_eq!((w, h), (2, 1));
        assert_eq!(out, vec![0, 0, 0, 255, 255, 255, 255, 255]);
        let (same, w, h) = scale_to_fit(&px, 4, 2, 128);
        assert_eq!((w, h, same.len()), (4, 2, 32), "never up");
        // Transparent pixels don't darken their neighbours.
        let px = vec![255, 0, 0, 255, 0, 0, 0, 0];
        let (out, _, _) = scale_to_fit(&px, 2, 1, 1);
        assert_eq!(&out[..3], &[255, 0, 0]);
        assert_eq!(out[3], 127);
    }
}
