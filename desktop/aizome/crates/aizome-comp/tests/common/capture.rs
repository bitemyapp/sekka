//! Test both capture protocols on GPUs that require tiled DMA-BUFs.
//! The test client uses an independent context to check pixels after ready.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use aizome_comp_core::smithay::backend::{
    allocator::{
        Allocator, Buffer, Format, Fourcc, Modifier,
        dmabuf::{AsDmabuf, Dmabuf},
        gbm::{GbmAllocator, GbmBufferFlags, GbmDevice},
    },
    drm::{DrmNode, NodeType},
    egl::{EGLContext, EGLDisplay},
    renderer::{Bind, ExportMem, gles::GlesRenderer},
};
use aizome_comp_core::smithay::utils::Rectangle;
use aizome_ipc::{Rect, Request, Response};
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1;
use wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_dmabuf_feedback_v1::{Event, ZwpLinuxDmabufFeedbackV1};
use wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1;

use crate::common::{Compositor, Spec, TestClient, near, rgb};

// Keep the whole window above the midline so a vertical flip puts its
// centre on the desktop and the opposite sample in the window.
const WINDOW: Rect = Rect { x: 100, y: 100, w: 300, h: 200 };

pub fn gpu_window(c: &Compositor, color: u32) -> Option<TestClient> {
    let Response::Stats { stats } = c.request(Request::Stats { reset: false }) else { panic!("no stats") };
    if stats.renderer == "pixman" {
        eprintln!("GLES unavailable: skipping DMA-BUF capture");
        return None;
    }
    let app_id = "org.test.capture";
    let client = c.client(Spec::new(app_id, color).size(WINDOW.w, WINDOW.h));
    let id = c.wait_window(app_id).id;
    c.ok(Request::Move { id: Some(id), x: WINDOW.x, y: WINDOW.y });
    c.settle();
    Some(client)
}

#[derive(Default)]
struct Feedback {
    main_device: Option<u64>,
}

impl Dispatch<ZwpLinuxDmabufFeedbackV1, ()> for Feedback {
    fn event(
        state: &mut Self,
        _: &ZwpLinuxDmabufFeedbackV1,
        event: Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let Event::MainDevice { device } = event {
            state.main_device = Some(u64::from_ne_bytes(device.try_into().unwrap()));
        }
    }
}

/// The headless compositor can fall back from AIZOME_RENDER_NODE to another
/// GPU. Allocate on the device it advertises in linux-dmabuf v4 feedback.
pub fn render_node(conn: &Connection, dmabuf: &ZwpLinuxDmabufV1) -> PathBuf {
    let mut queue = conn.new_event_queue::<Feedback>();
    let mut state = Feedback::default();
    let feedback = dmabuf.get_default_feedback(&queue.handle(), ());
    queue.roundtrip(&mut state).unwrap();
    feedback.destroy();
    let device = state.main_device.expect("no main device in DMA-BUF feedback");
    DrmNode::from_dev_id(device).expect("DRM device").dev_path_with_type(NodeType::Render).expect("DRM render node")
}

fn select_modifiers(
    supported: impl IntoIterator<Item = Format>,
    format: Fourcc,
    offered: Option<&[u64]>,
) -> Vec<Modifier> {
    let matching: Vec<_> = supported
        .into_iter()
        .filter(|candidate| {
            candidate.code == format && offered.is_none_or(|modifiers| modifiers.contains(&candidate.modifier.into()))
        })
        .map(|candidate| candidate.modifier)
        .collect();
    // Prefer explicit modifiers so GBM does not reject DRM_FORMAT_MOD_INVALID
    // in the list and silently fall back to implicit allocation.
    let explicit: Vec<_> = matching.iter().copied().filter(|m| *m != Modifier::Invalid).collect();
    if !explicit.is_empty() { explicit } else { matching }
}

pub struct GpuCapture {
    renderer: GlesRenderer,
    buffer: Dmabuf,
}

impl GpuCapture {
    pub fn new(node: &Path, fourcc: u32, size: (u32, u32), offered: Option<&[u64]>) -> Self {
        let file = std::fs::File::options().read(true).write(true).open(node).unwrap();
        let gbm = GbmDevice::new(Arc::new(file)).unwrap();
        // Safety: the display owns a clone of the GBM device.
        let display = unsafe { EGLDisplay::new(gbm.clone()).unwrap() };
        // Safety: only this test thread uses the new context.
        let renderer = unsafe { GlesRenderer::new(EGLContext::new(&display).unwrap()).unwrap() };
        let format = Fourcc::try_from(fourcc).unwrap();
        let modifiers = select_modifiers(Bind::<Dmabuf>::supported_formats(&renderer).unwrap(), format, offered);
        assert!(!modifiers.is_empty(), "no common renderable capture modifier");
        let mut allocator = GbmAllocator::new(gbm, GbmBufferFlags::RENDERING);
        let buffer = allocator.create_buffer(size.0, size.1, format, &modifiers).unwrap().export().unwrap();
        Self { renderer, buffer }
    }

    pub fn add_planes(&self, params: &ZwpLinuxBufferParamsV1) {
        let modifier: u64 = self.buffer.format().modifier.into();
        for (plane, ((fd, offset), stride)) in
            self.buffer.handles().zip(self.buffer.offsets()).zip(self.buffer.strides()).enumerate()
        {
            params.add(fd, plane as u32, offset, stride, (modifier >> 32) as u32, modifier as u32);
        }
    }

    pub fn assert_upright(&mut self, color: u32) {
        let (x, y) = (WINDOW.x + WINDOW.w / 2, WINDOW.y + WINDOW.h / 2);
        let mirror_y = self.buffer.size().h - 1 - y;
        let at = self.pixel(x, y);
        let mirrored = self.pixel(x, mirror_y);
        assert!(near(at, rgb(color)), "window at ({x}, {y}): {at:?}, expected {color:#08x}");
        assert!(!near(mirrored, rgb(color)), "desktop at ({x}, {mirror_y}) has the window colour: {mirrored:?}");
    }

    fn pixel(&mut self, x: i32, y: i32) -> [u8; 3] {
        let framebuffer = self.renderer.bind(&mut self.buffer).unwrap();
        let mapping = self
            .renderer
            .copy_framebuffer(&framebuffer, Rectangle::new((x, y).into(), (1, 1).into()), Fourcc::Abgr8888)
            .unwrap();
        let pixel = self.renderer.map_texture(&mapping).unwrap();
        [pixel[0], pixel[1], pixel[2]]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_explicit_modifiers_over_invalid() {
        let tiled = Modifier::from(0x0300_0000_0060_6014);
        let supported = [
            Format { code: Fourcc::Xrgb8888, modifier: tiled },
            Format { code: Fourcc::Xrgb8888, modifier: Modifier::Invalid },
            Format { code: Fourcc::Argb8888, modifier: Modifier::Linear },
        ];
        assert_eq!(select_modifiers(supported, Fourcc::Xrgb8888, None), [tiled]);
        assert_eq!(
            select_modifiers(supported, Fourcc::Xrgb8888, Some(&[tiled.into(), Modifier::Invalid.into()])),
            [tiled]
        );
        assert_eq!(
            select_modifiers(supported, Fourcc::Xrgb8888, Some(&[Modifier::Invalid.into()])),
            [Modifier::Invalid]
        );
        assert!(select_modifiers(supported, Fourcc::Xrgb8888, Some(&[Modifier::Linear.into()])).is_empty());
    }
}
