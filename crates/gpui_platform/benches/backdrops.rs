//! GPU time for a moving grid behind glass, in physical pixels.
//! Each line gives the scene, frame count, median and p95 in milliseconds.
//! cargo bench -p gpui_platform --bench backdrops --features bench-support,runtime_shaders
//! Set GPUI_CAPTURE_DIR to save the first and last frames outside the timed run.

use anyhow::{Context, Result, ensure};
use gpui::{
    Backdrop, Bounds, ContentMask, Corners, DevicePixels, GlassShape, Quad, Refraction,
    ScaledPixels as Px, Scene, point, rgb, size,
};

const WIDTH: i32 = 2160;
const HEIGHT: i32 = 1460;
const FRAMES: usize = 24;

fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Px> {
    Bounds::new(point(Px(x), Px(y)), size(Px(w), Px(h)))
}

fn scene(case: &str, frame: usize) -> Scene {
    let mut scene = Scene::default();
    let screen = rect(0., 0., WIDTH as f32, HEIGHT as f32);
    let mask = ContentMask { bounds: screen };
    let quad = |bounds, color| Quad {
        bounds,
        content_mask: mask,
        background: rgb(color).into(),
        ..Default::default()
    };
    scene.insert_primitive(quad(screen, 0x16131b));
    for row in 0..10 {
        for col in 0..12 {
            let x = 181. * col as f32;
            let y = 176. * row as f32 - 7. * frame as f32;
            let color = ((row * 12 + col + 1) * 0x1657b3) & 0xffffff;
            scene.insert_primitive(quad(rect(x, y, 167., 164.), color));
            scene.insert_primitive(quad(rect(x + 10., y + 122., 113., 6.), 0xffffff));
        }
    }
    let glass = |bounds, radius, blur| {
        let mut panel = Backdrop {
            shape_count: 1,
            content_mask: mask,
            highlight: 0.72,
            light_angle: -2.25,
            refraction: Refraction {
                displacement: 30.,
                rim_width: 48.,
                dispersion: 0.14,
                blur_radius: blur,
            },
            ..Default::default()
        };
        panel.shapes[0] = GlassShape {
            bounds,
            corner_radii: Corners::all(Px(radius)),
        };
        panel
    };
    match case {
        "grid" => {}
        "player" | "album" => {
            if case == "album" {
                let mut buttons = glass(rect(603., 411., 86., 86.), 43., 3.);
                buttons.refraction.displacement = 12.;
                buttons.refraction.rim_width = 24.;
                buttons.shape_count = 3;
                buttons.blend_radius = 36.;
                for i in 1..3 {
                    buttons.shapes[i] = buttons.shapes[0];
                    buttons.shapes[i].bounds.origin.x.0 += i as f32 * (93. + frame as f32 / 4.);
                }
                scene.insert_primitive(buttons);
                scene.insert_primitive(glass(rect(48., 60., 196., 64.), 32., 2.));
            }
            scene.insert_primitive(glass(rect(36., 1272., 2088., 156.), 46., 7.));
            scene.insert_primitive(quad(rect(82., 1342., 75., 7.), 0xffffff));
        }
        "overlay" => {
            scene.insert_primitive(glass(rect(357., 151., 1446., 1158.), 64., 12.));
        }
        _ => unreachable!(),
    }
    scene.finish();
    scene
}

fn main() -> Result<()> {
    let viewport = size(DevicePixels(WIDTH), DevicePixels(HEIGHT));
    let mut renderer =
        gpui_platform::current_headless_renderer()?.context("no headless renderer")?;
    for case in ["grid", "player", "album", "overlay"] {
        let scenes: Vec<_> = (0..FRAMES).map(|frame| scene(case, frame)).collect();
        let mut times = Vec::new();
        // Drain each frame. Metal command buffer intervals overlap when queued.
        for batch in 0..18 {
            for scene in &scenes {
                renderer.render_scene(scene, viewport)?;
                let stats = renderer.take_gpu_stats()?;
                if batch >= 3 {
                    times.extend(stats.frame_times);
                }
            }
        }
        ensure!(times.len() == 15 * FRAMES, "missing GPU timestamps");
        times.sort_unstable();
        let ms = |percent: usize| times[(times.len() * percent / 100usize) - 1].as_secs_f64() * 1e3;
        println!("{case} {} {:.6} {:.6}", times.len(), ms(50), ms(95));
        if let Some(dir) = std::env::var_os("GPUI_CAPTURE_DIR") {
            let dir = std::path::PathBuf::from(dir);
            std::fs::create_dir_all(&dir)?;
            for frame in [0, FRAMES - 1] {
                let pixels = renderer.render_scene_to_image(&scenes[frame], viewport)?;
                let mut rgba = pixels.into_bytes();
                for pixel in rgba.chunks_exact_mut(4) {
                    pixel.swap(0, 2);
                }
                std::fs::write(dir.join(format!("{case}-{frame}.rgba")), rgba)?;
            }
        }
    }
    Ok(())
}
