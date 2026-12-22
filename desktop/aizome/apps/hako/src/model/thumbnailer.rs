//! Running another program to draw a thumbnail: `ffmpegthumbnailer` for
//! video and music, `aizome-shiori` for PDFs. The file it reads is anyone's,
//! so it gets no input, writes into a folder of its own that is removed
//! afterwards, has limited memory and time, and ends with Hako.

use super::thumbs::{MAX_PIXELS, Maker, NoThumbnail};
use std::ffi::OsString;
use std::fs;
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{ChildStderr, Command, Stdio};
use std::time::{Duration, Instant};

/// How long a program may take over one picture.
const TIME_LIMIT: Duration = Duration::from_secs(10);
/// The memory one may use; 8K HEVC fits (docs/adr/0001).
const ADDRESS_SPACE: libc::rlim_t = 1 << 30;
/// How much of what it says is kept.
const ERRORS_KEPT: usize = 32 << 10;
/// The largest picture read back: more than any size asked for needs.
const OUTPUT_LIMIT: u64 = 32 << 20;

/// Where the programs are.
#[derive(Clone, Debug)]
pub struct Programs {
    pub ffmpegthumbnailer: Option<PathBuf>,
    pub shiori: Option<PathBuf>,
    pub time_limit: Duration,
}

impl Programs {
    /// The installed ones. `HAKO_FFMPEGTHUMBNAILER` and `HAKO_SHIORI` name
    /// others; Shiori is otherwise looked for beside Hako first.
    pub fn from_env() -> Programs {
        let beside = std::env::current_exe().ok().and_then(|p| Some(p.parent()?.join("aizome-shiori")));
        Programs {
            ffmpegthumbnailer: find("HAKO_FFMPEGTHUMBNAILER", None, "ffmpegthumbnailer"),
            shiori: find("HAKO_SHIORI", beside, "aizome-shiori"),
            time_limit: TIME_LIMIT,
        }
    }

    /// No programs: only the pictures Hako decodes itself are made.
    pub fn none() -> Programs {
        Programs { ffmpegthumbnailer: None, shiori: None, time_limit: TIME_LIMIT }
    }
}

fn find(var: &str, beside: Option<PathBuf>, name: &str) -> Option<PathBuf> {
    let named = std::env::var_os(var).map(PathBuf::from);
    if let Some(p) = named.into_iter().chain(beside).find(|p| p.is_file()) {
        return Some(p);
    }
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(name)).find(|p| p.is_file())
}

/// How a program's run ended.
#[derive(Debug, PartialEq, Eq)]
pub enum End {
    Exited(i32),
    Signalled(i32),
    TimedOut,
}

#[derive(Debug)]
pub struct Ran {
    pub end: End,
    /// The first of what it wrote to standard error.
    pub errors: Vec<u8>,
    /// The file it wrote, if it exited with 0 and that is a regular file of
    /// a believable size.
    pub output: Option<Vec<u8>>,
}

/// A folder only this run knows, gone when it's dropped, with whatever the
/// program left in it.
struct Scratch(PathBuf);

impl Scratch {
    fn new(inside: &Path) -> io::Result<Scratch> {
        fs::DirBuilder::new().recursive(true).mode(0o700).create(inside)?;
        let path = std::path::absolute(inside)?.join(format!("hako-{}", crate::fsops::sys::random_word()));
        // Not recursive: a folder already there is never taken over.
        fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Scratch(path))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(e) = fs::remove_dir_all(&self.0) {
            log::warn!("{} couldn't be removed: {e}", self.0.display());
        }
    }
}

/// Run `program` with the arguments `args` gives for the file it is to
/// write, in a new folder inside `inside`, and wait for it on this thread.
pub fn run(
    program: &Path,
    args: impl FnOnce(&Path) -> Vec<OsString>,
    inside: &Path,
    limit: Duration,
) -> io::Result<Ran> {
    let scratch = Scratch::new(inside)?;
    let output = scratch.0.join("picture.png");
    let mut command = Command::new(std::path::absolute(program)?);
    command
        .args(args(&output))
        .current_dir(&scratch.0)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        // Its own group, so that what it starts can be stopped with it.
        .process_group(0);
    let parent = std::process::id();
    // SAFETY: `confine` makes only async-signal-safe calls and allocates
    // nothing.
    unsafe {
        command.pre_exec(move || confine(parent));
    }
    // The death signal follows the thread that starts the program: this one,
    // which stays here until the program is reaped.
    let mut child = command.spawn()?;
    let mut errors = Vec::new();
    let mut pipe = child.stderr.take();
    let waited = watch(child.id(), &mut pipe, &mut errors, limit);
    // Not reaped yet, so the group's number is still this program's.
    // SAFETY: a plain system call.
    unsafe { libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL) };
    let status = child.wait()?;
    let exited = waited?;
    // What was still in the pipe. A process that left the group may hold it
    // open, so only what is there now.
    if let Some(p) = &mut pipe {
        drain(p, &mut errors);
    }
    let end = match status.code() {
        _ if !exited => End::TimedOut,
        Some(code) => End::Exited(code),
        None => End::Signalled(status.signal().unwrap_or(0)),
    };
    let output = if end == End::Exited(0) { read_output(&output)? } else { None };
    Ok(Ran { end, errors, output })
}

