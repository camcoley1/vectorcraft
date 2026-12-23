//! Lottie export: the file read back with craft-lottie (geometry, paint, layers, masks,
//! transforms), each kind of loss counted, the artboard choice, empty, large and deeply nested
//! documents, and the document and the file drawn to pixels and compared.
#![cfg(feature = "lottie")]

use std::sync::Arc;

use craft_geom::{Affine, FillRule, PathData, Point, Rect, shapes};
use craft_lottie::model::{Asset, Transform};
use craft_lottie::{Animation, Bezier, Layer, LayerContent, Shape, ShapeKind};
use serde_json::{Value, json};
use vectorcraft_color::{BlendMode, Color, Gradient, GradientGeom, GradientKind, GradientPaint, GradientSpread, GradientStop, Paint};
use vectorcraft_doc::{
    Appearance, AppearanceItem, Artboard, Document, FillLayer, ImageBlob, ImageObject, LineCap, LineJoin, Node, NodeId, NodeKind, StrokeLayer,
};

use super::lottie::{Loss, beziers, mask_modes};
use super::*;

const RED: Color = Color::Rgb { r: 1.0, g: 0.0, b: 0.0 };
const BLUE: Color = Color::Rgb { r: 0.0, g: 0.0, b: 1.0 };
const GREEN: Color = Color::Rgb { r: 0.0, g: 0.5, b: 0.0 };

fn appearance(fill: Paint, stroke: Option<(Paint, f64)>) -> Appearance {
    let mut items = vec![AppearanceItem::Fill(FillLayer::new(fill))];
    if let Some((p, w)) = stroke {
        items.push(AppearanceItem::Stroke(StrokeLayer::new(p, w)));
    }
    Appearance { items, ..Default::default() }
}

fn path(d: &mut Document, p: PathData, fill: Paint, stroke: Option<(Paint, f64)>) -> Node {
    Node::path(d.alloc_id(), p, appearance(fill, stroke))
}

fn group(d: &mut Document, children: Vec<Node>) -> Node {
    Node::group(d.alloc_id(), children.into_iter().map(Arc::new).collect())
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> PathData {
    shapes::rectangle(Rect::new(x, y, x + w, y + h))
}

/// A document with one 200 × 100 artboard at (`x`, `y`) and `art` on its one layer.
fn doc_at(x: f64, y: f64, art: impl FnOnce(&mut Document) -> Vec<Node>) -> Document {
    let mut d = Document::new(200.0, 100.0);
    d.artboards[0].rect = Rect::new(x, y, x + 200.0, y + 100.0);
    let nodes = art(&mut d);
    let layer = d.layers[0].id;
    for n in nodes {
        d.insert(Some(layer), usize::MAX, n).unwrap();
    }
    d
}

fn session(d: Document) -> Session {
    let mut s = Session::new();
    s.add_document(d, None);
    s
}

fn export(s: &mut Session, p: Value) -> (Value, Animation) {
    let r = s.execute("document.exportLottie", &p).unwrap();
    let bytes = vectorcraft_format::base64_decode(r["dataBase64"].as_str().unwrap()).unwrap();
    (r, Animation::read(&bytes).unwrap())
}

fn count(r: &Value, kind: Loss) -> u64 {
    r["losses"].as_array().unwrap().iter().find(|l| l["kind"] == kind.id()).map_or(0, |l| l["count"].as_u64().unwrap())
}

/// The value of a fixed property.
fn val(a: &Option<craft_lottie::Animated>) -> Vec<f64> {
    craft_lottie::nums(&a.as_ref().unwrap().0["k"]).unwrap()
}

/// The matrix a transform stands for, as the Lottie specification composes it (anchor, scale,
/// skew along x with axis 0, rotation clockwise, position).
fn matrix(t: &Transform) -> Affine {
    let get = |a: &Option<craft_lottie::Animated>, d: Vec<f64>| a.as_ref().map_or(d, |a| craft_lottie::nums(&a.0["k"]).unwrap());
    let (p, s, a) = (get(&t.position, vec![0.0, 0.0]), get(&t.scale, vec![100.0, 100.0]), get(&t.anchor, vec![0.0, 0.0]));
    let r = get(&t.rotation, vec![0.0])[0];
    let sk = get(&t.skew, vec![0.0])[0];
    Affine::translate((p[0], p[1]))
        * Affine::rotate(r.to_radians())
        * Affine::new([1.0, 0.0, (-sk.to_radians()).tan(), 1.0, 0.0, 0.0])
        * Affine::scale_non_uniform(s[0] / 100.0, s[1] / 100.0)
        * Affine::translate((-a[0], -a[1]))
}

fn opacity(t: &Transform) -> f64 {
    t.opacity.as_ref().map_or(100.0, |o| craft_lottie::nums(&o.0["k"]).unwrap()[0]) / 100.0
}

fn items(s: &Shape) -> &[Shape] {
    match &s.kind {
        ShapeKind::Group(g) => g.items.as_deref().unwrap(),
        _ => &[],
    }
}

/// A shape item's group transform.
fn group_transform(items: &[Shape]) -> Option<&Transform> {
    items.iter().find_map(|i| if let ShapeKind::Transform(t) = &i.kind { Some(&**t) } else { None })
}

fn asset<'a>(a: &'a Animation, id: &str) -> &'a Asset {
    a.asset(id).unwrap()
}

/// Every path of `a`, with its points in composition coordinates, and the style items of its
/// group, in drawing order (bottom first).
fn drawn(a: &Animation) -> Vec<(Vec<Bezier>, Vec<Shape>)> {
    fn layers(a: &Animation, ls: &[Layer], m: Affine, out: &mut Vec<(Vec<Bezier>, Vec<Shape>)>) {
        for l in ls.iter().rev() {
            let m = m * matrix(l.transform.as_ref().unwrap());
            match &l.content {
                LayerContent::Shape(s) => shapes(s, m, out),
                LayerContent::Precomp(p) => layers(a, asset(a, p.ref_id.as_deref().unwrap()).layers.as_deref().unwrap(), m, out),
                _ => {}
            }
        }
    }
    fn shapes(s: &[Shape], m: Affine, out: &mut Vec<(Vec<Bezier>, Vec<Shape>)>) {
        let m = m * group_transform(s).map_or(Affine::IDENTITY, matrix);
        let paths: Vec<Bezier> = s
            .iter()
            .filter_map(|i| if let ShapeKind::Path(p) = &i.kind { Bezier::from_json(&p.path.as_ref().unwrap().0["k"], false) } else { None })
            .map(|b| moved(&b, m))
            .collect();
        let styles: Vec<Shape> = s
            .iter()
            .filter(|i| matches!(i.kind, ShapeKind::Fill(_) | ShapeKind::Stroke(_) | ShapeKind::GradientFill(_) | ShapeKind::GradientStroke(_)))
            .cloned()
            .collect();
        for g in s.iter().rev() {
            if let ShapeKind::Group(g) = &g.kind {
                shapes(g.items.as_deref().unwrap(), m, out);
            }
        }
        if !paths.is_empty() {
            out.push((paths, styles));
        }
    }
    let mut out = Vec::new();
    layers(a, a.layers.as_deref().unwrap(), Affine::IDENTITY, &mut out);
    out
}

