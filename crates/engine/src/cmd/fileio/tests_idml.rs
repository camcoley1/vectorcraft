//! IDML packages opened and placed: pages and spreads as artboards, shapes, groups, transforms,
//! swatches, layers, the warnings that count what is left out, limits and broken packages. Every
//! package is written here, by `craft-idml`'s writer.

use std::sync::Arc;

use craft_idml::model::{PathGeometry, PathPoint, SubPath};
use craft_idml::{El, part_root, part_xml, with_props};
use kurbo::Rect;
use serde_json::json;
use vectorcraft_color::{Color, Paint};
use vectorcraft_doc::appearance::{AppearanceItem, LineCap, LineJoin, StrokeAlign};
use vectorcraft_doc::{Node, NodeKind};

use super::idml::{Caps, import_with};
use super::*;

// ---------- package builder ----------

/// The parts of a package being written.
#[derive(Default)]
struct Pkg {
    colors: Vec<El>,
    layers: Vec<El>,
    spreads: Vec<El>,
    masters: Vec<El>,
    stories: Vec<El>,
    object_styles: Vec<El>,
    para_styles: Vec<El>,
    char_styles: Vec<El>,
}

fn color(id: &str, name: &str, space: &str, value: &str) -> El {
    El::new("Color")
        .with_attr("Self", id)
        .with_attr("Model", "Process")
        .with_attr("Space", space)
        .with_attr("ColorValue", value)
        .with_attr("Name", name)
}

fn layer(id: &str, name: &str) -> El {
    El::new("Layer").with_attr("Self", id).with_attr("Name", name).with_attr("Visible", "true").with_attr("Locked", "false")
}

impl Pkg {
    fn new() -> Pkg {
        Pkg {
            colors: vec![
                color("Color/Black", "Black", "CMYK", "0 0 0 100"),
                color("Color/Paper", "Paper", "CMYK", "0 0 0 0"),
                El::new("Color")
                    .with_attr("Self", "Color/Registration")
                    .with_attr("Model", "Registration")
                    .with_attr("Space", "CMYK")
                    .with_attr("ColorValue", "100 100 100 100")
                    .with_attr("Name", "Registration"),
                El::new("Swatch").with_attr("Self", "Swatch/None").with_attr("Name", "None"),
            ],
            layers: vec![layer("ub3", "Layer 1")],
            ..Pkg::default()
        }
    }

    fn bytes(&self) -> Vec<u8> {
        let mut parts: Vec<(String, Vec<u8>)> = vec![("META-INF/container.xml".into(), craft_idml::CONTAINER_XML.as_bytes().to_vec())];
        let mut designmap = El::new("Document").with_attr("xmlns:idPkg", craft_idml::PACKAGING_NS).with_attr("DOMVersion", craft_idml::DOM_VERSION);
        let mut graphic = part_root("Graphic");
        for c in &self.colors {
            graphic.push(c.clone());
        }
        parts.push(("Resources/Graphic.xml".into(), part_xml(&graphic)));
        designmap.push(El::new("idPkg:Graphic").with_attr("src", "Resources/Graphic.xml"));
        if !(self.object_styles.is_empty() && self.para_styles.is_empty() && self.char_styles.is_empty()) {
            let mut styles = part_root("Styles");
            for (root, id, list) in [
                ("RootCharacterStyleGroup", "u91", &self.char_styles),
                ("RootParagraphStyleGroup", "u92", &self.para_styles),
                ("RootObjectStyleGroup", "u93", &self.object_styles),
            ] {
                let mut root = El::new(root).with_attr("Self", id);
                for s in list {
                    root.push(s.clone());
                }
                styles.push(root);
            }
            parts.push(("Resources/Styles.xml".into(), part_xml(&styles)));
            designmap.push(El::new("idPkg:Styles").with_attr("src", "Resources/Styles.xml"));
        }
        for l in &self.layers {
            designmap.push(l.clone());
        }
        for (i, m) in self.masters.iter().enumerate() {
            let name = format!("MasterSpreads/MasterSpread_m{i}.xml");
            parts.push((name.clone(), part_xml(&part_root("MasterSpread").with_child(m.clone()))));
            designmap.push(El::new("idPkg:MasterSpread").with_attr("src", name));
        }
        for (i, s) in self.spreads.iter().enumerate() {
            let name = format!("Spreads/Spread_s{i}.xml");
            parts.push((name.clone(), part_xml(&part_root("Spread").with_child(s.clone()))));
            designmap.push(El::new("idPkg:Spread").with_attr("src", name));
        }
        for (i, s) in self.stories.iter().enumerate() {
            let name = format!("Stories/Story_t{i}.xml");
            parts.push((name.clone(), part_xml(&part_root("Story").with_child(s.clone()))));
            designmap.push(El::new("idPkg:Story").with_attr("src", name));
        }
        parts.insert(1, ("designmap.xml".into(), craft_idml::designmap_xml(&designmap)));
        craft_idml::write_package(&parts).unwrap()
    }
}

/// A page `w` × `h` placed by `transform` in its spread.
fn page(id: &str, name: &str, w: f64, h: f64, transform: &str) -> El {
    El::new("Page")
        .with_attr("Self", id)
        .with_attr("Name", name)
        .with_attr("GeometricBounds", format!("0 0 {h} {w}"))
        .with_attr("ItemTransform", transform)
}

fn spread(id: &str, children: Vec<El>) -> El {
    let mut s = El::new("Spread").with_attr("Self", id).with_attr("ItemTransform", "1 0 0 1 0 0");
    for c in children {
        s.push(c);
    }
    s
}

/// A page item of `kind` with `attrs`, outline `geometry` and `children`.
fn item(kind: &str, id: &str, attrs: &[(&str, &str)], geometry: Option<PathGeometry>, children: Vec<El>) -> El {
    let mut el = El::new(kind).with_attr("Self", id);
    for (k, v) in attrs {
        el = el.with_attr(k, *v);
    }
    let mut el = with_props(el, geometry.map(|g| vec![g.to_el()]).unwrap_or_default());
    for c in children {
        el.push(c);
    }
    el
}

/// A rectangle `top left bottom right` in its inner space, with `attrs`.
fn rect(id: &str, tlbr: [f64; 4], attrs: &[(&str, &str)]) -> El {
    item("Rectangle", id, attrs, Some(PathGeometry::rectangle(tlbr)), vec![])
}

/// One US Letter page on one spread holding `items`.
fn letter(items: Vec<El>) -> Pkg {
    let mut p = Pkg::new();
    let mut children = vec![page("p1", "1", 612.0, 792.0, "1 0 0 1 -306 -396")];
    children.extend(items);
    p.spreads.push(spread("s1", children));
    p
}

fn open(bytes: &[u8]) -> (Session, Value) {
    let mut s = Session::new();
    let r = open_bytes(&mut s, "layout.idml", bytes, None).unwrap();
    (s, r)
}

fn import(bytes: &[u8]) -> (vectorcraft_doc::Document, Vec<String>) {
    import_with(bytes, Caps::DEFAULT).unwrap()
}

/// Every node under `nodes`, depth first, parents before children.
fn all(nodes: &[Arc<Node>]) -> Vec<Arc<Node>> {
    let mut out = Vec::new();
    let mut stack: Vec<Arc<Node>> = nodes.iter().rev().cloned().collect();
    while let Some(n) = stack.pop() {
        if let Some(kids) = n.children() {
            stack.extend(kids.iter().rev().cloned());
        }
        out.push(n);
    }
    out
}

fn paths(doc: &vectorcraft_doc::Document) -> Vec<Arc<Node>> {
    all(&doc.layers).into_iter().filter(|n| matches!(n.kind, NodeKind::Path { .. })).collect()
}

fn path_of(n: &Node) -> &vectorcraft_doc::geom::PathData {
    match &n.kind {
        NodeKind::Path { path, .. } => path,
        _ => panic!("not a path"),
    }
}

fn bounds(n: &Node) -> Rect {
    path_of(n).control_bounds().unwrap()
}

fn close(a: Rect, b: Rect) -> bool {
    [(a.x0, b.x0), (a.y0, b.y0), (a.x1, b.x1), (a.y1, b.y1)].iter().all(|(x, y)| (x - y).abs() < 1e-9)
}

fn fill(n: &Node) -> Option<&Paint> {
    n.appearance.items.iter().find_map(|i| if let AppearanceItem::Fill(f) = i { Some(&f.paint) } else { None })
}

fn stroke(n: &Node) -> Option<&vectorcraft_doc::appearance::StrokeLayer> {
    n.appearance.items.iter().find_map(|i| if let AppearanceItem::Stroke(s) = i { Some(s) } else { None })
}

/// The warning that starts with `prefix`, and the count in its parentheses.
fn count(warnings: &[String], prefix: &str) -> Option<usize> {
    let w = warnings.iter().find(|w| w.starts_with(prefix))?;
    let open = w.find('(')?;
    let close = w[open..].find(')')? + open;
    w[open + 1..close].parse().ok()
}

// ---------- pages and coordinates ----------

/// A page centred on its spread (InDesign's single-page layout) becomes an artboard at the
/// document's origin, and an item in spread coordinates lands on the page where it was.
#[test]
fn a_page_and_an_item_keep_their_exact_coordinates() {
    let bytes = letter(vec![rect("r1", [-346.0, -256.0, -296.0, -156.0], &[("FillColor", "Color/Black")])]).bytes();
    assert!(super::idml::is_idml(&bytes));
    let (s, r) = open(&bytes);
    assert_eq!(r["format"], "idml");
    let doc = &s.doc().unwrap().doc;
    assert_eq!(doc.artboards.len(), 1);
    assert!(close(doc.artboards[0].rect, Rect::new(0.0, 0.0, 612.0, 792.0)), "{:?}", doc.artboards[0].rect);
    assert_eq!(doc.artboards[0].name, "Page 1");
    let p = paths(doc);
    assert_eq!(p.len(), 1);
    // Spread (-256, -346) is page (50, 50).
    assert!(close(bounds(&p[0]), Rect::new(50.0, 50.0, 150.0, 100.0)), "{:?}", bounds(&p[0]));
}

