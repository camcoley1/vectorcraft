//! IDML packages (`.idml`): spreads and their pages as artboards, rectangles, ovals, polygons,
//! lines and paths (compound ones too), groups, the solid fills and strokes they paint with their
//! swatches, and the document's layers, read through `craft-idml` and mapped to editable
//! VectorCraft art; text frames as area type with their stories, threaded frames as threaded
//! type, with the paragraph and character basics ([`text`]).
//!
//! What the import does not read yet (placed graphics, gradients, effects, items of parent
//! pages, tables, …) is counted by kind and listed in the warnings, one line per kind ([`Loss`]), so
//! nothing is left out without a word. Linked files are never opened: a placed graphic is only
//! counted.
//!
//! Coordinates. IDML gives every page and page item an `ItemTransform` from its own (inner)
//! space to its parent's; a page's `GeometricBounds` and an item's `PathGeometry` are in that
//! inner space, and a spread's direct children are in spread coordinates (origin on the spine,
//! y down, points). The spreads are laid out one below the other in the order the document
//! lists them, [`SPREAD_GAP`] apart, with their spines on one vertical line, so the pages of a
//! facing spread keep their places side by side. A spread's own transform, which only places it
//! on the pasteboard or turns the view, is not applied; a turned view is reported.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use craft_idml::model::{self as im, ItemChild, ItemKind, PageItem, Spread, Values};
use craft_idml::{El, Limits};
use kurbo::{Affine, BezPath, Point, Rect};
use vectorcraft_color::swatch::REGISTRATION;
use vectorcraft_color::{Color, Paint, Swatch};
use vectorcraft_doc::appearance::{Appearance, AppearanceItem, FillLayer, LineCap, LineJoin, StrokeAlign, StrokeLayer};
use vectorcraft_doc::geom::{FillRule, PathData};
use vectorcraft_doc::{Artboard, ColorMode, Document, LayerColor, Node, NodeKind};

use super::load::err;
use crate::Result;

mod text;
#[cfg(test)]
pub(crate) use text::MAX_CHARS;

/// The largest package read, in bytes. A page-layout package of art without its images is far
/// smaller; the parts are read within [`LIMITS`] besides.
pub(crate) const MAX_PACKAGE_BYTES: usize = 256 << 20;
/// What the package reader may take: entries, the bytes one part and all parts expand to, and the
/// XML limits of one part (nesting depth, nodes and attributes).
pub(crate) const LIMITS: Limits = Limits { max_entries: 20_000, max_part_bytes: 128 << 20, max_total_bytes: 512 << 20, xml: Limits::DEFAULT.xml };
/// The most page items read, nested ones included, parent pages' and text frames counted too.
pub(crate) const MAX_ITEMS: usize = 200_000;
/// The most path points kept, over all items.
pub(crate) const MAX_POINTS: usize = 2_000_000;
/// The deepest nesting of groups and frame contents mapped.
pub(crate) const MAX_DEPTH: usize = 100;
/// The most layers made.
const MAX_LAYERS: usize = 10_000;
/// The most swatches made.
const MAX_SWATCHES: usize = 10_000;
/// The most pages read, as artboards: the most a new document may have.
const MAX_PAGES: usize = crate::cmd::newdoc::MAX_ARTBOARDS as usize;
/// The longest page side, in points: the longest artboard side a new document may have.
const MAX_PAGE_SIDE: f64 = 16383.0 * 10.0;
/// The gap between spreads laid out one below the other, in points.
pub(crate) const SPREAD_GAP: f64 = 36.0;
/// The page size used when the package has no page: US Letter, VectorCraft's own choice.
const FALLBACK_PAGE: (f64, f64) = (612.0, 792.0);
/// The widest stroke kept, in points.
const MAX_STROKE: f64 = 1000.0;
/// The longest chain of object styles followed through `BasedOn`.
const MAX_STYLE_CHAIN: usize = 32;
/// The most elements looked through for effects on one item, and for tables in the stories.
const MAX_SCAN: usize = 100_000;

/// What the import left out or changed, by kind. Each kind is one warning line with its count.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Loss {
    TextFrames,
    MissingStories,
    UnplacedStories,
    BrokenThreads,
    FrameOptions,
    TextOnPath,
    TextWrap,
    SpecialCharacters,
    Footnotes,
    TrackedChanges,
    Hyperlinks,
    XmlTags,
    TextVariables,
    Markers,
    ParagraphFeatures,
    BindingAlignment,
    CharacterFeatures,
    Tables,
    Graphics,
    AnchoredItems,
    InsideLeftOut,
    ParentItems,
    GradientPaints,
    MixedInkPaints,
    UnknownSwatches,
    UnreadColors,
    GradientSwatches,
    MixedInkSwatches,
    StrokeTypes,
    Arrowheads,
    Corners,
    Effects,
    Overprint,
    Nonprinting,
    Guides,
    SpreadTransforms,
    Damaged,
    PastLimits,
}