fn moved(b: &Bezier, m: Affine) -> Bezier {
    let pt = |v: [f64; 2]| m * Point::new(v[0], v[1]);
    let mut out = Bezier { closed: b.closed, ..Default::default() };
    for i in 0..b.vertices.len() {
        let p = pt(b.vertices[i]);
        let (h_in, h_out) = (
            pt([b.vertices[i][0] + b.in_tangents[i][0], b.vertices[i][1] + b.in_tangents[i][1]]),
            pt([b.vertices[i][0] + b.out_tangents[i][0], b.vertices[i][1] + b.out_tangents[i][1]]),
        );
        out.vertices.push([p.x, p.y]);
        out.in_tangents.push([h_in.x - p.x, h_in.y - p.y]);
        out.out_tangents.push([h_out.x - p.x, h_out.y - p.y]);
    }
    out
}

fn same_points(a: &[[f64; 2]], b: &[[f64; 2]]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(p, q)| (p[0] - q[0]).abs() < 1e-4 && (p[1] - q[1]).abs() < 1e-4)
}

#[test]
fn paths_fills_and_strokes_read_back_on_the_artboard() {
    // The artboard is away from the origin: the file's origin is its top-left corner.
    let d = doc_at(300.0, 50.0, |d| {
        let mut n = path(d, rect(320.0, 60.0, 50.0, 30.0), Paint::solid(RED), Some((Paint::solid(BLUE), 4.0)));
        if let Some(AppearanceItem::Stroke(st)) = n.appearance.items.get_mut(1) {
            st.cap = LineCap::Round;
            st.join = LineJoin::Bevel;
            st.miter_limit = 7.0;
            st.dash = Some(vectorcraft_doc::Dash { pattern: vec![6.0], offset: 2.0, align_corners: false });
        }
        n.name = Some("Box".into());
        vec![n]
    });
    let src = d.layers[0].children().unwrap()[0].clone();
    let mut s = session(d);
    let (r, a) = export(&mut s, json!({}));
    assert_eq!(r["format"], "lottie");
    assert!(r["losses"].as_array().unwrap().is_empty(), "{r}");
    assert_eq!((a.width, a.height, a.in_point, a.out_point, a.frame_rate), (Some(200.0), Some(100.0), Some(0.0), Some(1.0), Some(30.0)));
    let drawn = drawn(&a);
    assert_eq!(drawn.len(), 1);
    let (paths, styles) = &drawn[0];
    let want = beziers(src.path_data().unwrap(), Affine::translate((-300.0, -50.0)));
    assert!(paths[0].closed && same_points(&paths[0].vertices, &want[0].vertices), "{paths:?}");
    // The stroke is drawn over the fill: Lottie paints the later style first.
    let [stroke, fill] = &styles[..] else { panic!("{styles:?}") };
    let ShapeKind::Fill(f) = &fill.kind else { panic!() };
    assert_eq!(val(&f.color)[..3], [1.0, 0.0, 0.0]);
    let ShapeKind::Stroke(st) = &stroke.kind else { panic!() };
    assert_eq!(val(&st.color)[..3], [0.0, 0.0, 1.0]);
    assert_eq!((val(&st.width), st.cap, st.join, st.miter_limit), (vec![4.0], Some(2), Some(3), Some(7.0)));
    // An odd dash pattern repeats: dash 6, gap 6, then the offset.
    let dashes: Vec<(String, f64)> = st.dashes.as_ref().unwrap().iter().map(|d| (d.kind.clone().unwrap(), val(&d.length)[0])).collect();
    assert_eq!(dashes, [("d".to_string(), 6.0), ("g".to_string(), 6.0), ("o".to_string(), 2.0)]);
    // The object's group keeps its name.
    let LayerContent::Shape(top) = &a.layers.as_ref().unwrap()[0].content else { panic!() };
    assert_eq!(items(&top[0])[0].name.as_deref(), Some("Box"));
}

#[test]
fn holes_keep_their_fill_rule_and_clips_subtract_them() {
    let ring = PathData::new(rect(10.0, 10.0, 80.0, 80.0).subpaths.into_iter().chain(rect(30.0, 30.0, 40.0, 40.0).subpaths).collect());
    let d = doc_at(0.0, 0.0, |d| {
        let mut n = path(d, ring.clone(), Paint::solid(RED), None);
        if let NodeKind::Path { rule, .. } = &mut n.kind {
            *rule = FillRule::EvenOdd;
        }
        vec![n]
    });
    let mut s = session(d);
    let (_, a) = export(&mut s, json!({}));
    let (paths, styles) = &drawn(&a)[0];
    assert_eq!(paths.len(), 2, "both parts of the path");
    let ShapeKind::Fill(f) = &styles[0].kind else { panic!() };
    assert_eq!(f.rule, Some(2));

    // As a clipping path: the outside is added and the hole subtracted, whichever the rule.
    for rule in [FillRule::EvenOdd, FillRule::NonZero] {
        let parts = beziers(&ring, Affine::IDENTITY);
        // Turn the hole the other way, as a nonzero hole is drawn.
        let mut parts = parts;
        if rule == FillRule::NonZero {
            let h = &mut parts[1];
            h.vertices.reverse();
            h.in_tangents.reverse();
            h.out_tangents.reverse();
            std::mem::swap(&mut h.in_tangents, &mut h.out_tangents);
        }
        assert_eq!(mask_modes(&parts, rule), [(0, true), (1, false)], "{rule:?}");
    }
    // Two separate parts are both added; a part inside another turning the same way adds nothing
    // under nonzero.
    let apart = beziers(
        &PathData::new(rect(0.0, 0.0, 10.0, 10.0).subpaths.into_iter().chain(rect(20.0, 0.0, 10.0, 10.0).subpaths).collect()),
        Affine::IDENTITY,
    );
    assert_eq!(mask_modes(&apart, FillRule::NonZero), [(0, true), (1, true)]);
    assert_eq!(mask_modes(&beziers(&ring, Affine::IDENTITY), FillRule::NonZero), [(0, true)]);
}

