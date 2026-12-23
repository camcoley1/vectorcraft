//! Lottie export for every path that writes it (`document.exportLottie`, `document.export
//! {format: lottie}`, File › Export › Export As Lottie…, `vectorcraft-cli convert IN OUT.json`):
//! one artboard as a still Lottie composition of one frame, built as craft-lottie's document model
//! and written by its `Animation::to_json`.
//!
//! - **Artboard:** `artboard`, `artboards: [i]` or `range: "n"` (naming one); without them the
//!   first artboard (the window passes the active one). The composition is the artboard: its
//!   top-left corner is the origin, one point is one pixel, y runs down, and the width and height
//!   are the artboard's rounded up to whole pixels. Art past the artboard is written; players cut
//!   it at the composition's edge.
//! - **Time:** 30 frames per second, from frame 0 to frame 1 (`ip` 0, `op` 1): one frame,
//!   nothing animated. VectorCraft has no timeline.
//! - **Layers:** each top-level layer is a Lottie layer with its name and visibility (hidden
//!   layers and objects are written hidden, `hd`). Plain art is a shape layer of groups (`gr`);
//!   a clip group or clipping layer is a precomposition layer whose masks (`masksProperties`) are
//!   the region its clipping object clips by (a path, a compound path, type's glyph outlines or
//!   where a group's members overlap), its parts added or subtracted so holes stay holes; art with a blend mode
//!   gets a layer of its own with that mode (`bm`); images are image layers with the picture
//!   embedded.
//! - **Paint:** solid fills and strokes, linear and radial gradients (focal point as the highlight;
//!   colours as the canvas shows them, in sRGB), fill rules, stroke width, caps, joins, miter
//!   limits and dashes, opacity of objects, fills and strokes.
//! - **Transforms:** path geometry is in document coordinates already. A symbol instance moved,
//!   turned or mirrored keeps its transform as its group's (`tr`); one scaled, skewed or with
//!   9-slice guides is placed as the canvas places it (strokes keep their weight). Images keep
//!   theirs as their layer's transform.
//! - **Losses:** everything else is counted by kind in the warnings ([`Loss`]): `<what>: <count>`.
//!   `document.exportLottie` also returns them as `losses: [{kind, count, note}]`.
//! - **Limits:** an image is embedded when it has at most [`MAX_IMAGE_PIXELS`] pixels and its
//!   file at most [`MAX_IMAGE_BYTES`] bytes, and all images together stay within
//!   [`MAX_IMAGES_BYTES`]; groups nest at most [`MAX_GROUP_DEPTH`] deep (deeper ones are written
//!   flat) and symbols [`MAX_SYMBOL_DEPTH`]; the file stays within what craft-lottie reads back
//!   ([`craft_lottie::Limits`]), past which objects are left out.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use craft_geom::{Affine, BezPath, FillRule, PathData, Rect};
use craft_lottie::model::{
    Asset, Dash as LottieDash, Fill, GradientColors, GradientFill, GradientStroke, Group, Mask, PrecompLayer, Stroke, Transform,
};
use craft_lottie::{Animated, Animation, Bezier, Layer, LayerContent, Shape, ShapeKind};
use kurbo::Shape as _;
use serde_json::{Value, json};
use vectorcraft_color::{BlendMode, Color, GradientKind, GradientPaint, Paint};
use vectorcraft_doc::{AppearanceItem, Document, FillLayer, ImageObject, Knockout, LineCap, LineJoin, Node, NodeKind, StrokeAlign, StrokeLayer};

use super::super::{CommandSpec, Result, Session, bad, cmd, has_doc};
use super::{ArtboardPick, Encoded, FormatOption, Note};

const C: &str = "document.export";

/// The frame rate the file states. One frame is written.
pub const FRAME_RATE: f64 = 30.0;
/// Most pixels an embedded image may have (4096 × 4096).
pub const MAX_IMAGE_PIXELS: u64 = 4096 * 4096;
/// Most bytes an embedded image's file may have.
pub const MAX_IMAGE_BYTES: usize = 16 << 20;
/// Most bytes the embedded images may have together.
pub const MAX_IMAGES_BYTES: usize = 64 << 20;
/// Deepest nesting of groups written as groups; deeper ones are written flat, so the file stays
/// within the nesting craft-lottie reads.
pub const MAX_GROUP_DEPTH: usize = 48;
/// Deepest nesting of symbol instances followed.
pub const MAX_SYMBOL_DEPTH: usize = 16;
/// Most parts of a clipping path that are sorted into added and subtracted masks; past it every
/// part is added.
const MAX_MASK_PARTS: usize = 1000;

pub fn specs() -> Vec<CommandSpec> {
    vec![cmd!(
        "document.exportLottie",
        "Export Lottie",
        [],
        None,
        "{path?, artboard?: 0 (0-based), artboards?: [i] (naming one artboard), range?: \"n\" (1-based, naming one artboard), selectedOnly?: false} → {path, bytes, format: lottie, warnings, losses: [{kind, count, note}]}; no path → {dataBase64, …}. One artboard as a still Lottie (Bodymovin JSON) composition: its size rounded up to whole pixels, origin at its top-left corner, y down, 30 frames per second, frame 0 to 1. Written: layers (names, visibility), groups, paths with their holes, solid and linear or radial gradient fills and strokes (width, caps, joins, miter limits, dashes), opacity, blend modes, symbol instances, clipping masks as layer masks, and images up to 4096 × 4096 pixels and 16 MB each (64 MB in all). What Lottie can't hold (type not converted to outlines, gradient meshes, patterns, effects, opacity masks, larger images…) is left out or approximated and counted by kind in warnings and losses. Same as document.export {format: lottie}",
        has_doc,
        export_lottie
    )]
}

/// The Lottie options `document.formats` lists.
pub(super) const OPTIONS: &[FormatOption] = &[super::ARTBOARD, super::ARTBOARDS, super::RANGE];