impl Loss {
    /// The warning line for `n` of this kind.
    fn line(self, n: usize) -> String {
        match self {
            Loss::TextFrames => format!("IDML text frames inside left-out items were left out with their text ({n})"),
            Loss::MissingStories => format!("IDML text frames whose story the package lacks were opened empty ({n})"),
            Loss::UnplacedStories => format!("IDML stories that no text frame shows were left out ({n})"),
            Loss::BrokenThreads => {
                format!("IDML threaded text frames whose links did not agree were threaded in page order, stories ({n})")
            }
            Loss::FrameOptions => format!(
                "IDML text frame options VectorCraft does not have were left out: uneven insets, which take the smallest, auto-sizing, fixed, flexible or balanced columns, column rules and ignoring text wrap, frames ({n})"
            ),
            Loss::TextOnPath => format!("IDML type on a path was left out ({n})"),
            Loss::TextWrap => format!("IDML text wrap around items was left out ({n})"),
            Loss::SpecialCharacters => {
                format!("IDML special characters such as page numbers, section markers and indent-to-here were left out of the text ({n})")
            }
            Loss::Footnotes => format!("IDML footnotes, endnotes and notes were left out of the text ({n})"),
            Loss::TrackedChanges => format!("IDML tracked changes were opened as accepted: deleted text left out, added text kept ({n})"),
            Loss::Hyperlinks => format!("IDML hyperlinks and cross-references in text were opened as plain text ({n})"),
            Loss::XmlTags => format!("IDML XML structure tags in text were left out; their text was kept ({n})"),
            Loss::TextVariables => format!("IDML text variables were opened as the text they last showed ({n})"),
            Loss::Markers => format!("IDML index markers, bookmarks and hyperlink destinations in text were left out ({n})"),
            Loss::ParagraphFeatures => format!(
                "IDML drop caps, paragraph rules, shading and borders, bullets and numbering, tab stops and nested or GREP styles were left out, paragraph ranges ({n})"
            ),
            Loss::BindingAlignment => {
                format!("IDML alignment toward or away from the spine was opened as left or right alignment, paragraph ranges ({n})")
            }
            Loss::CharacterFeatures => {
                format!("IDML small caps, skew and OpenType positions were left out, character ranges ({n})")
            }
            Loss::Tables => format!("IDML tables were left out with their text ({n})"),
            Loss::Graphics => format!("IDML placed images and graphics were left out ({n}); their frames were kept"),
            Loss::AnchoredItems => format!("IDML page items anchored in text were left out with the text ({n})"),
            Loss::InsideLeftOut => format!("IDML page items inside left-out items were left out ({n})"),
            Loss::ParentItems => format!("IDML items on parent pages were left out ({n})"),
            Loss::GradientPaints => format!("IDML gradient fills and strokes were left out ({n})"),
            Loss::MixedInkPaints => format!("IDML mixed ink fills and strokes were left out ({n})"),
            Loss::UnknownSwatches => format!("IDML fills and strokes naming a swatch the package lacks were left out ({n})"),
            Loss::UnreadColors => format!("IDML colors whose values could not be read were opened as black ({n})"),
            Loss::GradientSwatches => format!("IDML gradient swatches were not added to the swatches ({n})"),
            Loss::MixedInkSwatches => format!("IDML mixed ink swatches were not added to the swatches ({n})"),
            Loss::StrokeTypes => format!("IDML dashed, dotted and striped strokes were opened as solid strokes ({n})"),
            Loss::Arrowheads => format!("IDML arrowheads were left out ({n})"),
            Loss::Corners => format!("IDML corner shapes were left out, and those corners are square ({n})"),
            Loss::Effects => format!("IDML transparency and effects were not applied ({n})"),
            Loss::Overprint => format!("IDML overprint settings were left out ({n})"),
            Loss::Nonprinting => format!("IDML nonprinting items were opened as printing items ({n})"),
            Loss::Guides => format!("IDML ruler guides were left out ({n})"),
            Loss::SpreadTransforms => format!("IDML spread rotations were not applied, and those spreads open upright ({n})"),
            Loss::Damaged => format!("IDML items, pages and paths that could not be read or lie outside the document's range were left out ({n})"),
            Loss::PastLimits => format!("IDML content past the import limits was left out ({n})"),
        }
    }
}

/// The limits of one import: package bytes, page items and path points.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Caps {
    pub bytes: usize,
    pub items: usize,
    pub points: usize,
}

impl Caps {
    pub(crate) const DEFAULT: Caps = Caps { bytes: MAX_PACKAGE_BYTES, items: MAX_ITEMS, points: MAX_POINTS };
}

/// The IDML package mimetype (`document.formats` lists it).
pub(super) const MIMETYPE: &str = craft_idml::MIMETYPE;

/// Is `bytes` an IDML package (a ZIP whose first, stored entry is the IDML mimetype)?
pub(super) fn is_idml(bytes: &[u8]) -> bool {
    craft_idml::is_idml(bytes)
}

/// Reads the IDML package `bytes`: the document and one warning line for each kind of content
/// left out or changed.
pub(super) fn import(bytes: &[u8]) -> Result<(Document, Vec<String>)> {
    import_with(bytes, Caps::DEFAULT)
}

/// [`import`] within `caps`.
pub(crate) fn import_with(bytes: &[u8], caps: Caps) -> Result<(Document, Vec<String>)> {
    if bytes.len() > caps.bytes {
        return Err(err(format!("this IDML package is larger than {} MB, the most VectorCraft reads", caps.bytes >> 20)));
    }
    let mut package = craft_idml::Package::open_with(bytes, LIMITS).map_err(|e| err(format!("this IDML package can't be read ({e})")))?;
    let package_doc = package.document().map_err(|e| err(format!("this IDML package can't be read ({e})")))?;
    let mut b = Builder::new(&package_doc.top, caps);
    let doc = b.document(&package_doc.top);
    let mut warnings: Vec<String> = package_doc.warnings.clone();
    warnings.extend(b.losses.iter().map(|(k, n)| k.line(*n)));
    warnings.extend(b.other_kinds.iter().map(|(k, n)| format!("IDML page items of kind {k} were left out ({n})")));
    warnings.extend(b.text.other_content.iter().map(|(k, n)| format!("IDML text content of kind {k} was left out ({n})")));
    warnings.extend(text::missing_font_note(&doc));
    let mut doc = doc;
    doc.limit_depth_noting(&mut warnings);
    Ok((doc, warnings))
}