#[test]
fn gradients_keep_their_vector_stops_and_focal_point() {
    let linear = GradientPaint {
        geom: Some(GradientGeom { start: Point::new(10.0, 10.0), end: Point::new(90.0, 10.0), aspect: 1.0, focal: None }),
        ..GradientPaint::new(Gradient::new(
            GradientKind::Linear,
            vec![GradientStop::new(0.0, RED), GradientStop { opacity: 0.5, ..GradientStop::new(1.0, BLUE) }],
        ))
    };
    let radial = GradientPaint {
        geom: Some(GradientGeom { start: Point::new(150.0, 50.0), end: Point::new(190.0, 50.0), aspect: 1.0, focal: Some(Point::new(150.0, 70.0)) }),
        ..GradientPaint::new(Gradient::new(GradientKind::Radial, vec![GradientStop::new(0.0, GREEN), GradientStop::new(1.0, BLUE)]))
    };
    let d = doc_at(0.0, 0.0, |d| {
        vec![
            path(d, rect(10.0, 10.0, 80.0, 80.0), Paint::Gradient(Box::new(linear.clone())), None),
            path(d, rect(110.0, 10.0, 80.0, 80.0), Paint::solid(RED), Some((Paint::Gradient(Box::new(radial.clone())), 6.0))),
        ]
    });
    let mut s = session(d);
    let (r, a) = export(&mut s, json!({}));
    assert!(r["losses"].as_array().unwrap().is_empty(), "{r}");
    let drawn = drawn(&a);
    let ShapeKind::GradientFill(g) = &drawn[0].1[0].kind else { panic!("{:?}", drawn[0].1) };
    assert_eq!((g.gradient_type, val(&g.start), val(&g.end)), (Some(1), vec![10.0, 10.0], vec![90.0, 10.0]));
    let stops = craft_lottie::Gradient::from_flat(&g.colors.as_ref().unwrap().stops.as_ref().unwrap().0["k"], 2).unwrap();
    assert_eq!(stops.colors.len(), 2);
    assert!(stops.opacities.last().unwrap().1 < stops.opacities[0].1, "the translucent end stop: {stops:?}");
    let ShapeKind::GradientStroke(g) = &drawn[1].1[0].kind else { panic!("{:?}", drawn[1].1) };
    assert_eq!((g.gradient_type, val(&g.start), val(&g.width)), (Some(2), vec![150.0, 50.0], vec![6.0]));
    // The focal point is halfway out, a quarter turn clockwise from the vector.
    assert!((val(&g.highlight_length)[0] - 50.0).abs() < 1e-6 && (val(&g.highlight_angle)[0] - 90.0).abs() < 1e-6);
}

#[test]
fn layers_groups_names_visibility_and_opacity() {
    let mut d = doc_at(0.0, 0.0, |d| {
        let a = path(d, rect(10.0, 10.0, 20.0, 20.0), Paint::solid(RED), None);
        let mut b = path(d, rect(40.0, 10.0, 20.0, 20.0), Paint::solid(BLUE), None);
        b.visible = false;
        let mut inner = group(d, vec![a, b]);
        inner.name = Some("Inner".into());
        let mut outer = group(d, vec![inner]);
        outer.name = Some("Outer".into());
        outer.opacity = 0.5;
        vec![outer]
    });
    let id = d.add_layer(Some("Hidden layer"));
    let n = path(&mut d, rect(0.0, 0.0, 5.0, 5.0), Paint::solid(GREEN), None);
    d.insert(Some(id), 0, n).unwrap();
    Arc::make_mut(&mut d.layers[1]).visible = false;
    let mut s = session(d);
    let (_, a) = export(&mut s, json!({}));
    let layers = a.layers.as_ref().unwrap();
    // The topmost layer first.
    let names: Vec<_> = layers.iter().map(|l| (l.name.clone().unwrap(), l.hidden == Some(true))).collect();
    assert_eq!(names, [("Hidden layer".to_string(), true), ("Layer 1".to_string(), false)]);
    let LayerContent::Shape(top) = &layers[1].content else { panic!() };
    let outer = &items(&top[0])[0];
    assert_eq!(outer.name.as_deref(), Some("Outer"));
    assert!((opacity(group_transform(items(outer)).unwrap()) - 0.5).abs() < 1e-9);
    let inner = &items(outer)[0];
    assert_eq!(inner.name.as_deref(), Some("Inner"));
    // Paint order: the second object is above the first, so it comes first; it is hidden.
    let hidden: Vec<_> = items(inner).iter().filter(|i| matches!(i.kind, ShapeKind::Group(_))).map(|i| i.hidden == Some(true)).collect();
    assert_eq!(hidden, [true, false]);
}

#[test]
fn clipping_masks_become_layer_masks_on_the_clipped_art() {
    let d = doc_at(100.0, 0.0, |d| {
        let mut clip = path(d, shapes::ellipse(Rect::new(110.0, 10.0, 190.0, 90.0)), Paint::None, None);
        if let NodeKind::Path { clipping, .. } = &mut clip.kind {
            *clipping = true;
        }
        let art = path(d, rect(100.0, 0.0, 200.0, 100.0), Paint::solid(RED), None);
        let mut g = group(d, vec![clip, art]);
        if let NodeKind::Group { clip, .. } = &mut g.kind {
            *clip = true;
        }
        g.name = Some("Clipped".into());
        vec![g]
    });
    let ellipse = beziers(&shapes::ellipse(Rect::new(110.0, 10.0, 190.0, 90.0)), Affine::translate((-100.0, 0.0)));
    let mut s = session(d);
    let (r, a) = export(&mut s, json!({}));
    assert!(r["losses"].as_array().unwrap().is_empty(), "{r}");
    // Layer 1 is a precomposition (it holds a layer) whose layer is the clip group's.
    let top = &a.layers.as_ref().unwrap()[0];
    let LayerContent::Precomp(p) = &top.content else { panic!("{top:?}") };
    let clipped = &asset(&a, p.ref_id.as_deref().unwrap()).layers.as_ref().unwrap()[0];
    assert_eq!(clipped.name.as_deref(), Some("Clipped"));
    let masks = clipped.masks.as_ref().unwrap();
    assert_eq!((masks.len(), masks[0].mode.as_deref(), clipped.has_mask), (1, Some("a"), Some(true)));
    // With its expansion, which lottie-web's SVG renderer needs to draw the layer at all.
    assert_eq!(val(&masks[0].expansion), [0.0]);
    let mask = Bezier::from_json(&masks[0].path.as_ref().unwrap().0["k"], false).unwrap();
    assert!(same_points(&mask.vertices, &ellipse[0].vertices), "the mask is the ellipse on the artboard");
    // The clipping path itself is not drawn; the clipped rectangle is.
    assert_eq!(drawn(&a).len(), 1);
}

