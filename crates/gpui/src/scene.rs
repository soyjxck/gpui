// todo("windows"): remove
#![cfg_attr(windows, allow(dead_code))]

mod bounds_tree;

use bounds_tree::BoundsTree;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    AtlasTextureId, AtlasTile, Background, Bounds, Corners, DevicePixels, Edges, Hsla, Path,
    PathCurve, PathTile, Pixels, Point, ScaledPixels, Size, TimedTransformation,
    TransformationMatrix, path::PathTiles,
};
use smallvec::SmallVec;
use std::{
    borrow::Cow, collections::VecDeque, fmt::Debug, iter::Peekable, ops::Range, rc::Rc, slice,
    time::Duration,
};

#[expect(missing_docs)]
pub type DrawOrder = u32;

/// Indicates which region of the window is visible. Content falling outside of this mask will not be
/// rendered. Currently, only rectangular content masks are supported, but we give the mask its own type
/// to leave room to support more complex shapes in the future.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct ContentMask<P: Clone + Debug + Default + PartialEq> {
    /// The bounds
    pub bounds: Bounds<P>,
}

impl ContentMask<Pixels> {
    /// Scale the content mask's pixel units by the given scaling factor.
    pub fn scale(&self, factor: f32) -> ContentMask<ScaledPixels> {
        ContentMask {
            bounds: self.bounds.scale(factor),
        }
    }

    /// Intersect the content mask with the given content mask.
    pub fn intersect(&self, other: &Self) -> Self {
        let bounds = self.bounds.intersect(&other.bounds);
        ContentMask { bounds }
    }
}

/// A boolean stored as a `u32` so that GPU-facing structs contain no
/// compiler-inserted padding bytes, which would be undefined behavior to
/// reinterpret as `&[u8]` when writing instance buffers. Guaranteed to be
/// `0` or `1` by construction; shaders read it as a `u32`/`uint`.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
#[repr(transparent)]
pub struct PaddedBool32(u32);

impl From<bool> for PaddedBool32 {
    fn from(value: bool) -> Self {
        PaddedBool32(value as u32)
    }
}

impl PaddedBool32 {
    /// The wrapped boolean.
    pub fn as_bool(self) -> bool {
        self.0 != 0
    }
}

#[derive(Default)]
struct Layer {
    /// Each completed run ends before a barrier at this index in layer_primitives.
    /// Ordinary layers only use the inline run.
    splits: Vec<(LayerRun, usize)>,
    run: LayerRun,
}

/// Primitives that may share a draw order. Child layers leave gaps in the
/// recorded indices, but all of the parent's runs precede its children.
struct LayerRun {
    primitives: SmallVec<[Range<usize>; 1]>,
    bounds: Bounds<ScaledPixels>,
    max_kind: PrimitiveKind,
    max_shared_kind: PrimitiveKind,
}

impl Default for LayerRun {
    fn default() -> Self {
        Self {
            primitives: SmallVec::new(),
            bounds: Bounds::default(),
            max_kind: PrimitiveKind::Shadow,
            max_shared_kind: PrimitiveKind::NativeView,
        }
    }
}

#[derive(Default)]
#[expect(missing_docs)]
pub struct Scene {
    /// Transient buffer holding primitives only while nested layers are open.
    layer_primitives: Vec<Primitive>,
    primitive_bounds: BoundsTree,
    layer_stack: Vec<usize>,
    layers: VecDeque<Layer>,
    /// First-seen `(NativeViewId, HitboxId)` pairs in exact paint order, used by
    /// `keep_first_painted_native_views` when a native view is painted more than once.
    native_view_paint_order: SmallVec<[(NativeViewId, HitboxId); 4]>,
    pub shadows: Vec<Shadow>,
    pub quads: Vec<Quad>,
    pub backdrops: Vec<Backdrop>,
    pub paths: Vec<PaintedPath>,
    pub underlines: Vec<Underline>,
    pub monochrome_sprites: Vec<MonochromeSprite>,
    pub subpixel_sprites: Vec<SubpixelSprite>,
    pub polychrome_sprites: Vec<PolychromeSprite>,
    pub surfaces: Vec<PaintSurface>,
    pub native_views: Vec<PaintNativeView>,
    animations: Vec<SpriteAnimation>,
    /// Reusable scratch buffer for index-keyed sorting in [`Self::finish`].
    sort_keys: Vec<(u64, u32)>,
}

#[expect(missing_docs)]
impl Scene {
    pub fn clear(&mut self) {
        self.layer_primitives.clear();
        self.native_view_paint_order.clear();
        self.primitive_bounds.clear();
        self.layer_stack.clear();
        self.layers.clear();
        self.paths.clear();
        self.shadows.clear();
        self.quads.clear();
        self.backdrops.clear();
        self.underlines.clear();
        self.monochrome_sprites.clear();
        self.subpixel_sprites.clear();
        self.polychrome_sprites.clear();
        self.surfaces.clear();
        self.native_views.clear();
        self.animations.clear();
    }

    /// How long the window may wait between presents of this scene while only
    /// its animations need a frame: `None` when nothing in it animates, and
    /// zero when an animation wants every frame.
    pub(crate) fn animation_frame_interval(&self) -> Option<Duration> {
        self.animations
            .iter()
            .map(|animation| {
                animation
                    .transformation
                    .min_frame_interval()
                    .unwrap_or_default()
            })
            .min()
    }

    /// Moves every animated sprite to its pose at `elapsed` time on the app's
    /// synced animation clock, without the scene being rebuilt.
    pub(crate) fn advance_animations(&mut self, elapsed: Duration) {
        for animation in &self.animations {
            let Some(sprite) = self.monochrome_sprites.get_mut(animation.sprite_index) else {
                continue;
            };
            let pose = animation.transformation.at(elapsed);
            sprite.transformation = pose.into_matrix(animation.center, animation.scale_factor);
            sprite.color = animation.base_color.opacity(pose.alpha_factor());
        }
    }

    pub fn len(&self) -> usize {
        self.shadows.len()
            + self.quads.len()
            + self.backdrops.len()
            + self.paths.len()
            + self.underlines.len()
            + self.monochrome_sprites.len()
            + self.subpixel_sprites.len()
            + self.polychrome_sprites.len()
            + self.surfaces.len()
            + self.native_views.len()
    }

    /// Number of leading quads eligible for opaque occlusion testing in a
    /// finished scene. A backdrop is an ordering barrier, so drawing any
    /// subsequent quad in the first pass could leak it into the snapshot.
    /// Renderers must still test the material of each quad in this prefix.
    pub fn opaque_quad_prefix_len(&self) -> usize {
        self.backdrops.first().map_or(self.quads.len(), |panel| {
            self.quads.partition_point(|quad| quad.order < panel.order)
        })
    }

    pub fn push_layer(&mut self) {
        self.layer_stack.push(self.layers.len());
        self.layers.push_back(Layer::default());
    }

    pub fn pop_layer(&mut self) {
        self.layer_stack.pop();
        if self.layer_stack.is_empty() {
            let layer_primitives = std::mem::take(&mut self.layer_primitives);
            while let Some(layer) = self.layers.pop_front() {
                self.insert_layer(layer, &layer_primitives);
            }
            self.layer_primitives = layer_primitives;
            self.layer_primitives.clear();
        }
    }

    fn insert_layer(&mut self, layer: Layer, primitives: &[Primitive]) {
        for (run, index) in layer.splits {
            self.insert_layer_run(run, primitives);
            let primitive = &primitives[index];
            self.insert_single_primitive(primitive, primitive.clipped_bounds());
        }
        self.insert_layer_run(layer.run, primitives);
    }

    fn insert_layer_run(&mut self, run: LayerRun, primitives: &[Primitive]) {
        if run.primitives.is_empty() {
            return;
        }
        let order = self
            .primitive_bounds
            .insert(run.bounds, run.max_kind, run.max_shared_kind);
        for range in run.primitives {
            for primitive in &primitives[range] {
                self.push_primitive(primitive, order);
            }
        }
    }

    pub fn insert_primitive(&mut self, primitive: impl Into<Primitive>) {
        let mut primitive = primitive.into();
        if primitive.prepare_for_paint() {
            self.try_insert_primitive(Cow::Owned(primitive));
        }
    }

    /// Returns whether the primitive was kept, rather than clipped away.
    fn try_insert_primitive(&mut self, primitive: Cow<'_, Primitive>) -> bool {
        let clipped_bounds = primitive.clipped_bounds();
        if clipped_bounds.is_empty() {
            return false;
        }

        let kind = primitive.kind();
        if let Primitive::NativeView(native_view) = primitive.as_ref()
            && !self
                .native_view_paint_order
                .iter()
                .any(|(id, _)| *id == native_view.id)
        {
            self.native_view_paint_order
                .push((native_view.id, native_view.hitbox_id));
        }
        if let Some(&layer) = self.layer_stack.last() {
            let layer = &mut self.layers[layer];
            let index = self.layer_primitives.len();
            self.layer_primitives.push(primitive.into_owned());
            // Native views erase prior content and backdrops sample it. Split
            // the layer as we record it, without rescanning on pop.
            if kind.splits_layer() {
                layer.splits.push((std::mem::take(&mut layer.run), index));
            } else {
                let run = &mut layer.run;
                run.bounds = run.bounds.join(&clipped_bounds);
                run.max_kind = run.max_kind.max(kind);
                run.max_shared_kind = run.max_shared_kind.min(kind.max_shared_kind());
                match run.primitives.last_mut() {
                    Some(range) if range.end == index => range.end += 1,
                    _ => run.primitives.push(index..index + 1),
                }
            }
        } else {
            self.insert_single_primitive(&primitive, clipped_bounds);
        }
        true
    }