/// The warning for IDML text that does not fit its frames once the threads have flowed
/// ([`text::overflow_note`]); `None` when it all fits.
pub(super) fn overflow_note(doc: &Document) -> Option<String> {
    text::overflow_note(doc)
}

/// A colour of the package, resolved.
#[derive(Clone, Debug)]
enum Resolved {
    /// The None swatch.
    None,
    /// A solid colour at full strength, the name of the document swatch it links to (unnamed
    /// colours link to none) and the tint (0 to 1).
    Solid {
        color: Color,
        swatch: Option<String>,
        tint: f32,
    },
    Gradient,
    MixedInk,
}

/// A layer being made, its art bottom to top.
struct LayerOut {
    name: String,
    visible: bool,
    locked: bool,
    printable: bool,
    kids: Vec<Arc<Node>>,
}

/// Where a page lies in the document.
struct PlacedPage {
    rect: Rect,
    name: String,
}

pub(crate) struct Builder {
    doc: Document,
    pub(crate) losses: BTreeMap<Loss, usize>,
    /// Page items of other kinds (`Button`, `MultiStateObject`, …), by element name.
    pub(crate) other_kinds: BTreeMap<String, usize>,
    /// Swatches by `Self`.
    swatches: HashMap<String, im::Swatch>,
    /// The `Self` of each swatch, in the package's order.
    swatch_order: Vec<String>,
    /// Colours already resolved, by `Self`.
    resolved: HashMap<String, Resolved>,
    /// Object styles by `Self`.
    object_styles: HashMap<String, El>,
    /// What each applied object style's chain gives, by the applied style's `Self`.
    style_values: HashMap<String, Arc<ObjectStyleValues>>,
    /// The document swatch name given to each named colour, by `Self`.
    swatch_names: HashMap<String, String>,
    /// The layers by `Self`, as indices into `layers`.
    layer_index: HashMap<String, usize>,
    layers: Vec<LayerOut>,
    items_left: usize,
    points_left: usize,
    /// Text frames, stories and threads ([`text`]).
    text: text::TextState,
}

impl Builder {
    fn new(top: &[El], caps: Caps) -> Self {
        let list = im::swatches(top);
        let swatch_order = list.iter().filter_map(|s| s.values.self_id().map(str::to_string)).collect();
        let swatches = list.into_iter().filter_map(|s| Some((s.values.self_id()?.to_string(), s))).collect();
        let object_styles = im::style_groups(top)
            .iter()
            .filter(|g| g.kind == im::StyleKind::Object)
            .flat_map(|g| g.styles().into_iter().filter_map(|(_, s)| Some((s.values.self_id()?.to_string(), s.to_el()))).collect::<Vec<_>>())
            .collect();
        Builder {
            doc: Document::new(1.0, 1.0),
            losses: BTreeMap::new(),
            other_kinds: BTreeMap::new(),
            swatches,
            swatch_order,
            resolved: HashMap::new(),
            object_styles,
            style_values: HashMap::new(),
            swatch_names: HashMap::new(),
            layer_index: HashMap::new(),
            layers: Vec::new(),
            items_left: caps.items,
            points_left: caps.points,
            text: text::TextState::new(top),
        }
    }

    fn lose(&mut self, kind: Loss, n: usize) {
        if n > 0 {
            *self.losses.entry(kind).or_insert(0) += n;
        }
    }

    fn document(&mut self, top: &[El]) -> Document {
        let all: Vec<Spread> = top.iter().filter(|e| matches!(e.local(), "Spread" | "MasterSpread")).map(Spread::from_el).collect();
        let (masters, spreads): (Vec<&Spread>, Vec<&Spread>) = all.iter().partition(|s| s.master);
        let placed = self.place_pages(&spreads);
        let (w, h) = placed.pages.first().map_or_else(|| fallback_page(top), |p| (p.rect.width(), p.rect.height()));
        self.doc = Document::new_with_mode(w, h, color_mode(&self.swatches));
        // Without pages the new document's one artboard, of the package's page size, stays.
        let artboards: Vec<Artboard> = placed
            .pages
            .iter()
            .enumerate()
            .map(|(i, p)| Artboard {
                id: i as u32 + 1,
                name: p.name.clone(),
                rect: p.rect,
                locked: false,
                show_center_mark: false,
                show_cross_hairs: false,
                show_video_safe_areas: false,
                video_ruler_pixel_aspect_ratio: 1.0,
                color: None,
                guide_label: None,
            })
            .collect();
        if !artboards.is_empty() {
            self.doc.artboards = artboards;
        }
        self.add_swatches();
        self.read_layers(top);
        self.find_frames(&spreads, &masters, top);
        self.read_stories(top);
        for (spread, offset) in spreads.iter().zip(&placed.offsets) {
            let to_doc = Affine::translate(*offset);
            for item in spread.items() {
                let layer = item.item_layer().and_then(|l| self.layer_index.get(l)).copied().unwrap_or(0);
                if let Some(node) = self.item(item, to_doc, 0)
                    && let Some(l) = self.layers.get_mut(layer)
                {
                    l.kids.push(node);
                }
            }
            let guides = spread.pages().map(|p| p.guides().count()).sum();
            self.lose(Loss::Guides, guides);
        }
        for m in &masters {
            let n = count_items(m.items());
            self.lose(Loss::ParentItems, n);
        }
        self.count_tables(top);
        let threads = self.threads();
        let mut doc = std::mem::replace(&mut self.doc, Document::new(1.0, 1.0));
        doc.text_threads = threads;
        let layers = std::mem::take(&mut self.layers);
        doc.layers = layers
            .into_iter()
            .enumerate()
            .map(|(i, l)| {
                let mut n = Node::layer(doc.alloc_id(), &l.name, LayerColor::Preset((i % 9) as u8));
                n.visible = l.visible;
                n.locked = l.locked;
                if let NodeKind::Layer { printable, children, .. } = &mut n.kind {
                    *printable = l.printable;
                    *children = l.kids;
                }
                Arc::new(n)
            })
            .collect();
        doc
    }

