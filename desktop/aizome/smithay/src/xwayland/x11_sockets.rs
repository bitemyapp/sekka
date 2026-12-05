use std::{
    io::{Read, Write},
    os::fd::{AsFd, BorrowedFd},
    os::unix::net::UnixStream,
};

use tracing::{debug, info, warn};

use rustix::{io::Errno, net::SocketAddrUnix};

/// Pre-bound X11 listening sockets and their display lock.
///
/// Can be prepared ahead of time (for lazy socket-activated `Xwayland` startup)
/// and later handed to [`crate::xwayland::XWayland::spawn_with_sockets`].
#[derive(Debug)]
pub struct XWaylandSockets {
    lock: X11Lock,
    sockets: Vec<UnixStream>,
}

impl XWaylandSockets {
    /// Reserve a free X11 display slot (or a specific `display`), bind its
    /// Unix filesystem socket (and optional Linux abstract socket), and listen
    /// on them without spawning `Xwayland` yet.
    pub fn prepare(display: Option<u32>, open_abstract_socket: bool) -> std::io::Result<Self> {
        let (lock, sockets) = prepare_x11_sockets(display, open_abstract_socket)?;
        Ok(Self { lock, sockets })
    }

    /// The reserved X11 display number (`:N`).
    pub fn display_number(&self) -> u32 {
        self.lock.display_number()
    }

    /// Borrowed listening socket descriptors that become readable when the
    /// first X11 client connects (suitable for calloop socket activation).
    pub fn listen_fds(&self) -> impl Iterator<Item = BorrowedFd<'_>> {
        self.sockets.iter().map(|s| s.as_fd())
    }

    pub(crate) fn into_parts(self) -> (X11Lock, Vec<UnixStream>) {
        (self.lock, self.sockets)
    }
}

/// Find a free X11 display slot and setup
pub(crate) fn prepare_x11_sockets(
    display: Option<u32>,
    open_abstract_socket: bool,
) -> Result<(X11Lock, Vec<UnixStream>), std::io::Error> {
    match display {
        Some(d) => {
            if let Ok(lock) = X11Lock::grab(d) {
                // we got a lockfile, try and create the socket
                match open_x11_sockets_for_display(d, open_abstract_socket) {
                    Ok(sockets) => return Ok((lock, sockets)),
                    Err(err) => return Err(std::io::Error::from(err)),
                };
            }
        }
        None => {
            for d in 0..33 {
                // if fails, try the next one
                if let Ok(lock) = X11Lock::grab(d) {
                    // we got a lockfile, try and create the socket
                    match open_x11_sockets_for_display(d, open_abstract_socket) {
                        Ok(sockets) => return Ok((lock, sockets)),
                        Err(err) => warn!(display = d, "Failed to create sockets: {err}"),
                    }
                }
            }
            // If we reach here, all values from 0 to 32 failed
            // we need to stop trying at some point
        }
    }

    Err(std::io::Error::new(
        std::io::ErrorKind::AddrInUse,
        "Could not find a free socket for the XServer.",
    ))
}

#[derive(Debug)]
pub(crate) struct X11Lock {
    display: u32,
}

impl X11Lock {
    /// Try to grab a lockfile for given X display number (bounded iterative retries).
    fn grab(number: u32) -> Result<X11Lock, ()> {
        let filename = format!("/tmp/.X{number}-lock");
        for _attempt in 0..3 {
            debug!(display = number, "Attempting to acquire an X11 display lock");
            let lockfile = ::std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&filename);
            match lockfile {
                Ok(mut file) => {
                    let ret = file.write_fmt(format_args!(
                        "{:>10}\n",
                        rustix::process::Pid::as_raw(Some(rustix::process::getpid()))
                    ));
                    if ret.is_err() {
                        ::std::mem::drop(file);
                        let _ = ::std::fs::remove_file(&filename);
                        return Err(());
                    }
                    debug!(display = number, "X11 lock acquired");
                    return Ok(X11Lock { display: number });
                }
                Err(_) => {
                    debug!(display = number, "Failed to acquire lock");
                    let mut file = ::std::fs::File::open(&filename).map_err(|_| ())?;
                    let mut spid = [0u8; 11];
                    file.read_exact(&mut spid).map_err(|_| ())?;
                    ::std::mem::drop(file);
                    let pid = rustix::process::Pid::from_raw(
                        ::std::str::from_utf8(&spid)
                            .map_err(|_| ())?
                            .trim()
                            .parse::<i32>()
                            .map_err(|_| ())?,
                    )
                    .ok_or(())?;
                    if let Err(Errno::SRCH) = rustix::process::test_kill_process(pid) {
                        if ::std::fs::remove_file(&filename).is_ok() {
                            debug!(
                                display = number,
                                "Lock was blocked by a defunct X11 server, trying again"
                            );
                            continue;
                        }
                    }
                    return Err(());
                }
            }
        }
        Err(())
    }

    pub(crate) fn display_number(&self) -> u32 {
        self.display
    }
}

impl Drop for X11Lock {
    fn drop(&mut self) {
        info!("Cleaning up X11 lock.");
        // Cleanup all the X11 files
        if let Err(e) = ::std::fs::remove_file(format!("/tmp/.X11-unix/X{}", self.display)) {
            warn!(error = ?e, "Failed to remove X11 socket");
        }
        if let Err(e) = ::std::fs::remove_file(format!("/tmp/.X{}-lock", self.display)) {
            warn!(error = ?e, "Failed to remove X11 lockfile");
        }
    }
}

/// Open the two unix sockets an X server listens on
///
/// Should only be done after the associated lockfile is acquired!
#[cfg(target_os = "linux")]
fn open_x11_sockets_for_display(
    display: u32,
    open_abstract_socket: bool,
) -> rustix::io::Result<Vec<UnixStream>> {
    let path = format!("/tmp/.X11-unix/X{display}");
    let _ = ::std::fs::remove_file(&path);
    // We know this path is not too long, these unwrap cannot fail
    let fs_addr = SocketAddrUnix::new(path.as_bytes()).unwrap();
    let mut sockets = vec![open_socket(fs_addr)?];
    if open_abstract_socket {
        let abs_addr = SocketAddrUnix::new_abstract_name(path.as_bytes()).unwrap();
        sockets.push(open_socket(abs_addr)?);
    }
    Ok(sockets)
}

/// Open the two unix sockets an X server listens on
///
/// Should only be done after the associated lockfile is acquired!
#[cfg(not(target_os = "linux"))]
fn open_x11_sockets_for_display(
    display: u32,
    _open_abstract_socket: bool,
) -> rustix::io::Result<Vec<UnixStream>> {
    let path = format!("/tmp/.X11-unix/X{}", display);
    let _ = ::std::fs::remove_file(&path);
    // We know this path is not too long, these unwrap cannot fail
    let fs_addr = SocketAddrUnix::new(path.as_bytes()).unwrap();
    Ok(vec![open_socket(fs_addr)?])
}

/// Open an unix socket for listening and bind it to given path
fn open_socket(addr: SocketAddrUnix) -> rustix::io::Result<UnixStream> {
    // create an unix stream socket
    let fd = rustix::net::socket_with(
        rustix::net::AddressFamily::UNIX,
        rustix::net::SocketType::STREAM,
        rustix::net::SocketFlags::CLOEXEC,
        None,
    )?;
    // bind it to requested address
    rustix::net::bind(&fd, &addr)?;
    rustix::net::listen(&fd, 128)?;
    Ok(UnixStream::from(fd))
}