    fn insert_single_primitive(&mut self, primitive: &Primitive, bounds: Bounds<ScaledPixels>) {
        let kind = primitive.kind();
        let order = if kind == PrimitiveKind::Backdrop {
            // Refraction reads beyond its clipped output. Order the snapshot
            // after all earlier primitives and before any later ones.
            self.primitive_bounds.insert_barrier()
        } else {
            self.primitive_bounds
                .insert(bounds, kind, kind.max_shared_kind())
        };
        self.push_primitive(primitive, order);
    }

    #[inline]
    fn push_primitive(&mut self, primitive: &Primitive, order: DrawOrder) {
        match primitive {
            Primitive::Shadow(shadow) => self.shadows.push(Shadow { order, ..*shadow }),
            Primitive::Quad(quad) => self.quads.push(Quad { order, ..*quad }),
            Primitive::Backdrop(backdrop) => self.backdrops.push(Backdrop {
                order,
                ..**backdrop
            }),
            Primitive::Path(path) => {
                let mut path = path.clone();
                path.order = order;
                self.paths.push(path);
            }
            Primitive::Underline(underline) => self.underlines.push(Underline {
                order,
                ..*underline
            }),
            Primitive::MonochromeSprite(sprite) => self
                .monochrome_sprites
                .push(MonochromeSprite { order, ..*sprite }),
            Primitive::SubpixelSprite(sprite) => self
                .subpixel_sprites
                .push(SubpixelSprite { order, ..*sprite }),
            Primitive::PolychromeSprite(sprite) => self
                .polychrome_sprites
                .push(PolychromeSprite { order, ..*sprite }),
            Primitive::Surface(surface) => {
                let mut surface = surface.clone();
                surface.order = order;
                self.surfaces.push(surface);
            }
            Primitive::NativeView(native_view) => self.native_views.push(PaintNativeView {
                order,
                ..*native_view
            }),
        }
    }

    pub(crate) fn replay_operations<C: Copy>(
        &mut self,
        mut operations: &[PaintOperation<C>],
        on_child: &mut impl FnMut(&mut Self, C),
    ) {
        while let [operation, rest @ ..] = operations {
            match operation {
                PaintOperation::Primitive(primitive) => {
                    self.try_insert_primitive(Cow::Borrowed(primitive));
                    operations = rest;
                }
                PaintOperation::AnimatedSprite(sprite, animation) => {
                    self.insert_animated_sprite(*sprite, *animation);
                    operations = rest;
                }
                PaintOperation::FlatLayer(header) => {
                    let body_len = header.len as usize;
                    if self.layer_stack.is_empty() {
                        if body_len > 0 {
                            let order = self.primitive_bounds.insert(
                                header.bounds,
                                header.max_kind,
                                header.max_shared_kind,
                            );
                            for op in &rest[..body_len] {
                                if let PaintOperation::Primitive(primitive) = op {
                                    self.push_primitive(primitive, order);
                                }
                            }
                        }
                        // Skip the layer body and its matching trailing EndLayer.
                        operations = &rest[body_len + 1..];
                    } else {
                        self.push_layer();
                        operations = rest;
                    }
                }
                PaintOperation::StartLayer => {
                    self.push_layer();
                    operations = rest;
                }
                PaintOperation::EndLayer => {
                    self.pop_layer();
                    operations = rest;
                }
                PaintOperation::Child(child) => {
                    on_child(self, *child);
                    operations = rest;
                }
            }
        }
    }

    pub(crate) fn insert_animated_sprite(
        &mut self,
        mut sprite: MonochromeSprite,
        mut animation: SpriteAnimation,
    ) {
        sprite.animation = SpriteAnimationId(self.animations.len() as u32);
        animation.base_color = sprite.color;
        if self.try_insert_primitive(Cow::Owned(sprite.into())) {
            self.animations.push(animation);
        }
    }

    pub fn finish(&mut self) {
        debug_assert!(self.layer_stack.is_empty(), "unbalanced scene layers");
        let keys = &mut self.sort_keys;
        sort_in_place(&mut self.shadows, keys, |shadow| (shadow.order, 0));
        sort_in_place(&mut self.quads, keys, |quad| (quad.order, 0));
        self.paths.sort_by_key(|path| path.order);
        sort_in_place(&mut self.underlines, keys, |underline| (underline.order, 0));
        sort_in_place(&mut self.monochrome_sprites, keys, |sprite| {
            (sprite.order, sprite.tile.texture_id.index)
        });
        sort_in_place(&mut self.subpixel_sprites, keys, |sprite| {
            (sprite.order, sprite.tile.texture_id.index)
        });
        sort_in_place(&mut self.polychrome_sprites, keys, |sprite| {
            (sprite.order, sprite.tile.texture_id.index)
        });
        self.surfaces.sort_by_key(|surface| surface.order);
        self.native_views
            .sort_by_key(|native_view| native_view.order);
        self.keep_first_painted_native_views();

        // Sorting moved the sprites, so animations learn where theirs ended up.
        if !self.animations.is_empty() {
            for (index, sprite) in self.monochrome_sprites.iter().enumerate() {
                if let Some(animation) = self.animations.get_mut(sprite.animation.0 as usize) {
                    animation.sprite_index = index;
                }
            }
        }
    }

    /// Drops every occurrence of a native view but the one painted first,
    /// because a platform view can only be in one place.
    ///
    /// That is the occurrence whose hitbox takes the view's mouse input. It
    /// isn't always the first in the drawing order, which depends on what each
    /// occurrence overlaps.
    fn keep_first_painted_native_views(&mut self) {
        let native_views = &self.native_views;
        let is_repeated = native_views.iter().enumerate().any(|(index, native_view)| {
            native_views[..index]
                .iter()
                .any(|earlier| earlier.id == native_view.id)
        });
        if !is_repeated {
            return;
        }
        let first_painted = &self.native_view_paint_order;
        self.native_views
            .retain(|native_view| first_painted.contains(&(native_view.id, native_view.hitbox_id)));
    }

    #[cfg_attr(
        all(
            any(target_os = "linux", target_os = "freebsd"),
            not(any(feature = "x11", feature = "wayland"))
        ),
        allow(dead_code)
    )]
    pub fn batches(&self) -> impl Iterator<Item = PrimitiveBatch> + '_ {
        BatchIterator {
            shadows_start: 0,
            shadows_iter: self.shadows.iter().peekable(),
            quads_start: 0,
            quads_iter: self.quads.iter().peekable(),
            backdrops_start: 0,
            backdrops_iter: self.backdrops.iter().peekable(),
            paths_start: 0,
            paths_iter: self.paths.iter().peekable(),
            underlines_start: 0,
            underlines_iter: self.underlines.iter().peekable(),
            monochrome_sprites_start: 0,
            monochrome_sprites_iter: self.monochrome_sprites.iter().peekable(),
            subpixel_sprites_start: 0,
            subpixel_sprites_iter: self.subpixel_sprites.iter().peekable(),
            polychrome_sprites_start: 0,
            polychrome_sprites_iter: self.polychrome_sprites.iter().peekable(),
            surfaces_start: 0,
            surfaces_iter: self.surfaces.iter().peekable(),
            native_views_start: 0,
            native_views_iter: self.native_views.iter().peekable(),
        }
    }
}

/// Sorts small `(key, index)` pairs instead of the primitives themselves, then moves each
/// primitive into place once. Primitives are large, so a comparison sort that shuffles them
/// directly spends most of its time copying. Ties keep insertion order, as `sort_by_key`
/// does, because the index is part of what is sorted.
fn sort_in_place<T: Copy>(
    primitives: &mut [T],
    keys: &mut Vec<(u64, u32)>,
    key: impl Fn(&T) -> (u32, u32),
) {
    if primitives.is_sorted_by_key(&key) {
        return;
    }
    keys.clear();
    keys.extend(primitives.iter().enumerate().map(|(index, primitive)| {
        let (major, minor) = key(primitive);
        ((major as u64) << 32 | minor as u64, index as u32)
    }));
    keys.sort_unstable();

    // `keys[target].1` is the source index for `target`. Follow each cycle of that
    // permutation, marking visited slots by pointing them at themselves.
    for start in 0..primitives.len() {
        if keys[start].1 as usize == start {
            continue;
        }
        let displaced = primitives[start];
        let mut target = start;
        loop {
            let source = keys[target].1 as usize;
            keys[target].1 = target as u32;
            if source == start {
                primitives[target] = displaced;
                break;
            }
            primitives[target] = primitives[source];
            target = source;
        }
    }
}

/// The depth step between consecutive quads in a frame with `quad_count` quads.
pub fn quad_depth_scale(quad_count: usize) -> f32 {
    let denominator = (quad_count.min((1 << 24) - 1) + 1).next_power_of_two();
    1.0 / denominator as f32
}

/// Maps a quad's index in [`Scene::quads`] to depth, with greater values closer.
pub fn quad_depth(quad_id: u32, scale: f32) -> f32 {
    ((quad_id + 1) as f32 * scale).min(1.0)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Default)]
#[cfg_attr(
    all(
        any(target_os = "linux", target_os = "freebsd"),
        not(any(feature = "x11", feature = "wayland"))
    ),
    allow(dead_code)
)]
enum PrimitiveKind {
    Shadow,
    #[default]
    Quad,
    Backdrop,
    Path,
    Underline,
    MonochromeSprite,
    SubpixelSprite,
    PolychromeSprite,
    Surface,
    NativeView,
}

impl PrimitiveKind {
    fn splits_layer(self) -> bool {
        matches!(self, Self::Backdrop | Self::NativeView)
    }

    /// We guarantee that overlapping primitives are drawn in paint order.
    /// But, to improve GPU draw batching, the renderer sorts primitives that
    /// share a draw order by kind, then by atlas texture, and only then in
    /// paint order. So, a primitive can only share the draw order of the
    /// topmost primitive it overlaps if that primitive's kind is at most the
    /// one returned here. Otherwise, it needs a new draw order.
    fn max_shared_kind(self) -> Self {
        match self {
            Self::MonochromeSprite => Self::Underline,
            Self::SubpixelSprite => Self::MonochromeSprite,
            Self::PolychromeSprite => Self::SubpixelSprite,
            kind @ (Self::Shadow
            | Self::Quad
            | Self::Backdrop
            | Self::Path
            | Self::Underline
            | Self::Surface
            | Self::NativeView) => kind,
        }
    }
}

