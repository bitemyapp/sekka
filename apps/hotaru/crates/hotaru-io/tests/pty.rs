use hotaru_core::input::{Key, KeyEvent, encode_key};
use hotaru_core::{Cols, GridSize, Rows, Terminal};
use hotaru_io::{Pty, PtyCommand, PtySize};
use std::io;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn command(script: &str) -> PtyCommand {
    // Exercise the fallback identity independently of dev-shell terminfo.
    command_with_terminfo(script, Path::new(""))
}

fn command_with_terminfo(script: &str, directory: &Path) -> PtyCommand {
    let mut command = PtyCommand::new("/bin/sh");
    command.args = vec!["-c".into(), script.into()];
    // Bash honors SHELLOPTS even as sh. Keep xtrace out of the PTY's
    // combined output so it cannot impersonate a readiness or data marker.
    command.env.push(("SHELLOPTS".into(), "".into()));
    command
        .env
        .push(("HOTARU_TERMINFO_DIR".into(), directory.as_os_str().into()));
    command
}

fn collect(pty: &Pty) -> Vec<u8> {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut result = Vec::new();
    let mut bytes = [0_u8; 8192];
    loop {
        assert!(Instant::now() < deadline, "PTY output timed out");
        match pty.read(&mut bytes) {
            Ok(0) => return result,
            Ok(n) => result.extend_from_slice(&bytes[..n]),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                let mut fd = libc::pollfd {
                    fd: pty.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
                // SAFETY: poll sees one initialized live descriptor.
                unsafe {
                    libc::poll(&mut fd, 1, 20);
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => panic!("PTY read failed: {error}"),
        }
    }
}

#[test]
fn spawned_child_has_controlling_terminal_and_requested_size() {
    let size = PtySize {
        grid: GridSize::new(Cols::new(109).unwrap(), Rows::new(37).unwrap()),
        pixels: None,
    };
    let mut pty = Pty::spawn(command("test -t 0 && test -t 1 && test -t 2 || exit 9; stty size; printf '%s' \"$TERM:$COLORTERM:$TERM_PROGRAM\""), size).unwrap();
    let output = String::from_utf8(collect(&pty)).unwrap();
    assert!(output.contains("37 109\r\n"), "{output:?}");
    assert!(
        output.contains("xterm-256color:truecolor:Hotaru"),
        "{output:?}"
    );
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        if let Some(status) = pty.try_wait().unwrap() {
            assert!(status.success());
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
}

#[test]
fn pty_resize_and_input_reach_child() {
    let pty = Pty::spawn(
        command("read line; stty size; printf 'got:%s' \"$line\""),
        PtySize::default(),
    )
    .unwrap();
    pty.resize(PtySize {
        grid: GridSize::new(Cols::new(132).unwrap(), Rows::new(43).unwrap()),
        pixels: None,
    })
    .unwrap();
    assert_eq!(pty.write(b"hotaru\n").unwrap(), 7);
    let output = String::from_utf8(collect(&pty)).unwrap();
    assert!(output.contains("43 132\r\n"), "{output:?}");
    assert!(output.contains("got:hotaru"), "{output:?}");
}

#[test]
fn explicit_environment_overrides_defaults() {
    let mut cmd = command("printf '%s' \"$TERM\"");
    cmd.env.push(("TERM".into(), "vt100".into()));
    let pty = Pty::spawn(cmd, PtySize::default()).unwrap();
    assert_eq!(collect(&pty), b"vt100");
}

#[test]
fn backpressure_on_terminal_input_is_nonblocking() {
    let pty = Pty::spawn(
        command("stty -echo -icanon; printf ready; sleep 10"),
        PtySize::default(),
    )
    .unwrap();
    // Wait for the child to disable echo, without filling the output side.
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut ready = [0_u8; 32];
    loop {
        if matches!(pty.read(&mut ready), Ok(n) if n > 0) {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    let bytes = [b'x'; 64 * 1024];
    let before = Instant::now();
    let mut observed_full = false;
    for _ in 0..1024 {
        match pty.write(&bytes) {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                observed_full = true;
                break;
            }
            Ok(_) => {}
            Err(error) => panic!("write failed: {error}"),
        }
    }
    assert!(observed_full);
    assert!(before.elapsed() < Duration::from_secs(1));
}

#[test]
fn drop_is_nonblocking_and_reaps_hangup_ignoring_child() {
    let pty = Pty::spawn(
        command("trap '' HUP; printf ready; while :; do sleep 1; done"),
        PtySize::default(),
    )
    .unwrap();
    let child = pty.child_id();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut ready = [0_u8; 32];
    loop {
        if matches!(pty.read(&mut ready), Ok(n) if n > 0) {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    let before = Instant::now();
    drop(pty);
    assert!(before.elapsed() < Duration::from_millis(100));
    while std::path::Path::new(&format!("/proc/{child}")).exists() {
        assert!(Instant::now() < deadline, "child was not reaped");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn missing_program_fails_before_returning_a_session() {
    assert!(
        Pty::spawn(
            PtyCommand::new("/hotaru/nonexistent-program"),
            PtySize::default()
        )
        .is_err()
    );
}

#[test]
fn session_can_move_to_worker_thread() {
    fn assert_send<T: Send>() {}
    assert_send::<Pty>();
}

#[test]
fn working_directory_tracks_the_shell_and_is_unavailable_after_exit() {
    use std::os::unix::ffi::OsStringExt;
    let root = std::env::temp_dir().join(format!("hotaru-pty-cwd-{}", std::process::id()));
    let directory = root.join(std::ffi::OsString::from_vec(b"space \xff".to_vec()));
    std::fs::create_dir_all(&directory).unwrap();
    let mut cmd = command("cd -- \"$TARGET\" || exit 1; printf ready; read line");
    cmd.cwd = Some(root.clone());
    cmd.env
        .push(("TARGET".into(), directory.clone().into_os_string()));
    let mut pty = Pty::spawn(cmd, PtySize::default()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut ready = [0_u8; 32];
    loop {
        if matches!(pty.read(&mut ready), Ok(n) if n > 0) {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(pty.working_directory().unwrap(), Some(directory));
    pty.write(b"exit\n").unwrap();
    collect(&pty);
    while pty.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert_eq!(pty.working_directory().unwrap(), None);
    std::fs::remove_dir_all(root).unwrap();
}

fn write_minimal_hotaru_terminfo(dir: &Path) {
    std::fs::create_dir_all(dir.join("x")).unwrap();
    let names = b"xterm-hotaru\0";
    let mut entry = vec![0x1e, 0x02, names.len() as u8, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    entry.extend_from_slice(names);
    if entry.len() % 2 != 0 {
        entry.push(0);
    }
    std::fs::write(dir.join("x/xterm-hotaru"), entry).unwrap();
}

fn find_system_xterm_256color() -> Option<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(dirs) = std::env::var_os("TERMINFO_DIRS") {
        for entry in std::env::split_paths(&dirs) {
            if !entry.as_os_str().is_empty() {
                roots.push(entry);
            }
        }
    }
    for standard in [
        "/run/current-system/sw/share/terminfo",
        "/usr/share/terminfo",
        "/lib/terminfo",
        "/etc/terminfo",
    ] {
        roots.push(PathBuf::from(standard));
    }
    for root in roots {
        for sub in ["x/xterm-256color", "78/xterm-256color"] {
            let candidate = root.join(sub);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn find_program(env_override: &str, name: &str) -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(env_override)
        && !path.is_empty()
    {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    program_candidates(name).into_iter().next()
}

fn program_candidates(name: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let candidate = dir.join(name);
            if candidate.is_file() && !out.contains(&candidate) {
                out.push(candidate);
            }
        }
    }
    for fallback in [
        format!("/run/current-system/sw/bin/{name}"),
        format!("/usr/bin/{name}"),
        format!("/bin/{name}"),
    ] {
        let candidate = PathBuf::from(fallback);
        if candidate.is_file() && !out.contains(&candidate) {
            out.push(candidate);
        }
    }
    out
}

/// Prefer a Bash build compiled with GNU readline (such as Nix's
/// `bashInteractive`) rather than non-interactive `pkgs.bash`, which lacks
/// readline and never emits bracketed paste.
fn bash_has_readline(path: &Path) -> bool {
    std::process::Command::new(path)
        // Noninteractive Bash otherwise sources the developer's BASH_ENV.
        .env_clear()
        .args(["-c", "help bind >/dev/null 2>&1"])
        .status()
        .is_ok_and(|s| s.success())
}

fn find_interactive_bash() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("HOTARU_TEST_BASH")
        && !path.is_empty()
    {
        let path = PathBuf::from(path);
        return (path.is_file() && bash_has_readline(&path)).then_some(path);
    }
    program_candidates("bash")
        .into_iter()
        .find(|candidate| bash_has_readline(candidate))
}

fn wait_for_terminal(
    pty: &Pty,
    terminal: &mut Terminal,
    timeout: Duration,
    label: &str,
    mut predicate: impl FnMut(&Terminal) -> bool,
) {
    let deadline = Instant::now() + timeout;
    let mut buf = [0_u8; 8192];
    loop {
        if predicate(terminal) {
            return;
        }
        if Instant::now() >= deadline {
            let snap = terminal.snapshot();
            let row_text: String = snap.lines[snap.cursor.row]
                .cells()
                .iter()
                .map(|c| c.character())
                .collect();
            panic!(
                "timed out waiting for {label}; cursor=({}, {}), row={row_text:?}, screen:\n{}",
                snap.cursor.row,
                snap.cursor.col,
                snapshot_text(terminal)
            );
        }
        match pty.read(&mut buf) {
            Ok(0) => panic!(
                "PTY closed before {label}; screen:\n{}",
                snapshot_text(terminal)
            ),
            Ok(n) => terminal.feed(&buf[..n]),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                let mut fd = libc::pollfd {
                    fd: pty.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
                // SAFETY: poll observes one initialized live PTY master fd.
                unsafe {
                    libc::poll(&mut fd, 1, 20);
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => panic!("PTY read failed: {error}"),
        }
    }
}

fn wait_for_cursor_row(
    pty: &Pty,
    terminal: &mut Terminal,
    expected_row: &str,
    expected_col: usize,
    timeout: Duration,
) {
    wait_for_terminal(
        pty,
        terminal,
        timeout,
        &format!("row={expected_row:?} col={expected_col}"),
        |term| {
            let snap = term.snapshot();
            let row_text: String = snap.lines[snap.cursor.row]
                .cells()
                .iter()
                .map(|c| c.character())
                .collect();
            row_text.trim_end() == expected_row && snap.cursor.col == expected_col
        },
    );
}

fn exit_at_prompt(pty: &Pty, terminal: &mut Terminal, prompt: &str) {
    wait_for_cursor_row(
        pty,
        terminal,
        prompt.trim_end(),
        prompt.len(),
        Duration::from_secs(5),
    );
    assert_eq!(pty.write(b"exit\r").unwrap(), 5);
    // Dropping the PTY reaps asynchronously. Drain to EOF so the shell
    // finishes saving history before we remove its disposable home.
    collect(pty);
}

fn wait_for_screen_contains(
    pty: &Pty,
    terminal: &mut Terminal,
    needle: &str,
    timeout: Duration,
) -> String {
    wait_for_terminal(pty, terminal, timeout, &format!("{needle:?}"), |term| {
        snapshot_text(term).contains(needle)
    });
    snapshot_text(terminal)
}

fn snapshot_text(terminal: &Terminal) -> String {
    let snap = terminal.snapshot();
    snap.lines
        .iter()
        .map(|row| {
            let text: String = row.cells().iter().map(|cell| cell.character()).collect();
            text.trim_end().to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn default_term_works_on_remote_ssh_host_without_hotaru_terminfo() {
    let root = std::env::temp_dir().join(format!(
        "hotaru-ssh-term-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let hotaru_ti = root.join("hotaru-terminfo");
    write_minimal_hotaru_terminfo(&hotaru_ti);

    // Spawn a child with HOTARU_TERMINFO_DIR configured, matching packaged Hotaru.
    let probe = command_with_terminfo(
        "printf '%s\\n%s\\n%s\\n' \"$TERM\" \"${TERMINFO-}\" \"${TERMINFO_DIRS-}\"",
        &hotaru_ti,
    );
    let pty = Pty::spawn(probe, PtySize::default()).unwrap();
    let raw = String::from_utf8(collect(&pty)).unwrap();
    let lines: Vec<&str> = raw.lines().collect();
    assert!(lines.len() >= 3, "unexpected env output: {raw:?}");
    let exported_term = lines[0];
    let exported_terminfo = lines[1];
    let exported_terminfo_dirs = lines[2];

    // Simulate a remote SSH server that only has standard xterm-256color in its
    // terminfo database (no xterm-hotaru), receiving only Hotaru's exported TERM.
    let require_real_shells = std::env::var_os("HOTARU_REQUIRE_REMOTE_SHELL_REPRO").is_some();
    if let Some(xterm_256color) = find_system_xterm_256color() {
        let remote_ti = root.join("remote-terminfo");
        std::fs::create_dir_all(remote_ti.join("x")).unwrap();
        std::fs::copy(&xterm_256color, remote_ti.join("x/xterm-256color")).unwrap();

        // Verify real remote zsh backspace behavior through hotaru_core::Terminal.
        // With an unknown TERM (like xterm-hotaru on a remote host), ZLE deletes
        // characters from its buffer while emitting spaces instead of moving left,
        // leaving stale text on screen and advancing the cursor forward.
        if let Some(zsh) = find_program("HOTARU_TEST_ZSH", "zsh") {
            let mut remote = PtyCommand::new(&zsh);
            remote.args = vec!["-f".into(), "-i".into()];
            remote.env = vec![
                ("HOME".into(), root.as_os_str().into()),
                ("TERM".into(), exported_term.into()),
                ("HOTARU_TERMINFO_DIR".into(), "".into()),
                ("TERMINFO".into(), remote_ti.as_os_str().into()),
                ("TERMINFO_DIRS".into(), remote_ti.as_os_str().into()),
                ("__NIXOS_SET_ENVIRONMENT_DONE".into(), "1".into()),
                ("PROMPT".into(), "REMOTE> ".into()),
            ];
            let pty = Pty::spawn(remote, PtySize::default()).unwrap();
            let mut terminal = Terminal::new(GridSize::default(), 0);
            wait_for_cursor_row(
                &pty,
                &mut terminal,
                "REMOTE>",
                "REMOTE> ".len(),
                Duration::from_secs(5),
            );

            pty.write(b"echo abc").unwrap();
            wait_for_cursor_row(
                &pty,
                &mut terminal,
                "REMOTE> echo abc",
                "REMOTE> echo abc".len(),
                Duration::from_secs(5),
            );

            let bs = encode_key(&KeyEvent::new(Key::Backspace), terminal.keyboard_options());
            assert_eq!(bs, b"\x7f");
            pty.write(&bs).unwrap();
            wait_for_cursor_row(
                &pty,
                &mut terminal,
                "REMOTE> echo ab",
                "REMOTE> echo ab".len(),
                Duration::from_secs(5),
            );
            pty.write(&bs).unwrap();
            wait_for_cursor_row(
                &pty,
                &mut terminal,
                "REMOTE> echo a",
                "REMOTE> echo a".len(),
                Duration::from_secs(5),
            );

            pty.write(b"d\r").unwrap();
            let after =
                wait_for_screen_contains(&pty, &mut terminal, "\nad", Duration::from_secs(5));
            assert!(after.contains("REMOTE> echo ad"), "{after}");
            exit_at_prompt(&pty, &mut terminal, "REMOTE> ");
        } else if require_real_shells {
            panic!("HOTARU_REQUIRE_REMOTE_SHELL_REPRO set, but zsh was not found");
        }

        // Check mid-line backspace in interactive Bash. Set bracketed paste
        // explicitly so the readiness check is independent of Readline defaults.
        if let Some(bash) = find_interactive_bash() {
            let inputrc = root.join("inputrc");
            std::fs::write(&inputrc, "set enable-bracketed-paste on\n").unwrap();
            let mut remote = PtyCommand::new(&bash);
            remote.args = vec!["--norc".into(), "--noprofile".into(), "-i".into()];
            remote.env = vec![
                ("HOME".into(), root.as_os_str().into()),
                (
                    "HISTFILE".into(),
                    root.join("bash_history").into_os_string(),
                ),
                ("INPUTRC".into(), inputrc.as_os_str().into()),
                ("PROMPT_COMMAND".into(), "".into()),
                ("SHELLOPTS".into(), "".into()),
                ("BASHOPTS".into(), "".into()),
                ("TERM".into(), exported_term.into()),
                ("HOTARU_TERMINFO_DIR".into(), "".into()),
                ("TERMINFO".into(), remote_ti.as_os_str().into()),
                ("TERMINFO_DIRS".into(), remote_ti.as_os_str().into()),
                ("PS1".into(), "REMOTE$ ".into()),
            ];
            let pty = Pty::spawn(remote, PtySize::default()).unwrap();
            let mut terminal = Terminal::new(GridSize::default(), 0);
            wait_for_terminal(
                &pty,
                &mut terminal,
                Duration::from_secs(5),
                "bash prompt and bracketed paste",
                |term| {
                    let snap = term.snapshot();
                    let row_text: String = snap.lines[snap.cursor.row]
                        .cells()
                        .iter()
                        .map(|c| c.character())
                        .collect();
                    row_text.trim_end() == "REMOTE$"
                        && snap.cursor.col == "REMOTE$ ".len()
                        && term.modes().bracketed_paste
                },
            );

            pty.write(b"echo abcdef").unwrap();
            wait_for_cursor_row(
                &pty,
                &mut terminal,
                "REMOTE$ echo abcdef",
                "REMOTE$ echo abcdef".len(),
                Duration::from_secs(5),
            );
            let left = encode_key(&KeyEvent::new(Key::ArrowLeft), terminal.keyboard_options());
            let bs = encode_key(&KeyEvent::new(Key::Backspace), terminal.keyboard_options());
            pty.write(&left).unwrap();
            pty.write(&left).unwrap();
            wait_for_cursor_row(
                &pty,
                &mut terminal,
                "REMOTE$ echo abcdef",
                "REMOTE$ echo abcd".len(),
                Duration::from_secs(5),
            );
            pty.write(&bs).unwrap();
            pty.write(&bs).unwrap();
            wait_for_cursor_row(
                &pty,
                &mut terminal,
                "REMOTE$ echo abef",
                "REMOTE$ echo ab".len(),
                Duration::from_secs(5),
            );
            // Submit the edited line. Ctrl-C can discard queued exit input.
            pty.write(b"\r").unwrap();
            wait_for_screen_contains(&pty, &mut terminal, "\nabef", Duration::from_secs(5));
            exit_at_prompt(&pty, &mut terminal, "REMOTE$ ");
        } else if require_real_shells {
            panic!(
                "HOTARU_REQUIRE_REMOTE_SHELL_REPRO set, but interactive bash (with readline) was not found"
            );
        }
    } else if require_real_shells {
        panic!("xterm-256color terminfo not found");
    }

    // Default TERM must be universally recognized on remote SSH servers that do
    // not carry Hotaru's private terminfo, while keeping Hotaru's terminfo
    // discoverable on TERMINFO_DIRS for opt-in local use.
    assert_eq!(
        exported_term, "xterm-256color",
        "Hotaru exported non-standard TERM={exported_term:?} that breaks backspace and line editing over SSH"
    );
    assert_ne!(
        Path::new(exported_terminfo),
        hotaru_ti.as_path(),
        "TERMINFO must not be pinned to Hotaru's single-entry terminfo directory"
    );
    assert!(
        exported_terminfo_dirs.starts_with(&format!("{}:", hotaru_ti.display())),
        "HOTARU_TERMINFO_DIR should remain prepended to TERMINFO_DIRS: {exported_terminfo_dirs:?}"
    );

    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn pty_enables_iutf8_for_canonical_utf8_backspace() {
    let pty = Pty::spawn(
        command("stty -a; printf 'READY\\n'; IFS= read -r line; printf 'HEX:'; printf '%s' \"$line\" | od -An -tx1"),
        PtySize::default(),
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut output = Vec::new();
    let mut buf = [0_u8; 4096];
    while !output.windows(5).any(|w| w == b"READY") {
        assert!(Instant::now() < deadline, "timed out waiting for READY");
        match pty.read(&mut buf) {
            Ok(0) => panic!("PTY exited early: {}", String::from_utf8_lossy(&output)),
            Ok(n) => output.extend_from_slice(&buf[..n]),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => panic!("PTY read failed: {error}"),
        }
    }
    // Type "aé" followed by DEL (Backspace) and newline in canonical mode.
    // With IUTF8 enabled on the PTY (and forwarded by OpenSSH pty-req), the
    // line discipline erases the whole 2-byte UTF-8 character 'é' rather than
    // leaving a stray leading 0xc3 byte.
    pty.write("aé\x7f\n".as_bytes()).unwrap();
    output.extend_from_slice(&collect(&pty));
    let text = String::from_utf8_lossy(&output);
    assert!(
        !text.contains("-iutf8") && text.contains("iutf8"),
        "PTY slave should enable IUTF8 in termios c_iflag: {text}"
    );
    let hex_part = text
        .split("HEX:")
        .nth(1)
        .unwrap_or_else(|| panic!("missing HEX output: {text}"));
    let hex_tokens: Vec<&str> = hex_part.split_whitespace().collect();
    assert_eq!(
        hex_tokens,
        vec!["61"],
        "canonical UTF-8 backspace should erase full multibyte scalar 'é', leaving only 'a' (0x61); full output:\n{text}"
    );
}