#[test]
fn turned_symbols_keep_their_transform_and_scaled_ones_are_placed() {
    let mut s = Session::new();
    s.execute("file.new", &json!({"width": 200, "height": 100})).unwrap();
    let id = s.execute("shape.rectangle", &json!({"x": 0, "y": 0, "width": 20, "height": 10})).unwrap()["id"].as_u64().unwrap();
    s.execute("stroke.set", &json!({"ids": [id], "weight": 2})).unwrap();
    let inst = s.execute("symbol.new", &json!({"name": "Bar", "ids": [id]})).unwrap()["id"].as_u64().unwrap();
    let turned = Affine::translate((100.0, 50.0)) * Affine::rotate(30f64.to_radians());
    let set_xf = |s: &mut Session, m: Affine| {
        let d = Arc::make_mut(&mut s.doc_mut().unwrap().doc);
        if let NodeKind::SymbolInstance { xf, .. } = &mut d.node_mut(NodeId(inst)).unwrap().kind {
            *xf = m;
        }
    };
    set_xf(&mut s, turned);
    let (r, a) = export(&mut s, json!({}));
    assert!(r["losses"].as_array().unwrap().is_empty(), "{r}");
    let LayerContent::Shape(top) = &a.layers.as_ref().unwrap()[0].content else { panic!() };
    let instance = &items(&top[0])[0];
    let m = matrix(group_transform(items(instance)).unwrap());
    assert!(m.as_coeffs().iter().zip(turned.as_coeffs()).all(|(x, y)| (x - y).abs() < 1e-6), "{m:?} {turned:?}");
    // Scaled: placed as the canvas places it; the stroke keeps its weight.
    set_xf(&mut s, Affine::translate((100.0, 50.0)) * Affine::scale_non_uniform(3.0, 1.0));
    let (_, a) = export(&mut s, json!({}));
    let drawn = drawn(&a);
    let (paths, styles) = &drawn[0];
    let xs: Vec<f64> = paths[0].vertices.iter().map(|v| v[0]).collect();
    let width = xs.iter().cloned().fold(f64::MIN, f64::max) - xs.iter().cloned().fold(f64::MAX, f64::min);
    assert!((width - 60.0).abs() < 1e-6, "three times as wide: {width}");
    let ShapeKind::Stroke(st) = &styles[0].kind else { panic!("{styles:?}") };
    assert_eq!(val(&st.width), [2.0]);
}

#[test]
fn transforms_written_are_the_matrices_given() {
    for m in [
        Affine::IDENTITY,
        Affine::translate((5.0, -7.0)),
        Affine::rotate(1.0) * Affine::scale_non_uniform(2.0, 0.5),
        Affine::new([1.0, 0.3, 0.8, 1.2, 4.0, 5.0]),
        Affine::new([-1.0, 0.0, 0.0, 1.0, 0.0, 0.0]),
        Affine::new([0.0, 2.0, -3.0, 0.0, 1.0, 1.0]),
    ] {
        let back = matrix(&super::lottie::transform(m, 1.0));
        for (x, y) in m.as_coeffs().into_iter().zip(back.as_coeffs()) {
            assert!((x - y).abs() < 1e-5, "{m:?} → {back:?}");
        }
    }
}

#[test]
fn blend_modes_put_the_object_on_a_layer_of_its_own() {
    let d = doc_at(0.0, 0.0, |d| {
        let a = path(d, rect(10.0, 10.0, 50.0, 50.0), Paint::solid(RED), None);
        let mut b = path(d, rect(30.0, 30.0, 50.0, 50.0), Paint::solid(BLUE), None);
        b.blend = BlendMode::Multiply;
        let c = path(d, rect(50.0, 50.0, 50.0, 40.0), Paint::solid(GREEN), None);
        vec![a, b, c]
    });
    let mut s = session(d);
    let (_, a) = export(&mut s, json!({}));
    let LayerContent::Precomp(p) = &a.layers.as_ref().unwrap()[0].content else { panic!() };
    let inner = asset(&a, p.ref_id.as_deref().unwrap()).layers.as_ref().unwrap();
    // Top first: the green square's shape layer, the multiplied square's, the red square's.
    let modes: Vec<_> = inner.iter().map(|l| l.blend_mode.unwrap_or(0)).collect();
    assert_eq!(modes, [0, 1, 0]);
    let fills: Vec<_> =
        drawn(&a).iter().map(|(_, st)| if let ShapeKind::Fill(f) = &st[0].kind { val(&f.color)[..3].to_vec() } else { vec![] }).collect();
    assert_eq!(fills, [vec![1.0, 0.0, 0.0], vec![0.0, 0.0, 1.0], vec![0.0, 0.5, 0.0]], "paint order kept");
}