/// Precomputed summary for a non-nested layer whose body holds only non-empty,
/// non-barrier primitives, enabling single-pass replay without re-scanning bounds.
#[derive(Clone, Copy)]
pub(crate) struct FlatLayerHeader {
    bounds: Bounds<ScaledPixels>,
    max_kind: PrimitiveKind,
    max_shared_kind: PrimitiveKind,
    len: u32,
}

#[derive(Clone)]
pub(crate) enum PaintOperation<C = ()> {
    Primitive(Primitive),
    AnimatedSprite(MonochromeSprite, SpriteAnimation),
    StartLayer,
    FlatLayer(FlatLayerHeader),
    EndLayer,
    Child(C),
}

/// Tracks an open `StartLayer` while recording paint operations so non-nested
/// layers collapse to [`PaintOperation::FlatLayer`] in O(1) on `pop_layer`
/// without re-scanning recorded primitives.
#[derive(Clone, Copy)]
pub(crate) struct OpenLayer {
    start_ix: usize,
    bounds: Bounds<ScaledPixels>,
    max_kind: PrimitiveKind,
    max_shared_kind: PrimitiveKind,
    len: u32,
    flat: bool,
}

impl OpenLayer {
    #[inline]
    pub(crate) fn new(start_ix: usize) -> Self {
        Self {
            start_ix,
            bounds: Bounds::default(),
            max_kind: PrimitiveKind::Shadow,
            max_shared_kind: PrimitiveKind::NativeView,
            len: 0,
            flat: true,
        }
    }

    #[inline]
    pub(crate) fn invalidate(&mut self) {
        self.flat = false;
    }

    #[inline]
    pub(crate) fn record_primitive(
        &mut self,
        primitive: &Primitive,
        clipped_bounds: Bounds<ScaledPixels>,
    ) {
        if !self.flat {
            return;
        }
        let kind = primitive.kind();
        if kind.splits_layer() {
            self.flat = false;
            return;
        }
        let Some(next_len) = self.len.checked_add(1) else {
            self.flat = false;
            return;
        };
        self.bounds = if self.len == 0 {
            clipped_bounds
        } else {
            self.bounds.join(&clipped_bounds)
        };
        self.max_kind = self.max_kind.max(kind);
        self.max_shared_kind = self.max_shared_kind.min(kind.max_shared_kind());
        self.len = next_len;
    }

    #[inline]
    pub(crate) fn finish<C>(self, operations: &mut [PaintOperation<C>]) {
        if self.flat {
            operations[self.start_ix] = PaintOperation::FlatLayer(FlatLayerHeader {
                bounds: self.bounds,
                max_kind: self.max_kind,
                max_shared_kind: self.max_shared_kind,
                len: self.len,
            });
        }
    }
}

#[derive(Clone)]
#[expect(missing_docs)]
pub enum Primitive {
    Shadow(Shadow),
    Quad(Quad),
    /// Shared geometry keeps the 216-byte panel out of every paint record.
    /// Pass a [`Backdrop`] directly to [`Scene::insert_primitive`] to wrap it.
    Backdrop(Rc<Backdrop>),
    Path(PaintedPath),
    Underline(Underline),
    MonochromeSprite(MonochromeSprite),
    SubpixelSprite(SubpixelSprite),
    PolychromeSprite(PolychromeSprite),
    Surface(PaintSurface),
    NativeView(PaintNativeView),
}

#[expect(missing_docs)]
impl Primitive {
    /// Normalize geometry before clipping either direct or cached draws.
    /// Replay uses the prepared primitive so it never mutates shared panels.
    pub(crate) fn prepare_for_paint(&mut self) -> bool {
        if let Self::Backdrop(backdrop) = self {
            return Rc::make_mut(backdrop).normalize();
        }
        true
    }

    fn kind(&self) -> PrimitiveKind {
        match self {
            Primitive::Shadow(_) => PrimitiveKind::Shadow,
            Primitive::Quad(_) => PrimitiveKind::Quad,
            Primitive::Backdrop(_) => PrimitiveKind::Backdrop,
            Primitive::Path(_) => PrimitiveKind::Path,
            Primitive::Underline(_) => PrimitiveKind::Underline,
            Primitive::MonochromeSprite(_) => PrimitiveKind::MonochromeSprite,
            Primitive::SubpixelSprite(_) => PrimitiveKind::SubpixelSprite,
            Primitive::PolychromeSprite(_) => PrimitiveKind::PolychromeSprite,
            Primitive::Surface(_) => PrimitiveKind::Surface,
            Primitive::NativeView(_) => PrimitiveKind::NativeView,
        }
    }

    pub fn bounds(&self) -> &Bounds<ScaledPixels> {
        match self {
            Primitive::Shadow(shadow) => &shadow.bounds,
            Primitive::Quad(quad) => &quad.bounds,
            Primitive::Backdrop(backdrop) => &backdrop.bounds,
            Primitive::Path(path) => &path.bounds,
            Primitive::Underline(underline) => &underline.bounds,
            Primitive::MonochromeSprite(sprite) => &sprite.bounds,
            Primitive::SubpixelSprite(sprite) => &sprite.bounds,
            Primitive::PolychromeSprite(sprite) => &sprite.bounds,
            Primitive::Surface(surface) => &surface.bounds,
            Primitive::NativeView(native_view) => &native_view.bounds,
        }
    }

    fn transformation(&self) -> TransformationMatrix {
        match self {
            Primitive::MonochromeSprite(sprite) => sprite.transformation,
            Primitive::SubpixelSprite(sprite) => sprite.transformation,
            Primitive::Shadow(_)
            | Primitive::Quad(_)
            | Primitive::Backdrop(_)
            | Primitive::Path(_)
            | Primitive::Underline(_)
            | Primitive::PolychromeSprite(_)
            | Primitive::Surface(_)
            | Primitive::NativeView(_) => TransformationMatrix::unit(),
        }
    }

    pub(crate) fn clipped_bounds(&self) -> Bounds<ScaledPixels> {
        self.transformation()
            .transform_bounds(*self.bounds())
            .intersect(&self.content_mask().bounds)
    }

    pub fn content_mask(&self) -> &ContentMask<ScaledPixels> {
        match self {
            Primitive::Shadow(shadow) => &shadow.content_mask,
            Primitive::Quad(quad) => &quad.content_mask,
            Primitive::Backdrop(backdrop) => &backdrop.content_mask,
            Primitive::Path(path) => &path.paint.content_mask,
            Primitive::Underline(underline) => &underline.content_mask,
            Primitive::MonochromeSprite(sprite) => &sprite.content_mask,
            Primitive::SubpixelSprite(sprite) => &sprite.content_mask,
            Primitive::PolychromeSprite(sprite) => &sprite.content_mask,
            Primitive::Surface(surface) => &surface.content_mask,
            Primitive::NativeView(native_view) => &native_view.content_mask,
        }
    }
}

#[cfg_attr(
    all(
        any(target_os = "linux", target_os = "freebsd"),
        not(any(feature = "x11", feature = "wayland"))
    ),
    allow(dead_code)
)]
struct BatchIterator<'a> {
    shadows_start: usize,
    shadows_iter: Peekable<slice::Iter<'a, Shadow>>,
    quads_start: usize,
    quads_iter: Peekable<slice::Iter<'a, Quad>>,
    backdrops_start: usize,
    backdrops_iter: Peekable<slice::Iter<'a, Backdrop>>,
    paths_start: usize,
    paths_iter: Peekable<slice::Iter<'a, PaintedPath>>,
    underlines_start: usize,
    underlines_iter: Peekable<slice::Iter<'a, Underline>>,
    monochrome_sprites_start: usize,
    monochrome_sprites_iter: Peekable<slice::Iter<'a, MonochromeSprite>>,
    subpixel_sprites_start: usize,
    subpixel_sprites_iter: Peekable<slice::Iter<'a, SubpixelSprite>>,
    polychrome_sprites_start: usize,
    polychrome_sprites_iter: Peekable<slice::Iter<'a, PolychromeSprite>>,
    surfaces_start: usize,
    surfaces_iter: Peekable<slice::Iter<'a, PaintSurface>>,
    native_views_start: usize,
    native_views_iter: Peekable<slice::Iter<'a, PaintNativeView>>,
}

/// The first queue supplies the next batch. Its run stops at the next
/// queue's (order, kind) key, so there is no need to sort the other heads.
fn first_two_batches(
    heads: [(Option<DrawOrder>, PrimitiveKind); 10],
) -> [Option<(DrawOrder, PrimitiveKind)>; 2] {
    let mut first = None;
    let mut second = None;
    for (order, kind) in heads {
        let Some(order) = order else { continue };
        let head = (order, kind);
        if first.is_none_or(|other| head < other) {
            second = first.replace(head);
        } else if second.is_none_or(|other| head < other) {
            second = Some(head);
        }
    }
    [first, second]
}

impl<'a> Iterator for BatchIterator<'a> {
    type Item = PrimitiveBatch;

