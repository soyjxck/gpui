#![cfg(all(target_os = "windows", feature = "test-support"))]

use anyhow::Result;
use gpui::{
    Backdrop, Bounds, ContentMask, Corners, DevicePixels, Hsla, Quad, Refraction, ScaledPixels,
    Scene, WindowBackgroundAppearance, black, blue, point, red, size, white,
};
use gpui_renderer_d3d11::{D3D11Session, FontRenderingParams};
use windows::{
    Win32::{
        Foundation::HWND,
        UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP},
    },
    core::w,
};

struct HiddenWindow(HWND);

impl Drop for HiddenWindow {
    fn drop(&mut self) {
        // SAFETY: The test owns the window and drops the renderer on this thread first.
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

#[test]
#[ignore = "requires a Windows desktop and a D3D11 adapter"]
fn live_backdrops_sample_the_previous_draw_before_foreground_quads() -> Result<()> {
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
    let mut renderer = session.create_renderer(
        window.0,
        FontRenderingParams {
            gamma_ratios: [0.; 4],
            grayscale_enhanced_contrast: 0.,
            subpixel_enhanced_contrast: 0.,
            is_bgr: false,
        },
    )?;
    let rect = |x, y, w, h| {
        Bounds::new(
            point(ScaledPixels(x), ScaledPixels(y)),
            size(ScaledPixels(w), ScaledPixels(h)),
        )
    };

    // Change the source on the same target, then move it beyond the old
    // viewport to exercise the lifetime of the snapshot across a resize.
    for (shift, color, expected) in [
        (0, red(), [255, 0, 0, 255]),
        (0, blue(), [0, 0, 255, 255]),
        (64, red(), [255, 0, 0, 255]),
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
        };
        let stripe = rect(x + 22., 0., 6., 48.);
        let mut scene = Scene::default();
        scene.insert_primitive(quad(screen, black()));
        scene.insert_primitive(quad(stripe, color));
        scene.insert_primitive(lens);
        scene.insert_primitive(Backdrop {
            bounds: rect(x + 8., 8., 32., 16.),
            ..lens
        });
        // A premature opaque pass would make both lenses sample white.
        scene.insert_primitive(quad(stripe, white()));
        scene.finish();

        let image = renderer.render_to_image(&scene, WindowBackgroundAppearance::Opaque)?;
        let pixel = |x, y| image.get_pixel(shift as u32 + x, y).0;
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
        assert_eq!(image.get_pixel(shift as u32 + 17, 16).0, [0, 0, 0, 255]);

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
        let pixel = image.get_pixel(shift as u32 + 17, 16).0;
        for (actual, expected) in pixel.into_iter().zip([32, 64, 32, 255]) {
            assert!(actual.abs_diff(expected) <= 1, "blurred lens: {pixel:?}");
        }
    }
    Ok(())
}