#[test]
fn each_kind_of_loss_is_counted() {
    let mut s = Session::new();
    s.execute("file.new", &json!({"width": 400, "height": 300})).unwrap();
    let rect_at =
        |s: &mut Session, x: f64| s.execute("shape.rectangle", &json!({"x": x, "y": 10, "width": 30, "height": 30})).unwrap()["id"].as_u64().unwrap();
    s.execute("text.create", &json!({"x": 10, "y": 200, "text": "Hi"})).unwrap();
    let mesh = rect_at(&mut s, 10.0);
    s.execute("object.mesh.create", &json!({"ids": [mesh]})).unwrap();
    let shadow = rect_at(&mut s, 50.0);
    s.execute("appearance.addEffect", &json!({"effect": "stylize.dropShadow", "ids": [shadow]})).unwrap();
    let inside = rect_at(&mut s, 90.0);
    s.execute("stroke.set", &json!({"ids": [inside], "weight": 4, "align": "inside"})).unwrap();
    let arrow = rect_at(&mut s, 130.0);
    s.execute("stroke.set", &json!({"ids": [arrow], "endArrow": "Arrow"})).unwrap();
    let lens = rect_at(&mut s, 170.0);
    s.execute("stroke.set", &json!({"ids": [lens], "weight": 4, "profile": "lens"})).unwrap();
    let aligned = rect_at(&mut s, 210.0);
    s.execute("stroke.set", &json!({"ids": [aligned], "dash": [4, 2], "alignDashes": true})).unwrap();
    let cmyk = rect_at(&mut s, 250.0);
    s.execute("paint.setFill", &json!({"ids": [cmyk], "color": {"c": 0, "m": 100, "y": 0, "k": 0}})).unwrap();
    let conic = rect_at(&mut s, 290.0);
    s.execute("paint.setFill", &json!({"ids": [conic], "gradient": {"kind": "conic"}})).unwrap();
    // Set straight in the document: a pattern paint, a repeating and an elliptical gradient, an
    // opacity mask, a knockout group with a fill of its own, images too large and missing, a
    // template layer and a clip group clipped by type.
    {
        let d = Arc::make_mut(&mut s.doc_mut().unwrap().doc);
        let layer = d.layers[0].id;
        let add = |d: &mut Document, n: Node| {
            d.insert(Some(layer), usize::MAX, n).unwrap();
        };
        let n = path(d, rect(10.0, 60.0, 30.0, 30.0), Paint::Pattern { pattern: "Dots".into(), xf: Affine::IDENTITY }, None);
        add(d, n);
        let mut g = Gradient::new(GradientKind::Linear, vec![GradientStop::new(0.0, RED), GradientStop::new(1.0, BLUE)]);
        g.spread = GradientSpread::Repeat;
        g.repeats = 3;
        let n = path(d, rect(50.0, 60.0, 30.0, 30.0), Paint::Gradient(Box::new(GradientPaint::new(g))), None);
        add(d, n);
        let ellipse = GradientPaint {
            geom: Some(GradientGeom { start: Point::new(105.0, 75.0), end: Point::new(120.0, 75.0), aspect: 0.5, focal: None }),
            ..GradientPaint::new(Gradient::new(GradientKind::Radial, vec![GradientStop::new(0.0, RED), GradientStop::new(1.0, BLUE)]))
        };
        let n = path(d, rect(90.0, 60.0, 30.0, 30.0), Paint::Gradient(Box::new(ellipse)), None);
        add(d, n);
        let mut masked = path(d, rect(130.0, 60.0, 30.0, 30.0), Paint::solid(RED), None);
        let mask_art = path(d, rect(130.0, 60.0, 15.0, 30.0), Paint::solid(Color::WHITE), None);
        masked.extras_mut().mask = Some(Box::new(vectorcraft_doc::OpacityMask::new(mask_art, false)));
        add(d, masked);
        let a = path(d, rect(170.0, 60.0, 30.0, 30.0), Paint::solid(RED), None);
        let b = path(d, rect(180.0, 70.0, 30.0, 30.0), Paint::solid(BLUE), None);
        let mut knock = group(d, vec![a, b]);
        knock.knockout = vectorcraft_doc::Knockout::On;
        knock.opacity = 0.5;
        knock.appearance.items.push(AppearanceItem::Fill(FillLayer::new(Paint::solid(GREEN))));
        add(d, knock);
        d.images.insert("big".into(), ImageBlob::png(png(2, 2)));
        for (key, w) in [("big", 5000), ("gone", 2)] {
            let im =
                ImageObject { key: key.into(), width: w, height: w, xf: Affine::IDENTITY, link: None, placement: Default::default(), pixels: None };
            let n = Node::new(d.alloc_id(), NodeKind::Image(Box::new(im)));
            add(d, n);
        }
        let t = d.add_layer(Some("Template"));
        if let NodeKind::Layer { template, .. } = &mut d.node_mut(t).unwrap().kind {
            *template = true;
        }
    }
    // The topmost selected object clips the others: the type, made last.
    let under = rect_at(&mut s, 250.0);
    let text = s.execute("text.create", &json!({"x": 250, "y": 100, "text": "Clip"})).unwrap()["id"].as_u64().unwrap();
    s.execute("object.clippingMask.make", &json!({"ids": [text, under]})).unwrap();
    let (r, _) = export(&mut s, json!({}));
    for kind in [
        Loss::Text,
        Loss::Mesh,
        Loss::Pattern,
        Loss::Effect,
        Loss::OpacityMask,
        Loss::Knockout,
        Loss::GroupOpacity,
        Loss::ImageTooLarge,
        Loss::ImageUnavailable,
        Loss::GradientKind,
        Loss::GradientSpread,
        Loss::EllipticalGradient,
        Loss::StrokeAlign,
        Loss::Arrowhead,
        Loss::VariableStroke,
        Loss::AlignedDashes,
        Loss::ConvertedColor,
        Loss::TemplateLayer,
    ] {
        assert!(count(&r, kind) > 0, "{kind:?} counted: {r}");
    }
    // A group's own fill is baked into fills of its members' geometry, as the canvas paints it: it
    // is written, not lost.
    assert_eq!(count(&r, Loss::GroupPaint), 0, "{r}");
    // Type as a clipping path clips by its outlines, as on the canvas: a mask, not a loss.
    assert_eq!(count(&r, Loss::ClipNotPath), 0, "{r}");
    // One warning per kind, naming its count, as other exports report what they leave out.
    let warnings = r["warnings"].as_array().unwrap();
    assert!(warnings.iter().any(|w| w.as_str().unwrap().starts_with(Loss::Text.note())), "{r}");
    let doc = &s.doc().unwrap().doc;
    let mut kinds = Vec::new();
    doc.walk(|n| {
        kinds.push(format!(
            "{}{}",
            serde_json::to_value(&n.kind).ok().and_then(|v| v["type"].as_str().map(str::to_string)).unwrap_or_default(),
            if n.is_clipping_path() { "(clipping)" } else { "" }
        ))
    });
    assert_eq!(count(&r, Loss::Text), 1, "only the type that is not a clipping path: {kinds:?}");
}