    fn next(&mut self) -> Option<Self::Item> {
        let [first, second] = first_two_batches([
            (
                self.shadows_iter.peek().map(|s| s.order),
                PrimitiveKind::Shadow,
            ),
            (self.quads_iter.peek().map(|q| q.order), PrimitiveKind::Quad),
            (
                self.backdrops_iter.peek().map(|backdrop| backdrop.order),
                PrimitiveKind::Backdrop,
            ),
            (
                self.paths_iter.peek().map(|path| path.order),
                PrimitiveKind::Path,
            ),
            (
                self.underlines_iter.peek().map(|u| u.order),
                PrimitiveKind::Underline,
            ),
            (
                self.monochrome_sprites_iter.peek().map(|s| s.order),
                PrimitiveKind::MonochromeSprite,
            ),
            (
                self.subpixel_sprites_iter.peek().map(|s| s.order),
                PrimitiveKind::SubpixelSprite,
            ),
            (
                self.polychrome_sprites_iter.peek().map(|s| s.order),
                PrimitiveKind::PolychromeSprite,
            ),
            (
                self.surfaces_iter.peek().map(|s| s.order),
                PrimitiveKind::Surface,
            ),
            (
                self.native_views_iter
                    .peek()
                    .map(|native_view| native_view.order),
                PrimitiveKind::NativeView,
            ),
        ]);
        let (_, batch_kind) = first?;
        let max_order_and_kind = second.unwrap_or((DrawOrder::MAX, PrimitiveKind::NativeView));

        match batch_kind {
            PrimitiveKind::Shadow => {
                let shadows_start = self.shadows_start;
                let mut shadows_end = shadows_start + 1;
                self.shadows_iter.next();
                while self
                    .shadows_iter
                    .next_if(|shadow| (shadow.order, batch_kind) < max_order_and_kind)
                    .is_some()
                {
                    shadows_end += 1;
                }
                self.shadows_start = shadows_end;
                Some(PrimitiveBatch::Shadows(shadows_start..shadows_end))
            }
            PrimitiveKind::Quad => {
                let quads_start = self.quads_start;
                let mut quads_end = quads_start + 1;
                self.quads_iter.next();
                while self
                    .quads_iter
                    .next_if(|quad| (quad.order, batch_kind) < max_order_and_kind)
                    .is_some()
                {
                    quads_end += 1;
                }
                self.quads_start = quads_end;
                Some(PrimitiveBatch::Quads(quads_start..quads_end))
            }
            PrimitiveKind::Backdrop => {
                // Each backdrop samples the result of the previous one, even
                // when there is no other geometry between them.
                let start = self.backdrops_start;
                self.backdrops_iter.next();
                self.backdrops_start += 1;
                Some(PrimitiveBatch::Backdrops(start..self.backdrops_start))
            }
            PrimitiveKind::Path => {
                let paths_start = self.paths_start;
                let mut paths_end = paths_start + 1;
                self.paths_iter.next();
                while self
                    .paths_iter
                    .next_if(|path| (path.order, batch_kind) < max_order_and_kind)
                    .is_some()
                {
                    paths_end += 1;
                }
                self.paths_start = paths_end;
                Some(PrimitiveBatch::Paths(paths_start..paths_end))
            }
            PrimitiveKind::Underline => {
                let underlines_start = self.underlines_start;
                let mut underlines_end = underlines_start + 1;
                self.underlines_iter.next();
                while self
                    .underlines_iter
                    .next_if(|underline| (underline.order, batch_kind) < max_order_and_kind)
                    .is_some()
                {
                    underlines_end += 1;
                }
                self.underlines_start = underlines_end;
                Some(PrimitiveBatch::Underlines(underlines_start..underlines_end))
            }
            PrimitiveKind::MonochromeSprite => {
                let texture_id = self.monochrome_sprites_iter.peek().unwrap().tile.texture_id;
                let sprites_start = self.monochrome_sprites_start;
                let mut sprites_end = sprites_start + 1;
                self.monochrome_sprites_iter.next();
                while self
                    .monochrome_sprites_iter
                    .next_if(|sprite| {
                        (sprite.order, batch_kind) < max_order_and_kind
                            && sprite.tile.texture_id == texture_id
                    })
                    .is_some()
                {
                    sprites_end += 1;
                }
                self.monochrome_sprites_start = sprites_end;
                Some(PrimitiveBatch::MonochromeSprites {
                    texture_id,
                    range: sprites_start..sprites_end,
                })
            }
            PrimitiveKind::SubpixelSprite => {
                let texture_id = self.subpixel_sprites_iter.peek().unwrap().tile.texture_id;
                let sprites_start = self.subpixel_sprites_start;
                let mut sprites_end = sprites_start + 1;
                self.subpixel_sprites_iter.next();
                while self
                    .subpixel_sprites_iter
                    .next_if(|sprite| {
                        (sprite.order, batch_kind) < max_order_and_kind
                            && sprite.tile.texture_id == texture_id
                    })
                    .is_some()
                {
                    sprites_end += 1;
                }
                self.subpixel_sprites_start = sprites_end;
                Some(PrimitiveBatch::SubpixelSprites {
                    texture_id,
                    range: sprites_start..sprites_end,
                })
            }
            PrimitiveKind::PolychromeSprite => {
                let texture_id = self.polychrome_sprites_iter.peek().unwrap().tile.texture_id;
                let sprites_start = self.polychrome_sprites_start;
                let mut sprites_end = sprites_start + 1;
                self.polychrome_sprites_iter.next();
                while self
                    .polychrome_sprites_iter
                    .next_if(|sprite| {
                        (sprite.order, batch_kind) < max_order_and_kind
                            && sprite.tile.texture_id == texture_id
                    })
                    .is_some()
                {
                    sprites_end += 1;
                }
                self.polychrome_sprites_start = sprites_end;
                Some(PrimitiveBatch::PolychromeSprites {
                    texture_id,
                    range: sprites_start..sprites_end,
                })
            }
            PrimitiveKind::Surface => {
                let surfaces_start = self.surfaces_start;
                let mut surfaces_end = surfaces_start + 1;
                self.surfaces_iter.next();
                while self
                    .surfaces_iter
                    .next_if(|surface| (surface.order, batch_kind) < max_order_and_kind)
                    .is_some()
                {
                    surfaces_end += 1;
                }
                self.surfaces_start = surfaces_end;
                Some(PrimitiveBatch::Surfaces(surfaces_start..surfaces_end))
            }
            PrimitiveKind::NativeView => {
                let native_views_start = self.native_views_start;
                let mut native_views_end = native_views_start + 1;
                self.native_views_iter.next();
                while self
                    .native_views_iter
                    .next_if(|native_view| (native_view.order, batch_kind) < max_order_and_kind)
                    .is_some()
                {
                    native_views_end += 1;
                }
                self.native_views_start = native_views_end;
                Some(PrimitiveBatch::NativeViews(
                    native_views_start..native_views_end,
                ))
            }
        }
    }
}

#[derive(Debug)]
#[cfg_attr(
    all(
        any(target_os = "linux", target_os = "freebsd"),
        not(any(feature = "x11", feature = "wayland"))
    ),
    allow(dead_code)
)]
#[allow(missing_docs)]
pub enum PrimitiveBatch {
    Shadows(Range<usize>),
    Quads(Range<usize>),
    /// Sample the scene drawn so far for each backdrop in this range.
    Backdrops(Range<usize>),
    Paths(Range<usize>),
    Underlines(Range<usize>),
    MonochromeSprites {
        texture_id: AtlasTextureId,
        range: Range<usize>,
    },
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    SubpixelSprites {
        texture_id: AtlasTextureId,
        range: Range<usize>,
    },
    PolychromeSprites {
        texture_id: AtlasTextureId,
        range: Range<usize>,
    },
    Surfaces(Range<usize>),
    NativeViews(Range<usize>),
}

impl PrimitiveBatch {
    #[expect(missing_docs)]
    pub fn label(&self) -> String {
        match self {
            Self::Shadows(range) => format!("shadows ({})", range.len()),
            Self::Quads(range) => format!("quads ({})", range.len()),
            Self::Backdrops(range) => format!("backdrops ({})", range.len()),
            Self::Paths(range) => format!("paths ({})", range.len()),
            Self::Underlines(range) => format!("underlines ({})", range.len()),
            Self::MonochromeSprites { texture_id, range } => {
                format!(
                    "monochrome sprites ({}) on atlas {}",
                    range.len(),
                    texture_id.index
                )
            }
            Self::SubpixelSprites { texture_id, range } => {
                format!(
                    "subpixel sprites ({}) on atlas {}",
                    range.len(),
                    texture_id.index
                )
            }
            Self::PolychromeSprites { texture_id, range } => {
                format!(
                    "polychrome sprites ({}) on atlas {}",
                    range.len(),
                    texture_id.index
                )
            }
            Self::Surfaces(range) => format!("surfaces ({})", range.len()),
            Self::NativeViews(range) => format!("native views ({})", range.len()),
        }
    }
}

/// Optical properties of a rounded glass panel. Lengths are in logical
/// pixels when painting and in device pixels in the finished [`Scene`].
#[derive(Debug, Copy, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[repr(C)]
pub struct Refraction {
    /// Distance to bend the image at the edge of the panel.
    pub displacement: f32,
    /// Radius of the blur applied to the image behind the panel.
    pub blur_radius: f32,
    /// Width of the band inside the edge where the image bends.
    pub rim_width: f32,
    /// Fraction of the displacement used to separate color channels, from 0 to 1.
    pub dispersion: f32,
}

impl Refraction {
    pub(crate) fn scale(self, factor: f32) -> Self {
        Self {
            displacement: self.displacement * factor,
            blur_radius: self.blur_radius * factor,
            rim_width: self.rim_width * factor,
            dispersion: self.dispersion,
        }
    }
}

impl Default for Refraction {
    fn default() -> Self {
        Self {
            displacement: 9.,
            blur_radius: 2.5,
            rim_width: 15.,
            dispersion: 0.1,
        }
    }
}

/// A rounded rectangle in a [`LiquidGlass`] group. Supply logical pixels to
/// [`Window::paint_liquid_glass`](crate::Window::paint_liquid_glass).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct GlassShape<T: Clone + Debug + Default + PartialEq> {
    /// Unclipped rectangle.
    pub bounds: Bounds<T>,
    /// Radius of each corner.
    pub corner_radii: Corners<T>,
}

