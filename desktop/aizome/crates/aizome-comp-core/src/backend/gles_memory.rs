//! Opt-in real NVIDIA test. Run alone in a fresh process (see performance.md).
use std::time::Instant;

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::gles::{Capability, GlesRenderbuffer};
use smithay::backend::renderer::{Bind, ExportMem, Frame, ImportMem, Offscreen, Renderer};
use smithay::utils::{Rectangle, Transform};

fn anonymous_kib() -> u64 {
    std::fs::read_to_string("/proc/self/smaps_rollup")
        .unwrap()
        .lines()
        .find_map(|l| l.strip_prefix("Anonymous:"))
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

#[test]
#[ignore = "requires an explicit AIZOME_RENDER_NODE on NVIDIA and an isolated test process"]
fn nvidia_frame_memory() {
    let node = std::env::var("AIZOME_RENDER_NODE").unwrap();
    let (mut r, _) = super::open_gles(node.as_ref()).unwrap();
    assert!(super::super::gles::nvidia(r.egl_context().display()), "expected NVIDIA EGL on {node}");
    assert!(r.capabilities().contains(&Capability::ExportFence));
    assert!(!r.capabilities().contains(&Capability::Fencing));
    let size = (64, 64).into();
    let area = Rectangle::from_size(size);
    let mut rb = Offscreen::<GlesRenderbuffer>::create_buffer(&mut r, Fourcc::Abgr8888, size).unwrap();
    let textures: Vec<_> = (0..8)
        .map(|i| r.import_memory(&[i * 32, 0, 255, 255], Fourcc::Abgr8888, (1, 1).into(), false).unwrap())
        .collect();
    const BATCH: usize = 32_768;
    // After warmup 262,144 frames cost ~4 MiB when only the frame
    // fence remains and ~33 MiB with the extra texture fences.
    let limit = if std::env::var("__GL_4718a5").as_deref() == Ok("0") { 1024 } else { 6144 };
    let mut base = 0;
    let start = Instant::now();
    for i in 1..=10 * BATCH {
        let sync = {
            let mut fb = r.bind(&mut rb).unwrap();
            let mut frame = r.render(&mut fb, (64, 64).into(), Transform::Normal).unwrap();
            for (n, t) in textures.iter().enumerate() {
                let dst = Rectangle::new((((n + i) % 8) as i32 * 8, 0).into(), (8, 64).into());
                Frame::render_texture_from_to(
                    &mut frame,
                    t,
                    Rectangle::from_size((1., 1.).into()),
                    dst,
                    &[Rectangle::from_size(dst.size)],
                    &[],
                    Transform::Normal,
                    1.,
                )
                .unwrap();
            }
            frame.finish().unwrap()
        };
        // No unbounded queue of unfinished frames can account for the RSS.
        sync.wait().unwrap();
        if i % BATCH <= 1 {
            drop(sync.export().expect("native completion fence"));
            let fb = r.bind(&mut rb).unwrap();
            let mapping = r.copy_framebuffer(&fb, area, Fourcc::Abgr8888).unwrap();
            let pixels = r.map_texture(&mapping).unwrap();
            for n in 0..8 {
                let offset = (32 * 64 + (n + i) % 8 * 8 + 4) * 4;
                assert_eq!(&pixels[offset..offset + 4], &[n as u8 * 32, 0, 255, 255]);
            }
        }
        if i % BATCH == 0 {
            let kib = anonymous_kib();
            eprintln!("{i} frames: {kib} KiB anonymous after {:?}", start.elapsed());
            if i == 2 * BATCH {
                base = kib;
            } else if i > 2 * BATCH {
                assert!(kib <= base + limit, "anonymous memory grew from {base} to {kib} KiB");
            }
        }
    }
}