fn png(w: u32, h: u32) -> Vec<u8> {
    let img = image::RgbaImage::from_fn(w, h, |x, y| image::Rgba([(x * 255 / w.max(1)) as u8, (y * 255 / h.max(1)) as u8, 128, 255]));
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

#[test]
fn images_are_embedded_on_layers_placed_by_their_transform() {
    let mut d = doc_at(0.0, 0.0, |_| vec![]);
    d.images.insert("pic".into(), ImageBlob::png(png(8, 4)));
    let xf = Affine::translate((20.0, 30.0)) * Affine::scale(5.0);
    let im = ImageObject { key: "pic".into(), width: 8, height: 4, xf, link: None, placement: Default::default(), pixels: None };
    let n = Node::new(d.alloc_id(), NodeKind::Image(Box::new(im.clone())));
    let n2 = Node::new(d.alloc_id(), NodeKind::Image(Box::new(ImageObject { xf: Affine::translate((100.0, 30.0)) * Affine::scale(5.0), ..im })));
    let layer = d.layers[0].id;
    d.insert(Some(layer), usize::MAX, n).unwrap();
    d.insert(Some(layer), usize::MAX, n2).unwrap();
    let mut s = session(d);
    let (r, a) = export(&mut s, json!({}));
    assert!(r["losses"].as_array().unwrap().is_empty(), "{r}");
    let images: Vec<&Asset> = a.assets.as_ref().unwrap().iter().filter(|x| x.path.is_some()).collect();
    assert_eq!(images.len(), 1, "the picture is embedded once for both");
    let (mime, bytes) = craft_lottie::base64::data_uri(images[0].path.as_deref().unwrap()).unwrap();
    assert_eq!((mime.as_str(), images[0].width, images[0].embedded), ("image/png", Some(8.0), Some(1)));
    assert_eq!(bytes, png(8, 4));
    let LayerContent::Precomp(p) = &a.layers.as_ref().unwrap()[0].content else { panic!() };
    let inner = asset(&a, p.ref_id.as_deref().unwrap()).layers.as_ref().unwrap();
    let placed: Vec<Affine> =
        inner.iter().filter(|l| matches!(l.content, LayerContent::Image(_))).map(|l| matrix(l.transform.as_ref().unwrap())).collect();
    assert_eq!(placed.len(), 2);
    assert!(placed[1].as_coeffs().iter().zip(xf.as_coeffs()).all(|(x, y)| (x - y).abs() < 1e-6), "{placed:?}");
}

#[test]
fn the_artboard_is_chosen_and_one_only() {
    let mut d = doc_at(0.0, 0.0, |d| vec![path(d, rect(10.0, 10.0, 10.0, 10.0), Paint::solid(RED), None)]);
    d.artboards.push(Artboard { id: 2, name: "Second".into(), rect: Rect::new(500.0, 0.0, 650.5, 80.0), ..d.artboards[0].clone() });
    let mut s = session(d);
    let (_, first) = export(&mut s, json!({}));
    assert_eq!((first.width, first.name.as_deref()), (Some(200.0), Some("Artboard 1")));
    for p in [json!({"artboard": 1}), json!({"range": "2"}), json!({"artboards": [1]})] {
        let (r, second) = export(&mut s, p.clone());
        // Rounded up to whole pixels, with a note saying so.
        assert_eq!((second.width, second.height, second.name.as_deref()), (Some(151.0), Some(80.0), Some("Second")), "{p}");
        assert!(r["warnings"].as_array().unwrap().iter().any(|w| w.as_str().unwrap().contains("rounded up")), "{r}");
        // The square is on the first artboard, past this one's left edge.
        let (paths, _) = &drawn(&second)[0];
        assert!(paths[0].vertices.iter().all(|v| v[0] < 0.0));
    }
    let e = s.execute("document.exportLottie", &json!({"artboards": [0, 1]})).unwrap_err().to_string();
    assert!(e.contains("one artboard"), "{e}");
    assert!(s.execute("document.exportLottie", &json!({"artboard": 2})).is_err());
}

#[test]
fn an_empty_artboard_is_an_empty_still() {
    let mut s = session(doc_at(0.0, 0.0, |_| vec![]));
    let (r, a) = export(&mut s, json!({}));
    assert!(r["losses"].as_array().unwrap().is_empty() && r["warnings"].as_array().unwrap().is_empty(), "{r}");
    assert!(drawn(&a).is_empty());
    assert_eq!((a.in_point, a.out_point), (Some(0.0), Some(1.0)));
    // And through document.export, by format and by a .json name.
    let r = s.execute("document.export", &json!({"format": "lottie"})).unwrap();
    assert_eq!(r["format"], "lottie");
    assert_eq!(format_for_name("motion.json").map(|f| f.id), Some("lottie"));
}

#[test]
fn deep_nesting_reads_back_and_still_draws() {
    // Far deeper than documents nest objects (32 levels): the export still reads back within the
    // nesting craft-lottie reads, and the square is drawn.
    let mut d = doc_at(0.0, 0.0, |_| vec![]);
    let mut n = path(&mut d, rect(10.0, 10.0, 20.0, 20.0), Paint::solid(RED), None);
    for _ in 0..400 {
        n = group(&mut d, vec![n]);
    }
    if let NodeKind::Layer { children, .. } = &mut Arc::make_mut(&mut d.layers[0]).kind {
        children.push(Arc::new(n));
    }
    let mut s = session(d);
    let (_, a) = export(&mut s, json!({}));
    assert_eq!(drawn(&a).len(), 1, "the square is still drawn");
}

#[test]
fn a_large_document_stays_within_what_players_read() {
    let d = doc_at(0.0, 0.0, |d| {
        (0..20_000)
            .map(|i| path(d, rect(f64::from(i % 200), f64::from(i / 200), 1.0, 1.0), Paint::solid(RED), Some((Paint::solid(BLUE), 0.5))))
            .collect()
    });
    let mut s = session(d);
    let (r, a) = export(&mut s, json!({}));
    assert!(r["losses"].as_array().unwrap().is_empty(), "{r}");
    assert_eq!(drawn(&a).len(), 20_000);
}

/// The file as a VectorCraft document, read as the Lottie specification describes it: shape
/// layers' groups with their transforms and opacity, paths, fills and strokes, precompositions
/// with their masks as clip groups, and image layers.
fn as_document(a: &Animation, images: &Document) -> Document {
    struct Reader<'a> {
        a: &'a Animation,
        d: Document,
    }
    impl Reader<'_> {
        fn layers(&mut self, ls: &[Layer], m: Affine) -> Vec<Node> {
            let mut out = Vec::new();
            for l in ls.iter().rev().filter(|l| l.hidden != Some(true)) {
                let t = l.transform.as_ref().unwrap();
                let lm = m * matrix(t);
                let mut n = match &l.content {
                    LayerContent::Shape(s) => self.group(s, lm),
                    LayerContent::Precomp(p) => {
                        let kids = self.layers(asset(self.a, p.ref_id.as_deref().unwrap()).layers.as_deref().unwrap(), lm);
                        let mut g = Node::group(self.d.alloc_id(), kids.into_iter().map(Arc::new).collect());
                        if let Some(masks) = &l.masks {
                            let parts: Vec<Bezier> =
                                masks.iter().map(|k| moved(&Bezier::from_json(&k.path.as_ref().unwrap().0["k"], true).unwrap(), lm)).collect();
                            let clip = Node::path(self.d.alloc_id(), to_path(&parts), Appearance::default());
                            let mut clip = clip;
                            if let NodeKind::Path { rule, clipping, .. } = &mut clip.kind {
                                (*rule, *clipping) = (FillRule::EvenOdd, true);
                            }
                            let mut children = vec![Arc::new(clip)];
                            children.extend(g.children().unwrap().iter().cloned());
                            g = Node::new(g.id, NodeKind::Group { children, clip: true });
                        }
                        g
                    }
                    LayerContent::Image(Some(id)) => {
                        let key = id.clone();
                        let im = ImageObject { key, width: 0, height: 0, xf: lm, link: None, placement: Default::default(), pixels: None };
                        let x = asset(self.a, id);
                        let (_, bytes) = craft_lottie::base64::data_uri(x.path.as_deref().unwrap()).unwrap();
                        self.d.images.insert(id.clone(), ImageBlob::png(bytes));
                        let im = ImageObject { width: x.width.unwrap() as u32, height: x.height.unwrap() as u32, ..im };
                        Node::new(self.d.alloc_id(), NodeKind::Image(Box::new(im)))
                    }
                    _ => continue,
                };
                n.opacity = opacity(t) as f32;
                n.blend = match l.blend_mode.unwrap_or(0) {
                    1 => BlendMode::Multiply,
                    _ => BlendMode::Normal,
                };
                out.push(n);
            }
            out
        }
        fn group(&mut self, s: &[Shape], m: Affine) -> Node {
            let t = group_transform(s);
            let m = m * t.map_or(Affine::IDENTITY, matrix);
            let mut kids: Vec<Arc<Node>> = Vec::new();
            for g in s.iter().rev() {
                if let ShapeKind::Group(g2) = &g.kind
                    && g.hidden != Some(true)
                {
                    kids.push(Arc::new(self.group(g2.items.as_deref().unwrap(), m)));
                }
            }
            let parts: Vec<Bezier> = s
                .iter()
                .filter_map(|i| if let ShapeKind::Path(p) = &i.kind { Bezier::from_json(&p.path.as_ref().unwrap().0["k"], false) } else { None })
                .map(|b| moved(&b, m))
                .collect();
            if !parts.is_empty() {
                let mut ap = Appearance::default();
                let mut rule = FillRule::NonZero;
                for st in s.iter().rev() {
                    let scale = m.determinant().abs().sqrt();
                    match &st.kind {
                        ShapeKind::Fill(f) => {
                            rule = if f.rule == Some(2) { FillRule::EvenOdd } else { FillRule::NonZero };
                            let c = val(&f.color);
                            let mut fl = FillLayer::new(Paint::solid(Color::rgb(c[0] as f32, c[1] as f32, c[2] as f32)));
                            fl.opacity = (val(&f.opacity)[0] / 100.0) as f32;
                            ap.items.push(AppearanceItem::Fill(fl));
                        }
                        ShapeKind::Stroke(k) => {
                            let c = val(&k.color);
                            let mut sl = StrokeLayer::new(Paint::solid(Color::rgb(c[0] as f32, c[1] as f32, c[2] as f32)), val(&k.width)[0] * scale);
                            sl.cap = [LineCap::Butt, LineCap::Round, LineCap::Square][k.cap.unwrap_or(1) as usize - 1];
                            sl.join = [LineJoin::Miter, LineJoin::Round, LineJoin::Bevel][k.join.unwrap_or(1) as usize - 1];
                            sl.miter_limit = k.miter_limit.unwrap_or(4.0);
                            sl.opacity = (val(&k.opacity)[0] / 100.0) as f32;
                            ap.items.push(AppearanceItem::Stroke(sl));
                        }
                        ShapeKind::GradientFill(g) => {
                            let n = g.colors.as_ref().unwrap().count.unwrap() as usize;
                            let stops = craft_lottie::Gradient::from_flat(&g.colors.as_ref().unwrap().stops.as_ref().unwrap().0["k"], n).unwrap();
                            let gs: Vec<GradientStop> = stops
                                .colors
                                .iter()
                                .map(|(o, c)| {
                                    let a = stops.opacities.iter().find(|(p, _)| (p - o).abs() < 1e-9).map_or(1.0, |x| x.1);
                                    GradientStop {
                                        opacity: a as f32,
                                        ..GradientStop::new(*o as f32, Color::rgb(c[0] as f32, c[1] as f32, c[2] as f32))
                                    }
                                })
                                .collect();
                            let kind = if g.gradient_type == Some(2) { GradientKind::Radial } else { GradientKind::Linear };
                            let (sp, ep) = (val(&g.start), val(&g.end));
                            let geom =
                                GradientGeom { start: m * Point::new(sp[0], sp[1]), end: m * Point::new(ep[0], ep[1]), aspect: 1.0, focal: None };
                            let p = GradientPaint { geom: Some(geom), ..GradientPaint::new(Gradient::new(kind, gs)) };
                            ap.items.push(AppearanceItem::Fill(FillLayer::new(Paint::Gradient(Box::new(p)))));
                        }
                        _ => {}
                    }
                }
                let mut n = Node::path(self.d.alloc_id(), to_path(&parts), ap);
                if let NodeKind::Path { rule: r, .. } = &mut n.kind {
                    *r = rule;
                }
                kids.insert(0, Arc::new(n));
            }
            let mut g = Node::group(self.d.alloc_id(), kids);
            g.opacity = t.map_or(1.0, opacity) as f32;
            g
        }
    }
    fn to_path(parts: &[Bezier]) -> PathData {
        PathData::new(
            parts
                .iter()
                .map(|b| {
                    let anchors = (0..b.vertices.len())
                        .map(|i| {
                            let p = Point::new(b.vertices[i][0], b.vertices[i][1]);
                            craft_geom::Anchor {
                                p,
                                h_in: p + kurbo::Vec2::new(b.in_tangents[i][0], b.in_tangents[i][1]),
                                h_out: p + kurbo::Vec2::new(b.out_tangents[i][0], b.out_tangents[i][1]),
                                kind: Default::default(),
                            }
                        })
                        .collect();
                    craft_geom::SubPath::new(anchors, b.closed)
                })
                .collect(),
        )
    }
    let (w, h) = (a.width.unwrap(), a.height.unwrap());
    let mut r = Reader { a, d: Document::new(w, h) };
    r.d.images = images.images.clone();
    let layers = r.layers(a.layers.as_deref().unwrap(), Affine::IDENTITY);
    let layer = r.d.layers[0].id;
    for n in layers {
        r.d.insert(Some(layer), usize::MAX, n).unwrap();
    }
    r.d
}