/// Facing pages: the first spread holds only a right-hand page, the next a left and a right page
/// either side of the spine. The spines line up, so the right pages sit one above the other and
/// the left page beside the second one; the spreads stack top to bottom.
#[test]
fn facing_pages_keep_their_places_on_each_spread() {
    let mut p = Pkg::new();
    p.spreads.push(spread("s1", vec![page("p1", "1", 600.0, 800.0, "1 0 0 1 0 -400")]));
    p.spreads.push(spread(
        "s2",
        vec![
            page("p2", "2", 600.0, 800.0, "1 0 0 1 -600 -400"),
            page("p3", "3", 600.0, 800.0, "1 0 0 1 0 -400"),
            // Across the spine, 10 pt into each page.
            rect("r1", [-10.0, -10.0, 10.0, 10.0], &[("FillColor", "Color/Black")]),
        ],
    ));
    let (doc, warnings) = import(&p.bytes());
    assert!(warnings.is_empty(), "{warnings:?}");
    let r: Vec<Rect> = doc.artboards.iter().map(|a| a.rect).collect();
    let gap = super::idml::SPREAD_GAP;
    assert_eq!(r.len(), 3);
    assert!(close(r[0], Rect::new(600.0, 0.0, 1200.0, 800.0)), "{r:?}");
    assert!(close(r[1], Rect::new(0.0, 800.0 + gap, 600.0, 1600.0 + gap)), "{r:?}");
    assert!(close(r[2], Rect::new(600.0, 800.0 + gap, 1200.0, 1600.0 + gap)), "{r:?}");
    let names: Vec<&str> = doc.artboards.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, ["Page 1", "Page 2", "Page 3"]);
    let b = bounds(&paths(&doc)[0]);
    assert!(close(b, Rect::new(590.0, 1190.0 + gap, 610.0, 1210.0 + gap)), "{b:?}");
}

/// A page's own transform places it in the spread: a page moved down by 100 pt opens 100 pt
/// lower than its neighbour.
#[test]
fn a_page_transform_moves_its_artboard() {
    let mut p = Pkg::new();
    p.spreads.push(spread("s1", vec![page("p1", "1", 200.0, 300.0, "1 0 0 1 -200 -150"), page("p2", "2", 200.0, 300.0, "1 0 0 1 0 -50")]));
    let (doc, _) = import(&p.bytes());
    assert!(close(doc.artboards[0].rect, Rect::new(0.0, 0.0, 200.0, 300.0)));
    assert!(close(doc.artboards[1].rect, Rect::new(200.0, 100.0, 400.0, 400.0)));
}

/// A group's transform applies to its items, and an item's own transform after it: a square
/// turned a quarter and moved, in a group scaled by 2 and moved, lands where the two give.
#[test]
fn nested_transforms_compose_from_the_inside_out() {
    // The inner rectangle, x 0..10 and y 0..20, turned a quarter (x' = -y + 5, y' = x): x -15..5,
    // y 0..10. The group doubles that and moves it by (-300, -390).
    let inner = rect("r1", [0.0, 0.0, 20.0, 10.0], &[("ItemTransform", "0 1 -1 0 5 0"), ("FillColor", "Color/Black")]);
    let group = item("Group", "g1", &[("ItemTransform", "2 0 0 2 -300 -390")], None, vec![inner]);
    let (doc, _) = import(&letter(vec![group]).bytes());
    let p = paths(&doc);
    assert_eq!(p.len(), 1);
    // Spread x: 2 × (-15..5) - 300 = -330..-290 → page 306 + that = -24..16.
    // Spread y: 2 × (0..10) - 390 = -390..-370 → page 396 + that = 6..26.
    assert!(close(bounds(&p[0]), Rect::new(-24.0, 6.0, 16.0, 26.0)), "{:?}", bounds(&p[0]));
    let groups: Vec<_> = all(&doc.layers).into_iter().filter(|n| matches!(n.kind, NodeKind::Group { clip: false, .. })).collect();
    assert_eq!(groups.len(), 1);
}

// ---------- shapes ----------

/// An oval keeps its curves, a polygon its corners, an open line stays open and a compound path
/// keeps both its subpaths in one path that fills nonzero.
#[test]
fn ovals_polygons_lines_and_compound_paths_keep_their_outlines() {
    let k = 0.5523 * 50.0;
    let oval = PathGeometry {
        paths: vec![SubPath {
            open: false,
            points: vec![
                PathPoint { anchor: [0.0, -50.0], left: [-k, -50.0], right: [k, -50.0] },
                PathPoint { anchor: [50.0, 0.0], left: [50.0, -k], right: [50.0, k] },
                PathPoint { anchor: [0.0, 50.0], left: [k, 50.0], right: [-k, 50.0] },
                PathPoint { anchor: [-50.0, 0.0], left: [-50.0, k], right: [-50.0, -k] },
            ],
        }],
    };
    let tri = PathGeometry { paths: vec![SubPath { open: false, points: [[0.0, 0.0], [40.0, 0.0], [20.0, 30.0]].map(PathPoint::corner).to_vec() }] };
    let line = PathGeometry { paths: vec![SubPath { open: true, points: [[0.0, 0.0], [100.0, 0.0]].map(PathPoint::corner).to_vec() }] };
    let ring = PathGeometry {
        paths: vec![
            SubPath { open: false, points: [[0.0, 0.0], [0.0, 60.0], [60.0, 60.0], [60.0, 0.0]].map(PathPoint::corner).to_vec() },
            SubPath { open: false, points: [[20.0, 20.0], [40.0, 20.0], [40.0, 40.0], [20.0, 40.0]].map(PathPoint::corner).to_vec() },
        ],
    };
    let black = [("FillColor", "Color/Black")];
    let (doc, warnings) = import(
        &letter(vec![
            item("Oval", "o1", &black, Some(oval), vec![]),
            item("Polygon", "t1", &black, Some(tri), vec![]),
            item("GraphicLine", "l1", &[("StrokeColor", "Color/Black"), ("StrokeWeight", "2")], Some(line), vec![]),
            item("Polygon", "c1", &black, Some(ring), vec![]),
        ])
        .bytes(),
    );
    assert!(warnings.is_empty(), "{warnings:?}");
    let p = paths(&doc);
    assert_eq!(p.len(), 4);
    let oval = path_of(&p[0]);
    assert_eq!(oval.subpaths.len(), 1);
    assert!(oval.subpaths[0].closed);
    assert!((0..oval.subpaths[0].segment_count()).all(|i| !oval.subpaths[0].segment_is_line(i)), "the oval keeps its curves");
    assert!(close(bounds(&p[0]), Rect::new(256.0, 346.0, 356.0, 446.0)));
    let tri = path_of(&p[1]);
    assert_eq!(tri.subpaths[0].anchors.len(), 3);
    assert!(tri.subpaths[0].closed);
    let line = path_of(&p[2]);
    assert!(!line.subpaths[0].closed, "an open path stays open");
    assert!(stroke(&p[2]).is_some() && fill(&p[2]).is_none());
    let ring = path_of(&p[3]);
    assert_eq!(ring.subpaths.len(), 2, "one path with both subpaths");
    assert!(matches!(p[3].kind, NodeKind::Path { rule: vectorcraft_doc::geom::FillRule::NonZero, .. }));
}

// ---------- colours, swatches and strokes ----------

