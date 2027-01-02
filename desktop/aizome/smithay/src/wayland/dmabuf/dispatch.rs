use std::sync::{atomic::AtomicBool, Mutex};

use wayland_protocols::wp::linux_dmabuf::zv1::server::{
    zwp_linux_buffer_params_v1, zwp_linux_dmabuf_feedback_v1, zwp_linux_dmabuf_v1,
};
use wayland_server::{
    backend::ClientId, protocol::wl_buffer, Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New,
    Resource,
};

use crate::{
    backend::allocator::dmabuf::{Dmabuf, Plane, MAX_PLANES},
    wayland::{buffer::BufferHandler, compositor},
};

use super::{
    DmabufData, DmabufFeedbackData, DmabufGlobal, DmabufGlobalData, DmabufHandler, DmabufParamsData,
    DmabufState, Import, ImportNotifier, Modifier, SurfaceDmabufFeedbackState,
};

impl<D> Dispatch<wl_buffer::WlBuffer, Dmabuf, D> for DmabufState
where
    D: Dispatch<wl_buffer::WlBuffer, Dmabuf> + BufferHandler,
{
    fn request(
        _data: &mut D,
        _client: &Client,
        _buffer: &wl_buffer::WlBuffer,
        request: wl_buffer::Request,
        _udata: &Dmabuf,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            wl_buffer::Request::Destroy => {
                // Handled in the destroyed callback.
            }

            _ => unreachable!(),
        }
    }

    fn destroyed(data: &mut D, _client: ClientId, buffer: &wl_buffer::WlBuffer, _udata: &Dmabuf) {
        // The Rust Wayland backend keeps the resource alive through this
        // callback. Its final reader can be dropped by the compositor hook.
        compositor::with_buffer_release_silenced(buffer, || data.buffer_destroyed(buffer));
    }
}

impl<D> Dispatch<zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1, DmabufData, D> for DmabufState
where
    D: Dispatch<zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1, DmabufData>
        + Dispatch<zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1, DmabufParamsData>
        + Dispatch<zwp_linux_dmabuf_feedback_v1::ZwpLinuxDmabufFeedbackV1, DmabufFeedbackData>
        + DmabufHandler
        + 'static,
{
    fn request(
        state: &mut D,
        _client: &Client,
        _resource: &zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
        request: zwp_linux_dmabuf_v1::Request,
        data: &DmabufData,
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            zwp_linux_dmabuf_v1::Request::Destroy => {}

            zwp_linux_dmabuf_v1::Request::CreateParams { params_id } => {
                data_init.init(
                    params_id,
                    DmabufParamsData {
                        id: data.id,
                        used: AtomicBool::new(false),
                        formats: data.formats.clone(),
                        modifier: Mutex::new(None),
                        planes: Mutex::new(Vec::with_capacity(MAX_PLANES)),
                    },
                );
            }

            zwp_linux_dmabuf_v1::Request::GetDefaultFeedback { id } => {
                let feedback = data_init.init(
                    id,
                    DmabufFeedbackData {
                        known_default_feedbacks: data.known_default_feedbacks.clone(),
                        surface: None,
                    },
                );

                data.known_default_feedbacks
                    .lock()
                    .unwrap()
                    .push(feedback.downgrade());

                data.default_feedback
                    .as_ref()
                    .unwrap()
                    .lock()
                    .unwrap()
                    .send(&feedback);
            }

            zwp_linux_dmabuf_v1::Request::GetSurfaceFeedback { id, surface } => {
                let feedback = data_init.init(
                    id,
                    DmabufFeedbackData {
                        known_default_feedbacks: data.known_default_feedbacks.clone(),
                        surface: Some(surface.downgrade()),
                    },
                );

                let surface_feedback = compositor::with_states(&surface, |states| {
                    states
                        .data_map
                        .insert_if_missing_threadsafe(SurfaceDmabufFeedbackState::default);
                    let feedback_state = states.data_map.get::<SurfaceDmabufFeedbackState>().unwrap();
                    feedback_state.add_instance(&feedback, || {
                        state
                            .new_surface_feedback(&surface, &DmabufGlobal { id: data.id })
                            .unwrap_or_else(|| {
                                data.default_feedback.as_ref().unwrap().lock().unwrap().clone()
                            })
                    })
                });

                surface_feedback.send(&feedback);
            }

            _ => unreachable!(),
        }
    }
}