fn pixels(d: &Document) -> image::RgbaImage {
    let png = encode(d, "png", &json!({"artboard": 0, "ppi": 72, "background": "white"})).unwrap();
    image::load_from_memory(&png).unwrap().to_rgba8()
}

#[test]
fn the_file_draws_as_the_document_does() {
    let d = doc_at(40.0, 20.0, |d| {
        let mut ring = path(
            d,
            PathData::new(rect(50.0, 30.0, 60.0, 60.0).subpaths.into_iter().chain(rect(65.0, 45.0, 30.0, 30.0).subpaths).collect()),
            Paint::solid(RED),
            Some((Paint::solid(BLUE), 3.0)),
        );
        if let NodeKind::Path { rule, .. } = &mut ring.kind {
            *rule = FillRule::EvenOdd;
        }
        let linear = GradientPaint {
            geom: Some(GradientGeom { start: Point::new(120.0, 0.0), end: Point::new(200.0, 0.0), aspect: 1.0, focal: None }),
            ..GradientPaint::new(Gradient::new(GradientKind::Linear, vec![GradientStop::new(0.0, GREEN), GradientStop::new(1.0, BLUE)]))
        };
        let grad = path(d, rect(120.0, 30.0, 80.0, 40.0), Paint::Gradient(Box::new(linear)), None);
        let mut translucent = path(d, shapes::ellipse(Rect::new(150.0, 60.0, 230.0, 110.0)), Paint::solid(GREEN), None);
        translucent.opacity = 0.5;
        let mut multiplied = path(d, rect(90.0, 80.0, 70.0, 30.0), Paint::solid(BLUE), None);
        multiplied.blend = BlendMode::Multiply;
        let mut clip = path(d, shapes::ellipse(Rect::new(170.0, 20.0, 230.0, 80.0)), Paint::None, None);
        if let NodeKind::Path { clipping, .. } = &mut clip.kind {
            *clipping = true;
        }
        let clipped = path(d, rect(160.0, 20.0, 80.0, 30.0), Paint::solid(RED), None);
        let mut cg = group(d, vec![clip, clipped]);
        if let NodeKind::Group { clip, .. } = &mut cg.kind {
            *clip = true;
        }
        vec![ring, grad, translucent, multiplied, cg]
    });
    let mut s = session(d.clone());
    let (r, a) = export(&mut s, json!({}));
    assert!(r["losses"].as_array().unwrap().is_empty(), "{r}");
    let want = pixels(&d);
    let got = pixels(&as_document(&a, &d));
    assert_eq!(want.dimensions(), got.dimensions());
    let total = (want.width() * want.height()) as f64;
    let (mut sum, mut off) = (0u64, 0u64);
    for (p, q) in want.pixels().zip(got.pixels()) {
        let diff = p.0.iter().zip(q.0).map(|(x, y)| x.abs_diff(y) as u64).max().unwrap_or(0);
        sum += diff;
        off += u64::from(diff > 16);
    }
    let (mean, share) = (sum as f64 / total, off as f64 / total);
    assert!(mean < 1.0 && share < 0.01, "mean difference {mean:.3} of 255, {:.2}% of pixels off by more than 16", share * 100.0);
}

