//! Scheduling uses real compositor state and surface identities. Only the
//! output presentation metadata and the wake time are synthetic.

use super::*;
use crate::backend::{Backend, headless::Headless};
use crate::cli::{self, RendererKind};
use crate::state::ClientState;
use smithay::reexports::calloop::EventLoop;
use smithay::reexports::wayland_server::Display;
use smithay::wayland::compositor::get_parent;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::Instant;

#[derive(Clone, Copy, Debug)]
enum SurfaceClass {
    Cursor,
    DragIcon,
    Lock,
    Unmapped,
}

struct Fixture {
    state: State,
    event_loop: EventLoop<'static, State>,
    socket: UnixStream,
    surface: WlSurface,
    globals: Vec<(u32, String)>,
    next_id: u32,
    timer_id: u32,
    fifo_id: u32,
    output: Output,
}
fn send(socket: &mut UnixStream, object: u32, opcode: u16, payload: &[u32]) {
    let mut words = vec![object, (((payload.len() + 2) * 4) as u32) << 16 | opcode as u32];
    words.extend_from_slice(payload);
    for word in words {
        socket.write_all(&word.to_ne_bytes()).unwrap();
    }
}
fn bind(socket: &mut UnixStream, globals: &[(u32, String)], interface: &str, version: u32, id: u32) {
    let name = globals.iter().find(|(_, n)| n == interface).unwrap().0;
    let mut bytes = interface.as_bytes().to_vec();
    bytes.push(0);
    let len = bytes.len();
    while !bytes.len().is_multiple_of(4) {
        bytes.push(0);
    }
    let mut payload = vec![name, len as u32];
    payload.extend(bytes.chunks(4).map(|c| u32::from_ne_bytes(c.try_into().unwrap())));
    payload.extend([version, id]);
    send(socket, 2, 0, &payload);
}
impl Fixture {
    fn new(class: SurfaceClass) -> Self {
        let mut event_loop = EventLoop::try_new().unwrap();
        let display = Display::new().unwrap();
        let opts = cli::parse(
            [
                "--backend",
                "headless",
                "--renderer",
                "pixman",
                "--headless-output",
                "64x64@1",
                "--no-shell",
                "--no-session",
                "--no-xwayland",
            ]
            .map(str::to_string),
        )
        .unwrap();
        let backend = Backend::Headless(Headless::new(Some(RendererKind::Pixman), opts.headless_outputs.clone()));
        let mut state =
            State::new(display, event_loop.handle(), event_loop.get_signal(), backend, opts, Default::default());
        Headless::init(&mut state);
        let (server, mut socket) = UnixStream::pair().unwrap();
        let client = state.az.dh.insert_client(server, Arc::new(ClientState::default())).unwrap();
        send(&mut socket, 1, 1, &[2]);
        event_loop.dispatch(Some(Duration::ZERO), &mut state).unwrap();
        state.az.dh.flush_clients().unwrap();
        socket.set_nonblocking(true).unwrap();
        let mut bytes = Vec::new();
        let mut buf = [0; 65536];
        while let Ok(n) = socket.read(&mut buf) {
            if n == 0 {
                break;
            }
            bytes.extend_from_slice(&buf[..n]);
        }
        socket.set_nonblocking(false).unwrap();
        let mut globals = Vec::new();
        let mut offset = 0;
        while offset + 8 <= bytes.len() {
            let word = |at| u32::from_ne_bytes(bytes[at..at + 4].try_into().unwrap());
            let header = word(offset + 4);
            let size = (header >> 16) as usize;
            if word(offset) == 2 && header & 65535 == 0 {
                let len = word(offset + 12) as usize;
                globals.push((
                    word(offset + 8),
                    String::from_utf8(bytes[offset + 16..offset + 16 + len - 1].to_vec()).unwrap(),
                ));
            }
            offset += size;
        }
        bind(&mut socket, &globals, "wl_compositor", 6, 3);
        send(&mut socket, 3, 0, &[4]);
        event_loop.dispatch(Some(Duration::ZERO), &mut state).unwrap();
        let surface = client.object_from_protocol_id::<WlSurface>(&state.az.dh, 4).unwrap();
        let output = state.az.outputs[0].clone();
        match class {
            SurfaceClass::Cursor => state.az.cursor_status = CursorImageStatus::Surface(surface.clone()),
            SurfaceClass::DragIcon => state.az.dnd_icon = Some(surface.clone()),
            SurfaceClass::Unmapped => {
                bind(&mut socket, &globals, "xdg_wm_base", 6, 5);
                send(&mut socket, 5, 2, &[6, 4]);
                send(&mut socket, 6, 1, &[7]);
                event_loop.dispatch(Some(Duration::ZERO), &mut state).unwrap();
                assert_eq!(state.az.unmapped.len(), 1);
            }
            SurfaceClass::Lock => {
                bind(&mut socket, &globals, "ext_session_lock_manager_v1", 1, 5);
                bind(&mut socket, &globals, "wl_output", 4, 6);
                send(&mut socket, 5, 1, &[7]);
                send(&mut socket, 7, 1, &[8, 4, 6]);
                event_loop.dispatch(Some(Duration::ZERO), &mut state).unwrap();
                assert!(state.az.out[&output].lock_surface.is_some());
            }
        }
        assert!(with_states(&surface, |s| surface_primary_scanout_output(&surface, s)).is_none());
        Self {
            state,
            event_loop,
            socket,
            surface,
            output,
            globals,
            next_id: match class {
                SurfaceClass::Cursor | SurfaceClass::DragIcon => 5,
                SurfaceClass::Unmapped => 8,
                SurfaceClass::Lock => 9,
            },
            timer_id: 0,
            fifo_id: 0,
        }
    }
    fn reset_output(&mut self, presented: Duration) {
        let o = self.state.az.out.get_mut(&self.output).unwrap();
        o.last_frame = Some(Instant::now());
        o.presented = Some(presented);
        o.refresh = Duration::from_millis(200);
        o.redraw_queued = false;
    }
    fn register(&mut self, at: Duration) -> Barrier {
        with_states(&self.surface, |states| {
            let timer = states.data_map.get_or_insert(CommitTimerBarrierStateUserData::default);
            timer.lock().unwrap().register(Time::<Monotonic>::from(at).into())
        })
    }
}