/// CMYK, RGB and Lab colours keep their spaces, named colours become global swatches the paint
/// links to, a spot colour stays a spot swatch, and tints combine.
#[test]
fn colours_keep_their_spaces_and_link_to_swatches() {
    let mut p = letter(vec![
        rect("a", [0.0, 0.0, 10.0, 10.0], &[("FillColor", "Color/u1")]),
        rect("b", [0.0, 0.0, 10.0, 10.0], &[("FillColor", "Color/u2")]),
        rect("c", [0.0, 0.0, 10.0, 10.0], &[("FillColor", "Color/u3")]),
        rect("d", [0.0, 0.0, 10.0, 10.0], &[("FillColor", "Tint/u4"), ("FillTint", "50")]),
        rect("e", [0.0, 0.0, 10.0, 10.0], &[("FillColor", "Color/u5")]),
        rect("f", [0.0, 0.0, 10.0, 10.0], &[("FillColor", "Swatch/None"), ("StrokeColor", "Color/u1")]),
        rect("g", [0.0, 0.0, 10.0, 10.0], &[("FillColor", "Color/u6")]),
    ]);
    p.colors.push(color("Color/u6", "Ocean", "CMYK", "50 0 0 0"));
    p.colors.push(color("Color/u1", "Lagoon", "CMYK", "100 20 0 10"));
    p.colors.push(color("Color/u2", "Leaf", "RGB", "0 128 64"));
    p.colors.push(
        El::new("Color")
            .with_attr("Self", "Color/u3")
            .with_attr("Model", "Spot")
            .with_attr("Space", "LAB")
            .with_attr("ColorValue", "60 40 70")
            .with_attr("Name", "Brand Orange"),
    );
    p.colors.push(El::new("Tint").with_attr("Self", "Tint/u4").with_attr("BaseColor", "Color/u1").with_attr("TintValue", "40"));
    p.colors.push(
        El::new("Color")
            .with_attr("Self", "Color/u5")
            .with_attr("Model", "Process")
            .with_attr("Space", "CMYK")
            .with_attr("ColorValue", "0 50 0 0")
            .with_attr("Name", "$ID/")
            .with_attr("Visible", "false"),
    );
    let (doc, warnings) = import(&p.bytes());
    assert!(warnings.is_empty(), "{warnings:?}");
    let p = paths(&doc);
    let solid = |n: &Node| match fill(n) {
        Some(Paint::Solid { color, swatch, tint }) => (*color, swatch.clone(), *tint),
        other => panic!("{other:?}"),
    };
    let (c, sw, t) = solid(&p[0]);
    assert_eq!(c, Color::cmyk(1.0, 0.2, 0.0, 0.1));
    assert_eq!(sw.as_deref(), Some("Lagoon"));
    assert_eq!(t, 1.0);
    let (c, sw, _) = solid(&p[1]);
    assert_eq!(c, Color::rgb(0.0, (128.0f64 / 255.0) as f32, (64.0f64 / 255.0) as f32));
    assert_eq!(sw.as_deref(), Some("Leaf"));
    let (c, sw, _) = solid(&p[2]);
    assert!(matches!(c, Color::Lab { .. }), "{c:?}");
    let spot = doc.swatches.iter().find(|s| Some(&s.name) == sw.as_ref()).unwrap();
    assert!(spot.spot && spot.global);
    // A 40 % tint swatch at a 50 % item tint is 20 % of the base swatch.
    let (c, sw, t) = solid(&p[3]);
    assert_eq!(sw.as_deref(), Some("Lagoon"));
    assert!((t - 0.2).abs() < 1e-6, "{t}");
    assert_eq!(c, Color::cmyk(1.0, 0.2, 0.0, 0.1).tinted(0.2));
    // An unnamed colour paints without a swatch, and adds none.
    let (c, sw, _) = solid(&p[4]);
    assert_eq!((c, sw), (Color::cmyk(0.0, 0.5, 0.0, 0.0), None));
    // None leaves no fill; the stroke defaults to 1 pt.
    assert!(fill(&p[5]).is_none());
    assert_eq!(stroke(&p[5]).unwrap().width, 1.0);
    // A colour named like one of the new document's own swatches (its "Ocean" gradient) gets a
    // numbered name, and its paint links to that swatch.
    let (c, sw, _) = solid(&p[6]);
    assert_eq!(c, Color::cmyk(0.5, 0.0, 0.0, 0.0));
    let sw = sw.unwrap();
    assert!(sw.starts_with("Ocean") && sw != "Ocean", "{sw}");
    assert!(doc.swatches.iter().any(|s| s.name == sw && s.paint == Paint::solid(c)));
    for name in ["Lagoon", "Leaf"] {
        let s = doc.swatches.iter().find(|s| s.name == name).unwrap();
        assert!(s.global && !s.spot, "{name}");
    }
    assert_eq!(doc.color_mode, vectorcraft_doc::ColorMode::Cmyk);
}

/// A stroke keeps its weight, cap, join, miter limit and alignment; a weight of 0 draws none.
#[test]
fn strokes_keep_weight_cap_join_and_alignment() {
    let (doc, warnings) = import(
        &letter(vec![
            rect(
                "a",
                [0.0, 0.0, 10.0, 10.0],
                &[
                    ("StrokeColor", "Color/Black"),
                    ("StrokeWeight", "3.5"),
                    ("EndCap", "RoundEndCap"),
                    ("EndJoin", "BevelEndJoin"),
                    ("MiterLimit", "7"),
                    ("StrokeAlignment", "InsideAlignment"),
                    ("StrokeType", "StrokeStyle/$ID/Solid"),
                ],
            ),
            rect("b", [0.0, 0.0, 10.0, 10.0], &[("StrokeColor", "Color/Black"), ("StrokeWeight", "0")]),
        ])
        .bytes(),
    );
    assert!(warnings.is_empty(), "{warnings:?}");
    let p = paths(&doc);
    let s = stroke(&p[0]).unwrap();
    assert_eq!((s.width, s.cap, s.join, s.miter_limit, s.align), (3.5, LineCap::Round, LineJoin::Bevel, 7.0, StrokeAlign::Inside));
    assert!(stroke(&p[1]).is_none());
}

/// Fill and stroke an item does not set come from its object style and the style that one is
/// based on; a style whose fill is turned off gives none.
#[test]
fn object_styles_give_the_fill_and_stroke_an_item_lacks() {
    let mut p = letter(vec![
        rect("a", [0.0, 0.0, 10.0, 10.0], &[("AppliedObjectStyle", "ObjectStyle/Child")]),
        rect("b", [0.0, 0.0, 10.0, 10.0], &[("AppliedObjectStyle", "ObjectStyle/NoFill")]),
    ]);
    p.object_styles.push(
        El::new("ObjectStyle")
            .with_attr("Self", "ObjectStyle/Base")
            .with_attr("Name", "Base")
            .with_attr("FillColor", "Color/Black")
            .with_attr("StrokeColor", "Color/Black")
            .with_attr("StrokeWeight", "4"),
    );
    p.object_styles.push(with_props(
        El::new("ObjectStyle").with_attr("Self", "ObjectStyle/Child").with_attr("Name", "Child").with_attr("StrokeWeight", "2"),
        vec![craft_idml::prop("BasedOn", "object", "ObjectStyle/Base")],
    ));
    p.object_styles.push(
        El::new("ObjectStyle")
            .with_attr("Self", "ObjectStyle/NoFill")
            .with_attr("Name", "NoFill")
            .with_attr("FillColor", "Color/Black")
            .with_attr("EnableFill", "false"),
    );
    let (doc, _) = import(&p.bytes());
    let p = paths(&doc);
    assert!(fill(&p[0]).is_some());
    assert_eq!(stroke(&p[0]).unwrap().width, 2.0, "the nearer style wins");
    assert!(fill(&p[1]).is_none());
}

// ---------- layers and groups ----------

/// Layers keep their names, order (IDML lists them back to front), visibility, lock and printing,
/// and each item goes to its layer.
#[test]
fn layers_keep_name_order_visibility_lock_and_their_items() {
    let mut p = letter(vec![
        rect("a", [0.0, 0.0, 10.0, 10.0], &[("ItemLayer", "lb"), ("FillColor", "Color/Black")]),
        rect("b", [0.0, 0.0, 10.0, 10.0], &[("ItemLayer", "lt"), ("FillColor", "Color/Black")]),
        rect("c", [0.0, 0.0, 10.0, 10.0], &[("ItemLayer", "lb"), ("FillColor", "Color/Black"), ("Name", "Second")]),
    ]);
    p.layers = vec![
        layer("lb", "Back"),
        El::new("Layer")
            .with_attr("Self", "lt")
            .with_attr("Name", "Front")
            .with_attr("Visible", "false")
            .with_attr("Locked", "true")
            .with_attr("Printable", "false"),
    ];
    let (doc, _) = import(&p.bytes());
    let names: Vec<_> = doc.layers.iter().map(|l| l.name.clone().unwrap()).collect();
    assert_eq!(names, ["Back", "Front"], "bottom to top");
    let (back, front) = (&doc.layers[0], &doc.layers[1]);
    assert!(back.visible && !back.locked);
    assert!(!front.visible && front.locked);
    assert!(matches!(front.kind, NodeKind::Layer { printable: false, .. }));
    assert_eq!(back.children().unwrap().len(), 2);
    assert_eq!(front.children().unwrap().len(), 1);
    assert_eq!(back.children().unwrap()[1].name.as_deref(), Some("Second"), "stacking order kept");
}

/// Groups nest, keep their members back to front, and hidden or locked items stay so.
#[test]
fn nested_groups_keep_order_and_states() {
    let a = rect("a", [0.0, 0.0, 10.0, 10.0], &[("FillColor", "Color/Black"), ("Name", "A")]);
    let b = rect("b", [0.0, 0.0, 10.0, 10.0], &[("FillColor", "Color/Black"), ("Name", "B"), ("Visible", "false")]);
    let inner = item("Group", "g2", &[("Name", "Inner"), ("Locked", "true")], None, vec![a, b]);
    let c = rect("c", [0.0, 0.0, 10.0, 10.0], &[("FillColor", "Color/Black"), ("Name", "C")]);
    let outer = item("Group", "g1", &[("Name", "Outer")], None, vec![inner, c]);
    let (doc, _) = import(&letter(vec![outer]).bytes());
    let top = doc.layers[0].children().unwrap();
    assert_eq!(top.len(), 1);
    assert_eq!(top[0].name.as_deref(), Some("Outer"));
    let kids = top[0].children().unwrap();
    assert_eq!(kids.iter().map(|k| k.name.clone().unwrap()).collect::<Vec<_>>(), ["Inner", "C"]);
    assert!(kids[0].locked);
    let inner = kids[0].children().unwrap();
    assert_eq!(inner.iter().map(|k| k.name.clone().unwrap()).collect::<Vec<_>>(), ["A", "B"]);
    assert!(inner[0].visible && !inner[1].visible);
}

/// Items pasted inside a frame are clipped by it.
#[test]
fn frame_contents_become_a_clipping_group() {
    let content = rect("in", [-50.0, -50.0, 50.0, 50.0], &[("FillColor", "Color/Black")]);
    let frame = item("Rectangle", "f", &[("StrokeColor", "Color/Black")], Some(PathGeometry::rectangle([-10.0, -10.0, 10.0, 10.0])), vec![content]);
    let (doc, warnings) = import(&letter(vec![frame]).bytes());
    assert!(warnings.is_empty(), "{warnings:?}");
    let top = &doc.layers[0].children().unwrap()[0];
    assert!(matches!(top.kind, NodeKind::Group { clip: true, .. }));
    let kids = top.children().unwrap();
    assert!(matches!(kids[0].kind, NodeKind::Path { clipping: true, .. }));
    assert_eq!(kids.len(), 2);
}