/// Lottie puts a group's opacity on each fill and stroke in it, where the canvas draws a
/// translucent object or group as a whole whenever its art paints more than once. So a translucent
/// path with a fill and a stroke, and a translucent group whose one member is a group of two
/// objects, are reported; a translucent path with one fill, and a translucent group of it, are
/// exact and are not.
#[test]
fn translucent_art_that_paints_more_than_once_is_reported() {
    let export_one = |make: &dyn Fn(&mut Document) -> Node| {
        let d = doc_at(0.0, 0.0, |d| vec![make(d)]);
        export(&mut session(d), json!({})).0
    };
    let stroked = |d: &mut Document| {
        let mut n = path(d, rect(10.0, 10.0, 40.0, 40.0), Paint::solid(RED), Some((Paint::solid(BLUE), 8.0)));
        n.opacity = 0.5;
        n
    };
    let nested = |d: &mut Document| {
        let a = path(d, rect(10.0, 10.0, 40.0, 40.0), Paint::solid(RED), None);
        let b = path(d, rect(30.0, 30.0, 40.0, 40.0), Paint::solid(BLUE), None);
        let inner = group(d, vec![a, b]);
        let mut outer = group(d, vec![inner]);
        outer.opacity = 0.5;
        outer
    };
    let filled = |d: &mut Document| {
        let mut n = path(d, rect(10.0, 10.0, 40.0, 40.0), Paint::solid(RED), None);
        n.opacity = 0.5;
        n
    };
    let group_of_one = |d: &mut Document| {
        let a = path(d, rect(10.0, 10.0, 40.0, 40.0), Paint::solid(RED), None);
        let mut g = group(d, vec![a]);
        g.opacity = 0.5;
        g
    };
    for (what, make) in [("a stroked path", &stroked as &dyn Fn(&mut Document) -> Node), ("a group of a group", &nested)] {
        let r = export_one(make);
        assert!(count(&r, Loss::GroupOpacity) > 0, "{what}: {r}");
    }
    for (what, make) in [("a filled path", &filled as &dyn Fn(&mut Document) -> Node), ("a group of one filled path", &group_of_one)] {
        let r = export_one(make);
        assert_eq!(count(&r, Loss::GroupOpacity), 0, "{what}: {r}");
    }
}