/// What the file leaves out or writes differently, by kind. The warning of each is its
/// [`Loss::note`] and the count, `<note>: <count>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Loss {
    Text,
    Mesh,
    Pattern,
    Effect,
    OpacityMask,
    Knockout,
    GroupPaint,
    GroupOpacity,
    ImageTooLarge,
    ImageUnavailable,
    GradientKind,
    GradientSpread,
    EllipticalGradient,
    StrokeAlign,
    Arrowhead,
    VariableStroke,
    StrokeGradient,
    AlignedDashes,
    ConvertedColor,
    ClipNotPath,
    TemplateLayer,
    DeepNesting,
    DeepSymbols,
    OverLimit,
}

impl Loss {
    pub const ALL: [Loss; 24] = [
        Loss::Text,
        Loss::Mesh,
        Loss::Pattern,
        Loss::Effect,
        Loss::OpacityMask,
        Loss::Knockout,
        Loss::GroupPaint,
        Loss::GroupOpacity,
        Loss::ImageTooLarge,
        Loss::ImageUnavailable,
        Loss::GradientKind,
        Loss::GradientSpread,
        Loss::EllipticalGradient,
        Loss::StrokeAlign,
        Loss::Arrowhead,
        Loss::VariableStroke,
        Loss::StrokeGradient,
        Loss::AlignedDashes,
        Loss::ConvertedColor,
        Loss::ClipNotPath,
        Loss::TemplateLayer,
        Loss::DeepNesting,
        Loss::DeepSymbols,
        Loss::OverLimit,
    ];

    /// The kind's id in `losses`.
    pub fn id(self) -> &'static str {
        match self {
            Loss::Text => "text",
            Loss::Mesh => "mesh",
            Loss::Pattern => "pattern",
            Loss::Effect => "effect",
            Loss::OpacityMask => "opacityMask",
            Loss::Knockout => "knockout",
            Loss::GroupPaint => "groupPaint",
            Loss::GroupOpacity => "groupOpacity",
            Loss::ImageTooLarge => "imageTooLarge",
            Loss::ImageUnavailable => "imageUnavailable",
            Loss::GradientKind => "gradientKind",
            Loss::GradientSpread => "gradientSpread",
            Loss::EllipticalGradient => "ellipticalGradient",
            Loss::StrokeAlign => "strokeAlign",
            Loss::Arrowhead => "arrowhead",
            Loss::VariableStroke => "variableStroke",
            Loss::StrokeGradient => "strokeGradient",
            Loss::AlignedDashes => "alignedDashes",
            Loss::ConvertedColor => "convertedColor",
            Loss::ClipNotPath => "clipNotPath",
            Loss::TemplateLayer => "templateLayer",
            Loss::DeepNesting => "deepNesting",
            Loss::DeepSymbols => "deepSymbols",
            Loss::OverLimit => "overLimit",
        }
    }

    /// What the file does with art of this kind, in English.
    pub fn note(self) -> &'static str {
        match self {
            Loss::Text => "Type not converted to outlines left out (Type › Create Outlines keeps it)",
            Loss::Mesh => "Gradient meshes left out",
            Loss::Pattern => "Pattern fills and strokes left out",
            Loss::Effect => "Effects left out (shadows, blurs, glows and the other effects Lottie can't draw)",
            Loss::OpacityMask => "Opacity masks left out",
            Loss::Knockout => "Knockout groups written without knocking out",
            Loss::GroupPaint => "Fills and strokes of groups and layers left out",
            Loss::GroupOpacity => {
                "Translucent groups, layers and objects with more than one fill or stroke written with their opacity on each fill and stroke, so overlapping parts show through each other"
            }
            Loss::ImageTooLarge => "Images left out for their size (more than 4096 × 4096 pixels or 16 MB, or past 64 MB of images in all)",
            Loss::ImageUnavailable => "Images whose pixels aren't available (linked files not found) left out",
            Loss::GradientKind => {
                "Conic, diamond, freeform and contour gradients approximated (conic as linear, diamond as radial, the others as one colour)"
            }
            Loss::GradientSpread => "Repeating and reflecting gradients written to pad past their ends",
            Loss::EllipticalGradient => "Elliptical radial gradients written circular",
            Loss::StrokeAlign => "Strokes aligned inside or outside written centred on the path",
            Loss::Arrowhead => "Arrowheads left out",
            Loss::VariableStroke => "Variable-width, brush and pressure strokes written at their weight",
            Loss::StrokeGradient => "Gradients along or across strokes written within the stroke",
            Loss::AlignedDashes => "Dashes aligned to corners and path ends written as plain dashes",
            Loss::ConvertedColor => "CMYK and Lab colours written as the RGB colours they show as",
            Loss::ClipNotPath => "Clipping masks whose clipping region could not be found left unclipped",
            Loss::TemplateLayer => "Template layers left out",
            Loss::DeepNesting => "Groups nested more than 48 deep written flat (their clipping, opacity and blend modes left out)",
            Loss::DeepSymbols => "Symbol instances nested more than 16 deep left out",
            Loss::OverLimit => "Objects past the size Lottie players read (2,000,000 shapes, 100,000 layers) left out",
        }
    }

    /// The warning for `count` of this kind.
    pub fn warning(self, count: usize) -> String {
        format!("{}: {count}", self.note())
    }
}

/// The losses named in `warnings` (an export's), as `[{kind, count, note}]`.
pub fn losses_of(warnings: &[String]) -> Value {
    let found = warnings.iter().filter_map(|w| {
        let (note, count) = w.rsplit_once(": ")?;
        let kind = Loss::ALL.into_iter().find(|k| k.note() == note)?;
        Some(json!({"kind": kind.id(), "count": count.parse::<u64>().ok()?, "note": note}))
    });
    Value::Array(found.collect())
}