impl<D> Dispatch<zwp_linux_dmabuf_feedback_v1::ZwpLinuxDmabufFeedbackV1, DmabufFeedbackData, D>
    for DmabufState
where
    D: Dispatch<zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1, DmabufData>
        + Dispatch<zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1, DmabufParamsData>
        + Dispatch<zwp_linux_dmabuf_feedback_v1::ZwpLinuxDmabufFeedbackV1, DmabufFeedbackData>
        + 'static,
{
    fn request(
        _state: &mut D,
        _client: &Client,
        resource: &zwp_linux_dmabuf_feedback_v1::ZwpLinuxDmabufFeedbackV1,
        request: <zwp_linux_dmabuf_feedback_v1::ZwpLinuxDmabufFeedbackV1 as Resource>::Request,
        data: &DmabufFeedbackData,
        _dhandle: &DisplayHandle,
        _data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            zwp_linux_dmabuf_feedback_v1::Request::Destroy => {
                data.known_default_feedbacks
                    .lock()
                    .unwrap()
                    .retain(|feedback| feedback != resource);

                if let Some(surface) = data.surface.as_ref().and_then(|s| s.upgrade().ok()) {
                    compositor::with_states(&surface, |states| {
                        if let Some(surface_state) = states.data_map.get::<SurfaceDmabufFeedbackState>() {
                            surface_state.remove_instance(resource);
                        }
                    })
                }
            }
            _ => unreachable!(),
        }
    }
}

impl<D> GlobalDispatch<zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1, DmabufGlobalData, D> for DmabufState
where
    D: GlobalDispatch<zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1, DmabufGlobalData>
        + Dispatch<zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1, DmabufData>
        + Dispatch<zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1, DmabufParamsData>
        + 'static,
{
    fn bind(
        _state: &mut D,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1>,
        global_data: &DmabufGlobalData,
        data_init: &mut DataInit<'_, D>,
    ) {
        let data = DmabufData {
            formats: global_data.formats.clone(),
            id: global_data.id,
            default_feedback: global_data.default_feedback.clone(),
            known_default_feedbacks: global_data.known_default_feedbacks.clone(),
        };

        let zwp_dmabuf = data_init.init(resource, data);

        // Immediately send format info to the client if we are the correct version.
        //
        // These events are deprecated in version 4 of the protocol.
        if zwp_dmabuf.version() < zwp_linux_dmabuf_v1::REQ_GET_DEFAULT_FEEDBACK_SINCE {
            for (fourcc, modifiers) in &*global_data.formats {
                // Modifier support got added in version 3
                if zwp_dmabuf.version() < zwp_linux_dmabuf_v1::EVT_MODIFIER_SINCE {
                    if modifiers.contains(&Modifier::Invalid) || modifiers.contains(&Modifier::Linear) {
                        zwp_dmabuf.format(*fourcc as u32);
                    }
                    continue;
                }

                for modifier in modifiers {
                    let modifier_hi = (Into::<u64>::into(*modifier) >> 32) as u32;
                    let modifier_lo = Into::<u64>::into(*modifier) as u32;
                    zwp_dmabuf.modifier(*fourcc as u32, modifier_hi, modifier_lo);
                }
            }
        }
    }

    fn can_view(client: Client, global_data: &DmabufGlobalData) -> bool {
        (global_data.filter)(&client)
    }
}