    /// The pages of `spreads` as artboards, and each spread's offset into the document.
    fn place_pages(&mut self, spreads: &[&Spread]) -> Placed {
        // Each spread's pages in spread coordinates.
        let mut per_spread: Vec<Vec<(Rect, String)>> = Vec::with_capacity(spreads.len());
        let mut kept = 0usize;
        for s in spreads {
            if s.view_rotation() != 0 || !is_translation(&s.values.item_transform()) {
                self.lose(Loss::SpreadTransforms, 1);
            }
            let mut pages = Vec::new();
            for p in s.pages() {
                let Some(rect) = page_rect(p) else {
                    self.lose(Loss::Damaged, 1);
                    continue;
                };
                if kept >= MAX_PAGES {
                    self.lose(Loss::PastLimits, 1);
                    continue;
                }
                kept += 1;
                let name = p
                    .values
                    .name()
                    .filter(|n| !n.is_empty() && !n.starts_with("$ID/"))
                    .map_or_else(|| format!("Page {kept}"), |n| format!("Page {n}"));
                pages.push((rect, name));
            }
            per_spread.push(pages);
        }
        // The spines line up on one vertical line, left of which lies the leftmost page.
        let min_x = per_spread.iter().flatten().map(|(r, _)| r.x0).fold(f64::INFINITY, f64::min);
        let x = if min_x.is_finite() { -min_x } else { 0.0 };
        let mut y = 0.0;
        let mut out = Placed { pages: Vec::new(), offsets: Vec::with_capacity(spreads.len()) };
        for pages in per_spread {
            let top = pages.iter().map(|(r, _)| r.y0).fold(f64::INFINITY, f64::min);
            let bottom = pages.iter().map(|(r, _)| r.y1).fold(f64::NEG_INFINITY, f64::max);
            let (top, bottom) = if top.is_finite() { (top, bottom) } else { (0.0, 0.0) };
            let offset = (x, y - top);
            for (r, name) in pages {
                let rect = r + kurbo::Vec2::new(offset.0, offset.1);
                if [rect.x0, rect.y0, rect.x1, rect.y1].iter().any(|v| v.abs() > crate::MAX_COORD) {
                    self.lose(Loss::Damaged, 1);
                    continue;
                }
                out.pages.push(PlacedPage { rect, name });
            }
            out.offsets.push(offset);
            y += bottom - top + SPREAD_GAP;
        }
        out
    }

    /// Every named colour of the package as a global swatch of the document, in the package's
    /// order. A name the new document already uses keeps that swatch when it is the same colour,
    /// else gets a numbered name of its own.
    fn add_swatches(&mut self) {
        let mut ids: Vec<String> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut gradients = 0;
        let mut mixed = 0;
        for id in &self.swatch_order {
            match self.swatches.get(id).map(|s| s.kind) {
                Some(im::SwatchKind::Color) if seen.insert(id.as_str()) => ids.push(id.clone()),
                Some(im::SwatchKind::Gradient) => gradients += 1,
                Some(im::SwatchKind::MixedInk | im::SwatchKind::MixedInkGroup) => mixed += 1,
                _ => {}
            }
        }
        self.lose(Loss::GradientSwatches, gradients);
        self.lose(Loss::MixedInkSwatches, mixed);
        let mut free = self.doc.free_swatch_names();
        let mut added = 0usize;
        for id in ids {
            let Some(s) = self.swatches.get(&id).cloned() else { continue };
            if s.values.get("Model") == Some("Registration") || s.values.get("Visible") == Some("false") {
                continue;
            }
            let Some(name) = swatch_name(&s) else { continue };
            let (color, ok) = color_of(&s);
            if !ok {
                self.lose(Loss::UnreadColors, 1);
            }
            let spot = s.spot();
            let paint = Paint::solid(color);
            if let Some(existing) = self.doc.swatches.iter().find(|w| w.name == name)
                && existing.paint == paint
                && existing.spot == spot
            {
                self.swatch_names.insert(id, name);
                continue;
            }
            if added >= MAX_SWATCHES {
                self.lose(Loss::PastLimits, 1);
                continue;
            }
            added += 1;
            let name = free.take(&name);
            self.doc.swatches.push(Swatch { name: name.clone(), paint, global: true, spot });
            self.swatch_names.insert(id, name);
        }
    }

    /// The package's layers, bottom to top: IDML lists them back to front.
    fn read_layers(&mut self, top: &[El]) {
        for v in im::named(top, "Layer") {
            if self.layers.len() >= MAX_LAYERS {
                self.lose(Loss::PastLimits, 1);
                break;
            }
            let i = self.layers.len();
            let name = v.name().filter(|n| !n.is_empty()).map_or_else(|| format!("Layer {}", i + 1), str::to_string);
            if let Some(id) = v.self_id() {
                self.layer_index.entry(id.to_string()).or_insert(i);
            }
            self.layers.push(LayerOut {
                name,
                visible: v.visible(),
                locked: v.locked(),
                printable: v.boolean("Printable") != Some(false),
                kids: Vec::new(),
            });
        }
        if self.layers.is_empty() {
            self.layers.push(LayerOut { name: "Layer 1".into(), visible: true, locked: false, printable: true, kids: Vec::new() });
        }
    }