/// A refractive material with a curved bevel, directional highlights and
/// smooth joins between shapes in the same group.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LiquidGlass {
    /// Optical properties of the panel, with lengths in logical pixels.
    pub refraction: Refraction,
    /// Smoothing distance in logical pixels. Zero keeps the outlines distinct.
    pub blend_radius: f32,
    /// Intensity of the reflected light, from 0 to 1.
    pub highlight: f32,
    /// Direction of the light in radians, measured from the positive x-axis.
    pub light_angle: f32,
}

impl Default for LiquidGlass {
    fn default() -> Self {
        Self {
            refraction: Refraction::default(),
            blend_radius: 14.,
            highlight: 0.58,
            light_angle: -2.25,
        }
    }
}

/// A rounded panel that refracts the scene drawn behind it.
#[derive(Debug, Copy, Clone)]
#[repr(C)]
pub struct Backdrop {
    /// Draw order assigned by the scene.
    pub order: DrawOrder,
    /// Inherited opacity of the panel.
    pub opacity: f32,
    /// Unclipped panel in device pixels.
    pub bounds: Bounds<ScaledPixels>,
    /// Visible area of the panel.
    pub content_mask: ContentMask<ScaledPixels>,
    /// Radius of each corner in device pixels.
    pub corner_radii: Corners<ScaledPixels>,
    /// Optical properties in device pixels.
    pub refraction: Refraction,
    /// Number of liquid shapes in the group. Zero selects a plain refractive panel.
    pub shape_count: u32,
    /// Smoothing distance in device pixels.
    pub blend_radius: f32,
    /// Intensity of the reflected light, from 0 to 1.
    pub highlight: f32,
    /// Direction of the light in radians.
    pub light_angle: f32,
    /// Unclipped liquid shapes in device pixels, in paint order.
    pub shapes: [GlassShape<ScaledPixels>; 4],
}

impl Default for Backdrop {
    fn default() -> Self {
        Self {
            order: 0,
            opacity: 1.,
            bounds: Bounds::default(),
            content_mask: ContentMask::default(),
            corner_radii: Corners::default(),
            refraction: Refraction::default(),
            shape_count: 0,
            blend_radius: 0.,
            highlight: 0.,
            light_angle: 0.,
            shapes: [GlassShape::default(); 4],
        }
    }
}

impl Backdrop {
    /// Downsampling factor for a liquid panel's blur texture. Small or
    /// nearly clear panels retain the original pixel grid.
    pub fn blur_scale(&self) -> u32 {
        if self.shape_count == 0 || self.refraction.blur_radius < 3. {
            return 1;
        }
        let size = self.bounds.intersect(&self.content_mask.bounds).size;
        let area = size.width.0 * size.height.0;
        if area >= 512. * 512. && self.refraction.blur_radius >= 8. {
            4
        } else if area >= 256. * 256. {
            2
        } else {
            1
        }
    }

    /// The region of the current frame to copy before drawing this panel.
    /// The content mask clips the output, but the refraction may sample beyond
    /// that mask. Round outward to include all taps at fractional coordinates.
    pub fn sample_bounds(&self, viewport: Size<DevicePixels>) -> Option<Bounds<DevicePixels>> {
        let viewport = Bounds::new(Point::default(), viewport.map(ScaledPixels::from));
        let visible = self
            .bounds
            .intersect(&self.content_mask.bounds)
            .intersect(&viewport);
        if visible.is_empty() {
            return None;
        }

        // Account for the farthest color channel, blur, and bilinear filtering.
        let margin = self.refraction.displacement.abs() * (1. + self.refraction.dispersion)
            + self.refraction.blur_radius
            + 2. * self.blur_scale() as f32;
        if !margin.is_finite() || margin < 0. {
            return None;
        }
        let sample = visible.dilate(ScaledPixels(margin)).intersect(&viewport);
        let sample = Bounds::from_corners(
            sample.origin.map(|p| DevicePixels(p.0.floor() as i32)),
            sample
                .bottom_right()
                .map(|p| DevicePixels(p.0.ceil() as i32)),
        );
        (!sample.is_empty()).then_some(sample)
    }

    /// Validate even panels inserted directly by a custom painter. Keep the
    /// sampling footprint bounded and the edge profile's divisor positive.
    fn normalize(&mut self) -> bool {
        if !self.opacity.is_finite()
            || self.opacity <= 0.
            || !valid_glass_bounds(self.content_mask.bounds)
        {
            return false;
        }
        self.opacity = self.opacity.min(1.);
        let finite = |value: f32| if value.is_finite() { value } else { 0. };
        let optics = &mut self.refraction;
        optics.displacement = finite(optics.displacement).clamp(-256., 256.);
        optics.blur_radius = finite(optics.blur_radius).clamp(0., 128.);
        optics.rim_width = finite(optics.rim_width).clamp(0.5, 512.);
        optics.dispersion = finite(optics.dispersion).clamp(0., 1.);
        self.blend_radius = finite(self.blend_radius).clamp(0., 512.);
        self.highlight = finite(self.highlight).clamp(0., 1.);
        self.light_angle = finite(self.light_angle) % std::f32::consts::TAU;

        if self.shape_count == 0 {
            self.corner_radii = glass_radii(self.corner_radii, self.bounds.size);
        } else {
            // Merge shapes before clipping so even a mask that only exposes
            // the bridge between two shapes preserves the liquid surface.
            let mut bounds = Bounds::default();
            let mut count = 0;
            for mut shape in self.shapes.into_iter().take(self.shape_count as usize) {
                if valid_glass_bounds(shape.bounds) {
                    shape.corner_radii = glass_radii(shape.corner_radii, shape.bounds.size);
                    bounds = bounds.join(&shape.bounds);
                    self.shapes[count] = shape;
                    count += 1;
                }
            }
            if count == 0 {
                return false;
            }
            self.shapes[count..].fill(GlassShape::default());
            self.shape_count = count as u32;
            self.corner_radii = Corners::default();
            // Each smooth minimum can move the contour outward by at most
            // a quarter of its smoothing radius. Allow one more pixel for AA.
            let padding = 1. + (count - 1) as f32 * self.blend_radius * 0.25;
            self.bounds = bounds.dilate(ScaledPixels(padding));
        }
        valid_glass_bounds(self.bounds)
    }
}

fn valid_glass_bounds(bounds: Bounds<ScaledPixels>) -> bool {
    !bounds.is_empty()
        && bounds.left().0.is_finite()
        && bounds.top().0.is_finite()
        && bounds.right().0.is_finite()
        && bounds.bottom().0.is_finite()
}

fn glass_radii(radii: Corners<ScaledPixels>, size: Size<ScaledPixels>) -> Corners<ScaledPixels> {
    radii
        .map(|radius| ScaledPixels(radius.0.max(0.)))
        .clamp_radii_for_quad_size(size)
}

impl From<Backdrop> for Primitive {
    fn from(backdrop: Backdrop) -> Self {
        Primitive::Backdrop(Rc::new(backdrop))
    }
}

#[derive(Default, Debug, Copy, Clone)]
#[cfg_attr(test, derive(PartialEq))]
#[repr(C)]
#[expect(missing_docs)]
pub struct Quad {
    pub order: DrawOrder,
    pub border_style: BorderStyle,
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub background: Background,
    pub border_color: Hsla,
    pub corner_radii: Corners<ScaledPixels>,
    pub border_widths: Edges<ScaledPixels>,
}

impl From<Quad> for Primitive {
    fn from(quad: Quad) -> Self {
        Primitive::Quad(quad)
    }
}

#[derive(Debug, Copy, Clone)]
#[cfg_attr(test, derive(PartialEq))]
#[repr(C)]
#[expect(missing_docs)]
pub struct Underline {
    pub order: DrawOrder,
    /// The requested thickness in device pixels, before `thickness` is rounded to whole device
    /// pixels. A wavy underline's period and amplitude scale with it, so the wave keeps its
    /// logical size at every scale factor.
    pub wave_thickness: ScaledPixels,
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub color: Hsla,
    pub thickness: ScaledPixels,
    pub wavy: PaddedBool32,
}

impl From<Underline> for Primitive {
    fn from(underline: Underline) -> Self {
        Primitive::Underline(underline)
    }
}

#[derive(Debug, Copy, Clone)]
#[cfg_attr(test, derive(PartialEq))]
#[repr(C)]
#[expect(missing_docs)]
pub struct Shadow {
    pub order: DrawOrder,
    pub blur_radius: ScaledPixels,
    pub bounds: Bounds<ScaledPixels>,
    pub corner_radii: Corners<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub color: Hsla,
    pub shape_bounds: Bounds<ScaledPixels>,
    pub shape_corner_radii: Corners<ScaledPixels>,
    pub inset: PaddedBool32,
    pub pad: u32, // align to 8 bytes
}

impl From<Shadow> for Primitive {
    fn from(shadow: Shadow) -> Self {
        Primitive::Shadow(shadow)
    }
}

/// The style of a border.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[repr(C)]
pub enum BorderStyle {
    /// A solid border.
    #[default]
    Solid = 0,
    /// A dashed border.
    Dashed = 1,
}

#[derive(Copy, Clone, Debug)]
#[repr(C)]
#[expect(missing_docs)]
pub struct MonochromeSprite {
    pub order: DrawOrder,
    pub animation: SpriteAnimationId,
    pub tile: AtlasTile,
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub color: Hsla,
    pub transformation: TransformationMatrix,
}

/// Refers to an animation of the scene a sprite is inserted into.
///
/// A single `u32` so it fits the sprite's existing padding and leaves the
/// instance layout unchanged on every backend; renderers ignore it.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(transparent)]
pub struct SpriteAnimationId(u32);

impl SpriteAnimationId {
    /// No animation.
    pub const NONE: Self = Self(u32::MAX);
}

impl Default for SpriteAnimationId {
    fn default() -> Self {
        Self::NONE
    }
}