// ---------- what is left out ----------

/// Tables, items anchored in text, two frames of one story that are not linked, placed images,
/// gradients, parent page items, dashed strokes, arrowheads, corners, effects, guides and other
/// item kinds are each counted in one line.
#[test]
fn what_is_left_out_is_counted_by_kind() {
    let mut p = letter(vec![
        item("TextFrame", "t1", &[("ParentStory", "st1")], Some(PathGeometry::rectangle([0.0, 0.0, 10.0, 10.0])), vec![]),
        item("TextFrame", "t2", &[("ParentStory", "st1")], Some(PathGeometry::rectangle([0.0, 0.0, 10.0, 10.0])), vec![]),
        item(
            "Rectangle",
            "img",
            &[("StrokeColor", "Color/Black")],
            Some(PathGeometry::rectangle([0.0, 0.0, 10.0, 10.0])),
            vec![El::new("Image").with_attr("Self", "i1")],
        ),
        rect("g", [0.0, 0.0, 10.0, 10.0], &[("FillColor", "Gradient/u9")]),
        rect("d", [0.0, 0.0, 10.0, 10.0], &[("StrokeColor", "Color/Black"), ("StrokeType", "StrokeStyle/$ID/Dashed")]),
        item(
            "GraphicLine",
            "ar",
            &[("StrokeColor", "Color/Black"), ("RightLineEnd", "TriangleArrowHead")],
            Some(PathGeometry { paths: vec![SubPath { open: true, points: [[0.0, 0.0], [9.0, 0.0]].map(PathPoint::corner).to_vec() }] }),
            vec![],
        ),
        rect("rc", [0.0, 0.0, 10.0, 10.0], &[("FillColor", "Color/Black"), ("TopLeftCornerOption", "RoundedCorner")]),
        rect("fx", [0.0, 0.0, 10.0, 10.0], &[("FillColor", "Color/Black")]),
        item("Button", "bt", &[], Some(PathGeometry::rectangle([0.0, 0.0, 10.0, 10.0])), vec![]),
        rect("u", [0.0, 0.0, 10.0, 10.0], &[("FillColor", "Color/Missing")]),
    ]);
    // An effect on "fx": 50 % opacity.
    if let Some(fx) = p.spreads[0].children.iter_mut().find_map(|n| match n {
        craft_idml::Node::El(e) if e.attr("Self") == Some("fx") => Some(e),
        _ => None,
    }) {
        fx.push(El::new("TransparencySetting").with_child(El::new("BlendingSetting").with_attr("Opacity", "50")));
    }
    p.colors.push(
        El::new("Gradient")
            .with_attr("Self", "Gradient/u9")
            .with_attr("Name", "Fade")
            .with_child(El::new("GradientStop").with_attr("StopColor", "Color/Black").with_attr("Location", "0"))
            .with_child(El::new("GradientStop").with_attr("StopColor", "Color/Paper").with_attr("Location", "100")),
    );
    p.masters.push(
        El::new("MasterSpread")
            .with_attr("Self", "m1")
            .with_child(page("mp", "A", 612.0, 792.0, "1 0 0 1 -306 -396"))
            .with_child(rect("m1r", [0.0, 0.0, 10.0, 10.0], &[("FillColor", "Color/Black")]))
            .with_child(rect("m2r", [0.0, 0.0, 10.0, 10.0], &[("FillColor", "Color/Black")])),
    );
    p.stories.push(
        El::new("Story")
            .with_attr("Self", "st1")
            .with_child(El::new("ParagraphStyleRange").with_child(El::new("Table").with_attr("Self", "tb1")))
            .with_child(El::new("CharacterStyleRange").with_child(rect("anch", [0.0, 0.0, 5.0, 5.0], &[]))),
    );
    if let Some(craft_idml::Node::El(pg)) = p.spreads[0].children.first_mut() {
        pg.push(El::new("Guide").with_attr("Self", "gd").with_attr("Orientation", "Horizontal").with_attr("Location", "40"));
    }
    let (s, r) = open(&p.bytes());
    let warnings: Vec<String> = r["warnings"].as_array().unwrap().iter().map(|w| w.as_str().unwrap().to_string()).collect();
    let expect = [
        ("IDML threaded text frames whose links did not agree", 1),
        ("IDML tables", 1),
        ("IDML page items anchored in text", 1),
        ("IDML placed images", 1),
        ("IDML items on parent pages", 2),
        ("IDML gradient fills", 1),
        ("IDML gradient swatches", 1),
        ("IDML dashed", 1),
        ("IDML arrowheads", 1),
        ("IDML corner shapes", 1),
        ("IDML transparency and effects", 1),
        ("IDML ruler guides", 1),
        ("IDML page items of kind Button", 1),
        ("IDML fills and strokes naming a swatch", 1),
    ];
    for (prefix, n) in expect {
        assert_eq!(count(&warnings, prefix), Some(n), "{prefix}: {warnings:#?}");
    }
    // The image's frame, the gradient-filled shape (without its fill), the dashed, arrowed, cornered
    // and see-through shapes and the shape with the missing swatch are kept.
    assert_eq!(paths(&s.doc().unwrap().doc).len(), 7);
}

/// A package whose parts are fine, but with nothing VectorCraft leaves out, gives no warnings;
/// a part listed but missing from the package is named.
#[test]
fn a_missing_part_is_named_in_the_warnings() {
    let mut bytes_parts = letter(vec![rect("a", [0.0, 0.0, 10.0, 10.0], &[("FillColor", "Color/Black")])]);
    bytes_parts.stories.clear();
    let good = bytes_parts.bytes();
    assert!(import(&good).1.is_empty());
    // Rewrite the designmap to list a story the package lacks.
    let mut package = craft_idml::Package::open(&good).unwrap();
    let designmap = package.xml("designmap.xml").unwrap().unwrap();
    let designmap = designmap.with_child(El::new("idPkg:Story").with_attr("src", "Stories/Story_gone.xml"));
    let mut parts: Vec<(String, Vec<u8>)> = Vec::new();
    for name in ["META-INF/container.xml", "Resources/Graphic.xml", "Spreads/Spread_s0.xml"] {
        parts.push((name.into(), package.part(name).unwrap().unwrap()));
    }
    parts.push(("designmap.xml".into(), craft_idml::designmap_xml(&designmap)));
    let (_, warnings) = import(&craft_idml::write_package(&parts).unwrap());
    assert!(warnings.iter().any(|w| w.contains("Stories/Story_gone.xml")), "{warnings:?}");
}

// ---------- hostile and broken packages ----------

/// Broken packages are errors, not crashes: not a ZIP, a ZIP with another mimetype or without a
/// designmap, a cut-off package, a part with broken XML.
#[test]
fn broken_packages_are_refused_with_an_error() {
    let good = letter(vec![rect("a", [0.0, 0.0, 10.0, 10.0], &[])]).bytes();
    assert!(import_with(b"not a zip at all", Caps::DEFAULT).is_err());
    assert!(import_with(&good[..good.len() / 2], Caps::DEFAULT).is_err());
    let no_designmap = craft_idml::write_package(&[("Resources/Graphic.xml", part_xml(&part_root("Graphic")))]).unwrap();
    assert!(import_with(&no_designmap, Caps::DEFAULT).is_err());
    let broken_xml = craft_idml::write_package(&[("designmap.xml", b"<Document><idPkg:Spread src=\"x\"".to_vec())]).unwrap();
    assert!(import_with(&broken_xml, Caps::DEFAULT).is_err());
    let other = super::zip::store(&[("mimetype", b"application/zip".as_slice()), ("designmap.xml", b"<Document/>".as_slice())]).unwrap();
    assert!(import_with(&other, Caps::DEFAULT).is_err());
    // Opening one through `document.open` reports the error.
    let mut s = Session::new();
    assert!(open_bytes(&mut s, "cut.idml", &good[..good.len() / 2], None).is_err());
}

/// Past the package size, entry count, nesting depth, item and point limits, the import refuses
/// or stops and says so; what fits is kept.
#[test]
fn limits_bound_size_entries_depth_items_and_points() {
    let good = letter((0..10).map(|i| rect(&format!("r{i}"), [0.0, 0.0, 10.0, 10.0], &[("FillColor", "Color/Black")])).collect()).bytes();
    // Package size.
    assert!(import_with(&good, Caps { bytes: good.len() - 1, ..Caps::DEFAULT }).is_err());
    // Items: four of ten.
    let (doc, w) = import_with(&good, Caps { items: 4, ..Caps::DEFAULT }).unwrap();
    assert_eq!(paths(&doc).len(), 4);
    assert_eq!(count(&w, "IDML content past the import limits"), Some(6));
    // Points: each rectangle has four.
    let (doc, w) = import_with(&good, Caps { points: 4 * 3 + 2, ..Caps::DEFAULT }).unwrap();
    assert_eq!(paths(&doc).len(), 3);
    assert!(count(&w, "IDML content past the import limits").is_some());
    // Entries.
    let mut parts: Vec<(String, Vec<u8>)> = (0..super::idml::LIMITS.max_entries).map(|i| (format!("x/{i}"), Vec::new())).collect();
    parts.push(("designmap.xml".into(), b"<Document/>".to_vec()));
    assert!(import_with(&craft_idml::write_package(&parts).unwrap(), Caps::DEFAULT).is_err());
    // Nesting: groups past the depth limit are left out and counted; deeper than the XML reader
    // takes, the package is refused.
    let nest = |levels: usize| {
        let mut el = rect("leaf", [0.0, 0.0, 10.0, 10.0], &[("FillColor", "Color/Black")]);
        for i in 0..levels {
            el = item("Group", &format!("g{i}"), &[], None, vec![el]);
        }
        letter(vec![el]).bytes()
    };
    let (doc, w) = import(&nest(super::idml::MAX_DEPTH + 20));
    assert!(paths(&doc).is_empty());
    assert!(count(&w, "IDML content past the import limits").is_some(), "{w:?}");
    let (doc, _) = import(&nest(super::idml::MAX_DEPTH - 5));
    assert_eq!(paths(&doc).len(), 1);
    assert!(import_with(&nest(400), Caps::DEFAULT).is_err());
}

