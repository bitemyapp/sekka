//! Socket-activated helper (`aizome-greeter --serve-tv-config`) that stores
//! the paired LG webOS TV configuration privately for the login screen
//! (`/var/lib/aizome-greeter/lg-tv.json`, mode `0600`, owned by `greeter`).
//!
//! Runs unprivileged as `greeter` via `aizome-greeter-tv.socket`, checks
//! `SO_PEERCRED` on every connection, and exits after 10 seconds idle. Only
//! root, the configured TV account (`/var/lib/aizome/tv-account.toml`), or a
//! `wheel` administrator may update or clear the greeter's TV target.

use std::ffi::{CStr, CString};
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::time::Duration;

use aizome_sofa::webos::{GREETER_TV_PATH, MAX_SAVED_TV_BYTES, SavedTv};
use aizome_sys::tv::TvAccount;

/// Exit cleanly after this long without a request; systemd keeps the socket.
const IDLE_MS: i32 = 10_000;
/// Bound per-connection I/O so a stalled caller cannot wedge the helper.
const IO_TIMEOUT: Duration = Duration::from_secs(2);

/// Run the systemd socket-activated helper, writing to `target_path`
/// (usually [`GREETER_TV_PATH`]).
pub fn serve_systemd(target_path: &Path) -> i32 {
    let number = |name: &str| std::env::var(name).ok().and_then(|v| v.parse::<u32>().ok());
    if number("LISTEN_PID") != Some(std::process::id()) || number("LISTEN_FDS").unwrap_or(0) < 1 {
        eprintln!("aizome-greeter --serve-tv-config: started by aizome-greeter-tv.socket");
        return 1;
    }
    // SAFETY: systemd passed fd 3, a listening Unix stream socket, to this process.
    let listener = unsafe { UnixListener::from_raw_fd(3) };
    serve_listener(&listener, target_path, IDLE_MS, peer_allowed)
}

/// Default destination path for the greeter's private LG TV file.
pub fn default_path() -> &'static Path {
    Path::new(GREETER_TV_PATH)
}

fn serve_listener(listener: &UnixListener, target_path: &Path, idle_ms: i32, authorize: impl Fn(u32) -> bool) -> i32 {
    loop {
        let mut wait = libc::pollfd { fd: listener.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: one valid pollfd pointing at the listening Unix socket.
        match unsafe { libc::poll(&mut wait, 1, idle_ms) } {
            0 => return 0,
            n if n < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted => continue,
            n if n < 0 => return 1,
            _ => {}
        }
        let Ok((mut stream, _)) = listener.accept() else { continue };
        handle_connection(&mut stream, target_path, &authorize);
    }
}

fn handle_connection(stream: &mut UnixStream, target_path: &Path, authorize: &impl Fn(u32) -> bool) {
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    let response = match handle_inner(stream, target_path, authorize) {
        Ok(()) => "ok\n".to_owned(),
        Err(e) => {
            log::warn!("aizome-greeter-tv: rejected update: {e}");
            format!("err: {e}\n")
        }
    };
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.shutdown(std::net::Shutdown::Write);
}

fn handle_inner(stream: &mut UnixStream, target_path: &Path, authorize: &impl Fn(u32) -> bool) -> Result<(), String> {
    let uid = peer_uid(stream)?;
    if !authorize(uid) {
        return Err("not authorized".into());
    }
    let mut buf = Vec::new();
    stream.take((MAX_SAVED_TV_BYTES + 1) as u64).read_to_end(&mut buf).map_err(|e| format!("read failed: {e}"))?;
    if buf.len() > MAX_SAVED_TV_BYTES {
        return Err("payload too large".into());
    }
    let tv: SavedTv = serde_json::from_slice(&buf).map_err(|e| format!("invalid json: {e}"))?;
    tv.write_or_remove(target_path).map_err(|e| e.to_string())?;
    if tv.enabled && tv.is_paired() {
        log::info!("aizome-greeter-tv: updated LG TV target from uid {uid}");
    } else {
        log::info!("aizome-greeter-tv: cleared LG TV target from uid {uid}");
    }
    Ok(())
}

fn peer_uid(stream: &UnixStream) -> Result<u32, String> {
    let mut cred = libc::ucred { pid: 0, uid: u32::MAX, gid: u32::MAX };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: `cred` is properly sized for `SO_PEERCRED` on Linux AF_UNIX sockets.
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast(),
            &mut len,
        )
    };
    if rc != 0 || len as usize != std::mem::size_of::<libc::ucred>() {
        return Err(format!("SO_PEERCRED failed: {}", std::io::Error::last_os_error()));
    }
    Ok(cred.uid)
}