/// The limits, set in the child.
fn confine(parent: u32) -> io::Result<()> {
    // SAFETY: a plain system call with constant arguments.
    if unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // Hako ended before the death signal was set.
    // SAFETY: a plain system call.
    if unsafe { libc::getppid() } as u32 != parent {
        return Err(io::Error::from_raw_os_error(libc::ESRCH));
    }
    // SAFETY: a plain system call with constant arguments.
    if unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) } != 0 {
        return Err(io::Error::last_os_error());
    }
    for (resource, most) in [(libc::RLIMIT_AS, ADDRESS_SPACE), (libc::RLIMIT_CORE, 0)] {
        let mut now = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        // SAFETY: `now` is a valid place for the answer.
        if unsafe { libc::getrlimit(resource, &mut now) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // A lower limit already in force can't be raised.
        let most = most.min(now.rlim_max);
        let limit = libc::rlimit { rlim_cur: most, rlim_max: most };
        // SAFETY: `limit` is valid for the call.
        if unsafe { libc::setrlimit(resource, &limit) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Wait for process `pid` for at most `limit`, reading its standard error
/// meanwhile so that it never blocks on a full pipe. Whether it exited.
fn watch(pid: u32, pipe: &mut Option<ChildStderr>, errors: &mut Vec<u8>, limit: Duration) -> io::Result<bool> {
    let started = Instant::now();
    // SAFETY: a plain system call; it gives a new descriptor, or -1.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as libc::pid_t, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call above made it, and nothing else holds it.
    let process = unsafe { OwnedFd::from_raw_fd(fd as i32) };
    if let Some(p) = pipe {
        // SAFETY: a descriptor `p` holds open.
        if unsafe { libc::fcntl(p.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    loop {
        let left = limit.saturating_sub(started.elapsed());
        if left.is_zero() {
            return Ok(false);
        }
        let readable = |fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
        // A negative descriptor is passed over.
        let mut fds = [readable(process.as_raw_fd()), readable(pipe.as_ref().map_or(-1, |p| p.as_raw_fd()))];
        let wait = left.as_millis().saturating_add(1).min(60_000) as i32;
        // SAFETY: `fds` is valid for the length given.
        if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, wait) } < 0 {
            let e = io::Error::last_os_error();
            if e.kind() != io::ErrorKind::Interrupted {
                return Err(e);
            }
            continue;
        }
        if fds[1].revents != 0 && pipe.as_mut().is_some_and(|p| drain(p, errors)) {
            *pipe = None;
        }
        if fds[0].revents != 0 {
            return Ok(true);
        }
    }
}

/// Read what a non-blocking pipe holds, keeping the first [`ERRORS_KEPT`]
/// bytes of all. Whether it's finished with. Bounded, so that the caller
/// looks at the time again however fast it's written to.
fn drain(pipe: &mut impl Read, errors: &mut Vec<u8>) -> bool {
    let mut buf = [0u8; 8192];
    for _ in 0..64 {
        match pipe.read(&mut buf) {
            Ok(0) => return true,
            Ok(n) => errors.extend_from_slice(&buf[..n.min(ERRORS_KEPT - errors.len())]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return e.kind() != io::ErrorKind::WouldBlock,
        }
    }
    false
}

/// A PNG of `file`, at most `size` pixels a side, drawn by the program for
/// its kind in a folder of its own inside `inside`; and what each way that
/// can go wrong means.
pub fn draw(programs: &Programs, maker: Maker, file: &Path, size: u32, inside: &Path) -> Result<Vec<u8>, NoThumbnail> {
    let (program, name) = match maker {
        Maker::Image => return Err(NoThumbnail::NotMade),
        Maker::Video | Maker::Music => (&programs.ffmpegthumbnailer, "ffmpegthumbnailer"),
        Maker::Pdf => (&programs.shiori, "aizome-shiori"),
    };
    let Some(program) = program else { return Err(NoThumbnail::Missing(name)) };
    let file = std::path::absolute(file)?;
    let args = |output: &Path| -> Vec<OsString> {
        let size = OsString::from(size.to_string());
        match maker {
            // `-P file`: nothing in the file can make it open an address.
            Maker::Video | Maker::Music => vec![
                "-i".into(),
                file.clone().into(),
                "-o".into(),
                output.into(),
                "-s".into(),
                size,
                "-c".into(),
                "png".into(),
                "-P".into(),
                "file".into(),
            ],
            _ => vec!["--thumbnail".into(), size, file.clone().into(), output.into()],
        }
    };
    let ran = match run(program, args, inside, programs.time_limit) {
        Ok(ran) => ran,
        Err(e) if e.kind() == io::ErrorKind::NotFound && !program.is_file() => return Err(NoThumbnail::Missing(name)),
        Err(e) => return Err(NoThumbnail::Io(e)),
    };
    let why = |otherwise: String| match last_line(&ran.errors) {
        line if line.is_empty() => format!("{name} {otherwise}"),
        line => format!("{name} {otherwise}: {line}"),
    };
    Err(match ran.end {
        End::Exited(0) => match ran.output {
            Some(png) if png_pixels(&png).is_some_and(|n| n <= MAX_PIXELS) => return Ok(png),
            _ => NoThumbnail::Unfinished(why("drew no usable picture".into())),
        },
        // Shiori's own statuses: a password is needed; the picture couldn't
        // be written, or it was called wrongly.
        End::Exited(3) if maker == Maker::Pdf => NoThumbnail::NoPicture,
        End::Exited(5) if maker == Maker::Pdf => NoThumbnail::Unfinished(why("couldn't write".into())),
        // Music with no cover.
        End::Exited(_)
            if maker == Maker::Music
                && String::from_utf8_lossy(&ran.errors).contains("Could not find video stream") =>
        {
            NoThumbnail::NoPicture
        }
        End::Exited(status) => NoThumbnail::Failed(why(format!("failed with status {status}"))),
        End::Signalled(s @ (libc::SIGSEGV | libc::SIGABRT | libc::SIGBUS | libc::SIGILL | libc::SIGFPE)) => {
            NoThumbnail::Failed(why(format!("crashed with signal {s}")))
        }
        End::Signalled(s) => NoThumbnail::Unfinished(why(format!("was stopped by signal {s}"))),
        End::TimedOut => NoThumbnail::Unfinished(why("took too long".into())),
    })
}

/// The last thing a program said, fit for one line of a log.
fn last_line(errors: &[u8]) -> String {
    let text = String::from_utf8_lossy(errors);
    let line = text.lines().map(str::trim).rfind(|l| !l.is_empty()).unwrap_or_default();
    line.chars().take(200).map(|c| if c.is_control() { ' ' } else { c }).collect()
}

/// How many pixels a PNG says it has, before anything decodes it.
fn png_pixels(png: &[u8]) -> Option<u64> {
    let header = png.strip_prefix(b"\x89PNG\r\n\x1a\n")?;
    if header.get(4..8)? != b"IHDR" {
        return None;
    }
    let side = |at: usize| Some(u64::from(u32::from_be_bytes(header.get(at..at + 4)?.try_into().ok()?)));
    side(8)?.checked_mul(side(12)?)
}

/// Whether an open file is on a network filesystem, where reading enough of
/// it for a picture could take any time. Not knowing counts as being on one.
pub fn on_network(file: &fs::File) -> bool {
    let mut stats = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: `stats` is a valid place for the answer.
    if unsafe { libc::fstatfs(file.as_raw_fd(), stats.as_mut_ptr()) } != 0 {
        return true;
    }
    // SAFETY: the call succeeded, so it's filled in.
    let kind = unsafe { stats.assume_init() }.f_type;
    // The magic numbers of statfs(2): NFS, SMB, CIFS, SMB2, AFS, kAFS, 9p,
    // Ceph; then FUSE, which is as local as what serves it.
    match kind as u32 {
        0x6969 | 0x517b | 0xff53_4d42 | 0xfe53_4d42 | 0x5346_414f | 0x6b41_4653 | 0x0102_1997 | 0x00c3_6400 => true,
        0x6573_5546 => !on_local_fuse(file),
        _ => false,
    }
}

fn on_local_fuse(file: &fs::File) -> bool {
    let Ok(path) = fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd())) else { return false };
    let Ok(mounts) = fs::read_to_string("/proc/self/mountinfo") else { return false };
    // The innermost mount it's under; of two at one place, the later.
    crate::fsops::trash::parse_mountinfo(&mounts)
        .into_iter()
        .filter(|m| path.starts_with(&m.mount_point))
        .max_by_key(|m| m.mount_point.components().count())
        .is_some_and(|m| {
            matches!(
                m.fs_type.as_str(),
                "fuseblk" | "fuse.gocryptfs" | "fuse.encfs" | "fuse.cryfs" | "fuse.mergerfs" | "fuse.bindfs"
            )
        })
}

/// What the program wrote, trusted no further than the file it read.
fn read_output(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let flags = libc::O_NONBLOCK | libc::O_NOFOLLOW;
    let file = match fs::OpenOptions::new().read(true).custom_flags(flags).open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound || e.raw_os_error() == Some(libc::ELOOP) => return Ok(None),
        Err(e) => return Err(e),
    };
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > OUTPUT_LIMIT {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    file.take(OUTPUT_LIMIT).read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}
