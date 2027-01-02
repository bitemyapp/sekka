//! Scheduling uses real compositor state and surface identities. Only the
//! output presentation metadata and the wake time are synthetic.

use super::*;
use crate::backend::{Backend, headless::Headless};
use crate::cli::{self, RendererKind};
use crate::state::ClientState;
use smithay::reexports::calloop::EventLoop;
use smithay::reexports::wayland_server::Display;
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
    _event_loop: EventLoop<'static, State>,
    _socket: UnixStream,
    surface: WlSurface,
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
        Self { state, _event_loop: event_loop, _socket: socket, surface, output }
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

#[test]
fn timed_waiters_keep_frame_callback_outputs() {
    // State binds a Wayland socket using XDG_RUNTIME_DIR. A subprocess
    // gives this fixture its own runtime directory without changing other
    // tests' environment or using the person's desktop socket.
    const WORKER: &str = "AIZOME_PACING_FIXTURE";
    if std::env::var_os(WORKER).is_none() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("aizome-pacing-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "pacing::scheduling_tests::timed_waiters_keep_frame_callback_outputs", "--nocapture"])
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
