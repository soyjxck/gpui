#![cfg(all(target_os = "windows", feature = "test-support"))]

use anyhow::Result;
use gpui::{
    Backdrop, Bounds, ContentMask, Corners, DevicePixels, GlassShape, Hsla, Quad, Refraction,
    ScaledPixels, Scene, WindowBackgroundAppearance, black, blue, point, red, size, white,
};
use gpui_renderer_d3d11::{D3D11Renderer, D3D11Session, FontRenderingParams};
use windows::{
    Win32::{
        Foundation::HWND,
        UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP},
    },
    core::w,
};

fn rgba_at(image: &gpui::BgraImage, x: u32, y: u32) -> [u8; 4] {
    let width = image.size().width.0 as usize;
    let [blue, green, red, alpha] = image.pixels()[y as usize * width + x as usize];
    [red, green, blue, alpha]
}

struct HiddenWindow(HWND);

impl Drop for HiddenWindow {
    fn drop(&mut self) {
        // SAFETY: The test owns the window and drops the renderer on this thread first.
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

fn test_renderer() -> Result<(HiddenWindow, D3D11Renderer)> {
    // SAFETY: STATIC is a built-in class. No application pointers or callbacks
    // are passed. The window stays hidden for the entire readback test.
    let window = HiddenWindow(unsafe {
        CreateWindowExW(
            Default::default(),
            w!("STATIC"),
            None,
            WS_POPUP,
            0,
            0,
            64,
            48,
            None,
            None,
            None,
            None,
        )?
    });
    let session = D3D11Session::new(true)?;
    let renderer = session.create_renderer(
        window.0,
        FontRenderingParams {
            gamma_ratios: [0.; 4],
            grayscale_enhanced_contrast: 0.,
            subpixel_enhanced_contrast: 0.,
            is_bgr: false,
        },
    )?;
    Ok((window, renderer))
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<ScaledPixels> {
    Bounds::new(
        point(ScaledPixels(x), ScaledPixels(y)),
        size(ScaledPixels(w), ScaledPixels(h)),
    )
}

#[test]
#[ignore = "requires a Windows desktop and a D3D11 adapter"]
fn live_backdrops_sample_the_previous_draw_before_foreground_quads() -> Result<()> {
    let (_window, mut renderer) = test_renderer()?;
    // Change the source on the same target, then move it beyond the old
    // viewport to exercise the lifetime of the snapshot across a resize.
    for (shift, color, expected, skip_first) in [
        (0, red(), [255, 0, 0, 255], false),
        (0, blue(), [0, 0, 255, 255], false),
        (0, red(), [255, 0, 0, 255], true),
        (64, red(), [255, 0, 0, 255], false),
    ] {
        let width = 64 + shift;
        renderer.resize(size(DevicePixels(width), DevicePixels(48)));
        let x = shift as f32;
        let screen = rect(0., 0., width as f32, 48.);
        let quad = |bounds, color: Hsla| Quad {
            bounds,
            content_mask: ContentMask { bounds: screen },
            background: color.into(),
            ..Default::default()
        };
        let lens = Backdrop {
            order: 0,
            bounds: rect(x + 16., 2., 44., 40.),
            content_mask: ContentMask {
                bounds: rect(x, 0., 64., 28.),
            },
            corner_radii: Corners::all(ScaledPixels(4.)),
            opacity: 1.,
            refraction: Refraction {
                displacement: 8.,
                blur_radius: 0.,
                rim_width: 10.,
                dispersion: 0.,
            },
            ..Default::default()
        };
        let stripe = rect(x + 22., 0., 6., 48.);
        let mut scene = Scene::default();
        scene.insert_primitive(quad(screen, black()));
        if skip_first {
            // A clipped-out copy still ends the prepass. The source stripe
            // must be drawn normally before the next lens samples it.
            let bounds = rect(x + 80., 2., 12., 20.);
            scene.insert_primitive(Backdrop {
                bounds,
                content_mask: ContentMask { bounds },
                ..lens
            });
        }
        scene.insert_primitive(quad(stripe, color));
        scene.insert_primitive(lens);
        scene.insert_primitive(Backdrop {
            bounds: rect(x + 8., 8., 32., 16.),
            ..lens
        });
        // A premature opaque pass would make both lenses sample white.
        scene.insert_primitive(quad(stripe, white()));
        scene.finish();
        assert_eq!(
            scene.opaque_quad_prefix_len(),
            if skip_first { 1 } else { 2 }
        );

        let image = renderer.render_to_image(&scene, WindowBackgroundAppearance::Opaque)?;
        let pixel = |x, y| rgba_at(&image, shift as u32 + x, y);
        assert_eq!(pixel(17, 26), expected, "first lens");
        assert_eq!(pixel(9, 16), expected, "second lens");
        assert_eq!(pixel(17, 32), [0, 0, 0, 255], "content mask");
        assert_eq!(pixel(24, 16), [255; 4], "foreground");

        // Return to an ordinary frame, then refract that same stripe again.
        scene.clear();
        scene.insert_primitive(quad(screen, black()));
        scene.insert_primitive(quad(stripe, white()));
        scene.finish();
        let image = renderer.render_to_image(&scene, WindowBackgroundAppearance::Opaque)?;
        assert_eq!(rgba_at(&image, shift as u32 + 17, 16), [0, 0, 0, 255]);

        scene.insert_primitive(Backdrop {
            opacity: 0.5,
            refraction: Refraction {
                dispersion: 0.75,
                blur_radius: 6.,
                ..lens.refraction
            },
            ..lens
        });
        scene.finish();
        let image = renderer.render_to_image(&scene, WindowBackgroundAppearance::Opaque)?;
        // Dispersion moves red and blue off the stripe, leaving a green center
        // tap (weight 1/4). Only the two vertical taps also hit white (1/4).
        // Half opacity over black yields (1/8, 1/4, 1/8).
        let pixel = rgba_at(&image, shift as u32 + 17, 16);
        for (actual, expected) in pixel.into_iter().zip([32, 64, 32, 255]) {
            assert!(actual.abs_diff(expected) <= 1, "blurred lens: {pixel:?}");
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires a Windows desktop and a D3D11 adapter"]
fn liquid_shapes_bridge_the_gap_and_reflect_directional_light() -> Result<()> {
    let (_window, mut renderer) = test_renderer()?;
    renderer.resize(size(DevicePixels(64), DevicePixels(48)));
    let screen = rect(0., 0., 64., 48.);
    let mask = ContentMask { bounds: screen };
    let shape = |x| GlassShape {
        bounds: rect(x, 8., 22., 32.),
        corner_radii: Corners::all(ScaledPixels(6.)),
    };
    for blend_radius in [0., 16.] {
        let mut scene = Scene::default();
        scene.insert_primitive(Quad {
            bounds: screen,
            content_mask: mask,
            background: black().into(),
            ..Default::default()
        });
        scene.insert_primitive(Backdrop {
            content_mask: mask,
            shape_count: 2,
            shapes: [
                shape(8.),
                shape(34.),
                Default::default(),
                Default::default(),
            ],
            blend_radius,
            highlight: 1.,
            light_angle: 0.,
            ..Default::default()
        });
        scene.finish();

        let image = renderer.render_to_image(&scene, WindowBackgroundAppearance::Opaque)?;
        let brightness = |x, y| rgba_at(&image, x, y)[0];
        assert_eq!(brightness(31, 24) > 20, blend_radius > 0., "liquid bridge");
        assert!(brightness(55, 24) > brightness(8, 24), "light faces right");
        assert_eq!(brightness(8, 8), 0, "rounded corner");
    }
    Ok(())
}

#[test]
#[ignore = "requires a Windows desktop and a D3D11 adapter"]
fn reduced_blur_filters_stripes_but_preserves_the_full_resolution_rim() -> Result<()> {
    let (_window, mut renderer) = test_renderer()?;
    renderer.resize(size(DevicePixels(640), DevicePixels(577)));
    let screen = rect(0., 0., 640., 577.);
    let mask = ContentMask { bounds: screen };
    for (extent, scale) in [(256., 2), (512., 4), (256., 2)] {
        let mut scene = Scene::default();
        // A full-resolution nine-tap blur of radius eight would land on
        // identical stripes. The reduced grid averages adjacent columns.
        for x in (1..640).step_by(2) {
            scene.insert_primitive(Quad {
                bounds: rect(x as f32, 0., 1., 577.),
                content_mask: mask,
                background: black().into(),
                ..Default::default()
            });
        }
        let mut panel = Backdrop {
            content_mask: mask,
            shape_count: 1,
            refraction: Refraction {
                displacement: 0.,
                blur_radius: 8.,
                rim_width: 20.,
                dispersion: 0.,
            },
            ..Default::default()
        };
        panel.shapes[0].bounds = rect(64., 24., extent, extent);
        scene.insert_primitive(panel);
        scene.finish();
        assert_eq!(scene.backdrops[0].blur_scale(), scale);

        let image = renderer.render_to_image(&scene, WindowBackgroundAppearance::Opaque)?;
        let brightness = |x| rgba_at(&image, x, 100)[0];
        assert!(brightness(64) > 250 && brightness(65) < 5, "sharp rim");
        for x in [128, 129] {
            assert!(
                brightness(x).abs_diff(128) <= 2,
                "interior at scale {scale}"
            );
        }
    }
    Ok(())
}
