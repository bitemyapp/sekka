//! Test both capture protocols on GPUs that require tiled DMA-BUFs.
//! The test client uses an independent context to check pixels after ready.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aizome_comp_core::smithay::backend::{
    allocator::{
        Allocator, Buffer, Format, Fourcc, Modifier,
        dmabuf::{AsDmabuf, Dmabuf},
        gbm::{GbmAllocator, GbmBufferFlags, GbmDevice},
    },
    egl::{EGLContext, EGLDisplay},
    renderer::{Bind, ExportMem, gles::GlesRenderer},
};
use aizome_comp_core::smithay::utils::Rectangle;
use wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1;

fn env_render_node(value: Option<OsString>) -> Option<PathBuf> {
    value.filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// Allocate capture buffers on the GPU selected for the headless compositor.
pub fn render_node() -> Option<PathBuf> {
    env_render_node(std::env::var_os("AIZOME_RENDER_NODE")).or_else(|| {
        std::fs::read_dir("/dev/dri")
            .ok()?
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.starts_with("renderD"))
            })
            .min()
    })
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

    pub fn pixel(&mut self, x: i32, y: i32) -> [u8; 3] {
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

    #[test]
    fn empty_render_node_env_is_ignored() {
        assert_eq!(env_render_node(None), None);
        assert_eq!(env_render_node(Some(OsString::new())), None);
        assert_eq!(
            env_render_node(Some(OsString::from("/dev/dri/renderD129"))),
            Some(PathBuf::from("/dev/dri/renderD129"))
        );
    }
}