/// A [`TimedTransformation`] the window applies to a sprite right before
/// every present, so the scene can be presented again without being redrawn.
#[derive(Copy, Clone, Debug)]
pub(crate) struct SpriteAnimation {
    transformation: TimedTransformation,
    center: Point<Pixels>,
    scale_factor: f32,
    base_color: Hsla,
    sprite_index: usize,
}

impl SpriteAnimation {
    pub(crate) fn new(
        transformation: TimedTransformation,
        center: Point<Pixels>,
        scale_factor: f32,
    ) -> Self {
        Self {
            transformation,
            center,
            scale_factor,
            base_color: Hsla::default(),
            sprite_index: usize::MAX,
        }
    }
}

impl From<MonochromeSprite> for Primitive {
    fn from(sprite: MonochromeSprite) -> Self {
        Primitive::MonochromeSprite(sprite)
    }
}

#[derive(Copy, Clone, Debug)]
#[repr(C)]
#[expect(missing_docs)]
pub struct SubpixelSprite {
    pub order: DrawOrder,
    pub pad: u32, // align to 8 bytes
    pub tile: AtlasTile,
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub color: Hsla,
    pub transformation: TransformationMatrix,
}

impl From<SubpixelSprite> for Primitive {
    fn from(sprite: SubpixelSprite) -> Self {
        Primitive::SubpixelSprite(sprite)
    }
}

#[derive(Copy, Clone, Debug)]
#[repr(C)]
#[expect(missing_docs)]
pub struct PolychromeSprite {
    pub order: DrawOrder,
    pub pad: u32,
    pub tile: AtlasTile,
    pub grayscale: PaddedBool32,
    pub opacity: f32,
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub corner_radii: Corners<ScaledPixels>,
}

impl From<PolychromeSprite> for Primitive {
    fn from(sprite: PolychromeSprite) -> Self {
        Primitive::PolychromeSprite(sprite)
    }
}

#[derive(Clone, Debug)]
#[allow(missing_docs)]
pub struct PaintSurface {
    pub order: DrawOrder,
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    pub image_buffer: objc2_core_foundation::CFRetained<objc2_core_video::CVPixelBuffer>,
}

impl From<PaintSurface> for Primitive {
    fn from(surface: PaintSurface) -> Self {
        Primitive::Surface(surface)
    }
}

/// Identifies a [`crate::Hitbox`] within its window.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct HitboxId(u64);

impl HitboxId {
    pub(crate) const FIRST: Self = Self(0);

    pub(crate) fn next(self) -> Self {
        Self(self.0.wrapping_add(1))
    }

    /// A placeholder for tests where the identity of the hitbox does not matter.
    #[cfg(any(test, feature = "test-support"))]
    pub const fn placeholder() -> Self {
        Self::FIRST
    }
}

/// Identifies a [`crate::NativeView`] within its window.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct NativeViewId(u64);

impl NativeViewId {
    pub(crate) const FIRST: Self = Self(0);

    pub(crate) fn next(self) -> Self {
        Self(self.0 + 1)
    }

    /// Makes an ID for a test that needs one without a window to attach a view to.
    #[cfg(any(test, feature = "test-support"))]
    pub fn for_test(id: u64) -> Self {
        Self(id)
    }
}

/// Where a platform view shows through the scene.
///
/// The view sits beneath the window's rendered content, so the renderer
/// erases everything painted earlier within these bounds, and everything
/// painted later covers the view. The view is therefore treated as opaque.
#[derive(Clone, Copy, Debug)]
pub struct PaintNativeView {
    /// The view's position among the scene's other primitives.
    pub order: DrawOrder,
    /// The view these bounds belong to.
    pub id: NativeViewId,
    /// The hitbox that decides whether a mouse position reaches the view.
    pub hitbox_id: HitboxId,
    /// Where the view is laid out, before clipping.
    pub bounds: Bounds<ScaledPixels>,
    /// The clip applied to the view.
    pub content_mask: ContentMask<ScaledPixels>,
    /// The color to show where the view has not caught up with these bounds,
    /// or a transparent color for none.
    pub background: Hsla,
}

impl From<PaintNativeView> for Primitive {
    fn from(native_view: PaintNativeView) -> Self {
        Primitive::NativeView(native_view)
    }
}

#[derive(Clone, Copy, Debug)]
#[cfg_attr(test, derive(PartialEq))]
#[repr(C)]
#[expect(missing_docs)]
pub struct PathPaint {
    /// The path's bounds, in device pixels.
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub color: Background,
    pub even_odd: PaddedBool32,
    pub pad: u32, // align to 8 bytes
}

#[derive(Clone, Debug)]
#[cfg_attr(test, derive(PartialEq))]
#[expect(missing_docs)]
pub struct PaintedPath {
    order: DrawOrder,
    bounds: Bounds<ScaledPixels>,
    tiles: Rc<PathTiles>,
    paint: PathPaint,
}

#[expect(missing_docs)]
impl PaintedPath {
    /// Bins `path` into tiles, to be filled with `color` within `content_mask`.
    pub fn new(
        path: Path,
        scale_factor: f32,
        content_mask: ContentMask<Pixels>,
        color: Background,
    ) -> Self {
        let content_mask = content_mask.scale(scale_factor);
        let mut tiles = path.bin(scale_factor);
        tiles.retain_visible(content_mask.bounds);
        let paint = PathPaint {
            bounds: tiles.bounds(),
            content_mask,
            color,
            even_odd: path.even_odd().into(),
            pad: 0,
        };
        Self {
            order: 0,
            bounds: tiles.painted_bounds(),
            tiles: Rc::new(tiles),
            paint,
        }
    }

    pub fn tile_count(&self) -> usize {
        self.tiles.tiles().len()
    }

    pub fn append_to(
        &self,
        paints: &mut Vec<PathPaint>,
        curves: &mut Vec<PathCurve>,
        tiles: &mut Vec<PathTile>,
    ) {
        let paint_index = paints.len() as u32;
        let curve_start = curves.len() as u32;
        paints.push(self.paint);
        curves.extend_from_slice(self.tiles.curves());
        tiles.extend(self.tiles.tiles().iter().map(|tile| PathTile {
            paint: paint_index,
            curve_start: curve_start + tile.curve_start,
            ..*tile
        }));
    }
}