fn export_lottie(s: &mut Session, p: &Value) -> Result<Value> {
    let mut q = if p.is_object() { p.clone() } else { json!({}) };
    q["format"] = json!("lottie");
    let mut r = super::export::export(s, &q)?;
    let warnings: Vec<String> = r["warnings"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
    r["losses"] = losses_of(&warnings);
    Ok(r)
}

/// Encode the chosen artboard of `doc` (default the first) as a Lottie file.
pub(super) fn encode(doc: &Document, p: &Value) -> Result<Encoded> {
    let pick: ArtboardPick =
        if p.is_object() { serde_json::from_value(p.clone()).map_err(|e| bad(C, format!("Lottie options: {e}")))? } else { ArtboardPick::default() };
    let board = pick.one(doc.artboards.len()).map_err(|e| bad(C, e))?;
    let artboard = doc.artboards.get(board).ok_or_else(|| bad(C, format!("no artboard {}", board + 1)))?;
    let (animation, losses, rounded) = build(doc, artboard.rect.abs(), &artboard.name);
    let bytes = animation.to_vec();
    let max = craft_lottie::Limits::default().max_bytes;
    if bytes.len() > max {
        return Err(bad(
            C,
            format!("the Lottie file would be {} MB, more than the {} MB players read: export less art", bytes.len() >> 20, max >> 20),
        ));
    }
    let mut notes: Vec<Note> = losses.iter().map(|(k, n)| Note::loss(k.warning(*n))).collect();
    if let Some((w, h)) = rounded {
        notes.push(Note::setting(format!("The composition is {w} × {h} pixels: the artboard's size rounded up to whole pixels")));
    }
    Ok(Encoded::one_with_notes(bytes, notes))
}

/// The composition of `region` of `doc` (its live effects and placed symbols baked as the other
/// vector exports bake them), what it lost by kind, and the size when it was rounded up.
pub fn build(doc: &Document, region: Rect, name: &str) -> (Animation, BTreeMap<Loss, usize>, Option<(u64, u64)>) {
    let written = vectorcraft_render::effects::WrittenLayers { hidden: true, non_printing: true, hidden_objects: true };
    let baked = vectorcraft_render::effects::bake_document_placing_symbols(doc, false, written);
    let doc = baked.as_ref().unwrap_or(doc);
    let size = [region.width().ceil().max(1.0), region.height().ceil().max(1.0)];
    let rounded = (size[0] != region.width() || size[1] != region.height()).then_some((size[0] as u64, size[1] as u64));
    let mut b = Builder::new(doc, size);
    let root = Affine::translate(-region.origin().to_vec2());
    let mut layers = Vec::new();
    for layer in &doc.layers {
        layers.extend(b.top_layer(layer, root));
    }
    layers.reverse();
    number(&mut layers);
    let animation = Animation {
        version: Some("5.7.0".into()),
        name: Some(name.to_string()),
        frame_rate: Some(FRAME_RATE),
        in_point: Some(0.0),
        out_point: Some(1.0),
        width: Some(size[0]),
        height: Some(size[1]),
        three_d: Some(0),
        assets: Some(std::mem::take(&mut b.assets)),
        layers: Some(layers),
        meta: Some(serde_json::Map::from_iter([("g".to_string(), json!("VectorCraft"))])),
        ..Default::default()
    };
    (animation, b.losses, rounded)
}

/// Counts in `n`, up to 2, how many times `shapes` paint: each visible fill and stroke once,
/// whatever paths it fills. Lottie applies a group's opacity to each fill and stroke in it, where
/// the canvas applies an object's or a group's opacity to its art as a whole whenever the art
/// paints more than once.
fn count_paints<'s>(shapes: impl IntoIterator<Item = &'s Shape>, n: &mut usize) {
    for s in shapes {
        if *n > 1 {
            return;
        }
        if s.hidden == Some(true) {
            continue;
        }
        match &s.kind {
            ShapeKind::Fill(_) | ShapeKind::Stroke(_) | ShapeKind::GradientFill(_) | ShapeKind::GradientStroke(_) => *n += 1,
            ShapeKind::Group(g) => count_paints(g.items.iter().flatten(), n),
            _ => {}
        }
    }
}

/// Gives the layers of one composition their `ind`, 1 for the topmost.
fn number(layers: &mut [Layer]) {
    for (i, l) in layers.iter_mut().enumerate() {
        l.index = Some(i as i64 + 1);
    }
}

/// Art as it is written: a shape item for a shape layer, or a layer of its own.
enum Out {
    /// A shape item, in the coordinates of the transform it was made under.
    Shape(Box<Shape>),
    /// A whole layer, in the coordinates of the composition.
    Layer(Box<Layer>),
}

struct Builder<'a> {
    doc: &'a Document,
    size: [f64; 2],
    assets: Vec<Asset>,
    /// The asset id of each image key written.
    images: HashMap<String, String>,
    image_bytes: usize,
    losses: BTreeMap<Loss, usize>,
    shapes: usize,
    layers: usize,
    limits: craft_lottie::Limits,
    symbol_depth: usize,
}

fn fixed(v: Value) -> Option<Animated> {
    Some(Animated::fixed(v))
}

fn num(v: f64) -> Value {
    json!(craft_lottie::round6(v))
}

/// The Lottie transform of `m` with `opacity` (0..1): position, scale, rotation and, for a
/// skewed `m`, a skew along x, with the anchor at the origin.
pub fn transform(m: Affine, opacity: f64) -> Transform {
    let [a, b, c, d, e, f] = m.as_coeffs();
    let sx = a.hypot(b);
    let r = b.atan2(a);
    let (cos, sin) = (r.cos(), r.sin());
    // `m` without its rotation is [[sx, k·sy], [0, sy]]: scale, then shear along x.
    let u = cos * c + sin * d;
    let v = -sin * c + cos * d;
    let (sy, k) = if v.abs() > 1e-12 { (v, u / v) } else { (v, 0.0) };
    let mut t = Transform {
        anchor: fixed(json!([0, 0])),
        position: fixed(json!([num(e), num(f)])),
        scale: fixed(json!([num(sx * 100.0), num(sy * 100.0)])),
        rotation: fixed(num(r.to_degrees())),
        opacity: fixed(num(opacity.clamp(0.0, 1.0) * 100.0)),
        ..Default::default()
    };
    if k.abs() > 1e-9 {
        t.skew = fixed(num(-k.atan().to_degrees()));
        t.skew_axis = fixed(json!(0));
    }
    t
}

