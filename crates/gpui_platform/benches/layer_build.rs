//! CPU time to rebuild and sort a cached layer with and without glass.
//! cargo bench -p gpui_platform --bench layer_build --features bench-support,runtime_shaders
//! Output gives the case, primitive count, batch count, fingerprint and ns per scene.

use gpui::{
    AtlasTextureId, AtlasTextureKind, AtlasTile, Backdrop, BenchPaintRecord, Bounds, ContentMask,
    MonochromeSprite, Quad, ScaledPixels as Px, Scene, SpriteAnimationId, TileId,
    TransformationMatrix, point, size,
};
use std::{hint::black_box, time::Instant};

fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Px> {
    Bounds::new(point(Px(x), Px(y)), size(Px(w), Px(h)))
}

fn record(rows: u32, split_every: u32, nested: bool) -> BenchPaintRecord {
    let mut scene = BenchPaintRecord::default();
    let screen = rect(0., 0., 960., 720.);
    let mask = ContentMask { bounds: screen };
    let quad = |bounds| Quad {
        bounds,
        content_mask: mask,
        ..Default::default()
    };
    scene.push_layer();
    scene.insert_primitive(quad(screen));
    for row in 0..rows {
        let bounds = rect(0., row as f32 * 60., 960., 60.);
        if row.is_multiple_of(split_every) && split_every <= rows {
            scene.insert_primitive(Backdrop {
                bounds,
                content_mask: mask,
                ..Default::default()
            });
        }
        scene.insert_primitive(quad(bounds));
        if nested {
            scene.push_layer();
            scene.insert_primitive(quad(rect(12., row as f32 * 60. + 6., 48., 48.)));
            scene.pop_layer();
        }
        for i in 0..32 {
            scene.insert_primitive(MonochromeSprite {
                order: 0,
                animation: SpriteAnimationId::NONE,
                tile: AtlasTile {
                    texture_id: AtlasTextureId {
                        index: 0,
                        kind: AtlasTextureKind::Monochrome,
                    },
                    tile_id: TileId(1),
                    padding: 0,
                    bounds: Default::default(),
                },
                bounds: rect(80. + i as f32 * 10., row as f32 * 60. + 24., 10., 14.),
                content_mask: mask,
                color: Default::default(),
                transformation: TransformationMatrix::unit(),
            });
        }
    }
    scene.pop_layer();
    scene
}

fn main() {
    for (name, source, iterations) in [
        ("plain", record(12, u32::MAX, false), 2000),
        ("player", record(1, 1, false), 20_000),
        ("library", record(12, 6, false), 2000),
        ("nested", record(12, 6, true), 2000),
        ("row-glass", record(12, 1, false), 2000),
    ] {
        let mut scene = Scene::default();
        let mut replay = || {
            scene.clear();
            black_box(&source).replay(&mut scene);
            scene.finish();
            black_box(&scene);
        };
        for _ in 0..iterations / 5 {
            replay();
        }
        let start = Instant::now();
        for _ in 0..iterations {
            replay();
        }
        let ns = start.elapsed().as_secs_f64() * 1e9 / iterations as f64;
        let mut fingerprint = 0_u64;
        for batch in scene.batches() {
            for byte in format!("{batch:?}").bytes() {
                fingerprint = fingerprint.wrapping_mul(1_099_511_628_211) ^ u64::from(byte);
            }
        }
        println!(
            "{name} {} {} {fingerprint:016x} {ns:.2}",
            scene.len(),
            scene.batches().count()
        );
    }
}