    /// Page item `it` placed by `parent` (its parent's space into the document), or `None` when
    /// it is left out.
    fn item(&mut self, it: &PageItem, parent: Affine, depth: usize) -> Option<Arc<Node>> {
        if self.items_left == 0 {
            self.lose(Loss::PastLimits, count_items(std::iter::once(it)));
            return None;
        }
        if depth > MAX_DEPTH {
            self.lose(Loss::PastLimits, count_items(std::iter::once(it)));
            return None;
        }
        self.items_left -= 1;
        let m = parent * Affine::new(it.item_transform());
        let mut node = match &it.kind {
            ItemKind::Group => {
                let children: Vec<Arc<Node>> = it.items().filter_map(|c| self.item(c, m, depth + 1)).collect();
                if children.is_empty() {
                    return None;
                }
                Node::new(self.doc.alloc_id(), NodeKind::Group { children, clip: false })
            }
            ItemKind::Rectangle | ItemKind::Oval | ItemKind::Polygon | ItemKind::GraphicLine => self.shape(it, m, depth)?,
            ItemKind::TextFrame => self.text_frame(it, m)?,
            ItemKind::Button | ItemKind::EPSText | ItemKind::Other(_) => {
                *self.other_kinds.entry(it.kind.name().to_string()).or_insert(0) += 1;
                self.count_nested(it);
                return None;
            }
        };
        node.name = it.name().filter(|n| !n.is_empty() && !n.starts_with("$ID/")).map(str::to_string);
        node.visible = !it.hidden();
        node.locked = it.locked();
        if it.nonprinting() {
            self.lose(Loss::Nonprinting, 1);
        }
        if it.children.iter().any(|c| matches!(c, ItemChild::Other(e) if has_effects(e))) {
            self.lose(Loss::Effects, 1);
        }
        let paths = it.children.iter().filter(|c| matches!(c, ItemChild::Other(e) if e.local() == "TextPath")).count();
        self.lose(Loss::TextOnPath, paths);
        if it.other("TextWrapPreference").and_then(|w| w.attr("TextWrapMode")).is_some_and(|m| m != "None") {
            self.lose(Loss::TextWrap, 1);
        }
        Some(Arc::new(node))
    }

    /// Counts what a left-out item holds: page items and placed graphics inside it.
    fn count_nested(&mut self, it: &PageItem) {
        let mut stack: Vec<&PageItem> = it.items().collect();
        let (mut text, mut other) = (0, 0);
        let mut graphics = it.graphics().count();
        while let Some(i) = stack.pop() {
            graphics += i.graphics().count();
            if i.kind == ItemKind::TextFrame {
                text += 1
            } else {
                other += 1
            }
            stack.extend(i.items());
        }
        self.lose(Loss::TextFrames, text);
        self.lose(Loss::InsideLeftOut, other);
        self.lose(Loss::Graphics, graphics);
    }

    /// A rectangle, oval, polygon or line: its path with its fill and stroke. A frame with page
    /// items inside it becomes a clipping group of its path and those items.
    fn shape(&mut self, it: &PageItem, m: Affine, depth: usize) -> Option<Node> {
        let geometry = match it.values.prop_el("PathGeometry") {
            Some(pg) => im::PathGeometry::from_el_capped(pg, self.points_left.saturating_add(1)),
            None => im::PathGeometry::default(),
        };
        let points = geometry.point_count();
        if points > self.points_left {
            self.points_left = 0;
            self.lose(Loss::PastLimits, 1);
            return None;
        }
        self.points_left -= points;
        let path = PathData::from_bezpath(&(m * bez(&geometry)));
        if path.is_empty() || !in_range(&path) {
            self.lose(Loss::Damaged, 1);
            return None;
        }
        let items = self.paint_items(it);
        let graphics = it.graphics().count();
        self.lose(Loss::Graphics, graphics);
        let rule = FillRule::NonZero;
        let inside: Vec<&PageItem> = it.items().collect();
        let mut n = Node::new(self.doc.alloc_id(), NodeKind::Path { path, rule, live: None, clipping: !inside.is_empty(), guide: false });
        n.appearance = Appearance { items, ..Appearance::default() }.into();
        if inside.is_empty() {
            return Some(n);
        }
        // Items pasted inside the frame: the frame clips them, its fill behind them and its
        // stroke over them.
        let mut children = vec![Arc::new(n)];
        children.extend(inside.into_iter().filter_map(|c| self.item(c, m, depth + 1)));
        Some(Node::new(self.doc.alloc_id(), NodeKind::Group { children, clip: true }))
    }

    /// The fill and stroke of `it`, from the item and its object styles; what VectorCraft does
    /// not read (overprint, corner shapes, …) is counted.
    fn paint_items(&mut self, it: &PageItem) -> Vec<AppearanceItem> {
        // The item's own values first, then what its object style chain gives (worked out once
        // for each style an item applies, not again for every item).
        let own = it.values.element(it.kind.name());
        let styles = self.style_chain(it);
        let fill = or_fill(im::FillValues::from_elements(&[&own]), &styles.fill);
        let stroke = or_stroke(im::StrokeValues::from_elements(&[&own]), &styles.stroke);
        let mut items = Vec::new();
        if let Some(paint) = fill.color.as_deref().and_then(|c| self.paint(c, fill.tint)) {
            items.push(AppearanceItem::Fill(FillLayer::new(paint)));
        }
        let weight = stroke.weight.unwrap_or(1.0);
        if weight > 0.0
            && let Some(paint) = stroke.color.as_deref().and_then(|c| self.paint(c, stroke.tint))
        {
            items.push(AppearanceItem::Stroke(self.stroke(paint, weight, &stroke)));
        }
        if fill.overprint == Some(true) || stroke.overprint == Some(true) {
            self.lose(Loss::Overprint, 1);
        }
        if has_corners(&it.values) {
            self.lose(Loss::Corners, 1);
        }
        items
    }