/// Coordinates that are not numbers or lie past the document's range leave the item out, counted.
#[test]
fn damaged_coordinates_leave_the_item_out() {
    let huge = rect("h", [0.0, 0.0, 10.0, 10.0], &[("ItemTransform", "1 0 0 1 1e300 0"), ("FillColor", "Color/Black")]);
    let nan = item("Polygon", "n", &[], Some(PathGeometry::default()), vec![]);
    let mut p = letter(vec![huge, nan]);
    p.spreads[0].push(page("bad", "2", -5.0, 0.0, "1 0 0 1 0 0"));
    let (doc, w) = import(&p.bytes());
    assert!(paths(&doc).is_empty());
    assert_eq!(doc.artboards.len(), 1);
    assert_eq!(count(&w, "IDML items, pages and paths"), Some(3), "{w:?}");
}

// ---------- open, place, undo, render ----------

/// IDML is found by its content whatever the name, opens and places through the same commands as
/// other formats, and a placement undoes.
#[test]
fn idml_opens_by_content_places_and_undoes() {
    let bytes = letter(vec![rect("a", [-346.0, -256.0, -296.0, -156.0], &[("FillColor", "Color/Black")])]).bytes();
    assert_eq!(detect("renamed.zip", &bytes).map(|f| f.id), Some("idml"));
    assert_eq!(detect("x.idml", b"garbage").map(|f| f.id), Some("idml"));
    let f = format("idml").unwrap();
    assert!(f.read && !f.write);
    assert!(OPEN_EXTS.contains(&"idml") && PLACE_EXTS.contains(&"idml"));
    let mut s = Session::new();
    s.execute("file.new", &json!({"width": 100, "height": 100})).unwrap();
    let before = s.doc().unwrap().doc.layers.clone();
    let placed = s.execute("file.place", &json!({"name": "art.idml", "dataBase64": vectorcraft_format::base64_encode(&bytes)})).unwrap();
    assert!(!placed.is_null());
    let after = s.doc().unwrap().doc.layers.clone();
    assert_ne!(before, after, "the placement adds art");
    assert!(!paths(&s.doc().unwrap().doc).is_empty());
    s.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(s.doc().unwrap().doc.layers, before, "undo takes the placement back");
}