impl<D> Dispatch<zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1, DmabufParamsData, D> for DmabufState
where
    D: Dispatch<zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1, DmabufParamsData>
        + Dispatch<wl_buffer::WlBuffer, Dmabuf>
        + BufferHandler
        + DmabufHandler,
{
    fn request(
        state: &mut D,
        _client: &Client,
        params: &zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1,
        request: zwp_linux_buffer_params_v1::Request,
        data: &DmabufParamsData,
        dh: &DisplayHandle,
        data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            zwp_linux_buffer_params_v1::Request::Destroy => {}

            zwp_linux_buffer_params_v1::Request::Add {
                fd,
                plane_idx,
                offset,
                stride,
                modifier_hi,
                modifier_lo,
            } => {
                if !data.ensure_unused(params) {
                    return;
                }

                // Plane index should not be too large
                if plane_idx as usize >= MAX_PLANES {
                    params.post_error(
                        zwp_linux_buffer_params_v1::Error::PlaneIdx,
                        format!("Plane index {} is out of bounds", plane_idx),
                    );
                    return;
                }

                let mut planes = data.planes.lock().unwrap();

                // Is the index already set?
                if planes.iter().any(|plane| plane.plane_idx == plane_idx) {
                    params.post_error(
                        zwp_linux_buffer_params_v1::Error::PlaneSet,
                        format!("Plane index {} is already set.", plane_idx),
                    );
                    return;
                }

                planes.push(Plane {
                    fd,
                    plane_idx,
                    offset,
                    stride,
                });

                let modifier = Modifier::from(((modifier_hi as u64) << 32) + (modifier_lo as u64));
                let mut data_modifier = data.modifier.lock().unwrap();
                if let Some(data_modifier) = *data_modifier {
                    if params.version() >= 5 && modifier != data_modifier {
                        params.post_error(
                            zwp_linux_buffer_params_v1::Error::InvalidFormat,
                            format!(
                                "Planes have non-matching modifiers: {:?} != {:?}",
                                modifier, data_modifier
                            ),
                        );
                    }
                } else {
                    *data_modifier = Some(modifier);
                }
            }

            zwp_linux_buffer_params_v1::Request::Create {
                width,
                height,
                format,
                flags,
            } => {
                // create_dmabuf performs an implicit ensure_unused function call.
                if let Some(dmabuf) = data.create_dmabuf(params, width, height, format, flags, None) {
                    if state.dmabuf_state().globals.contains_key(&data.id) {
                        let notifier = ImportNotifier::new(
                            params.clone(),
                            dh.clone(),
                            dmabuf.clone(),
                            Import::Falliable,
                        );
                        state.dmabuf_imported(&DmabufGlobal { id: data.id }, dmabuf, notifier);
                    } else {
                        // If the dmabuf global was destroyed, we cannot import any buffers.
                        params.failed();
                    }
                }
            }

            zwp_linux_buffer_params_v1::Request::CreateImmed {
                buffer_id,
                width,
                height,
                format,
                flags,
            } => {
                // Client is killed if the if statement is not taken.
                // create_dmabuf performs an implicit ensure_unused function call.
                if let Some(dmabuf) = data.create_dmabuf(params, width, height, format, flags, None) {
                    if state.dmabuf_state().globals.contains_key(&data.id) {
                        // The buffer isn't technically valid during data_init, but the client is not allowed to use the buffer until ready.
                        let buffer = data_init.init(buffer_id, dmabuf.clone());
                        let notifier = ImportNotifier::new(
                            params.clone(),
                            dh.clone(),
                            dmabuf.clone(),
                            Import::Infallible(buffer),
                        );
                        state.dmabuf_imported(&DmabufGlobal { id: data.id }, dmabuf, notifier);
                    } else {
                        // Buffer import failed. The protocol documentation heavily implies killing the
                        // client is the right thing to do here.
                        params.post_error(
                            zwp_linux_buffer_params_v1::Error::InvalidWlBuffer,
                            "dmabuf global was destroyed on server",
                        );
                    }
                }
            }

            _ => unreachable!(),
        }
    }
}

#[cfg(test)]
mod destroy_callback_tests {
    use super::*;
    use crate::{
        backend::{allocator::Fourcc, renderer::utils::Buffer},
        wayland::{
            buffer::BufferHandler,
            single_pixel_buffer::{SinglePixelBufferState, SinglePixelBufferUserData},
        },
    };
    use std::{
        io::{Read, Write},
        os::unix::net::UnixStream,
        sync::Arc,
        time::Duration,
    };
    use wayland_server::{backend::ClientData, Display};