/// Allow root, the configured TV kiosk account (`/var/lib/aizome/tv-account.toml`),
/// or any `wheel` administrator.
fn peer_allowed(uid: u32) -> bool {
    if uid == 0 {
        return true;
    }
    if let Some(tv) = TvAccount::read()
        && uid_of_user(&tv.user) == Some(uid)
    {
        return true;
    }
    user_in_group(uid, "wheel")
}

fn uid_of_user(name: &str) -> Option<u32> {
    let cname = CString::new(name).ok()?;
    let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
    let mut buf = vec![0 as libc::c_char; 4096];
    let mut out: *mut libc::passwd = std::ptr::null_mut();
    // SAFETY: `getpwnam_r` writes into our owned buffers.
    let rc = unsafe { libc::getpwnam_r(cname.as_ptr(), &mut pwd, buf.as_mut_ptr(), buf.len(), &mut out) };
    if rc == 0 && !out.is_null() { Some(pwd.pw_uid) } else { None }
}

fn gid_of_group(name: &str) -> Option<libc::gid_t> {
    let cname = CString::new(name).ok()?;
    let mut grp: libc::group = unsafe { std::mem::zeroed() };
    let mut buf = vec![0 as libc::c_char; 4096];
    let mut out: *mut libc::group = std::ptr::null_mut();
    // SAFETY: `getgrnam_r` writes into our owned buffers.
    let rc = unsafe { libc::getgrnam_r(cname.as_ptr(), &mut grp, buf.as_mut_ptr(), buf.len(), &mut out) };
    if rc == 0 && !out.is_null() { Some(grp.gr_gid) } else { None }
}