    /// The stroke of `paint` at `weight` points with the cap, join, miter limit and alignment
    /// `s` gives; what VectorCraft does not read yet is counted.
    fn stroke(&mut self, paint: Paint, weight: f64, s: &im::StrokeValues) -> StrokeLayer {
        let mut l = StrokeLayer::new(paint, weight.min(MAX_STROKE));
        l.cap = match s.cap.as_deref() {
            Some("RoundEndCap") => LineCap::Round,
            Some("ProjectingEndCap") => LineCap::Square,
            _ => LineCap::Butt,
        };
        l.join = match s.join.as_deref() {
            Some("RoundEndJoin") => LineJoin::Round,
            Some("BevelEndJoin") => LineJoin::Bevel,
            _ => LineJoin::Miter,
        };
        if let Some(limit) = s.miter_limit.filter(|v| *v >= 1.0 && *v <= 500.0) {
            l.miter_limit = limit;
        }
        l.align = match s.alignment.as_deref() {
            Some("InsideAlignment") => StrokeAlign::Inside,
            Some("OutsideAlignment") => StrokeAlign::Outside,
            _ => StrokeAlign::Center,
        };
        if s.kind.as_deref().is_some_and(|k| !is_solid_stroke(k)) {
            self.lose(Loss::StrokeTypes, 1);
        }
        let arrow = |e: &Option<String>| e.as_deref().is_some_and(|v| v != "None");
        if arrow(&s.start) || arrow(&s.end) {
            self.lose(Loss::Arrowheads, 1);
        }
        l
    }

    /// The fill, stroke and text frame values the object style of `it` and the styles it is based on give,
    /// nearest first ([`ObjectStyleValues`]). Each applied style's chain is read once and kept, so
    /// many items on a long chain of large styles cost the chain once, not once per item.
    fn style_chain(&mut self, it: &PageItem) -> Arc<ObjectStyleValues> {
        let Some(first) = it.applied_object_style() else { return Arc::default() };
        if let Some(known) = self.style_values.get(first) {
            return known.clone();
        }
        let mut chain: Vec<&El> = Vec::new();
        let mut next = Some(first.to_string());
        while let Some(id) = next.take() {
            if chain.len() >= MAX_STYLE_CHAIN {
                break;
            }
            let Some(style) = self.object_styles.get(&id) else { break };
            chain.push(style);
            next = Values::of(style).value("BasedOn").filter(|b| *b != id);
        }
        let fills: Vec<&El> = chain.iter().copied().filter(|s| s.attr("EnableFill") != Some("false")).collect();
        let strokes: Vec<&El> = chain.iter().copied().filter(|s| s.attr("EnableStroke") != Some("false")).collect();
        let frames: Vec<&El> = chain.iter().filter_map(|s| s.child(craft_idml::Local("TextFramePreference"))).collect();
        let values = Arc::new(ObjectStyleValues {
            fill: im::FillValues::from_elements(&fills),
            stroke: im::StrokeValues::from_elements(&strokes),
            frame: im::TextFramePreferences::from_elements(&frames),
        });
        self.style_values.insert(first.to_string(), values.clone());
        values
    }

    /// The paint of the swatch `reference` (a `Self` such as `Color/u7` or `Swatch/None`) at
    /// item tint `tint` (percent; negative or absent: full); `None` for no paint.
    fn paint(&mut self, reference: &str, tint: Option<f64>) -> Option<Paint> {
        let resolved = self.resolve(reference, 0);
        match resolved {
            Resolved::None => None,
            Resolved::Gradient => {
                self.lose(Loss::GradientPaints, 1);
                None
            }
            Resolved::MixedInk => {
                self.lose(Loss::MixedInkPaints, 1);
                None
            }
            Resolved::Solid { color, swatch, tint: own } => {
                let t = (own * tint.map_or(1.0, craft_idml::value::tint)).clamp(0.0, 1.0);
                Some(match swatch {
                    Some(name) => Paint::Solid { color: color.tinted(t), swatch: Some(name), tint: t },
                    None => Paint::solid(color.tinted(t)),
                })
            }
        }
    }