/// The Lottie blend mode of `b` (`bm`), as the Lottie specification numbers them; `None` for
/// normal, which is left out.
fn blend_mode(b: BlendMode) -> Option<i64> {
    Some(match b {
        BlendMode::Normal => return None,
        BlendMode::Multiply => 1,
        BlendMode::Screen => 2,
        BlendMode::Overlay => 3,
        BlendMode::Darken => 4,
        BlendMode::Lighten => 5,
        BlendMode::ColorDodge => 6,
        BlendMode::ColorBurn => 7,
        BlendMode::HardLight => 8,
        BlendMode::SoftLight => 9,
        BlendMode::Difference => 10,
        BlendMode::Exclusion => 11,
        BlendMode::Hue => 12,
        BlendMode::Saturation => 13,
        BlendMode::Color => 14,
        BlendMode::Luminosity => 15,
    })
}

/// `path` as Lottie bezier paths, one per subpath with anchors, mapped by `m`.
pub fn beziers(path: &PathData, m: Affine) -> Vec<Bezier> {
    path.subpaths
        .iter()
        .filter(|sp| !sp.anchors.is_empty())
        .map(|sp| {
            let mut b = Bezier { closed: sp.closed, ..Default::default() };
            for a in sp.anchors.iter() {
                let p = m * a.p;
                let (i, o) = (m * a.h_in - p, m * a.h_out - p);
                b.vertices.push([p.x, p.y]);
                b.in_tangents.push([i.x, i.y]);
                b.out_tangents.push([o.x, o.y]);
            }
            b
        })
        .collect()
}

fn bez_path(b: &Bezier) -> BezPath {
    let mut out = BezPath::new();
    let n = b.vertices.len();
    let pt = |v: [f64; 2]| kurbo::Point::new(v[0], v[1]);
    let Some(first) = b.vertices.first() else { return out };
    out.move_to(pt(*first));
    let segments = if b.closed { n } else { n.saturating_sub(1) };
    for i in 0..segments {
        let j = (i + 1) % n;
        let (p0, p1) = (pt(b.vertices[i]), pt(b.vertices[j]));
        let (o, inn) = (b.out_tangents[i], b.in_tangents[j]);
        out.curve_to(p0 + kurbo::Vec2::new(o[0], o[1]), p1 + kurbo::Vec2::new(inn[0], inn[1]), p1);
    }
    if b.closed {
        out.close_path();
    }
    out
}

/// Which parts of a clipping path are added and which subtracted, in order, so that applying them
/// one after another gives the area the path fills under `rule`: each part, outermost first, is
/// added where its inside is filled and its outside is not, and subtracted the other way round.
pub fn mask_modes(parts: &[Bezier], rule: FillRule) -> Vec<(usize, bool)> {
    if parts.len() > MAX_MASK_PARTS {
        return (0..parts.len()).map(|i| (i, true)).collect();
    }
    let paths: Vec<BezPath> = parts.iter().map(bez_path).collect();
    let dirs: Vec<i32> = paths.iter().map(|p| if p.area() < 0.0 { -1 } else { 1 }).collect();
    let mut found: Vec<(usize, usize, bool, bool)> = Vec::with_capacity(parts.len());
    for (i, part) in parts.iter().enumerate() {
        let Some(v) = part.vertices.first() else { continue };
        let at = kurbo::Point::new(v[0], v[1]);
        let inside: Vec<usize> = (0..paths.len()).filter(|j| *j != i && paths[*j].winding(at) != 0).collect();
        let around: i32 = inside.iter().map(|j| dirs[*j]).sum();
        let (filled_in, filled_out) = match rule {
            FillRule::NonZero => (around + dirs[i] != 0, around != 0),
            FillRule::EvenOdd => (inside.len().is_multiple_of(2), !inside.len().is_multiple_of(2)),
        };
        found.push((inside.len(), i, filled_in, filled_out));
    }
    found.sort_by_key(|(depth, i, ..)| (*depth, *i));
    found.into_iter().filter(|(_, _, fin, fout)| fin != fout).map(|(_, i, fin, _)| (i, fin)).collect()
}

fn rigid(m: Affine) -> bool {
    let [a, b, c, d, ..] = m.as_coeffs();
    ((a * a + b * b) - 1.0).abs() < 1e-9 && ((c * c + d * d) - 1.0).abs() < 1e-9 && (a * c + b * d).abs() < 1e-9
}

/// The bytes of an image as a Lottie player shows them: PNG and JPEG as they are, other
/// pictures as PNG.
fn web_image(mime: &str, bytes: &[u8]) -> Option<(&'static str, Vec<u8>)> {
    match craft_lottie::image_mime(bytes) {
        Some(m @ ("image/png" | "image/jpeg")) => return Some((m, bytes.to_vec())),
        _ if mime == "image/svg+xml" => return None,
        _ => {}
    }
    let img = craft_image_codecs::decode(bytes).ok()?;
    let raw = craft_image_codecs::Image::from_raw(
        img.width(),
        img.height(),
        craft_image_codecs::ChannelLayout::Rgba,
        craft_image_codecs::SampleType::U8,
        img.to_rgba8(),
    )
    .ok()?;
    let png = craft_image_codecs::encode(&raw, craft_image_codecs::Format::Png, &craft_image_codecs::EncodeOptions::default()).ok()?;
    Some(("image/png", png))
}

impl<'a> Builder<'a> {
    fn new(doc: &'a Document, size: [f64; 2]) -> Self {
        Self {
            doc,
            size,
            assets: Vec::new(),
            images: HashMap::new(),
            image_bytes: 0,
            losses: BTreeMap::new(),
            shapes: 0,
            layers: 0,
            limits: craft_lottie::Limits::default(),
            symbol_depth: 0,
        }
    }

    fn lose(&mut self, kind: Loss) {
        *self.losses.entry(kind).or_insert(0) += 1;
    }