impl From<PaintedPath> for Primitive {
    fn from(path: PaintedPath) -> Self {
        Primitive::Path(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{point, size, window::TestFrameRecords};

    fn square(x: f32) -> Bounds<ScaledPixels> {
        Bounds {
            origin: point(ScaledPixels(x), ScaledPixels(0.)),
            size: size(ScaledPixels(10.), ScaledPixels(10.)),
        }
    }

    fn quad(x: f32) -> Quad {
        Quad {
            bounds: square(x),
            content_mask: ContentMask { bounds: square(x) },
            ..Default::default()
        }
    }

    fn underline(x: f32) -> Underline {
        Underline {
            order: 0,
            wave_thickness: ScaledPixels(1.),
            bounds: square(x),
            content_mask: ContentMask { bounds: square(x) },
            color: Hsla::default(),
            thickness: ScaledPixels(1.),
            wavy: false.into(),
        }
    }

    #[test]
    fn counts_finished_instances_not_layer_commands_or_batches() {
        let mut scene = Scene::default();
        scene.push_layer();
        scene.insert_primitive(quad(0.));
        scene.insert_primitive(quad(100.));
        scene.insert_primitive(underline(200.));
        scene.pop_layer();
        scene.finish();
        let counts = scene.primitive_counts();
        assert_eq!(counts.quads, 2);
        assert_eq!(counts.underlines, 1);
        assert_eq!(counts.total(), 3);
        scene.clear();
        assert_eq!(scene.primitive_counts().total(), 0);
    }

    fn batch_labels(scene: &mut Scene) -> Vec<String> {
        scene.finish();
        scene.batches().map(|batch| batch.label()).collect()
    }

    fn backdrop(x: f32) -> Backdrop {
        Backdrop {
            order: 0,
            bounds: square(x),
            content_mask: ContentMask { bounds: square(x) },
            corner_radii: Corners::default(),
            opacity: 0.75,
            ..Backdrop::default()
        }
    }

    #[test]
    fn batch_selection_matches_sorted_heads_for_every_kind_and_tie() {
        let kinds = [
            PrimitiveKind::Shadow,
            PrimitiveKind::Quad,
            PrimitiveKind::Backdrop,
            PrimitiveKind::Path,
            PrimitiveKind::Underline,
            PrimitiveKind::MonochromeSprite,
            PrimitiveKind::SubpixelSprite,
            PrimitiveKind::PolychromeSprite,
            PrimitiveKind::Surface,
            PrimitiveKind::NativeView,
        ];
        // Exhaust all combinations of empty, earlier and later queue heads.
        for mut pattern in 0..3usize.pow(kinds.len() as u32) {
            let heads = kinds.map(|kind| {
                let order = [None, Some(1), Some(2)][pattern % 3];
                pattern /= 3;
                (order, kind)
            });
            let mut sorted = heads.map(|(order, kind)| order.map(|order| (order, kind)));
            sorted.sort_by_key(|head| head.unwrap_or((DrawOrder::MAX, PrimitiveKind::NativeView)));
            assert_eq!(first_two_batches(heads), [sorted[0], sorted[1]]);
        }
    }

    #[test]
    fn backdrops_keep_nearby_content_on_the_right_side_of_each_sample() {
        let mut scene = Scene::default();
        // The neighboring geometry lies outside the output but inside the
        // sampled region. The first quad is already above draw order one.
        scene.insert_primitive(underline(0.));
        scene.insert_primitive(quad(0.));
        scene.insert_primitive(backdrop(11.));
        scene.insert_primitive(backdrop(12.));
        scene.insert_primitive(quad(23.));

        assert_eq!(
            batch_labels(&mut scene),
            [
                "underlines (1)",
                "quads (1)",
                "backdrops (1)",
                "backdrops (1)",
                "quads (1)"
            ]
        );
        assert_eq!(scene.opaque_quad_prefix_len(), 1);
        assert_eq!(scene.backdrops[0].bounds, square(11.));
        assert_eq!(scene.backdrops[1].bounds, square(12.));
        assert!(scene.backdrops[0].order < scene.backdrops[1].order);

        scene.clear();
        scene.insert_primitive(quad(0.));
        assert_eq!(batch_labels(&mut scene), ["quads (1)"]);
        assert_eq!(scene.quads[0].order, 1);
        assert_eq!(scene.opaque_quad_prefix_len(), scene.quads.len());

        scene.clear();
        scene.insert_primitive(backdrop(0.));
        scene.insert_primitive(quad(0.));
        scene.finish();
        assert_eq!(scene.opaque_quad_prefix_len(), 0);
    }

    #[test]
    fn split_layers_keep_empty_runs_and_gaps_around_children_in_paint_order() {
        let mut cached = TestFrameRecords::default();
        cached.push_layer();
        cached.insert_primitive(backdrop(0.));
        cached.insert_primitive(PaintNativeView {
            order: 0,
            id: NativeViewId::for_test(1),
            hitbox_id: HitboxId::placeholder(),
            bounds: square(0.),
            content_mask: ContentMask { bounds: square(0.) },
            background: Hsla::default(),
        });
        cached.insert_primitive(quad(1.));
        cached.push_layer();
        cached.insert_primitive(quad(2.));
        cached.pop_layer();
        cached.insert_primitive(quad(3.));
        cached.insert_primitive(backdrop(4.));
        cached.pop_layer();

        let mut scene = Scene::default();
        cached.flatten_record(cached.root(), &mut scene);
        assert_eq!(
            batch_labels(&mut scene),
            [
                "backdrops (1)",
                "native views (1)",
                "quads (2)",
                "backdrops (1)",
                "quads (1)"
            ]
        );
        // Both pieces of the interrupted run share one draw order. Its
        // child comes last, even after the final backdrop of the parent.
        assert_eq!(scene.quads[0].order, scene.quads[1].order);
        assert_eq!(scene.quads[0].bounds, square(1.));
        assert_eq!(scene.quads[1].bounds, square(3.));
        assert_eq!(scene.quads[2].bounds, square(2.));
        assert!(scene.backdrops[1].order < scene.quads[2].order);
    }

    #[test]
    fn replayed_backdrops_sample_the_new_frame_in_layer_order() {
        let mut cached = TestFrameRecords::default();
        cached.push_layer();
        cached.insert_primitive(underline(0.));
        cached.push_layer();
        cached.insert_primitive(backdrop(1.));
        cached.pop_layer();
        cached.insert_primitive(backdrop(0.));
        cached.insert_primitive(quad(0.));
        cached.pop_layer();

        let mut scene = Scene::default();
        scene.insert_primitive(quad(0.));
        cached.flatten_record(cached.root(), &mut scene);
        assert_eq!(
            batch_labels(&mut scene),
            [
                "quads (1)",
                "underlines (1)",
                "backdrops (1)",
                "quads (1)",
                "backdrops (1)"
            ]
        );
        // The nested layer goes above all of its parent, including the quad.
        assert_eq!(scene.backdrops[0].bounds, square(0.));
        assert_eq!(scene.backdrops[1].bounds, square(1.));
        assert_eq!(scene.backdrops[1].opacity, 0.75);
        assert_eq!(scene.backdrops[1].refraction, Refraction::default());
        assert_eq!(scene.backdrops[1].content_mask.bounds, square(1.));
    }

    #[test]
    fn backdrop_copy_covers_filter_taps_outside_the_mask_but_stays_in_the_viewport() {
        let mut panel = backdrop(20.25);
        panel.content_mask.bounds = Bounds::from_corners(
            point(ScaledPixels(18.), ScaledPixels(3.25)),
            point(ScaledPixels(26.5), ScaledPixels(11.)),
        );
        panel.refraction = Refraction {
            displacement: -2.,
            dispersion: 0.25,
            blur_radius: 1.25,
            ..Refraction::default()
        };
        // The visible area starts at (20.25, 3.25) and ends at (26.5, 10).
        // The 5.75px margin reaches past the top edge of the viewport.
        assert_eq!(
            panel.sample_bounds(size(DevicePixels(50), DevicePixels(50))),
            Some(Bounds::from_corners(
                point(DevicePixels(14), DevicePixels(0)),
                point(DevicePixels(33), DevicePixels(16))
            ))
        );
        assert_eq!(
            panel.sample_bounds(size(DevicePixels(20), DevicePixels(50))),
            None
        );
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn glass_keeps_ordinary_paint_records_compact() {
        // The existing quad already occupies 160 bytes on 64-bit platforms.
        assert!(std::mem::size_of::<Primitive>() <= 160);
        // AnimatedSprite is now the largest paint operation. A glass panel
        // must not add space beyond its payload and one aligned tag.
        let animation_size = std::mem::size_of::<(MonochromeSprite, SpriteAnimation)>();
        assert!(
            std::mem::size_of::<PaintOperation>()
                <= animation_size + std::mem::align_of::<PaintOperation>()
        );
    }

    #[test]
    fn liquid_blur_resolution_follows_visible_area_and_filter_radius() {
        let bounds = Bounds::new(
            point(ScaledPixels(40.), ScaledPixels(40.)),
            size(ScaledPixels(512.), ScaledPixels(512.)),
        );
        let mut panel = Backdrop {
            bounds,
            content_mask: ContentMask { bounds },
            shape_count: 1,
            refraction: Refraction {
                displacement: 0.,
                blur_radius: 8.,
                ..Refraction::default()
            },
            ..Backdrop::default()
        };
        assert_eq!(panel.blur_scale(), 4);
        // The copy includes the blur radius and two reduced-resolution texels.
        assert_eq!(
            panel.sample_bounds(size(DevicePixels(600), DevicePixels(600))),
            Some(Bounds::from_corners(
                point(DevicePixels(24), DevicePixels(24)),
                point(DevicePixels(568), DevicePixels(568)),
            ))
        );
        panel.content_mask.bounds.size = size(ScaledPixels(256.), ScaledPixels(256.));
        assert_eq!(panel.blur_scale(), 2);
        panel.content_mask.bounds.size.width = ScaledPixels(255.);
        assert_eq!(panel.blur_scale(), 1);
        panel.content_mask.bounds = bounds;
        panel.refraction.blur_radius = 3.;
        assert_eq!(panel.blur_scale(), 2);
        panel.refraction.blur_radius = 2.99;
        assert_eq!(panel.blur_scale(), 1);
        panel.refraction.blur_radius = 32.;
        panel.shape_count = 0;
        assert_eq!(panel.blur_scale(), 1);
    }

    #[test]
    fn liquid_shapes_merge_before_clipping_and_replay_as_one_draw() {
        assert_eq!(std::mem::size_of::<Backdrop>(), 216);
        assert_eq!(std::mem::offset_of!(Backdrop, shapes), 88);
        let shape = |x| GlassShape {
            bounds: square(x),
            corner_radii: Corners::all(ScaledPixels(20.)),
        };
        // Only the bridge between the shapes is inside the clip.
        let mask = Bounds::new(
            point(ScaledPixels(10.), ScaledPixels(0.)),
            size(ScaledPixels(1.), ScaledPixels(10.)),
        );
        let mut scene = TestFrameRecords::default();
        scene.push_layer();
        scene.insert_primitive(quad(0.));
        scene.insert_primitive(Backdrop {
            content_mask: ContentMask { bounds: mask },
            shape_count: u32::MAX,
            shapes: [
                shape(0.),
                shape(f32::NAN),
                shape(11.),
                GlassShape::default(),
            ],
            blend_radius: 20.,
            highlight: 2.,
            light_angle: f32::INFINITY,
            ..Backdrop::default()
        });
        scene.insert_primitive(quad(11.));
        scene.pop_layer();

        let mut replay = Scene::default();
        let ops = &scene.get(scene.root()).unwrap().paint_operations;
        assert!(matches!(ops[0], PaintOperation::StartLayer));
        let PaintOperation::Primitive(Primitive::Backdrop(panel)) = &ops[2] else {
            panic!("expected a single glass recording after the first quad");
        };
        replay.push_layer();
        scene.flatten_record(scene.root(), &mut replay);
        let Primitive::Backdrop(replayed) = &replay.layer_primitives[1] else {
            panic!("expected glass in the replayed layer");
        };
        assert!(Rc::ptr_eq(panel, replayed));
        replay.pop_layer();
        assert_eq!(
            batch_labels(&mut replay),
            ["quads (1)", "backdrops (1)", "quads (1)"]
        );
        assert_eq!(replay.backdrops.len(), 1);
        let panel = replay.backdrops[0];
        assert_eq!(
            panel.bounds,
            square(0.).join(&square(11.)).dilate(ScaledPixels(6.))
        );
        assert_eq!(panel.content_mask.bounds, mask);
        assert_eq!(panel.shape_count, 2);
        assert_eq!(panel.shapes[0].bounds, square(0.));
        assert_eq!(panel.shapes[1].bounds, square(11.));
        assert_eq!(panel.shapes[1].corner_radii, Corners::all(ScaledPixels(5.)));
        assert_eq!(panel.shapes[2], GlassShape::default());
        assert_eq!(panel.highlight, 1.);
        assert_eq!(panel.light_angle, 0.);
    }

    #[test]
    fn invisible_backdrops_do_not_split_batches_and_optics_stay_finite() {
        let mut scene = Scene::default();
        scene.insert_primitive(quad(0.));
        scene.insert_primitive(Backdrop {
            opacity: 0.,
            ..backdrop(0.)
        });
        scene.insert_primitive(Backdrop {
            content_mask: ContentMask::default(),
            ..backdrop(0.)
        });
        scene.insert_primitive(quad(0.));
        scene.insert_primitive(Backdrop {
            refraction: Refraction {
                displacement: f32::INFINITY,
                blur_radius: -10.,
                rim_width: f32::NAN,
                dispersion: 2.,
            },
            ..backdrop(0.)
        });
        assert_eq!(batch_labels(&mut scene), ["quads (2)", "backdrops (1)"]);
        let optics = scene.backdrops[0].refraction;
        assert_eq!(optics.displacement, 0.);
        assert_eq!(optics.blur_radius, 0.);
        assert!(optics.rim_width.is_finite() && optics.rim_width > 0.);
        assert_eq!(optics.dispersion, 1.);
    }

    fn draw_orders(scene: &Scene) -> [Vec<DrawOrder>; 3] {
        [
            scene.quads.iter().map(|quad| quad.order).collect(),
            scene
                .underlines
                .iter()
                .map(|underline| underline.order)
                .collect(),
            scene.native_views.iter().map(|view| view.order).collect(),
        ]
    }

    #[test]
    fn a_native_view_in_a_layer_is_covered_by_what_the_layer_paints_after_it() {
        let mut scene = Scene::default();
        scene.push_layer();
        scene.insert_primitive(quad(0.));
        scene.insert_primitive(PaintNativeView {
            order: 0,
            id: NativeViewId::for_test(1),
            hitbox_id: HitboxId::placeholder(),
            bounds: square(0.),
            content_mask: ContentMask { bounds: square(0.) },
            background: Hsla::default(),
        });
        scene.insert_primitive(quad(0.));
        // A quad beside the view shares nothing with it, so it isn't held back.
        scene.insert_primitive(quad(20.));
        scene.pop_layer();
        assert_eq!(
            batch_labels(&mut scene),
            ["quads (1)", "native views (1)", "quads (2)"]
        );
    }

    #[test]
    fn a_native_view_painted_twice_is_kept_where_it_was_painted_first() {
        let native_view = |hitbox_id: HitboxId, x: f32| PaintNativeView {
            order: 0,
            id: NativeViewId::for_test(1),
            hitbox_id,
            bounds: square(x),
            content_mask: ContentMask { bounds: square(x) },
            background: Hsla::default(),
        };
        let first_hitbox = HitboxId::placeholder();
        let second_hitbox = first_hitbox.next();
        let mut scene = Scene::default();
        // The quad can't be drawn with the underline it covers, so the first
        // occurrence, painted over both, is drawn after the second, which
        // overlaps nothing.
        scene.insert_primitive(underline(0.));
        scene.insert_primitive(quad(0.));
        scene.insert_primitive(native_view(first_hitbox, 0.));
        scene.insert_primitive(native_view(second_hitbox, 20.));
        scene.finish();

        let shown = scene
            .native_views
            .iter()
            .map(|native_view| native_view.bounds)
            .collect::<Vec<_>>();
        assert_eq!(shown, [square(0.)]);
    }

    #[test]
    fn layers_are_drawn_in_paint_order() {
        // A quad painted after a layer goes above it.
        let mut scene = Scene::default();
        scene.insert_primitive(quad(0.));
        scene.push_layer();
        scene.insert_primitive(underline(0.));
        scene.insert_primitive(underline(5.));
        scene.pop_layer();
        scene.insert_primitive(quad(5.));
        assert_eq!(
            batch_labels(&mut scene),
            ["quads (1)", "underlines (2)", "quads (1)"]
        );

        // A layer goes above the layer painted before it.
        let mut scene = Scene::default();
        scene.push_layer();
        scene.insert_primitive(underline(0.));
        scene.pop_layer();
        scene.push_layer();
        scene.insert_primitive(quad(5.));
        scene.pop_layer();
        assert_eq!(batch_labels(&mut scene), ["underlines (1)", "quads (1)"]);
    }

    #[test]
    fn nested_layers_are_drawn_above_their_parents() {
        // A layer has one draw order, so what it paints after a nested layer
        // still goes below that layer.
        let mut scene = Scene::default();
        scene.push_layer();
        scene.insert_primitive(underline(0.));
        scene.push_layer();
        scene.insert_primitive(quad(5.));
        scene.pop_layer();
        scene.insert_primitive(underline(5.));
        scene.pop_layer();
        assert_eq!(batch_labels(&mut scene), ["underlines (2)", "quads (1)"]);

        // The same holds when the nested layer shares its parent's order.
        let mut scene = Scene::default();
        scene.push_layer();
        scene.insert_primitive(quad(0.));
        scene.push_layer();
        scene.insert_primitive(quad(5.));
        scene.pop_layer();
        scene.insert_primitive(quad(8.));
        scene.pop_layer();
        assert_eq!(batch_labels(&mut scene), ["quads (3)"]);
        assert_eq!(
            scene
                .quads
                .iter()
                .map(|quad| quad.bounds)
                .collect::<Vec<_>>(),
            [square(0.), square(8.), square(5.)]
        );

        // A layer goes above the layers nested in the layer before it.
        let mut scene = Scene::default();
        scene.push_layer();
        scene.push_layer();
        scene.insert_primitive(underline(0.));
        scene.pop_layer();
        scene.pop_layer();
        scene.push_layer();
        scene.insert_primitive(quad(5.));
        scene.pop_layer();
        assert_eq!(batch_labels(&mut scene), ["underlines (1)", "quads (1)"]);
    }

    #[test]
    fn replayed_layers_preserve_batching_across_frames() {
        let native_view = PaintNativeView {
            order: 0,
            id: NativeViewId::for_test(1),
            hitbox_id: HitboxId::placeholder(),
            bounds: square(0.),
            content_mask: ContentMask { bounds: square(0.) },
            background: Hsla::default(),
        };

        let mut direct = Scene::default();
        direct.insert_primitive(quad(0.));
        // Flat layer (fast path on replay).
        direct.push_layer();
        direct.insert_primitive(underline(0.));
        direct.insert_primitive(underline(5.));
        direct.pop_layer();
        // Empty layer.
        direct.push_layer();
        direct.pop_layer();
        // Nested layer (fallback path on replay).
        direct.push_layer();
        direct.insert_primitive(underline(0.));
        direct.push_layer();
        direct.insert_primitive(quad(5.));
        direct.pop_layer();
        direct.insert_primitive(underline(5.));
        direct.pop_layer();
        // Layer with a native view (fallback path on replay).
        direct.push_layer();
        direct.insert_primitive(quad(0.));
        direct.insert_primitive(native_view);
        direct.insert_primitive(quad(0.));
        direct.pop_layer();

        let mut operations: Vec<PaintOperation<()>> = Vec::new();
        let mut open_layers: Vec<OpenLayer> = Vec::new();
        let push_layer = |ops: &mut Vec<PaintOperation<()>>, layers: &mut Vec<OpenLayer>| {
            if let Some(outer) = layers.last_mut() {
                outer.invalidate();
            }
            layers.push(OpenLayer::new(ops.len()));
            ops.push(PaintOperation::StartLayer);
        };
        let push_primitive = |ops: &mut Vec<PaintOperation<()>>,
                              layers: &mut Vec<OpenLayer>,
                              primitive: Primitive| {
            let clipped = primitive.clipped_bounds();
            if let Some(layer) = layers.last_mut() {
                layer.record_primitive(&primitive, clipped);
            }
            ops.push(PaintOperation::Primitive(primitive));
        };
        let pop_layer = |ops: &mut Vec<PaintOperation<()>>, layers: &mut Vec<OpenLayer>| {
            if let Some(layer) = layers.pop() {
                layer.finish(ops);
            }
            ops.push(PaintOperation::EndLayer);
        };

        push_primitive(&mut operations, &mut open_layers, quad(0.).into());
        // Flat layer (collapsed into FlatLayer header).
        push_layer(&mut operations, &mut open_layers);
        push_primitive(&mut operations, &mut open_layers, underline(0.).into());
        push_primitive(&mut operations, &mut open_layers, underline(5.).into());
        pop_layer(&mut operations, &mut open_layers);
        assert!(matches!(operations[1], PaintOperation::FlatLayer(_)));
        // Empty layer (collapsed into empty FlatLayer header).
        push_layer(&mut operations, &mut open_layers);
        pop_layer(&mut operations, &mut open_layers);
        // Nested layer (stays StartLayer).
        push_layer(&mut operations, &mut open_layers);
        push_primitive(&mut operations, &mut open_layers, underline(0.).into());
        push_layer(&mut operations, &mut open_layers);
        push_primitive(&mut operations, &mut open_layers, quad(5.).into());
        pop_layer(&mut operations, &mut open_layers);
        push_primitive(&mut operations, &mut open_layers, underline(5.).into());
        pop_layer(&mut operations, &mut open_layers);
        // Layer with a native view (stays StartLayer).
        push_layer(&mut operations, &mut open_layers);
        push_primitive(&mut operations, &mut open_layers, quad(0.).into());
        push_primitive(&mut operations, &mut open_layers, native_view.into());
        push_primitive(&mut operations, &mut open_layers, quad(0.).into());
        pop_layer(&mut operations, &mut open_layers);

        let expected = batch_labels(&mut direct);

        // Replay twice in a row to verify repeated replays preserve batching.
        for _ in 0..2 {
            let mut replayed = Scene::default();
            replayed.replay_operations(&operations, &mut |_, _| {});
            assert_eq!(batch_labels(&mut replayed), expected);
            assert_eq!(draw_orders(&replayed), draw_orders(&direct));
        }

        // Replaying a flat layer inside an already-open layer falls back cleanly.
        let mut nested = Scene::default();
        nested.push_layer();
        nested.replay_operations(&operations, &mut |_, _| {});
        nested.pop_layer();
        nested.finish();
        assert_eq!(nested.quads.len(), direct.quads.len());
        assert_eq!(nested.underlines.len(), direct.underlines.len());
        assert_eq!(nested.native_views.len(), direct.native_views.len());
    }
}