    /// The colour `reference` names: a colour, a tint of one, a gradient, a mixed ink or None.
    fn resolve(&mut self, reference: &str, depth: usize) -> Resolved {
        if let Some(r) = self.resolved.get(reference) {
            return r.clone();
        }
        let r = match self.swatches.get(reference).cloned() {
            None => builtin(reference).unwrap_or_else(|| {
                self.lose(Loss::UnknownSwatches, 1);
                Resolved::None
            }),
            Some(s) => match s.kind {
                im::SwatchKind::Swatch => Resolved::None,
                im::SwatchKind::Gradient => Resolved::Gradient,
                im::SwatchKind::MixedInk | im::SwatchKind::MixedInkGroup => Resolved::MixedInk,
                im::SwatchKind::Color if s.values.get("Model") == Some("Registration") => {
                    Resolved::Solid { color: Color::cmyk(1.0, 1.0, 1.0, 1.0), swatch: Some(REGISTRATION.into()), tint: 1.0 }
                }
                im::SwatchKind::Color => {
                    let (color, ok) = color_of(&s);
                    if !ok && !self.swatch_names.contains_key(reference) {
                        self.lose(Loss::UnreadColors, 1);
                    }
                    Resolved::Solid { color, swatch: self.swatch_names.get(reference).cloned(), tint: 1.0 }
                }
                im::SwatchKind::Tint => {
                    let base = s.base_color().map(str::to_string);
                    let value = s.tint_value().map_or(1.0, craft_idml::value::tint);
                    match base {
                        Some(base) if depth < 4 && base != reference => match self.resolve(&base, depth + 1) {
                            Resolved::Solid { color, swatch, tint } => Resolved::Solid { color, swatch, tint: tint * value },
                            other => other,
                        },
                        _ => {
                            self.lose(Loss::UnknownSwatches, 1);
                            Resolved::None
                        }
                    }
                }
            },
        };
        self.resolved.insert(reference.to_string(), r.clone());
        r
    }

    /// Counts the tables and the page items anchored in the package's stories.
    fn count_tables(&mut self, top: &[El]) {
        let (mut tables, mut anchored) = (0, 0);
        let mut seen = 0usize;
        let mut stack: Vec<&El> = top.iter().filter(|e| e.local() == "Story").collect();
        while let Some(e) = stack.pop() {
            seen += 1;
            if seen > MAX_SCAN * 10 {
                // What the scan did not reach is not known to be free of tables.
                self.lose(Loss::PastLimits, 1);
                break;
            }
            if e.local() == "Table" {
                tables += 1;
            }
            if ItemKind::of(e.local()).is_some() {
                anchored += 1;
                // The items inside it are counted with it.
                if let Some(item) = PageItem::from_el(e) {
                    anchored += count_items(item.items());
                }
                continue;
            }
            stack.extend(e.elements());
        }
        self.lose(Loss::Tables, tables);
        self.lose(Loss::AnchoredItems, anchored);
    }
}

/// The fill, stroke and text frame values an object style chain gives, nearest style first.
#[derive(Debug, Default)]
struct ObjectStyleValues {
    fill: im::FillValues,
    stroke: im::StrokeValues,
    frame: im::TextFramePreferences,
}

/// `own`, with each value it lacks taken from `styles`: the same as reading the item and then
/// its styles in one list, as each value is the first one found.
fn or_fill(own: im::FillValues, styles: &im::FillValues) -> im::FillValues {
    im::FillValues {
        color: own.color.or_else(|| styles.color.clone()),
        tint: own.tint.or(styles.tint),
        overprint: own.overprint.or(styles.overprint),
    }
}

/// [`or_fill`] for strokes.
fn or_stroke(own: im::StrokeValues, styles: &im::StrokeValues) -> im::StrokeValues {
    im::StrokeValues {
        weight: own.weight.or(styles.weight),
        color: own.color.or_else(|| styles.color.clone()),
        tint: own.tint.or(styles.tint),
        kind: own.kind.or_else(|| styles.kind.clone()),
        alignment: own.alignment.or_else(|| styles.alignment.clone()),
        cap: own.cap.or_else(|| styles.cap.clone()),
        join: own.join.or_else(|| styles.join.clone()),
        miter_limit: own.miter_limit.or(styles.miter_limit),
        start: own.start.or_else(|| styles.start.clone()),
        end: own.end.or_else(|| styles.end.clone()),
        gap_color: own.gap_color.or_else(|| styles.gap_color.clone()),
        gap_tint: own.gap_tint.or(styles.gap_tint),
        overprint: own.overprint.or(styles.overprint),
        gap_overprint: own.gap_overprint.or(styles.gap_overprint),
    }
}

/// Pages laid out by [`Builder::place_pages`]: the artboards, and each spread's offset.
struct Placed {
    pages: Vec<PlacedPage>,
    offsets: Vec<(f64, f64)>,
}

/// The rectangle of page `p` in its spread's coordinates; `None` when it has no usable size.
fn page_rect(p: &im::Page) -> Option<Rect> {
    let [t, l, b, r] = p.geometric_bounds()?;
    let xf = Affine::new(p.item_transform());
    let corners = [(l, t), (r, t), (r, b), (l, b)].map(|(x, y)| xf * Point::new(x, y));
    let mut rect = Rect::from_points(corners[0], corners[2]);
    for c in corners {
        rect = rect.union_pt(c);
    }
    let ok = [rect.x0, rect.y0, rect.x1, rect.y1].iter().all(|v| v.is_finite())
        && rect.width() >= 1.0
        && rect.height() >= 1.0
        && rect.width() <= MAX_PAGE_SIDE
        && rect.height() <= MAX_PAGE_SIDE;
    ok.then_some(rect)
}

/// The page size of the package's document preferences, else [`FALLBACK_PAGE`].
fn fallback_page(top: &[El]) -> (f64, f64) {
    let pref = im::preference(top, "DocumentPreference");
    let side = |k: &str| pref.as_ref().and_then(|p| p.num(k)).filter(|v| *v >= 1.0 && *v <= MAX_PAGE_SIDE);
    match (side("PageWidth"), side("PageHeight")) {
        (Some(w), Some(h)) => (w, h),
        _ => FALLBACK_PAGE,
    }
}

/// CMYK unless the package's colours are mostly RGB.
fn color_mode(swatches: &HashMap<String, im::Swatch>) -> ColorMode {
    let (mut cmyk, mut rgb) = (0, 0);
    for s in swatches.values().filter(|s| s.kind == im::SwatchKind::Color && s.values.get("Model") != Some("Registration")) {
        match s.space() {
            im::ColorSpace::Rgb => rgb += 1,
            im::ColorSpace::Cmyk => cmyk += 1,
            _ => {}
        }
    }
    if rgb > cmyk { ColorMode::Rgb } else { ColorMode::Cmyk }
}