    /// Whether the file holds as much as craft-lottie reads (with room for the object being made).
    fn full(&self) -> bool {
        const ROOM: usize = 64;
        self.shapes + ROOM >= self.limits.max_shapes
            || self.layers + ROOM >= self.limits.max_layers
            || self.assets.len() + ROOM >= self.limits.max_assets
    }

    fn shape(&mut self, kind: ShapeKind) -> Shape {
        self.shapes += 1;
        Shape { kind, ..Default::default() }
    }

    fn layer(&mut self, name: Option<String>, hidden: bool, ks: Transform, content: LayerContent) -> Layer {
        self.layers += 1;
        Layer {
            name,
            hidden: hidden.then_some(true),
            three_d: Some(0),
            in_point: Some(0.0),
            out_point: Some(1.0),
            start_time: Some(0.0),
            stretch: Some(1.0),
            auto_orient: Some(0),
            blend_mode: Some(0),
            transform: Some(ks),
            content,
            ..Default::default()
        }
    }

    /// A top-level layer of the document as one Lottie layer, or none when it is left out.
    fn top_layer(&mut self, n: &Node, root: Affine) -> Option<Layer> {
        let out = self.node(n, root, 0);
        let mut layers = Vec::new();
        for o in out {
            match o {
                Out::Layer(l) => layers.push(*l),
                Out::Shape(s) => {
                    let l = self.layer(n.name.clone(), !n.visible, transform(root, 1.0), LayerContent::Shape(vec![*s]));
                    layers.push(l);
                }
            }
        }
        // A layer is one node: it gives one output at most.
        layers.pop()
    }

    /// Losses of `n` itself that every kind of object can have.
    fn object_losses(&mut self, n: &Node) {
        if n.extras().mask.as_ref().is_some_and(|m| !m.disabled) {
            self.lose(Loss::OpacityMask);
        }
        if n.knockout == Knockout::On {
            self.lose(Loss::Knockout);
        }
        if n.appearance.effects.iter().any(|e| e.visible) {
            self.lose(Loss::Effect);
        }
    }

    fn node(&mut self, n: &Node, ctx: Affine, depth: usize) -> Vec<Out> {
        if self.full() {
            self.lose(Loss::OverLimit);
            return vec![];
        }
        match &n.kind {
            NodeKind::RulerGuide { .. } | NodeKind::Path { guide: true, .. } => vec![],
            NodeKind::Layer { template: true, .. } => {
                self.lose(Loss::TemplateLayer);
                vec![]
            }
            NodeKind::Layer { children, .. } | NodeKind::Group { children, .. } => self.container(n, children, ctx, depth),
            NodeKind::Path { path, rule, .. } => self.path_object(n, &[path], *rule, ctx),
            NodeKind::Compound { children, rule } => {
                let paths: Vec<&PathData> = children.iter().filter_map(|c| c.path_data()).collect();
                self.path_object(n, &paths, *rule, ctx)
            }
            // Type marked as a clipping path is not painted: what it clips by is written as masks.
            NodeKind::Text(_) if n.is_clipping_path() => vec![],
            NodeKind::Text(_) => {
                self.lose(Loss::Text);
                vec![]
            }
            NodeKind::Mesh(_) => {
                self.lose(Loss::Mesh);
                vec![]
            }
            NodeKind::Image(im) if !n.is_distorted_image() => self.image(n, im, ctx),
            NodeKind::SymbolInstance { symbol, xf } => self.instance(n, symbol, *xf, ctx, depth),
            // Live blends, envelopes, repeats, placed documents, intertwined objects and
            // distorted images: their evaluated art, as the other exporters write them.
            _ => {
                let g = vectorcraft_render::effects::expand_live_deep(Some(self.doc), n);
                match &g.kind {
                    NodeKind::Group { children, .. } => self.container(&g, children, ctx, depth),
                    _ => vec![],
                }
            }
        }
    }

    fn container(&mut self, n: &Node, children: &[Arc<Node>], ctx: Affine, depth: usize) -> Vec<Out> {
        self.object_losses(n);
        if n.appearance.items.iter().any(|i| i.visible() && !i.paint().is_none()) {
            self.lose(Loss::GroupPaint);
        }
        if depth >= MAX_GROUP_DEPTH {
            return self.flat(children, ctx, depth);
        }
        if n.clips() {
            return self.clipped(n, children, ctx, depth);
        }
        let mut outs = Vec::new();
        for c in children {
            outs.extend(self.node(c, ctx, depth + 1));
        }
        vec![self.wrap(n, outs, ctx, Affine::IDENTITY, None)]
    }

    /// The art in `children` and everything in them, written side by side (past
    /// [`MAX_GROUP_DEPTH`]).
    fn flat(&mut self, children: &[Arc<Node>], ctx: Affine, depth: usize) -> Vec<Out> {
        self.lose(Loss::DeepNesting);
        let mut outs = Vec::new();
        let mut stack: Vec<Arc<Node>> = children.iter().rev().cloned().collect();
        while let Some(c) = stack.pop() {
            match &c.kind {
                NodeKind::Layer { children, template: false, .. } | NodeKind::Group { children, .. } => {
                    self.object_losses(&c);
                    stack.extend(children.iter().rev().cloned());
                }
                _ => outs.extend(self.node(&c, ctx, depth)),
            }
        }
        outs
    }