impl Fixture {
    fn dispatch(&mut self) {
        self.event_loop.dispatch(Some(Duration::ZERO), &mut self.state).unwrap();
        assert!(self.surface.is_alive(), "fixture's Wayland client disconnected");
    }
    fn ack_role(&mut self, class: SurfaceClass) {
        self.state.az.dh.flush_clients().unwrap();
        self.socket.set_nonblocking(true).unwrap();
        let mut bytes = Vec::new();
        let mut buf = [0; 65536];
        while let Ok(n) = self.socket.read(&mut buf) {
            if n == 0 {
                break;
            }
            bytes.extend_from_slice(&buf[..n]);
        }
        self.socket.set_nonblocking(false).unwrap();
        let (target, opcode) = match class {
            SurfaceClass::Lock => (8, 1),
            SurfaceClass::Unmapped => (6, 4),
            SurfaceClass::Cursor | SurfaceClass::DragIcon => panic!("no configure for this role"),
        };
        let mut off = 0;
        let mut serial = None;
        while off + 8 <= bytes.len() {
            let word = |at| u32::from_ne_bytes(bytes[at..at + 4].try_into().unwrap());
            let header = word(off + 4);
            let size = (header >> 16) as usize;
            assert!(size >= 8);
            assert!(!(word(off) == 1 && header & 65535 == 0), "Wayland error in wire stream");
            if word(off) == target && header & 65535 == 0 {
                serial = Some(word(off + 8));
            }
            off += size;
        }
        let serial = serial.expect("role configure");
        send(&mut self.socket, target, opcode, &[serial]);
        self.dispatch();
    }
    fn take_id(&mut self) -> u32 {
        let n = self.next_id;
        self.next_id += 1;
        n
    }
    fn timer(&mut self) {
        self.timer_for(4);
    }
    fn timer_for(&mut self, target: u32) {
        let manager = self.take_id();
        self.timer_id = self.take_id();
        bind(&mut self.socket, &self.globals, "wp_commit_timing_manager_v1", 1, manager);
        send(&mut self.socket, manager, 1, &[self.timer_id, target]);
        self.dispatch();
    }
    fn timed_commit(&mut self, at: Duration) {
        self.timed_commit_for(4, at);
    }
    fn timed_commit_for(&mut self, target: u32, at: Duration) {
        send(
            &mut self.socket,
            self.timer_id,
            0,
            &[(at.as_secs() >> 32) as u32, at.as_secs() as u32, at.subsec_nanos()],
        );
        send(&mut self.socket, target, 6, &[]);
        self.dispatch();
    }
    fn fifo(&mut self) {
        self.fifo_for(4);
    }
    fn fifo_for(&mut self, target: u32) {
        let manager = self.take_id();
        self.fifo_id = self.take_id();
        bind(&mut self.socket, &self.globals, "wp_fifo_manager_v1", 1, manager);
        send(&mut self.socket, manager, 1, &[self.fifo_id, target]);
        self.dispatch();
    }
    fn installed_barrier(&self, surface: &WlSurface) -> Barrier {
        with_states(surface, |s| {
            s.cached_state.get::<FifoBarrierCachedState>().current().barrier.as_ref().unwrap().clone()
        })
    }
    fn attach(&mut self) {
        self.attach_to(4);
    }
    fn attach_to(&mut self, target: u32) {
        use std::os::fd::{AsRawFd, FromRawFd};
        let fd = unsafe { libc::memfd_create(c"aizome-pacing".as_ptr(), libc::MFD_CLOEXEC) };
        assert!(fd >= 0, "memfd_create: {}", std::io::Error::last_os_error());
        let mut file = unsafe { std::fs::File::from_raw_fd(fd) };
        file.write_all(&[0xffu8; 64 * 64 * 4]).unwrap();
        let shm = self.take_id();
        let pool = self.take_id();
        let buffer = self.take_id();
        bind(&mut self.socket, &self.globals, "wl_shm", 1, shm);
        // wl_shm.create_pool transports its fd as SCM_RIGHTS.
        let words = [shm, (16 << 16), pool, 64 * 64 * 4];
        unsafe {
            let mut iov = libc::iovec { iov_base: words.as_ptr() as *mut _, iov_len: 16 };
            let mut control = [0usize; 8];
            let mut msg: libc::msghdr = std::mem::zeroed();
            msg.msg_iov = &mut iov;
            msg.msg_iovlen = 1;
            msg.msg_control = control.as_mut_ptr() as *mut _;
            msg.msg_controllen = libc::CMSG_SPACE(std::mem::size_of::<i32>() as u32) as usize;
            let cmsg = libc::CMSG_FIRSTHDR(&msg);
            (*cmsg).cmsg_level = libc::SOL_SOCKET;
            (*cmsg).cmsg_type = libc::SCM_RIGHTS;
            (*cmsg).cmsg_len = libc::CMSG_LEN(std::mem::size_of::<i32>() as u32) as usize;
            std::ptr::write(libc::CMSG_DATA(cmsg) as *mut i32, file.as_raw_fd());
            assert_eq!(libc::sendmsg(self.socket.as_raw_fd(), &msg, 0), 16);
        }
        send(&mut self.socket, pool, 0, &[buffer, 0, 64, 64, 64 * 4, 0]);
        send(&mut self.socket, target, 1, &[buffer, 0, 0]);
        send(&mut self.socket, target, 9, &[0, 0, 64, 64]);
        self.dispatch();
    }
}
#[test]
fn timed_waiters_keep_frame_callback_outputs() {
    if !isolated("pacing::scheduling_tests::timed_waiters_keep_frame_callback_outputs") {
        return;
    }
    for class in [SurfaceClass::Cursor, SurfaceClass::DragIcon, SurfaceClass::Lock, SurfaceClass::Unmapped] {
        let mut f = Fixture::new(class);
        let start = f.state.az.now();
        f.reset_output(start);
        // The first frame releases T1 and arms T2's preceding-vblank
        // wake. These classes deliberately have no primary scanout output.
        let first = f.register(start + Duration::from_millis(100));
        let deadline = start + Duration::from_millis(590);
        let second = f.register(deadline);
        f.state.az.pacing.timed_waiters.insert(f.surface.downgrade());
        assert!(f.state.release_timed(&f.output));
        assert!(first.is_signaled());
        assert!(!second.is_signaled());
        let (token, wake) = f.state.az.pacing.timed.take().unwrap();
        f.state.az.lh.remove(token);
        assert_eq!(wake, start + Duration::from_millis(400));
        f.reset_output(wake);
        f.state.timed_due_at(wake);
        assert!(f.state.az.out[&f.output].redraw_queued, "{class:?} lost its preceding-vblank redraw");
        assert!(!second.is_signaled(), "the wake alone must not apply future content");
        assert!(f.state.release_timed(&f.output));
        assert!(second.is_signaled(), "{class:?} must join the frame targeting the first vblank after T2");
    }

    // Leaving every display tree keeps only the timestamp fallback, even
    // if the surface still remembers an old primary output.
    use smithay::backend::renderer::element::{
        RenderElementPresentationState, RenderElementState, RenderElementStates,
    };
    use smithay::desktop::utils::update_surface_primary_scanout_output;
    let mut f = Fixture::new(SurfaceClass::Cursor);
    let start = f.state.az.now();
    f.reset_output(start);
    let mut rendered = RenderElementStates::default();
    rendered.states.insert(
        (&f.surface).into(),
        RenderElementState {
            visible_area: 1,
            presentation_state: RenderElementPresentationState::Rendering { reason: None },
        },
    );
    with_states(&f.surface, |states| {
        update_surface_primary_scanout_output(
            &f.surface,
            &f.output,
            states,
            &rendered,
            smithay::backend::renderer::element::default_primary_scanout_output_compare,
        );
        assert_eq!(surface_primary_scanout_output(&f.surface, states), Some(f.output.clone()));
    });
    f.state.az.cursor_status = CursorImageStatus::Hidden;
    let deadline = start + Duration::from_millis(590);
    let barrier = f.register(deadline);
    f.state.az.pacing.timed_waiters.insert(f.surface.downgrade());
    f.state.timed_due_at(start + Duration::from_millis(400));
    assert!(!f.state.az.out[&f.output].redraw_queued, "an absent tree must not wake its stale primary output");
    assert!(!barrier.is_signaled());
    assert_eq!(f.state.az.pacing.timed.as_ref().unwrap().1, deadline);
    f.state.timed_due_at(deadline);
    assert!(barrier.is_signaled(), "an absent tree still makes progress at its timestamp");
    assert!(f.state.az.pacing.timed_waiters.is_empty());
}

