//! CPU time to enumerate all draw batches in an already sorted scene.
//! cargo bench -p gpui_platform --bench scene_batches --features bench-support,runtime_shaders
//! Each line gives the fixture, primitive count, batch count, fingerprint and
//! mean nanoseconds per complete traversal. Compare fingerprints across builds.

use gpui::{
    AtlasTextureId, AtlasTextureKind, AtlasTile, Backdrop, Bounds, ContentMask, Corners,
    MonochromeSprite, PolychromeSprite, Quad, ScaledPixels as Px, Scene, SpriteAnimationId, TileId,
    TransformationMatrix, Underline, point, size,
};
use std::{hint::black_box, time::Instant};

fn tile(index: u32, kind: AtlasTextureKind) -> AtlasTile {
    AtlasTile {
        texture_id: AtlasTextureId { index, kind },
        tile_id: TileId(1),
        padding: 0,
        bounds: Default::default(),
    }
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Px> {
    Bounds::new(point(Px(x), Px(y)), size(Px(w), Px(h)))
}

// Twelve visible rows with album covers on two atlas pages and 32 glyphs each.
fn library(glass: bool) -> Scene {
    let mut scene = Scene::default();
    let bounds = rect(0., 0., 960., 720.);
    let content_mask = ContentMask { bounds };
    let quad = |bounds| Quad {
        bounds,
        content_mask,
        ..Default::default()
    };
    scene.insert_primitive(quad(bounds));
    for row in 0..12 {
        let y = row as f32 * 60.;
        scene.insert_primitive(quad(rect(0., y, 960., 60.)));
        scene.insert_primitive(PolychromeSprite {
            order: 0,
            pad: 0,
            tile: tile(row % 2, AtlasTextureKind::Polychrome),
            grayscale: false.into(),
            opacity: 1.,
            bounds: rect(12., y + 6., 48., 48.),
            content_mask,
            corner_radii: Corners::all(Px(4.)),
        });
        for glyph in 0..32 {
            scene.insert_primitive(MonochromeSprite {
                order: 0,
                animation: SpriteAnimationId::NONE,
                tile: tile(0, AtlasTextureKind::Monochrome),
                bounds: rect(80. + 10. * glyph as f32, y + 24., 10., 14.),
                content_mask,
                color: Default::default(),
                transformation: TransformationMatrix::unit(),
            });
        }
    }
    if glass {
        for bounds in [rect(60., 612., 840., 88.), rect(380., 620., 200., 64.)] {
            scene.insert_primitive(Backdrop {
                bounds,
                content_mask,
                ..Default::default()
            });
            scene.insert_primitive(quad(bounds));
        }
    }
    scene.finish();
    scene
}

// Overlap every primitive and alternate kinds to force many short batches.
fn mixed(glass: bool) -> Scene {
    let mut scene = Scene::default();
    let bounds = rect(0., 0., 42., 24.);
    let content_mask = ContentMask { bounds };
    for i in 0..512 {
        if glass && i % 16 == 0 {
            scene.insert_primitive(Backdrop {
                bounds,
                content_mask,
                ..Default::default()
            });
        }
        scene.insert_primitive(Quad {
            bounds,
            content_mask,
            ..Default::default()
        });
        scene.insert_primitive(Underline {
            order: 0,
            wave_thickness: Px(1.),
            bounds,
            content_mask,
            color: Default::default(),
            thickness: Px(1.),
            wavy: false.into(),
        });
    }
    scene.finish();
    scene
}

#[inline(never)]
fn run(scene: &Scene, iterations: u32) -> f64 {
    let start = Instant::now();
    for _ in 0..iterations {
        for batch in black_box(scene).batches() {
            black_box(batch);
        }
    }
    start.elapsed().as_secs_f64() * 1.0e9 / f64::from(iterations)
}

fn main() {
    let fixtures = [
        ("empty", Scene::default(), 1_200_000),
        ("library", library(false), 180_000),
        ("library-glass", library(true), 140_000),
        ("mixed", mixed(false), 1_800),
        ("mixed-glass", mixed(true), 1_800),
    ];
    for (name, scene, iterations) in fixtures {
        let count = scene.batches().count();
        // Include ranges, textures and order. Keep formatting out of the timed loop.
        let mut fingerprint = 0_u64;
        for batch in scene.batches() {
            for byte in format!("{batch:?}").bytes() {
                fingerprint = fingerprint.wrapping_mul(1_099_511_628_211) ^ u64::from(byte);
            }
        }
        black_box(run(&scene, iterations / 5));
        let time = run(&scene, iterations);
        println!(
            "{name} {} {count} {fingerprint:016x} {time:.2}",
            scene.len()
        );
    }
}