fn user_in_group(uid: u32, group_name: &str) -> bool {
    let Some(target_gid) = gid_of_group(group_name) else { return false };
    let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
    let mut buf = vec![0 as libc::c_char; 4096];
    let mut out: *mut libc::passwd = std::ptr::null_mut();
    // SAFETY: `getpwuid_r` writes into our owned buffers.
    let rc = unsafe { libc::getpwuid_r(uid, &mut pwd, buf.as_mut_ptr(), buf.len(), &mut out) };
    if rc != 0 || out.is_null() {
        return false;
    }
    if pwd.pw_gid == target_gid {
        return true;
    }
    let Ok(uname) = CString::new(unsafe { CStr::from_ptr(pwd.pw_name) }.to_bytes()) else { return false };
    let mut ngroups: libc::c_int = 64;
    let mut groups = vec![0 as libc::gid_t; ngroups as usize];
    // SAFETY: `getgrouplist` writes up to `ngroups` gids into `groups`.
    let res = unsafe { libc::getgrouplist(uname.as_ptr(), pwd.pw_gid, groups.as_mut_ptr(), &mut ngroups) };
    if res < 0 && ngroups > 0 {
        groups.resize(ngroups as usize, 0);
        let res2 = unsafe { libc::getgrouplist(uname.as_ptr(), pwd.pw_gid, groups.as_mut_ptr(), &mut ngroups) };
        if res2 < 0 {
            return false;
        }
    }
    groups.truncate(ngroups.max(0) as usize);
    groups.contains(&target_gid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("aizome-greeter-tv-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn socket_helper_saves_clears_and_validates_payloads() {
        let dir = temp_dir("save-clear");
        let sock = dir.join("greeter-tv.sock");
        let target = dir.join("lg-tv.json");
        let listener = UnixListener::bind(&sock).unwrap();

        let my_uid = unsafe { libc::getuid() };
        let target_bg = target.clone();
        let server = std::thread::spawn(move || {
            for _ in 0..4 {
                let (mut stream, _) = listener.accept().unwrap();
                handle_connection(&mut stream, &target_bg, &|u| u == my_uid);
            }
        });

        // 1. Valid paired TV writes mode 0600 file.
        let tv = SavedTv {
            enabled: true,
            ip: "192.168.1.50".into(),
            mac: "A8:23:FE:11:22:33".into(),
            name: "LG OLED".into(),
            client_key: "secret-client-key".into(),
            hdmi_input: 2,
        };
        aizome_sofa::webos::publish_greeter_tv_to(&sock, &tv).unwrap();
        assert_eq!(std::fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o600);
        let loaded = SavedTv::load(&target).expect("saved TV readable");
        assert_eq!(loaded.ip, "192.168.1.50");
        assert_eq!(loaded.mac, "a8:23:fe:11:22:33");
        assert_eq!(loaded.hdmi_input, 2);

        // 2. Invalid IP is rejected without clobbering the good file.
        let bad_ip = SavedTv { ip: "not-an-ip".into(), ..tv.clone() };
        assert!(aizome_sofa::webos::publish_greeter_tv_to(&sock, &bad_ip).is_err());
        assert_eq!(SavedTv::load(&target).unwrap().ip, "192.168.1.50");

        // 3. Oversized raw payload is rejected.
        let mut raw = UnixStream::connect(&sock).unwrap();
        let _ = raw.write_all(&vec![b' '; MAX_SAVED_TV_BYTES + 128]);
        let _ = raw.shutdown(std::net::Shutdown::Write);
        let mut reply_buf = [0u8; 256];
        let n = raw.read(&mut reply_buf).unwrap();
        let reply = String::from_utf8_lossy(&reply_buf[..n]);
        assert!(reply.contains("too large"), "unexpected reply: {reply}");

        // 4. Disabling / forgetting removes the file so client_key isn't left behind.
        let cleared = SavedTv { enabled: false, ..tv };
        aizome_sofa::webos::publish_greeter_tv_to(&sock, &cleared).unwrap();
        assert!(!target.exists());

        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn socket_helper_rejects_unauthorized_peers_and_symlinks() {
        let dir = temp_dir("auth-symlink");
        let sock = dir.join("greeter-tv.sock");
        let target = dir.join("lg-tv.json");
        let listener = UnixListener::bind(&sock).unwrap();

        let target_bg = target.clone();
        let server = std::thread::spawn(move || {
            // Connection 1: unauthorized peer.
            let (mut s1, _) = listener.accept().unwrap();
            handle_connection(&mut s1, &target_bg, &|_| false);
            // Connection 2: authorized peer, but target is a symlink.
            let (mut s2, _) = listener.accept().unwrap();
            handle_connection(&mut s2, &target_bg, &|_| true);
        });

        let tv = SavedTv {
            enabled: true,
            ip: "192.168.1.50".into(),
            mac: "a8:23:fe:11:22:33".into(),
            name: "LG OLED".into(),
            client_key: "key123".into(),
            hdmi_input: 2,
        };
        let err = aizome_sofa::webos::publish_greeter_tv_to(&sock, &tv).unwrap_err();
        assert!(err.contains("not authorized"), "unexpected error: {err}");
        assert!(!target.exists());

        let decoy = dir.join("decoy");
        std::fs::write(&decoy, "untouched").unwrap();
        std::os::unix::fs::symlink(&decoy, &target).unwrap();
        let err = aizome_sofa::webos::publish_greeter_tv_to(&sock, &tv).unwrap_err();
        assert!(err.contains("symlink"), "unexpected error: {err}");
        assert_eq!(std::fs::read_to_string(&decoy).unwrap(), "untouched");

        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