/// Each real State binds a display socket. Run a test in a private runtime
/// directory without changing the environment of parallel tests.
fn isolated(name: &str) -> bool {
    const WORKER: &str = "AIZOME_PACING_FIXTURE";
    if std::env::var_os(WORKER).is_some() {
        return true;
    }
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "aizome-pacing-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env(WORKER, "1")
        .env("XDG_RUNTIME_DIR", &dir)
        .output()
        .unwrap();
    std::fs::remove_dir_all(dir).unwrap();
    assert!(
        result.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    false
}

impl Fixture {
    fn configured_lock() -> Self {
        let mut f = Self::new(SurfaceClass::Lock);
        f.ack_role(SurfaceClass::Lock);
        f.attach();
        f.commit(4);
        f
    }
    fn commit(&mut self, target: u32) {
        send(&mut self.socket, target, 6, &[]);
        self.dispatch();
    }
    fn child(&mut self) -> (u32, WlSurface) {
        let id = self.take_id();
        send(&mut self.socket, 3, 0, &[id]);
        let manager = self.take_id();
        bind(&mut self.socket, &self.globals, "wl_subcompositor", 1, manager);
        let sub = self.take_id();
        send(&mut self.socket, manager, 1, &[sub, id, 4]);
        send(&mut self.socket, sub, 5, &[]); // wl_subsurface.set_desync
        self.dispatch();
        let surface =
            self.surface.client().unwrap().object_from_protocol_id::<WlSurface>(&self.state.az.dh, id).unwrap();
        assert!(!is_sync_subsurface(&surface));
        (id, surface)
    }
    fn pending_at(surface: &WlSurface) -> Option<Duration> {
        with_states(surface, |s| {
            s.data_map
                .get::<CommitTimerBarrierStateUserData>()
                .and_then(|t| t.lock().unwrap().next_deadline())
                .map(monotonic)
        })
    }
    fn take_wake(&mut self) -> Duration {
        let (token, at) = self.state.az.pacing.timed.take().unwrap();
        self.state.az.lh.remove(token);
        at
    }
    fn primary_output(&self) {
        use smithay::backend::renderer::element::{
            RenderElementPresentationState, RenderElementState, RenderElementStates,
        };
        let mut rendered = RenderElementStates::default();
        rendered.states.insert(
            (&self.surface).into(),
            RenderElementState {
                visible_area: 1,
                presentation_state: RenderElementPresentationState::Rendering { reason: None },
            },
        );
        with_states(&self.surface, |s| {
            smithay::desktop::utils::update_surface_primary_scanout_output(
                &self.surface,
                &self.output,
                s,
                &rendered,
                smithay::backend::renderer::element::default_primary_scanout_output_compare,
            )
        });
    }
}

#[test]
fn first_timestamps_wake_frame_callback_outputs() {
    if !isolated("pacing::scheduling_tests::first_timestamps_wake_frame_callback_outputs") {
        return;
    }
    for class in [SurfaceClass::Lock, SurfaceClass::Unmapped] {
        let mut f = match class {
            SurfaceClass::Lock => Fixture::configured_lock(),
            SurfaceClass::Unmapped => {
                let mut f = Fixture::new(class);
                f.commit(4);
                f.ack_role(class);
                f.attach();
                f
            }
            SurfaceClass::Cursor | SurfaceClass::DragIcon => unreachable!(),
        };
        let start = f.state.az.now();
        f.reset_output(start);
        f.timer();
        let deadline = start + Duration::from_millis(590);
        f.timed_commit(deadline);
        let wake = f.take_wake();
        assert_eq!(wake, start + Duration::from_millis(400), "{class:?} first request lost the preceding vblank");
        assert!(!f.state.az.out[&f.output].redraw_queued);
        assert_eq!(Fixture::pending_at(&f.surface), Some(deadline));
        f.reset_output(wake);
        f.state.timed_due_at(wake);
        assert!(f.state.az.out[&f.output].redraw_queued);
        assert_eq!(Fixture::pending_at(&f.surface), Some(deadline), "the wake must not apply future content");
        assert_eq!(next_vblank(&f.state.az, &f.output, f.state.az.now()), start + Duration::from_millis(600));
        assert!(f.state.release_timed(&f.output));
        assert_eq!(Fixture::pending_at(&f.surface), None);
        if let SurfaceClass::Unmapped = class {
            assert_eq!(f.state.az.windows.len(), 1, "the first buffer must map in the target frame");
        }
        assert!(f.surface.is_alive());
    }
}

#[derive(Clone, Copy, Debug)]
enum FifoCase {
    LockRoot,
    Unmapped,
    LockChild,
}

fn check_first_fifo(case: FifoCase) {
    let mut f = match case {
        FifoCase::LockRoot | FifoCase::LockChild => Fixture::configured_lock(),
        FifoCase::Unmapped => Fixture::new(SurfaceClass::Unmapped),
    };
    let (target, surface) = match case {
        FifoCase::LockChild => {
            let child = f.child();
            f.commit(4); // The parent's commit installs the applied tree.
            child
        }
        FifoCase::LockRoot | FifoCase::Unmapped => (4, f.surface.clone()),
    };
    f.fifo_for(target);
    let start = f.state.az.now();
    f.reset_output(start);
    if let FifoCase::LockChild = case {
        f.attach_to(target);
    }
    send(&mut f.socket, f.fifo_id, 0, &[]); // SetBarrier
    f.commit(target);
    let barrier = f.installed_barrier(&surface);
    assert!(!barrier.is_signaled());
    // Root commits already queue a frame. An initial empty XDG commit
    // and an unpaced misc child commit do not; pacing must wake them.
    assert_eq!(f.state.az.out[&f.output].redraw_queued, matches!(case, FifoCase::LockRoot));
    if let FifoCase::Unmapped = case {
        f.ack_role(SurfaceClass::Unmapped);
        f.attach();
    }
    send(&mut f.socket, f.fifo_id, 1, &[]); // WaitBarrier
    f.commit(target);
    assert!(f.state.az.out[&f.output].redraw_queued, "{case:?} first wait needs a frame");
    assert!(!barrier.is_signaled());
    if let FifoCase::Unmapped = case {
        assert!(f.state.az.windows.is_empty());
    }
    frame_drawn(&mut f.state.az, &f.output);
    assert!(barrier.is_signaled());
    assert!(f.state.release_cleared());
    if let FifoCase::Unmapped = case {
        assert_eq!(f.state.az.windows.len(), 1);
    }
    assert!(surface.is_alive());
    assert!(f.surface.is_alive());
}

#[test]
fn fifo_root_keeps_the_prior_commit_redraw() {
    if !isolated("pacing::scheduling_tests::fifo_root_keeps_the_prior_commit_redraw") {
        return;
    }
    check_first_fifo(FifoCase::LockRoot);
}

#[test]
fn first_unmapped_fifo_wait_wakes_output() {
    if !isolated("pacing::scheduling_tests::first_unmapped_fifo_wait_wakes_output") {
        return;
    }
    check_first_fifo(FifoCase::Unmapped);
}

#[test]
fn first_lock_child_fifo_wait_wakes_output() {
    if !isolated("pacing::scheduling_tests::first_lock_child_fifo_wait_wakes_output") {
        return;
    }
    check_first_fifo(FifoCase::LockChild);
}

#[test]
fn nested_first_timestamp_requires_applied_membership() {
    if !isolated("pacing::scheduling_tests::nested_first_timestamp_requires_applied_membership") {
        return;
    }
    let mut f = Fixture::configured_lock();
    let (target, surface) = f.child();
    // get_parent already names the lock root, but no parent commit has
    // installed this child in the tree that frame callbacks walk.
    assert_eq!(get_parent(&surface), Some(f.surface.clone()));
    f.timer_for(target);
    let start = f.state.az.now();
    f.reset_output(start);
    let deadline = start + Duration::from_millis(590);
    f.timed_commit_for(target, deadline);
    assert_eq!(f.take_wake(), deadline);
    assert!(!f.state.az.out[&f.output].redraw_queued);
    f.state.timed_due_at(deadline);
    assert_eq!(Fixture::pending_at(&surface), None);
    assert!(!f.state.az.out[&f.output].redraw_queued);
    assert!(surface.is_alive());
}

#[derive(Clone, Copy, Debug)]
enum OutputActivity {
    Cold,
    Stale,
    Unpowered,
}

impl Fixture {
    fn stop_output(&mut self, activity: OutputActivity) {
        let output = self.state.az.out.get_mut(&self.output).unwrap();
        match activity {
            OutputActivity::Cold => output.last_frame = None,
            OutputActivity::Stale => output.last_frame = Some(Instant::now() - BACKSTOP * 2),
            OutputActivity::Unpowered => output.powered = false,
        }
    }
}

#[test]
fn inactive_special_outputs_keep_deadline_and_backstop() {
    if !isolated("pacing::scheduling_tests::inactive_special_outputs_keep_deadline_and_backstop") {
        return;
    }
    for activity in [OutputActivity::Cold, OutputActivity::Stale, OutputActivity::Unpowered] {
        let mut f = Fixture::new(SurfaceClass::Unmapped);
        let start = f.state.az.now();
        f.reset_output(start);
        f.stop_output(activity);
        f.timer();
        let deadline = start + Duration::from_millis(590);
        f.timed_commit(deadline);
        assert_eq!(f.take_wake(), deadline, "{activity:?} must keep its timestamp fallback");
        assert!(!f.state.az.out[&f.output].redraw_queued);
        f.state.timed_due_at(deadline);
        assert_eq!(Fixture::pending_at(&f.surface), None);
        assert!(!f.state.az.out[&f.output].redraw_queued);
        assert!(f.surface.is_alive());

        let mut f = Fixture::new(SurfaceClass::Unmapped);
        f.fifo();
        let start = f.state.az.now();
        f.reset_output(start);
        f.stop_output(activity);
        send(&mut f.socket, f.fifo_id, 0, &[]);
        f.commit(4);
        let barrier = f.installed_barrier(&f.surface);
        f.ack_role(SurfaceClass::Unmapped);
        f.attach();
        send(&mut f.socket, f.fifo_id, 1, &[]);
        f.commit(4);
        assert!(!f.state.az.out[&f.output].redraw_queued);
        assert!(!barrier.is_signaled());
        assert!(f.state.az.pacing.backstop.is_some());
        // Even an unpowered output retains the existing recent-frame
        // policy; once stale, the backstop must make the first map progress.
        f.state.az.out.get_mut(&f.output).unwrap().last_frame = Some(Instant::now() - BACKSTOP * 2);
        f.state.backstop_due();
        assert!(barrier.is_signaled());
        assert_eq!(f.state.az.windows.len(), 1);
        assert!(f.surface.is_alive());
    }
}

#[test]
fn primary_output_requests_keep_existing_policy() {
    if !isolated("pacing::scheduling_tests::primary_output_requests_keep_existing_policy") {
        return;
    }
    let mut f = Fixture::new(SurfaceClass::Unmapped);
    let start = f.state.az.now();
    f.reset_output(start);
    f.stop_output(OutputActivity::Unpowered);
    f.primary_output();
    f.timer();
    let deadline = start + Duration::from_millis(590);
    f.timed_commit(deadline);
    assert_eq!(f.take_wake(), start + Duration::from_millis(400));
    assert!(!f.state.az.out[&f.output].redraw_queued);
    assert!(f.surface.is_alive());
}