    /// `outs`, the art of `n` made under `inner`, as one output with `n`'s name, visibility,
    /// opacity and blend mode: a group moved by `xf` when it is all shapes, else a
    /// precomposition layer (with `masks`).
    fn wrap(&mut self, n: &Node, outs: Vec<Out>, inner: Affine, xf: Affine, masks: Option<Vec<Mask>>) -> Out {
        if n.opacity < 1.0 && self.outs_paint_more_than_once(&outs) {
            self.lose(Loss::GroupOpacity);
        }
        let layered = masks.is_some() || n.blend != BlendMode::Normal || outs.iter().any(|o| matches!(o, Out::Layer(_)));
        if !layered {
            let mut items: Vec<Shape> = outs.into_iter().filter_map(|o| if let Out::Shape(s) = o { Some(*s) } else { None }).collect();
            items.reverse();
            return Out::Shape(Box::new(self.group(n, items, xf, f64::from(n.opacity))));
        }
        let mut layers = self.batch(outs, inner);
        number(&mut layers);
        let id = format!("comp_{}", self.assets.len());
        self.assets.push(Asset { id: Some(id.clone()), name: n.name.clone(), layers: Some(layers), ..Default::default() });
        let content =
            LayerContent::Precomp(PrecompLayer { ref_id: Some(id), width: Some(self.size[0]), height: Some(self.size[1]), time_remap: None });
        let mut l = self.layer(n.name.clone(), !n.visible, transform(Affine::IDENTITY, f64::from(n.opacity)), content);
        l.blend_mode = blend_mode(n.blend).or(Some(0));
        if let Some(masks) = masks {
            l.has_mask = Some(true);
            l.masks = Some(masks);
        }
        Out::Layer(Box::new(l))
    }

    /// Whether `outs` paint more than once ([`count_paints`]); a layer counts for what it shows:
    /// a precomposition for its layers, an image or a solid once.
    fn outs_paint_more_than_once(&self, outs: &[Out]) -> bool {
        let mut n = 0;
        let mut stack: Vec<&Layer> = Vec::new();
        for o in outs {
            match o {
                Out::Shape(s) => count_paints([&**s], &mut n),
                Out::Layer(l) => stack.push(l),
            }
        }
        while let Some(l) = stack.pop() {
            if n > 1 {
                break;
            }
            if l.hidden == Some(true) {
                continue;
            }
            match &l.content {
                LayerContent::Shape(items) => count_paints(items, &mut n),
                LayerContent::Precomp(p) => {
                    let asset = p.ref_id.as_ref().and_then(|id| self.assets.iter().find(|a| a.id.as_ref() == Some(id)));
                    stack.extend(asset.and_then(|a| a.layers.as_ref()).into_iter().flatten());
                }
                LayerContent::Null => {}
                _ => n += 1,
            }
        }
        n > 1
    }

    /// Outputs in paint order as the layers of a composition, the topmost first: each run of
    /// shapes is a shape layer placed by `ctx`.
    fn batch(&mut self, outs: Vec<Out>, ctx: Affine) -> Vec<Layer> {
        let mut layers = Vec::new();
        let mut run: Vec<Shape> = Vec::new();
        for o in outs {
            match o {
                Out::Shape(s) => run.push(*s),
                Out::Layer(l) => {
                    self.flush(&mut run, &mut layers, ctx);
                    layers.push(*l);
                }
            }
        }
        self.flush(&mut run, &mut layers, ctx);
        layers.reverse();
        layers
    }

    fn flush(&mut self, run: &mut Vec<Shape>, layers: &mut Vec<Layer>, ctx: Affine) {
        if run.is_empty() {
            return;
        }
        let mut items = std::mem::take(run);
        items.reverse();
        let l = self.layer(None, false, transform(ctx, 1.0), LayerContent::Shape(items));
        layers.push(l);
    }

    /// A group of `items` (the topmost first) with `n`'s name and visibility, moved by `xf`.
    fn group(&mut self, n: &Node, mut items: Vec<Shape>, xf: Affine, opacity: f64) -> Shape {
        let tr = self.shape(ShapeKind::Transform(Box::new(transform(xf, opacity))));
        items.push(tr);
        let count = items.len() as f64;
        let mut g = self.shape(ShapeKind::Group(Group { count: Some(count), items: Some(items) }));
        g.name = n.name.clone();
        g.hidden = (!n.visible).then_some(true);
        g
    }

    /// A clip group or clipping layer: its other members in a precomposition layer whose masks are
    /// its clipping path.
    fn clipped(&mut self, n: &Node, children: &[Arc<Node>], ctx: Affine, depth: usize) -> Vec<Out> {
        let Some((clip, rest)) = children.split_first() else { return vec![] };
        // The region the canvas clips by: the path, the compound path, the type's glyph outlines,
        // or where a group's members overlap.
        let parts = vectorcraft_render::effects::clip_outline_for_output(clip).map(|(bp, rule)| (beziers(&PathData::from_bezpath(&bp), ctx), rule));
        let mut outs = Vec::new();
        let Some((parts, rule)) = parts else {
            // No region to clip by: the rest is drawn unclipped, and the clipping object, which the
            // canvas doesn't paint, is left out.
            self.lose(Loss::ClipNotPath);
            for c in rest {
                outs.extend(self.node(c, ctx, depth + 1));
            }
            return vec![self.wrap(n, outs, ctx, Affine::IDENTITY, None)];
        };
        let masks: Vec<Mask> = mask_modes(&parts, rule)
            .into_iter()
            .filter_map(|(i, add)| {
                Some(Mask {
                    name: clip.name.clone(),
                    mode: Some(if add { "a" } else { "s" }.into()),
                    inverted: Some(false),
                    path: fixed(parts.get(i)?.to_json()),
                    opacity: fixed(json!(100)),
                    // No expansion. Players that read it unconditionally (lottie-web's SVG renderer
                    // draws nothing without it) get it.
                    expansion: fixed(json!(0)),
                    ..Default::default()
                })
            })
            .collect();
        // An empty clipping path shows nothing.
        if masks.is_empty() {
            return vec![];
        }
        for c in rest {
            outs.extend(self.node(c, ctx, depth + 1));
        }
        vec![self.wrap(n, outs, ctx, Affine::IDENTITY, Some(masks))]
    }