/// The document swatch name of a named colour; `None` for an unnamed one.
fn swatch_name(s: &im::Swatch) -> Option<String> {
    let name = s.values.name()?;
    let name = name.strip_prefix("$ID/").unwrap_or(name).trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// The colour of a `Color` swatch, and whether its values could be read (else black).
fn color_of(s: &im::Swatch) -> (Color, bool) {
    let v = s.color_value();
    let f = |x: f64| x as f32;
    match (s.space(), v.as_slice()) {
        (im::ColorSpace::Cmyk, [c, m, y, k]) => (Color::cmyk(f(c / 100.0), f(m / 100.0), f(y / 100.0), f(k / 100.0)), true),
        (im::ColorSpace::Rgb, [r, g, b]) => (Color::rgb(f(r / 255.0), f(g / 255.0), f(b / 255.0)), true),
        (im::ColorSpace::Lab, [l, a, b]) => (Color::lab(f(*l), f(*a), f(*b)), true),
        _ => (Color::BLACK, false),
    }
}

/// The colours every IDML document has, when a package leaves them out of its graphic part.
fn builtin(reference: &str) -> Option<Resolved> {
    Some(match reference {
        "Swatch/None" | "n" | "" => Resolved::None,
        "Color/Black" => Resolved::Solid { color: Color::cmyk(0.0, 0.0, 0.0, 1.0), swatch: None, tint: 1.0 },
        "Color/Paper" => Resolved::Solid { color: Color::cmyk(0.0, 0.0, 0.0, 0.0), swatch: None, tint: 1.0 },
        "Color/Registration" => Resolved::Solid { color: Color::cmyk(1.0, 1.0, 1.0, 1.0), swatch: Some(REGISTRATION.into()), tint: 1.0 },
        _ => return None,
    })
}

/// Is `kind` (a `StrokeType`) the solid stroke style?
fn is_solid_stroke(kind: &str) -> bool {
    matches!(kind, "StrokeStyle/$ID/Solid" | "Solid" | "$ID/Solid")
}

/// Does the item have a corner shape other than none?
fn has_corners(v: &Values) -> bool {
    ["CornerOption", "TopLeftCornerOption", "TopRightCornerOption", "BottomLeftCornerOption", "BottomRightCornerOption"]
        .iter()
        .any(|k| v.get(k).is_some_and(|o| o != "None"))
}

/// Does a transparency setting element turn on opacity below 100 %, a blend mode or an effect?
fn has_effects(e: &El) -> bool {
    if !e.local().ends_with("TransparencySetting") {
        return false;
    }
    let mut stack: Vec<&El> = e.elements().collect();
    let mut seen = 0usize;
    while let Some(s) = stack.pop() {
        seen += 1;
        if seen > MAX_SCAN {
            return true;
        }
        let name = s.local();
        if name == "BlendingSetting" {
            let opacity = s.attr("Opacity").and_then(|o| o.parse::<f64>().ok());
            if opacity.is_some_and(|o| o < 100.0) || s.attr("BlendMode").is_some_and(|m| m != "Normal") {
                return true;
            }
        } else if name.ends_with("Setting") && (s.attr("Applied") == Some("true") || s.attr("Mode").is_some_and(|m| m != "None")) {
            return true;
        }
        stack.extend(s.elements());
    }
    false
}

/// `items` and every page item inside them.
fn count_items<'a>(items: impl Iterator<Item = &'a PageItem>) -> usize {
    let mut stack: Vec<&PageItem> = items.collect();
    let mut n = 0usize;
    while let Some(i) = stack.pop() {
        n += 1;
        stack.extend(i.items());
    }
    n
}

/// Is `m` a translation alone?
fn is_translation(m: &im::Matrix) -> bool {
    let is = |x: f64, y: f64| (x - y).abs() < 1e-9;
    is(m[0], 1.0) && is(m[1], 0.0) && is(m[2], 0.0) && is(m[3], 1.0)
}

/// The subpaths of `g`: from each point to the next, a straight line when the two direction
/// points between them lie on their anchors, else a cubic Bézier; a closed subpath runs back to
/// its first point.
fn bez(g: &im::PathGeometry) -> BezPath {
    let pt = |p: [f64; 2]| Point::new(p[0], p[1]);
    let mut bp = BezPath::new();
    for sp in &g.paths {
        let Some(first) = sp.points.first() else { continue };
        bp.move_to(pt(first.anchor));
        let mut segment = |a: &im::PathPoint, b: &im::PathPoint| {
            if a.right == a.anchor && b.left == b.anchor {
                bp.line_to(pt(b.anchor));
            } else {
                bp.curve_to(pt(a.right), pt(b.left), pt(b.anchor));
            }
        };
        for w in sp.points.windows(2) {
            if let [a, b] = w {
                segment(a, b);
            }
        }
        if !sp.open {
            if let (Some(last), true) = (sp.points.last(), sp.points.len() > 1) {
                segment(last, first);
            }
            bp.close_path();
        }
    }
    bp
}

/// Whether every control point of `path` is finite and within `MAX_COORD` of the origin.
fn in_range(path: &PathData) -> bool {
    path.control_bounds().is_some_and(|r| [r.x0, r.y0, r.x1, r.y1].iter().all(|v| v.is_finite() && v.abs() <= crate::MAX_COORD))
}
