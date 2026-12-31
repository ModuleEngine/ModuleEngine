use super::*;
use egui::{
    Color32, Rect, TextureId,
    epaint::{Mesh, Primitive},
};
use winit::{
    application::ApplicationHandler,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, EventLoop},
    window::WindowId,
};

// Exercise the actual painter after recovery, including both sides of every
// scissor edge. A fractional origin used to cut off the Inspector's Z border.
fn check_fractional_clip(gpu: &mut Gpu, blank: &[u8]) {
    let texture = TextureId::Managed(0);
    let mut delta = TexturesDelta::default();
    delta.push(
        texture,
        egui::epaint::ImageDelta::full(
            egui::ColorImage::filled([1, 1], Color32::WHITE),
            egui::TextureOptions::NEAREST,
        ),
    );
    let mut mesh = Mesh::with_texture(texture);
    mesh.add_rect_with_uv(
        Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(40., 40.)),
        Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
        Color32::WHITE,
    );
    let draw = [ClippedPrimitive {
        clip_rect: Rect::from_min_max(egui::pos2(7.9, 5.9), egui::pos2(26., 24.)),
        primitive: Primitive::Mesh(mesh),
    }];
    let width = gpu.extent()[0] as usize;
    let (background, tail) = blank.as_chunks::<4>();
    assert!(tail.is_empty());
    for (scale, xs, ys) in [(1., 8..26, 6..24), (1.5, 12..39, 9..36)] {
        let (_, pixels) = gpu.paint(&draw, &mut delta, scale, true).unwrap().unwrap();
        let pixels = pixels.unwrap();
        assert_eq!(pixels.len(), blank.len());
        let (rgba, tail) = pixels.as_chunks::<4>();
        assert!(tail.is_empty());
        for (i, (pixel, bg)) in rgba.iter().zip(background).enumerate() {
            let (x, y) = (i % width, i / width);
            assert_eq!(
                pixel != bg,
                xs.contains(&x) && ys.contains(&y),
                "clip at ({x}, {y}), scale {scale}"
            );
        }
    }
}

struct RecoveryCheck;
impl ApplicationHandler for RecoveryCheck {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        let window = Arc::new(
            events
                .create_window(
                    Window::default_attributes()
                        .with_title("Acquire recovery")
                        .with_inner_size(winit::dpi::PhysicalSize::new(160, 120)),
                )
                .unwrap(),
        );
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut gpu = Gpu::new(window, &root, PainterKind::Library, false, false).unwrap();
        let errors = module_engine_vulkan::validation_error_count();
        let rect = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(40., 40.));
        let mut mesh = Mesh::with_texture(TextureId::User(u64::MAX));
        mesh.add_rect_with_uv(rect, rect, Color32::WHITE);
        let bad = [ClippedPrimitive {
            clip_rect: rect,
            primitive: Primitive::Mesh(mesh),
        }];
        let chain = gpu.root.frames.swapchain;
        let failure = gpu
            .paint(&bad, &mut TexturesDelta::default(), 1., false)
            .unwrap_err();
        assert!(failure.contains("egui-ash-renderer draw"), "{failure}");
        let frame = gpu
            .paint(&[], &mut TexturesDelta::default(), 1., true)
            .unwrap()
            .unwrap();
        assert_ne!(
            chain, gpu.root.frames.swapchain,
            "reused a swapchain with an unpresented acquisition"
        );
        let [w, h] = gpu.extent();
        assert_eq!(frame.1.as_ref().unwrap().len(), (w * h * 4) as usize);
        let replaced = gpu.root.frames.swapchain;
        gpu.root.frames.fail_before_submit = true;
        let failure = gpu
            .paint(&[], &mut TexturesDelta::default(), 1., false)
            .unwrap_err();
        assert_eq!(failure, "injected submit failure");
        let retry = gpu
            .paint(&[], &mut TexturesDelta::default(), 1., true)
            .unwrap()
            .unwrap();
        assert_ne!(replaced, gpu.root.frames.swapchain);
        assert_eq!(retry.1, frame.1);
        check_fractional_clip(&mut gpu, retry.1.as_deref().unwrap());
        // Closing immediately on the error is the normal Editor/Player path.
        assert!(
            gpu.paint(&bad, &mut TexturesDelta::default(), 1., false)
                .is_err()
        );
        drop(gpu);
        assert_eq!(module_engine_vulkan::validation_error_count(), errors);
        events.exit();
    }
    fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, _: WindowEvent) {}
}

#[test]
#[ignore = "Requires a native Vulkan window; run on a Windows or X11 desktop"]
fn failed_recording_retires_the_acquired_slot_before_retry() {
    let mut builder = EventLoop::builder();
    #[cfg(windows)]
    winit::platform::windows::EventLoopBuilderExtWindows::with_any_thread(&mut builder, true);
    #[cfg(target_os = "linux")]
    {
        use winit::platform::x11::EventLoopBuilderExtX11;
        builder.with_x11().with_any_thread(true);
    }
    builder
        .build()
        .unwrap()
        .run_app(&mut RecoveryCheck)
        .unwrap();
}