    fn instance(&mut self, n: &Node, symbol: &str, xf: Affine, ctx: Affine, depth: usize) -> Vec<Out> {
        if self.symbol_depth >= MAX_SYMBOL_DEPTH {
            self.lose(Loss::DeepSymbols);
            return vec![];
        }
        let doc = self.doc;
        let Some(sym) = doc.symbols.iter().find(|s| s.name == symbol) else { return vec![] };
        self.object_losses(n);
        let art = vectorcraft_doc::symbol_overrides::instance_art(&sym.art, n);
        self.symbol_depth += 1;
        let out = if rigid(xf) && doc.symbol_boxes().quick().slice_map(symbol, xf).is_none() {
            // Moved, turned or mirrored: the art in the symbol's coordinates, in a group with the
            // instance's transform.
            let inner = ctx * xf;
            let outs = self.node(&art, inner, depth + 1);
            vec![self.wrap(n, outs, inner, xf, None)]
        } else {
            match doc.place_symbol_art(symbol, &art, xf) {
                Some(placed) => {
                    let outs = self.node(&placed, ctx, depth + 1);
                    vec![self.wrap(n, outs, ctx, Affine::IDENTITY, None)]
                }
                None => {
                    self.lose(Loss::OverLimit);
                    vec![]
                }
            }
        };
        self.symbol_depth -= 1;
        out
    }

    /// A path or compound path: a group of its subpaths and its fills and strokes.
    fn path_object(&mut self, n: &Node, paths: &[&PathData], rule: FillRule, ctx: Affine) -> Vec<Out> {
        self.object_losses(n);
        let bez: Vec<Bezier> = paths.iter().flat_map(|p| beziers(p, Affine::IDENTITY)).collect();
        let bounds = bez.iter().map(|b| bez_path(b).bounding_box()).reduce(|a, b| a.union(b)).unwrap_or(Rect::ZERO);
        let mut items = Vec::new();
        for b in &bez {
            items.push(self.shape(ShapeKind::Path(craft_lottie::model::Path { path: fixed(b.to_json()), ..Default::default() })));
        }
        // Lottie paints its styles over each other from the last to the first.
        for item in n.appearance.items.iter().rev() {
            if let Some(style) = self.style(item, rule, bounds) {
                items.push(style);
            }
        }
        let mut paints = 0;
        count_paints(&items, &mut paints);
        if n.opacity < 1.0 && paints > 1 {
            self.lose(Loss::GroupOpacity);
        }
        let g = self.group(n, items, Affine::IDENTITY, f64::from(n.opacity));
        match blend_mode(n.blend) {
            None => vec![Out::Shape(Box::new(g))],
            Some(bm) => {
                let mut l = self.layer(None, false, transform(ctx, 1.0), LayerContent::Shape(vec![g]));
                l.blend_mode = Some(bm);
                vec![Out::Layer(Box::new(l))]
            }
        }
    }

    fn style(&mut self, item: &AppearanceItem, rule: FillRule, bounds: Rect) -> Option<Shape> {
        if !item.visible() || item.paint().is_none() {
            return None;
        }
        if item.effects().iter().any(|e| e.visible) {
            self.lose(Loss::Effect);
        }
        let mut s = match item {
            AppearanceItem::Fill(fl) => self.fill(fl, rule, bounds)?,
            AppearanceItem::Stroke(st) => self.stroke(st, bounds)?,
        };
        s.blend_mode = blend_mode(item.blend());
        Some(s)
    }

    fn rgb(&mut self, c: &Color) -> [f64; 3] {
        if matches!(c, Color::Cmyk { .. } | Color::Lab { .. }) {
            self.lose(Loss::ConvertedColor);
        }
        c.to_rgb().map(f64::from)
    }

    fn color_value(&mut self, c: &Color) -> Value {
        let [r, g, b] = self.rgb(c);
        json!([num(r), num(g), num(b), 1])
    }

    fn fill(&mut self, fl: &FillLayer, rule: FillRule, bounds: Rect) -> Option<Shape> {
        let opacity = fixed(num(f64::from(fl.opacity) * 100.0));
        let r = Some(if rule == FillRule::EvenOdd { 2 } else { 1 });
        let kind = match self.paint(&fl.paint, bounds)? {
            Painted::Solid(c) => ShapeKind::Fill(Fill { color: fixed(c), opacity, rule: r }),
            Painted::Gradient(g) => ShapeKind::GradientFill(GradientFill {
                colors: Some(g.colors),
                start: g.start,
                end: g.end,
                gradient_type: Some(g.kind),
                highlight_length: g.highlight_length,
                highlight_angle: g.highlight_angle,
                opacity,
                rule: r,
            }),
        };
        Some(self.shape(kind))
    }

    fn stroke(&mut self, st: &StrokeLayer, bounds: Rect) -> Option<Shape> {
        if st.align != StrokeAlign::Center {
            self.lose(Loss::StrokeAlign);
        }
        if st.start_arrow.is_some() || st.end_arrow.is_some() {
            self.lose(Loss::Arrowhead);
        }
        if st.profile.is_some() || st.brush.is_some() || st.pressure.is_some() {
            self.lose(Loss::VariableStroke);
        }
        if st.path_gradient().is_some() {
            self.lose(Loss::StrokeGradient);
        }
        let dashes = self.dashes(st);
        let opacity = fixed(num(f64::from(st.opacity) * 100.0));
        let width = fixed(num(st.width));
        let cap = Some(match st.cap {
            LineCap::Butt => 1,
            LineCap::Round => 2,
            LineCap::Square => 3,
        });
        let join = Some(match st.join {
            LineJoin::Miter => 1,
            LineJoin::Round => 2,
            LineJoin::Bevel => 3,
        });
        let miter_limit = Some(craft_lottie::round6(st.miter_limit));
        let reach = st.width / 2.0;
        let kind = match self.paint(&st.paint, bounds.inflate(reach, reach))? {
            Painted::Solid(c) => {
                ShapeKind::Stroke(Stroke { color: fixed(c), opacity, width, cap, join, miter_limit, miter_limit_animated: None, dashes })
            }
            Painted::Gradient(g) => ShapeKind::GradientStroke(GradientStroke {
                colors: Some(g.colors),
                start: g.start,
                end: g.end,
                gradient_type: Some(g.kind),
                highlight_length: g.highlight_length,
                highlight_angle: g.highlight_angle,
                opacity,
                width,
                cap,
                join,
                miter_limit,
                miter_limit_animated: None,
                dashes,
            }),
        };
        Some(self.shape(kind))
    }