    struct TestClient;
    impl ClientData for TestClient {}

    struct TestState {
        reader: Option<Buffer>,
        other_reader: Option<Buffer>,
        rearm: bool,
        alive_in_callback: bool,
        called: bool,
    }

    impl BufferHandler for TestState {
        fn buffer_destroyed(&mut self, buffer: &wl_buffer::WlBuffer) {
            self.called = true;
            self.alive_in_callback = buffer.is_alive();
            drop(self.reader.take());
            if self.rearm {
                drop(Buffer::with_implicit(buffer.clone()));
            }
            drop(self.other_reader.take());
        }
    }

    wayland_server::delegate_dispatch!(TestState: [wl_buffer::WlBuffer: Dmabuf] => DmabufState);
    wayland_server::delegate_dispatch!(TestState: [wl_buffer::WlBuffer: SinglePixelBufferUserData] => SinglePixelBufferState);

    #[derive(Clone, Copy, Debug)]
    enum BufferKind {
        Dmabuf,
        SinglePixel,
    }

    fn buffers(
        client: &Client,
        dh: &DisplayHandle,
        kind: BufferKind,
    ) -> (wl_buffer::WlBuffer, wl_buffer::WlBuffer) {
        match kind {
            BufferKind::Dmabuf => {
                // Only identities and ownership matter here. No renderer imports
                // the descriptor, and the raw client inspects emitted events.
                let mut builder = Dmabuf::builder(
                    (1, 1),
                    Fourcc::Xrgb8888,
                    Modifier::Linear,
                    super::super::DmabufFlags::empty(),
                );
                builder.add_plane(std::fs::File::open("/dev/null").unwrap().into(), 0, 0, 4);
                let allocation = builder.build().unwrap();
                let first = client
                    .create_resource::<wl_buffer::WlBuffer, _, TestState>(dh, 1, allocation.clone())
                    .unwrap();
                let second = client
                    .create_resource::<wl_buffer::WlBuffer, _, TestState>(dh, 1, allocation)
                    .unwrap();
                (first, second)
            }
            BufferKind::SinglePixel => {
                let make_buffer = || {
                    client
                        .create_resource::<wl_buffer::WlBuffer, _, TestState>(
                            dh,
                            1,
                            SinglePixelBufferUserData {
                                r: 0,
                                g: 0,
                                b: 0,
                                a: u32::MAX,
                            },
                        )
                        .unwrap()
                };
                (make_buffer(), make_buffer())
            }
        }
    }