/// The rendered page shows the imported shape where the package puts it.
#[test]
fn the_rendered_page_shows_the_shape_in_place() {
    let mut p = Pkg::new();
    // RGB colours only, so the document opens in RGB and red shows as red.
    p.colors.retain(|c| c.local() == "Swatch");
    p.colors.push(color("Color/u1", "Red", "RGB", "255 0 0"));
    p.spreads.push(spread(
        "s1",
        vec![page("p1", "1", 100.0, 80.0, "1 0 0 1 -50 -40"), rect("a", [-30.0, -30.0, 10.0, 20.0], &[("FillColor", "Color/u1")])],
    ));
    let (mut s, _) = open(&p.bytes());
    let v = s.execute("document.export", &json!({"format": "png", "background": "transparent", "scale": 1})).unwrap();
    let png = vectorcraft_format::base64_decode(v["dataBase64"].as_str().unwrap()).unwrap();
    let im = craft_image_codecs::decode(&png).unwrap();
    let (w, h) = im.dimensions();
    assert_eq!((w, h), (100, 80));
    let rgba = im.to_rgba8();
    let at = |x: u32, y: u32| {
        let i = ((y * w + x) * 4) as usize;
        [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
    };
    // The shape spans page x 20..70, y 10..50.
    for (x, y) in [(21, 11), (69, 49), (45, 30)] {
        let px = at(x, y);
        assert!(px[0] > 200 && px[1] < 60 && px[3] > 200, "inside at {x},{y}: {px:?}");
    }
    for (x, y) in [(18, 30), (72, 30), (45, 8), (45, 52)] {
        assert!(at(x, y)[3] < 40, "outside at {x},{y}: {:?}", at(x, y));
    }
}

/// A package without pages opens with one artboard, so there is somewhere to work.
#[test]
fn a_package_without_pages_keeps_one_artboard() {
    let (doc, _) = import(&Pkg::new().bytes());
    assert_eq!(doc.artboards.len(), 1);
    assert!(doc.artboards[0].rect.width() > 1.0 && doc.artboards[0].rect.height() > 1.0);
}

// ---------- a package another writer made ----------

/// A package DesignCraft's IDML exporter wrote (`tests/fixtures/idml`, see ASSETS.md): three
/// facing pages, two layers, three colour swatches, a rectangle, an oval, a hexagon and a group.
/// Each shape lands on its page where DesignCraft drew it, relative to the page's corner.
#[test]
fn a_package_designcraft_wrote_opens_with_its_pages_layers_and_shapes() {
    let bytes = include_bytes!("../../../tests/fixtures/idml/designcraft-facing.idml");
    let (s, r) = open(bytes);
    assert_eq!(r["format"], "idml");
    let doc = &s.doc().unwrap().doc;
    let pages: Vec<Rect> = doc.artboards.iter().map(|a| a.rect).collect();
    assert_eq!(pages.len(), 3);
    for p in &pages {
        assert!((p.width() - 612.0).abs() < 1e-9 && (p.height() - 792.0).abs() < 1e-9, "{p:?}");
    }
    // Page 1 alone right of the spine; pages 2 and 3 either side of it, one spread lower.
    assert!((pages[0].x0 - pages[2].x0).abs() < 1e-9 && (pages[1].x1 - pages[2].x0).abs() < 1e-9);
    assert!(pages[1].y0 > pages[0].y1 && (pages[1].y0 - pages[2].y0).abs() < 1e-9);
    let names: Vec<_> = doc.layers.iter().map(|l| l.name.clone().unwrap()).collect();
    assert_eq!(names, ["Layer 1", "Front art"], "bottom to top");
    assert!(doc.layers[1].locked && !doc.layers[0].locked);
    let named = |name: &str| all(&doc.layers).into_iter().find(|n| n.name.as_deref() == Some(name)).unwrap_or_else(|| panic!("{name}"));
    let on = |n: &Node, page: Rect| {
        let b = if matches!(n.kind, NodeKind::Path { .. }) {
            bounds(n)
        } else {
            n.children().unwrap().iter().map(|c| bounds(c)).reduce(|a, b| a.union(b)).unwrap()
        };
        b - kurbo::Vec2::new(page.x0, page.y0)
    };
    assert!(close(on(&named("Ocean box"), pages[0]), Rect::new(50.0, 60.0, 250.0, 160.0)), "{:?}", on(&named("Ocean box"), pages[0]));
    assert!(close(on(&named("Leaf oval"), pages[0]), Rect::new(100.0, 300.0, 200.0, 380.0)));
    let hex = on(&named("Signal hexagon"), pages[1]).center();
    assert!((hex.x - 150.0).abs() < 1e-6 && (hex.y - 200.0).abs() < 1e-6, "{hex:?}");
    let pair = named("Pair");
    assert!(matches!(pair.kind, NodeKind::Group { .. }) && pair.children().unwrap().len() == 2);
    assert!(close(on(&pair, pages[2]), Rect::new(40.0, 400.0, 260.0, 450.0)), "{:?}", on(&pair, pages[2]));
    // Its swatches, the spot one a spot swatch, and the oval on the front layer.
    let signal = doc.swatches.iter().find(|w| w.name == "Signal").unwrap();
    assert!(signal.spot);
    assert!(doc.swatches.iter().any(|w| w.name == "Leaf"));
    assert!(doc.layers[1].children().unwrap().iter().any(|n| n.name.as_deref() == Some("Leaf oval")));
    match fill(&named("Ocean box")) {
        Some(Paint::Solid { color, swatch: Some(_), .. }) => assert_eq!(*color, Color::cmyk(1.0, 0.2, 0.0, 0.1)),
        other => panic!("{other:?}"),
    }
    assert!(stroke(&named("Ocean box")).is_none(), "a None stroke draws nothing whatever its weight");
}

// ---------- text ----------

/// A text frame `top left bottom right` in its inner space showing `story`, with `attrs`.
fn frame(id: &str, story: &str, tlbr: [f64; 4], attrs: &[(&str, &str)], children: Vec<El>) -> El {
    let mut a: Vec<(&str, &str)> = vec![("ParentStory", story)];
    a.extend_from_slice(attrs);
    item("TextFrame", id, &a, Some(PathGeometry::rectangle(tlbr)), children)
}

/// A story `id` of `children` (paragraph ranges and what else a story holds).
fn story(id: &str, children: Vec<El>) -> El {
    let mut s = El::new("Story").with_attr("Self", id);
    for c in children {
        s.push(c);
    }
    s
}

/// A paragraph range with `attrs` holding `children`.
fn para(attrs: &[(&str, &str)], children: Vec<El>) -> El {
    let mut p = El::new("ParagraphStyleRange");
    for (k, v) in attrs {
        p = p.with_attr(k, *v);
    }
    for c in children {
        p.push(c);
    }
    p
}

/// A character range with `attrs` and `props` (`<Properties>` children such as `AppliedFont`)
/// holding `children`.
fn chars(attrs: &[(&str, &str)], props: &[(&str, &str)], children: Vec<El>) -> El {
    let mut c = El::new("CharacterStyleRange");
    for (k, v) in attrs {
        c = c.with_attr(k, *v);
    }
    let props: Vec<El> = props.iter().map(|(k, v)| El::new(*k).with_attr("type", "string").with_text(*v)).collect();
    let mut c = with_props(c, props);
    for k in children {
        c.push(k);
    }
    c
}

fn content(t: &str) -> El {
    El::new("Content").with_text(t)
}

fn br() -> El {
    El::new("Br")
}

fn texts(doc: &vectorcraft_doc::Document) -> Vec<Arc<Node>> {
    all(&doc.layers).into_iter().filter(|n| matches!(n.kind, NodeKind::Text(_))).collect()
}

fn text_of(n: &Node) -> &vectorcraft_doc::TextObject {
    match &n.kind {
        NodeKind::Text(t) => t,
        _ => panic!("not type"),
    }
}

fn warnings_of(r: &Value) -> Vec<String> {
    r["warnings"].as_array().map(|a| a.iter().filter_map(|w| w.as_str()).map(str::to_string).collect()).unwrap_or_default()
}

/// A text frame opens as area type in its frame, where the package puts it, with its story's
/// text, its paragraphs' alignment and its runs' font, size, leading, tracking and colour.
#[test]
fn a_text_frame_opens_as_area_type_with_its_story_and_formatting() {
    let mut p = letter(vec![frame("t1", "st1", [-346.0, -256.0, -246.0, -56.0], &[], vec![])]);
    p.colors.push(color("Color/u7", "Lagoon", "CMYK", "100 20 0 10"));
    p.stories.push(story(
        "st1",
        vec![
            para(
                &[("Justification", "CenterAlign")],
                vec![chars(
                    &[("PointSize", "18"), ("Tracking", "50"), ("FillColor", "Color/u7"), ("FontStyle", "Bold")],
                    &[("AppliedFont", "Test Serif"), ("Leading", "22")],
                    vec![content("Hello"), br()],
                )],
            ),
            para(&[("Justification", "FullyJustified")], vec![chars(&[("PointSize", "9")], &[], vec![content("World")])]),
        ],
    ));
    let (s, r) = open(&p.bytes());
    let doc = &s.doc().unwrap().doc;
    let t = texts(doc);
    assert_eq!(t.len(), 1);
    let obj = text_of(&t[0]);
    assert!(matches!(obj.kind, vectorcraft_doc::TextKind::Area { .. }));
    // Spread (-256, -346) is page (50, 50); the frame is 200 wide and 100 tall.
    let b = obj.area_frame().unwrap().control_bounds().unwrap();
    assert!(close(b, Rect::new(50.0, 50.0, 250.0, 150.0)), "{b:?}");
    assert_eq!(obj.plain_text(), "Hello\nWorld");
    let justify: Vec<_> = obj.paragraph_styles().iter().map(|p| p.justify).collect();
    assert_eq!(justify, [vectorcraft_doc::Justify::Center, vectorcraft_doc::Justify::JustifyAll]);
    let first = &obj.runs[0].style;
    assert_eq!((first.font_family.as_str(), first.font_style.as_str()), ("Test Serif", "Bold"));
    assert_eq!((first.size, first.leading, first.tracking), (18.0, Some(22.0), 50.0));
    assert!(matches!(&first.fill, Paint::Solid { swatch: Some(name), .. } if name == "Lagoon"), "{:?}", first.fill);
    let last = &obj.runs.last().unwrap().style;
    assert!(last.size < first.size, "the second paragraph keeps its own size");
    // Text with no colour of its own is black.
    assert!(matches!(&last.fill, Paint::Solid { .. }), "{:?}", last.fill);
    // The font is not installed: the warnings name it.
    let w = warnings_of(&r);
    assert!(w.iter().any(|w| w.starts_with("IDML fonts that are not available") && w.contains("Test Serif Bold")), "{w:#?}");
}

/// Attributes come from the nearest place that sets them: the character range, then its
/// character style and the styles that one is based on, then the paragraph range, then its
/// paragraph style chain.
#[test]
fn text_attributes_resolve_through_ranges_and_style_chains() {
    let mut p = letter(vec![frame("t1", "st1", [-346.0, -256.0, -246.0, -56.0], &[], vec![])]);
    let style = |kind: &str, id: &str, based: Option<&str>, attrs: &[(&str, &str)], props: &[(&str, &str)]| {
        let mut e = El::new(kind).with_attr("Self", id).with_attr("Name", id);
        for (k, v) in attrs {
            e = e.with_attr(k, *v);
        }
        let mut pr: Vec<El> = props.iter().map(|(k, v)| El::new(*k).with_attr("type", "string").with_text(*v)).collect();
        if let Some(b) = based {
            pr.push(El::new("BasedOn").with_attr("type", "object").with_text(b));
        }
        with_props(e, pr)
    };
    p.para_styles.push(style(
        "ParagraphStyle",
        "ParagraphStyle/Base",
        None,
        &[("PointSize", "30"), ("Justification", "RightAlign")],
        &[("AppliedFont", "Base Face")],
    ));
    p.para_styles.push(style("ParagraphStyle", "ParagraphStyle/Body", Some("ParagraphStyle/Base"), &[("PointSize", "11")], &[]));
    p.char_styles.push(style("CharacterStyle", "CharacterStyle/Strong", None, &[("FontStyle", "Bold"), ("Tracking", "25")], &[]));
    p.stories.push(story(
        "st1",
        vec![para(
            &[("AppliedParagraphStyle", "ParagraphStyle/Body")],
            vec![
                chars(&[], &[], vec![content("plain ")]),
                chars(&[("AppliedCharacterStyle", "CharacterStyle/Strong")], &[], vec![content("strong ")]),
                chars(&[("AppliedCharacterStyle", "CharacterStyle/Strong"), ("Tracking", "-10")], &[], vec![content("local")]),
            ],
        )],
    ));
    let (doc, _) = import(&p.bytes());
    let t = texts(&doc);
    let obj = text_of(&t[0]);
    let runs = &obj.runs;
    assert_eq!(runs.len(), 3, "{runs:#?}");
    // The paragraph style gives the size and the one it is based on the font and alignment.
    assert!(runs.iter().all(|r| r.style.size == 11.0 && r.style.font_family == "Base Face"), "{runs:#?}");
    assert_eq!(obj.para_at(0).justify, vectorcraft_doc::Justify::Right);
    assert_eq!((runs[0].style.font_style.as_str(), runs[1].style.font_style.as_str()), ("Regular", "Bold"));
    // The range's own tracking wins over its character style's.
    assert!(runs[1].style.tracking > 0.0 && runs[2].style.tracking < 0.0, "{runs:#?}");
}

/// Threaded frames on two pages become one thread: after opening, the story flows from the
/// first frame into the second, and none of it is lost; the part that fits neither frame is
/// kept in the last one and named in the warnings.
#[test]
fn threaded_frames_flow_one_story_and_keep_its_overset_text() {
    let mut p = Pkg::new();
    p.spreads.push(spread(
        "s1",
        vec![
            page("p1", "1", 300.0, 300.0, "1 0 0 1 -300 -150"),
            page("p2", "2", 300.0, 300.0, "1 0 0 1 0 -150"),
            // The second frame first in the file, on page 2; each 100 × 40.
            frame("t2", "st1", [-100.0, 50.0, -60.0, 150.0], &[("PreviousTextFrame", "t1"), ("NextTextFrame", "n")], vec![]),
            frame("t1", "st1", [-100.0, -250.0, -60.0, -150.0], &[("PreviousTextFrame", "n"), ("NextTextFrame", "t2")], vec![]),
        ],
    ));
    let words: Vec<String> = (0..120).map(|i| format!("word{i}")).collect();
    let text = words.join(" ");
    p.stories.push(story("st1", vec![para(&[], vec![chars(&[("PointSize", "12")], &[], vec![content(&text)])])]));
    let (s, r) = open(&p.bytes());
    let doc = &s.doc().unwrap().doc;
    let t = texts(doc);
    assert_eq!(t.len(), 2);
    assert_eq!(doc.text_threads.len(), 1);
    let thread = &doc.text_threads[0];
    assert_eq!(thread.len(), 2);
    let first = doc.node(thread[0]).map(text_of).unwrap();
    let second = doc.node(thread[1]).map(text_of).unwrap();
    // The first frame of the thread is the one on page 1, left of the other.
    assert!(first.area_frame().unwrap().control_bounds().unwrap().x1 <= second.area_frame().unwrap().control_bounds().unwrap().x0);
    assert!(first.plain_text().starts_with("word0 "), "{:?}", first.plain_text());
    assert!(!second.plain_text().is_empty(), "the story continues in the second frame");
    let joined = format!("{}{}", first.plain_text(), second.plain_text());
    assert_eq!(joined.split_whitespace().collect::<Vec<_>>(), words.iter().map(String::as_str).collect::<Vec<_>>());
    let w = warnings_of(&r);
    assert_eq!(count(&w, "IDML text that does not fit its frames"), Some(1), "{w:#?}");
    assert!(count(&w, "IDML threaded text frames whose links").is_none(), "{w:#?}");
}

/// Text that fits its frame gives no overflow warning; the same text in a smaller frame does,
/// and keeps all its characters.
#[test]
fn overflow_is_named_only_when_text_does_not_fit() {
    let one = |h: f64| {
        let mut p = letter(vec![frame("t1", "st1", [-346.0, -256.0, -346.0 + h, 44.0], &[], vec![])]);
        p.stories.push(story("st1", vec![para(&[], vec![chars(&[("PointSize", "10")], &[], vec![content("one two three four five six seven")])])]));
        let (s, r) = open(&p.bytes());
        let text = texts(&s.doc().unwrap().doc).first().map(|n| text_of(n).plain_text()).unwrap();
        (count(&warnings_of(&r), "IDML text that does not fit its frames"), text)
    };
    let (roomy, text) = one(200.0);
    assert_eq!(roomy, None);
    assert_eq!(text, "one two three four five six seven");
    let (tight, text) = one(4.0);
    assert_eq!(tight, Some(1));
    assert_eq!(text, "one two three four five six seven");
}

/// Columns, the inset, vertical justification and the first baseline come from the frame's
/// text frame preferences; uneven insets and auto-sizing are counted.
#[test]
fn text_frame_options_map_to_area_type_options() {
    let pref = El::new("TextFramePreference")
        .with_attr("TextColumnCount", "3")
        .with_attr("TextColumnGutter", "9")
        .with_attr("VerticalJustification", "CenterAlign")
        .with_attr("FirstBaselineOffset", "LeadingOffset")
        .with_attr("InsetSpacing", "6");
    let uneven = El::new("TextFramePreference").with_attr("AutoSizingType", "HeightOnly").with_child(
        El::new("Properties").with_child(
            El::new("InsetSpacing")
                .with_attr("type", "list")
                .with_child(El::new("ListItem").with_attr("type", "unit").with_text("4"))
                .with_child(El::new("ListItem").with_attr("type", "unit").with_text("8"))
                .with_child(El::new("ListItem").with_attr("type", "unit").with_text("4"))
                .with_child(El::new("ListItem").with_attr("type", "unit").with_text("8")),
        ),
    );
    let mut p = letter(vec![
        frame("t1", "st1", [-346.0, -256.0, -246.0, -56.0], &[], vec![pref]),
        frame("t2", "st2", [-200.0, -256.0, -100.0, -56.0], &[], vec![uneven]),
    ]);
    p.stories.push(story("st1", vec![para(&[], vec![content("a")])]));
    p.stories.push(story("st2", vec![para(&[], vec![content("b")])]));
    let (doc, w) = import(&p.bytes());
    let t = texts(&doc);
    let a = &text_of(&t[0]).area;
    assert_eq!((a.columns, a.gutter, a.inset), (3, 9.0, 6.0));
    assert_eq!(a.vertical_align, vectorcraft_doc::text::VerticalAlign::Center);
    assert_eq!(a.first_baseline, vectorcraft_doc::text::FirstBaseline::Leading);
    let b = &text_of(&t[1]).area;
    assert_eq!(b.inset, 4.0, "the smallest of uneven insets");
    assert_eq!(count(&w, "IDML text frame options"), Some(1), "{w:#?}");
}

/// A text frame's own fill and stroke paint its type path, behind the text.
#[test]
fn a_text_frame_keeps_its_fill_and_stroke() {
    let mut p = letter(vec![frame(
        "t1",
        "st1",
        [-346.0, -256.0, -246.0, -56.0],
        &[("FillColor", "Color/Paper"), ("StrokeColor", "Color/Black"), ("StrokeWeight", "2")],
        vec![],
    )]);
    p.stories.push(story("st1", vec![para(&[], vec![content("boxed")])]));
    let (doc, _) = import(&p.bytes());
    let t = texts(&doc);
    let paint = text_of(&t[0]).type_path_paint.as_ref().expect("the frame's paint");
    assert!(paint.items.iter().any(|i| matches!(i, AppearanceItem::Fill(_))));
    assert!(paint.items.iter().any(|i| matches!(i, AppearanceItem::Stroke(s) if s.width == 2.0)));
}

/// What text holds that VectorCraft does not read is counted by kind, and the text around it
/// is kept: a footnote, a page number, a hyperlink's text, deleted and added tracked text, a
/// text variable, a drop cap, alignment toward the spine and small caps; frames with text wrap
/// or type on a path, a frame whose story is missing and a story no frame shows.
#[test]
fn what_text_holds_that_is_not_read_is_counted_by_kind() {
    let mut p = letter(vec![
        frame(
            "t1",
            "st1",
            [-346.0, -256.0, -246.0, -56.0],
            &[],
            vec![El::new("TextWrapPreference").with_attr("TextWrapMode", "BoundingBoxTextWrap")],
        ),
        frame("t2", "gone", [-200.0, -256.0, -100.0, -56.0], &[], vec![]),
        rect("tp", [0.0, 0.0, 10.0, 10.0], &[("StrokeColor", "Color/Black")]),
    ]);
    if let Some(craft_idml::Node::El(tp)) = p.spreads[0].children.last_mut() {
        tp.push(El::new("TextPath").with_attr("Self", "path1").with_attr("ParentStory", "st9"));
    }
    let mut ace = El::new("Content");
    ace.children.push(craft_idml::Node::Pi { target: "ACE".into(), data: "18".into() });
    p.stories.push(story(
        "st1",
        vec![para(
            &[("DropCapCharacters", "1"), ("DropCapLines", "2"), ("Justification", "ToBindingSide")],
            vec![chars(
                &[("Capitalization", "SmallCaps")],
                &[],
                vec![
                    content("Page "),
                    ace,
                    El::new("HyperlinkTextSource").with_attr("Self", "h1").with_child(content("link")),
                    El::new("Change").with_attr("ChangeType", "DeletedText").with_child(content("GONE")),
                    El::new("Change").with_attr("ChangeType", "InsertedText").with_child(content(" added")),
                    El::new("Footnote").with_child(para(&[], vec![content("NOTE")])),
                    El::new("TextVariableInstance").with_attr("Self", "v1").with_attr("ResultText", " 2026"),
                ],
            )],
        )],
    ));
    p.stories.push(story("st5", vec![para(&[], vec![content("never shown")])]));
    let (doc, w) = import(&p.bytes());
    let expect = [
        ("IDML special characters", 1),
        ("IDML footnotes", 1),
        ("IDML tracked changes", 2),
        ("IDML hyperlinks", 1),
        ("IDML text variables", 1),
        ("IDML drop caps", 1),
        ("IDML alignment toward or away from the spine", 1),
        ("IDML small caps", 1),
        ("IDML text wrap", 1),
        ("IDML type on a path", 1),
        ("IDML text frames whose story the package lacks", 1),
        ("IDML stories that no text frame shows", 1),
    ];
    for (prefix, n) in expect {
        assert_eq!(count(&w, prefix), Some(n), "{prefix}: {w:#?}");
    }
    let t = texts(&doc);
    assert_eq!(t.len(), 2, "the frame without its story stays, empty");
    assert_eq!(text_of(&t[0]).plain_text(), "Page link added 2026");
    assert_eq!(text_of(&t[1]).plain_text(), "");
}

/// A text frame inside a group takes the group's transform, and frames of one story whose links
/// do not agree are threaded in page order and counted.
#[test]
fn grouped_frames_are_placed_and_disagreeing_links_are_threaded_in_page_order() {
    let g = item(
        "Group",
        "g1",
        &[("ItemTransform", "1 0 0 1 10 20")],
        None,
        vec![
            frame("a", "st1", [-346.0, -256.0, -326.0, -156.0], &[("NextTextFrame", "b")], vec![]),
            // "b" does not name "a" back.
            frame("b", "st1", [-300.0, -256.0, -280.0, -156.0], &[], vec![]),
        ],
    );
    let mut p = letter(vec![g]);
    p.stories.push(story("st1", vec![para(&[], vec![content("one story")])]));
    let (s, r) = open(&p.bytes());
    let doc = &s.doc().unwrap().doc;
    let t = texts(doc);
    let b = text_of(&t[0]).area_frame().unwrap().control_bounds().unwrap();
    assert!(close(b, Rect::new(60.0, 70.0, 160.0, 90.0)), "{b:?}");
    assert_eq!(doc.text_threads.len(), 1);
    assert_eq!(count(&warnings_of(&r), "IDML threaded text frames whose links did not agree"), Some(1));
    let all_text: String = doc.text_threads[0].iter().filter_map(|id| doc.node(*id)).map(|n| text_of(n).plain_text()).collect();
    assert_eq!(all_text.split_whitespace().collect::<Vec<_>>(), ["one", "story"]);
}

/// Damaged text values (sizes, leading and tracking that are not numbers or out of range, a
/// story that refers to itself as its style's base) open as the defaults, never as values past
/// the type's ranges.
#[test]
fn damaged_text_values_open_within_range() {
    let mut p = letter(vec![frame("t1", "st1", [-346.0, -256.0, -246.0, -56.0], &[], vec![])]);
    p.para_styles.push(with_props(
        El::new("ParagraphStyle").with_attr("Self", "ParagraphStyle/Loop").with_attr("PointSize", "1e400"),
        vec![El::new("BasedOn").with_attr("type", "object").with_text("ParagraphStyle/Loop")],
    ));
    p.stories.push(story(
        "st1",
        vec![para(
            &[("AppliedParagraphStyle", "ParagraphStyle/Loop")],
            vec![chars(&[("Tracking", "NaN"), ("HorizontalScale", "-5"), ("BaselineShift", "1e9")], &[("Leading", "-3")], vec![content("x\u{0}y")])],
        )],
    ));
    let (doc, _) = import(&p.bytes());
    let obj = text_of(&texts(&doc)[0]).clone();
    let st = &obj.runs[0].style;
    assert!(st.size > 0.0 && st.size <= 1296.0);
    assert!(st.tracking.is_finite() && st.h_scale > 0.0 && st.baseline_shift.abs() <= 1296.0 && st.leading.is_none_or(|l| l > 0.0), "{st:?}");
    assert_eq!(obj.plain_text(), "xy", "control characters are left out");
}

/// A package DesignCraft's exporter wrote (`designcraft-text.idml`, see `ASSETS.md`): the
/// threaded body story flows from page 1 into page 2 with the heading's size, colour and
/// centring, the caption keeps its own frame, and the styles DesignCraft writes, based on its
/// built-in paragraph style by name, give the font and the size of the rest.
#[test]
fn a_package_designcraft_wrote_opens_with_its_threaded_text() {
    let bytes = include_bytes!("../../../tests/fixtures/idml/designcraft-text.idml");
    let (s, r) = open(bytes);
    let doc = &s.doc().unwrap().doc;
    let t = texts(doc);
    assert_eq!(t.len(), 3, "{:#?}", warnings_of(&r));
    assert_eq!(doc.text_threads.len(), 1);
    let thread: Vec<&vectorcraft_doc::TextObject> = doc.text_threads[0].iter().filter_map(|id| doc.node(*id)).map(text_of).collect();
    assert_eq!(thread.len(), 2);
    let story: String = thread.iter().map(|t| t.plain_text()).collect();
    assert!(story.starts_with("Heading\nword0 word1"), "{story:?}");
    assert!(story.trim_end().ends_with("word79"), "{story:?}");
    assert!(!thread[1].plain_text().is_empty(), "the body continues on page 2");
    // The frames lie on their pages: the first on the first artboard, the second on the second.
    let on = |t: &vectorcraft_doc::TextObject, a: usize| doc.artboards[a].rect.contains(t.area_frame().unwrap().control_bounds().unwrap().center());
    assert!(on(thread[0], 0) && on(thread[1], 1));
    let head = &thread[0].runs[0].style;
    let body = &thread[0].runs.last().unwrap().style;
    assert!(head.size > body.size, "{head:?} {body:?}");
    // New documents have an "Ocean" gradient, so the package's Ocean colour takes a number.
    assert!(matches!(&head.fill, Paint::Solid { swatch: Some(n), .. } if n.starts_with("Ocean")), "{:?}", head.fill);
    assert_eq!(thread[0].para_at(0).justify, vectorcraft_doc::Justify::Center);
    assert_eq!(body.font_family, "Source Serif 4", "the font of DesignCraft's built-in paragraph style");
    assert_eq!(body.size, 12.0);
    let caption = t.iter().map(|n| text_of(n)).find(|t| t.plain_text() == "Caption");
    assert!(caption.is_some());
}

/// Story text is read up to the import's limit of characters; the rest is left out and the
/// warnings say so.
#[test]
fn story_text_past_the_limit_is_left_out_and_named() {
    let mut p = letter(vec![frame("t1", "st1", [-346.0, -256.0, -246.0, -56.0], &[], vec![])]);
    let long = "x".repeat(super::idml::MAX_CHARS + 10);
    p.stories.push(story("st1", vec![para(&[], vec![content(&long), br(), content("after")])]));
    let (doc, w) = import(&p.bytes());
    let t = texts(&doc);
    let kept = text_of(&t[0]).plain_text().chars().count();
    assert!(kept <= super::idml::MAX_CHARS && kept > 0, "{kept}");
    assert!(count(&w, "IDML content past the import limits").is_some(), "{w:#?}");
}

// ---------- review R6 ----------

/// Many items applying the last of a long `BasedOn` chain of large object styles open with the
/// paint the far end of the chain gives, and an item's own value still wins over the chain.
/// Reading the chain is not paid again for every item (it was: copying and searching every style
/// of the chain for each item made such a small package take hours to open).
#[test]
fn many_items_on_a_long_chain_of_large_object_styles_open_in_reasonable_work() {
    const STYLES: usize = 32;
    const ATTRS: usize = 1000;
    const ITEMS: usize = 20_000;
    let mut items: Vec<El> =
        (0..ITEMS).map(|i| rect(&format!("r{i}"), [0.0, 0.0, 10.0, 10.0], &[("AppliedObjectStyle", "ObjectStyle/o31")])).collect();
    items.push(rect("own", [0.0, 0.0, 10.0, 10.0], &[("AppliedObjectStyle", "ObjectStyle/o31"), ("StrokeWeight", "3")]));
    let mut p = letter(items);
    for i in 0..STYLES {
        let mut s = El::new("ObjectStyle").with_attr("Self", format!("ObjectStyle/o{i}")).with_attr("Name", format!("o{i}"));
        for k in 0..ATTRS {
            s = s.with_attr(&format!("Unread{k}"), "1");
        }
        if i == 0 {
            s = s.with_attr("FillColor", "Color/Black").with_attr("StrokeColor", "Color/Black").with_attr("StrokeWeight", "5");
        }
        let based = if i == 0 { vec![] } else { vec![craft_idml::prop("BasedOn", "object", &format!("ObjectStyle/o{}", i - 1))] };
        p.object_styles.push(with_props(s, based));
    }
    let (doc, _) = import(&p.bytes());
    let p = paths(&doc);
    assert_eq!(p.len(), ITEMS + 1);
    assert!(p.iter().all(|n| fill(n).is_some()), "every item takes the chain's fill");
    assert_eq!(stroke(&p[0]).unwrap().width, 5.0, "the weight comes from the far end of the chain");
    assert_eq!(stroke(&p[ITEMS]).unwrap().width, 3.0, "the item's own weight wins");
}

/// When the scan of the stories for tables stops at its limit, the warnings say content may have
/// been left out rather than saying nothing about tables the scan did not reach.
#[test]
fn a_table_past_the_story_scan_limit_is_not_left_out_silently() {
    let mut p = letter(vec![frame("t1", "st1", [-346.0, -256.0, -246.0, -56.0], &[], vec![])]);
    // The scan takes the last children first: the table is the last element it would reach.
    let mut children = vec![El::new("Table").with_attr("Self", "tb")];
    children.extend((0..1_000_010).map(|_| El::new("Properties")));
    let mut st = El::new("Story").with_attr("Self", "st1");
    for c in children {
        st.push(c);
    }
    p.stories.push(st);
    let (_, w) = import(&p.bytes());
    assert!(count(&w, "IDML tables were left out").is_some() || count(&w, "IDML content past the import limits").is_some(), "{w:#?}");
}

/// A small package whose character ranges each apply the last of a long `BasedOn` chain of large
/// character styles opens with all its text: resolving the chain does not cost each range the
/// whole chain again (it did: copying and searching every style of the chain for every range
/// made such a package take hours).
#[test]
fn many_ranges_on_a_long_chain_of_large_styles_open_in_reasonable_work() {
    const STYLES: usize = 32;
    const ATTRS: usize = 1000;
    const RANGES: usize = 20_000;
    let mut p = letter(vec![frame("t1", "st1", [-346.0, -256.0, -246.0, -56.0], &[], vec![])]);
    for i in 0..STYLES {
        let mut s = El::new("CharacterStyle").with_attr("Self", format!("CharacterStyle/c{i}")).with_attr("Name", format!("c{i}"));
        for k in 0..ATTRS {
            s = s.with_attr(&format!("Unread{k}"), "1");
        }
        if i == 0 {
            s = s.with_attr("PointSize", "20");
        }
        let based =
            if i == 0 { vec![] } else { vec![El::new("BasedOn").with_attr("type", "object").with_text(format!("CharacterStyle/c{}", i - 1))] };
        p.char_styles.push(with_props(s, based));
    }
    let last = format!("CharacterStyle/c{}", STYLES - 1);
    let ranges: Vec<El> = (0..RANGES).map(|_| chars(&[("AppliedCharacterStyle", last.as_str())], &[], vec![content("a")])).collect();
    p.stories.push(story("st1", vec![para(&[], ranges)]));
    let (doc, _) = import(&p.bytes());
    let obj = text_of(&texts(&doc)[0]).clone();
    assert_eq!(obj.plain_text().chars().count(), RANGES, "every range's text is kept");
    assert_eq!(obj.runs[0].style.size, 20.0, "the size comes from the far end of the chain");
}

/// A text frame takes the frame options its object style chain gives, and its own
/// `TextFramePreference` wins for each option it sets.
#[test]
fn frame_options_come_from_the_frame_then_its_object_styles() {
    let style_pref = El::new("TextFramePreference").with_attr("TextColumnCount", "4").with_attr("TextColumnGutter", "20");
    let own = El::new("TextFramePreference").with_attr("TextColumnCount", "2");
    let style = El::new("ObjectStyle").with_attr("Self", "ObjectStyle/Cols").with_attr("Name", "Cols").with_child(style_pref);
    let mut p = letter(vec![
        frame("t1", "st1", [-346.0, -256.0, -246.0, -56.0], &[("AppliedObjectStyle", "ObjectStyle/Cols")], vec![]),
        frame("t2", "st2", [-200.0, -256.0, -100.0, -56.0], &[("AppliedObjectStyle", "ObjectStyle/Cols")], vec![own]),
    ]);
    p.object_styles.push(style);
    p.stories.push(story("st1", vec![para(&[], vec![content("a")])]));
    p.stories.push(story("st2", vec![para(&[], vec![content("b")])]));
    let (doc, _) = import(&p.bytes());
    let t = texts(&doc);
    let a = &text_of(&t[0]).area;
    assert_eq!((a.columns, a.gutter), (4, 20.0), "the style's options");
    let b = &text_of(&t[1]).area;
    assert_eq!((b.columns, b.gutter), (2, 20.0), "the frame's own column count, the style's gutter");
}