    /// The dash pattern of `st` as Lottie dashes: dash and gap lengths in turn (an odd pattern
    /// twice, as it repeats), then the offset.
    fn dashes(&mut self, st: &StrokeLayer) -> Option<Vec<LottieDash>> {
        let dash = st.dash.as_ref().filter(|d| d.is_dashed())?;
        if dash.align_corners {
            self.lose(Loss::AlignedDashes);
        }
        let mut pattern = dash.pattern.clone();
        if !pattern.len().is_multiple_of(2) {
            pattern.extend_from_within(..);
        }
        let entry = |kind: &str, name: &str, v: f64| LottieDash {
            kind: Some(kind.into()),
            name: Some(name.into()),
            length: fixed(num(v)),
            ..Default::default()
        };
        let mut out: Vec<LottieDash> =
            pattern.iter().enumerate().map(|(i, v)| if i.is_multiple_of(2) { entry("d", "dash", *v) } else { entry("g", "gap", *v) }).collect();
        out.push(entry("o", "offset", dash.offset));
        Some(out)
    }

    fn paint(&mut self, p: &Paint, bounds: Rect) -> Option<Painted> {
        match p {
            Paint::None => None,
            Paint::Solid { color, .. } => Some(Painted::Solid(self.color_value(color))),
            Paint::Pattern { .. } => {
                self.lose(Loss::Pattern);
                None
            }
            Paint::Gradient(g) => Some(self.gradient(g, bounds)),
        }
    }

    fn gradient(&mut self, g: &GradientPaint, bounds: Rect) -> Painted {
        let kind = g.gradient.kind;
        if matches!(kind, GradientKind::Freeform | GradientKind::Contour) {
            self.lose(Loss::GradientKind);
            let (c, _) = g.gradient.sample(0.5);
            return Painted::Solid(self.color_value(&c));
        }
        if matches!(kind, GradientKind::Conic | GradientKind::Diamond) {
            self.lose(Loss::GradientKind);
        }
        if g.gradient.is_spread() {
            self.lose(Loss::GradientSpread);
        }
        let geom = g.resolve(bounds);
        let radial = matches!(kind, GradientKind::Radial | GradientKind::Diamond);
        if radial && (geom.aspect - 1.0).abs() > 1e-9 {
            self.lose(Loss::EllipticalGradient);
        }
        let mut converted = false;
        let mut stops = craft_lottie::Gradient::default();
        for (offset, c, alpha) in g.gradient.expanded_stops() {
            converted |= matches!(c, Color::Cmyk { .. } | Color::Lab { .. });
            let [r, gr, b] = c.to_rgb().map(f64::from);
            stops.colors.push((f64::from(offset), [r, gr, b]));
            stops.opacities.push((f64::from(offset), f64::from(alpha)));
        }
        if converted {
            self.lose(Loss::ConvertedColor);
        }
        let point = |p: kurbo::Point| fixed(json!([num(p.x), num(p.y)]));
        let (mut highlight_length, mut highlight_angle) = (None, None);
        if kind == GradientKind::Radial
            && let Some(f) = geom.focal
        {
            let (v, to) = (geom.end - geom.start, f - geom.start);
            let r = v.hypot();
            if r > 1e-9 && to.hypot() > 1e-9 {
                highlight_length = fixed(num((to.hypot() / r * 100.0).min(99.0)));
                highlight_angle = fixed(num((to.atan2() - v.atan2()).to_degrees()));
            }
        }
        Painted::Gradient(LottieGradient {
            colors: GradientColors { count: Some(stops.colors.len() as i64), stops: fixed(stops.to_flat()), ..Default::default() },
            start: point(geom.start),
            end: point(geom.end),
            kind: if radial { 2 } else { 1 },
            highlight_length,
            highlight_angle,
        })
    }

    fn image(&mut self, n: &Node, im: &ImageObject, ctx: Affine) -> Vec<Out> {
        self.object_losses(n);
        let id = match self.images.get(&im.key) {
            Some(id) => id.clone(),
            None => match self.image_asset(im) {
                Some(id) => id,
                None => return vec![],
            },
        };
        let mut l = self.layer(n.name.clone(), !n.visible, transform(ctx * im.xf, f64::from(n.opacity)), LayerContent::Image(Some(id)));
        l.blend_mode = blend_mode(n.blend).or(Some(0));
        vec![Out::Layer(Box::new(l))]
    }

    /// Embeds `im`'s picture, within the limits; its asset id.
    fn image_asset(&mut self, im: &ImageObject) -> Option<String> {
        let doc = self.doc;
        let Some(blob) = doc.image_blob(im).filter(|b| !b.bytes.is_empty()) else {
            self.lose(Loss::ImageUnavailable);
            return None;
        };
        if u64::from(im.width) * u64::from(im.height) > MAX_IMAGE_PIXELS {
            self.lose(Loss::ImageTooLarge);
            return None;
        }
        let Some((mime, bytes)) = web_image(&blob.mime, &blob.bytes) else {
            self.lose(Loss::ImageUnavailable);
            return None;
        };
        if bytes.len() > MAX_IMAGE_BYTES || self.image_bytes + bytes.len() > MAX_IMAGES_BYTES {
            self.lose(Loss::ImageTooLarge);
            return None;
        }
        self.image_bytes += bytes.len();
        let id = format!("image_{}", self.assets.len());
        self.assets.push(Asset {
            id: Some(id.clone()),
            width: Some(f64::from(im.width)),
            height: Some(f64::from(im.height)),
            dir: Some(String::new()),
            path: Some(craft_lottie::base64::to_data_uri(mime, &bytes)),
            embedded: Some(1),
            ..Default::default()
        });
        self.images.insert(im.key.clone(), id.clone());
        Some(id)
    }
}

/// A gradient as written.
struct LottieGradient {
    colors: GradientColors,
    start: Option<Animated>,
    end: Option<Animated>,
    kind: i64,
    highlight_length: Option<Animated>,
    highlight_angle: Option<Animated>,
}

enum Painted {
    Solid(Value),
    Gradient(LottieGradient),
}