    fn exercise_destroy_callback(
        kind: BufferKind,
        rearm: bool,
        make_reader: impl FnOnce(wl_buffer::WlBuffer) -> Buffer,
    ) -> usize {
        let mut display = Display::<TestState>::new().unwrap();
        let mut dh = display.handle();
        let (server, mut wire) = UnixStream::pair().unwrap();
        wire.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
        let client = dh.insert_client(server, Arc::new(TestClient)).unwrap();
        let (buffer, other) = buffers(&client, &dh, kind);
        let object_id = buffer.id().protocol_id();
        let mut state = TestState {
            reader: Some(make_reader(buffer.clone())),
            other_reader: Some(Buffer::with_implicit(other.clone())),
            rearm,
            alive_in_callback: false,
            called: false,
        };
        // wl_buffer.destroy: object ID, then an eight-byte request with opcode 0.
        wire.write_all(&object_id.to_ne_bytes()).unwrap();
        wire.write_all(&(8u32 << 16).to_ne_bytes()).unwrap();
        display.dispatch_clients(&mut state).unwrap();
        display.flush_clients().unwrap();
        assert!(state.called);
        if !cfg!(feature = "use_system_lib") {
            assert!(
                state.alive_in_callback,
                "exercise the Rust backend's destruction window"
            );
        }
        assert!(
            !buffer.is_alive(),
            "the backend removes the resource after its callback"
        );
        let mut events = Vec::new();
        loop {
            let mut bytes = [0; 32];
            match wire.read(&mut bytes) {
                Ok(0) => break,
                Ok(n) => events.extend_from_slice(&bytes[..n]),
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    break
                }
                Err(error) => panic!("{error}"),
            }
        }
        let mut releases = 0;
        let mut other_releases = 0;
        let mut offset = 0;
        while offset < events.len() {
            let sender = u32::from_ne_bytes(events[offset..offset + 4].try_into().unwrap());
            let header = u32::from_ne_bytes(events[offset + 4..offset + 8].try_into().unwrap());
            if sender == object_id && header as u16 == 0 {
                releases += 1;
            }
            if sender == other.id().protocol_id() && header as u16 == 0 {
                other_releases += 1;
            }
            offset += (header >> 16) as usize;
        }
        assert_eq!(other_releases, 1, "another export keeps its independent release");
        releases
    }

    #[test]
    fn final_reader_dropped_by_destroy_callback_emits_no_release() {
        assert_eq!(
            exercise_destroy_callback(BufferKind::Dmabuf, false, Buffer::with_implicit),
            0
        );
    }

    #[test]
    fn reader_rearmed_inside_destroy_callback_emits_no_release() {
        assert_eq!(
            exercise_destroy_callback(BufferKind::Dmabuf, true, Buffer::with_implicit),
            0
        );
    }

    #[test]
    fn single_pixel_drop_and_rearm_emit_no_release() {
        let releases = [false, true]
            .map(|rearm| exercise_destroy_callback(BufferKind::SinglePixel, rearm, Buffer::with_implicit));
        assert_eq!(
            releases,
            [0, 0],
            "silence both single-pixel destruction callbacks"
        );
    }

    #[cfg(feature = "backend_drm")]
    fn exercise_explicit_destroy_callback(rearm: bool) {
        use crate::{
            backend::drm::DrmDeviceFd,
            utils::DeviceFd,
            wayland::drm_syncobj::{test_point, DrmTimeline},
        };
        use drm::control::Device;
        use std::{fs::OpenOptions, os::fd::OwnedFd};

        let timeline = std::fs::read_dir("/dev/dri")
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().starts_with("renderD"))
            .find_map(|entry| {
                let file = OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(entry.path())
                    .ok()?;
                let device = DrmDeviceFd::new(DeviceFd::from(OwnedFd::from(file)));
                let handle = device.create_syncobj(false).ok()?;
                let imported = device
                    .syncobj_to_fd(handle, false)
                    .and_then(|fd| DrmTimeline::new(&device, fd));
                device.destroy_syncobj(handle).unwrap();
                imported
                    .ok()
                    .filter(|timeline| timeline.query_signalled_point().is_ok())
                    .map(|timeline| (device, timeline))
            });
        assert!(
            timeline.is_some() || std::env::var("SMITHAY_TEST_REQUIRE_SYNCOBJ").as_deref() != Ok("1"),
            "SMITHAY_TEST_REQUIRE_SYNCOBJ=1 requires a render node with syncobj timeline support"
        );
        let Some((_device, timeline)) = timeline else {
            return;
        };
        let releases = exercise_destroy_callback(BufferKind::Dmabuf, rearm, |buffer| {
            Buffer::with_explicit(buffer, test_point(&timeline, 1), test_point(&timeline, 2))
        });
        assert_eq!(releases, 0);
        assert_eq!(timeline.query_signalled_point().unwrap(), 2);
    }

    #[cfg(feature = "backend_drm")]
    #[test]
    fn final_reader_dropped_by_destroy_callback_signals_explicit_release() {
        exercise_explicit_destroy_callback(false);
    }

    #[cfg(feature = "backend_drm")]
    #[test]
    fn reader_rearmed_inside_destroy_callback_preserves_explicit_release() {
        exercise_explicit_destroy_callback(true);
    }
    #[test]
    fn exports_in_distinct_displays_have_independent_busy_intervals() {
        fn endpoint() -> (Display<TestState>, Client, UnixStream) {
            let display = Display::<TestState>::new().unwrap();
            let mut dh = display.handle();
            let (server, wire) = UnixStream::pair().unwrap();
            wire.set_nonblocking(true).unwrap();
            let client = dh.insert_client(server, Arc::new(TestClient)).unwrap();
            (display, client, wire)
        }

        fn release_count(wire: &mut UnixStream) -> usize {
            let mut events = Vec::new();
            loop {
                let mut bytes = [0; 64];
                match wire.read(&mut bytes) {
                    Ok(0) => break,
                    Ok(n) => events.extend_from_slice(&bytes[..n]),
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(error) => panic!("{error}"),
                }
            }
            let mut count = 0;
            let mut offset = 0;
            while offset < events.len() {
                let header = u32::from_ne_bytes(events[offset + 4..offset + 8].try_into().unwrap());
                assert_eq!(header as u16, 0, "only wl_buffer.release can be emitted");
                count += 1;
                offset += (header >> 16) as usize;
            }
            count
        }

        let mut observations = Vec::new();
        for kind in [BufferKind::Dmabuf, BufferKind::SinglePixel] {
            for share_object_data in [false, true] {
                let (mut first_display, first_client, mut first_wire) = endpoint();
                let (mut second_display, second_client, mut second_wire) = endpoint();
                let (first, _) = buffers(&first_client, &first_display.handle(), kind);
                let second = match (kind, share_object_data) {
                    // Reusing ObjectData is valid, so its allocation address is
                    // not a sufficient substitute for backend identity.
                    (BufferKind::Dmabuf, true) => {
                        let data = first
                            .object_data()
                            .unwrap()
                            .clone()
                            .downcast::<wayland_server::ResourceData<wl_buffer::WlBuffer, Dmabuf>>()
                            .unwrap();
                        second_client
                            .create_resource_from_objdata::<wl_buffer::WlBuffer, TestState>(
                                &second_display.handle(),
                                1,
                                data,
                            )
                            .unwrap()
                    }
                    (BufferKind::SinglePixel, true) => {
                        let data = first.object_data().unwrap().clone()
                            .downcast::<wayland_server::ResourceData<wl_buffer::WlBuffer, SinglePixelBufferUserData>>()
                            .unwrap();
                        second_client
                            .create_resource_from_objdata::<wl_buffer::WlBuffer, TestState>(
                                &second_display.handle(),
                                1,
                                data,
                            )
                            .unwrap()
                    }
                    (BufferKind::Dmabuf, false) => second_client
                        .create_resource::<wl_buffer::WlBuffer, _, TestState>(
                            &second_display.handle(),
                            1,
                            first.data::<Dmabuf>().unwrap().clone(),
                        )
                        .unwrap(),
                    (BufferKind::SinglePixel, false) => {
                        buffers(&second_client, &second_display.handle(), kind).0
                    }
                };
                assert!(first.is_alive() && second.is_alive());
                if !cfg!(feature = "use_system_lib") {
                    assert_eq!(first.id(), second.id(), "exercise colliding Rust backend IDs");
                }
                let alias = wl_buffer::WlBuffer::from_id(&first_display.handle(), first.id()).unwrap();
                let first_reader = Buffer::with_implicit(alias);
                let second_reader = Buffer::with_implicit(second);
                drop(first_reader);
                first_display.flush_clients().unwrap();
                second_display.flush_clients().unwrap();
                let first_phase = [release_count(&mut first_wire), release_count(&mut second_wire)];
                drop(second_reader);
                first_display.flush_clients().unwrap();
                second_display.flush_clients().unwrap();
                let second_phase = [release_count(&mut first_wire), release_count(&mut second_wire)];
                observations.push((
                    kind,
                    share_object_data,
                    [first_phase[0], first_phase[1], second_phase[0], second_phase[1]],
                ));
            }
        }
        assert!(
            observations.iter().all(|(_, _, events)| *events == [1, 0, 0, 1]),
            "{observations:?}"
        );
    }
}
