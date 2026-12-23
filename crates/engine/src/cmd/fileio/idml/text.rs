//! IDML text, second part of the IDML import: text frames as area type in their frames, their
//! stories as the text, threaded frames as one story flowing through them, and the paragraph and
//! character basics: font by name and style, size, leading, tracking, alignment, indents and
//! paragraph spacing, colours from the swatches, and a few more character attributes VectorCraft
//! has (underline, strikethrough, all caps, superscript and subscript, scale, baseline shift,
//! rotation). Styles are resolved into the text: each run carries the attributes its character
//! range, its character style chain, its paragraph range and its paragraph style chain give it,
//! nearest first.
//!
//! What text holds that VectorCraft does not read yet (footnotes, special characters such as page
//! numbers, hyperlinks, tracked changes, drop caps, bullets, …) is counted by kind ([`Loss`]).
//! Text that does not fit the story's last frame stays in it as overset text and is named in the
//! warnings once the frames have been flowed ([`overflow_note`]).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

use craft_idml::El;
use craft_idml::model::{self as im, ContainerKind, ContentPart, ItemKind, PageItem, Range, Spread, Story, TextNode, TrackedChangeKind, Values};
use kurbo::{Affine, Point};
use vectorcraft_color::Paint;
use vectorcraft_doc::appearance::Appearance;
use vectorcraft_doc::geom::PathData;
use vectorcraft_doc::text::{CharPosition, FirstBaseline, ParaDirection, ScriptMetrics, VerticalAlign};
use vectorcraft_doc::{CharStyle, Document, Justify, Node, NodeId, NodeKind, ParaStyle, TextKind, TextObject, TextRun};

use super::{Builder, Loss, MAX_ITEMS, MAX_STYLE_CHAIN, bez, in_range};

/// The most characters read from all stories together.
pub(crate) const MAX_CHARS: usize = 4_000_000;
/// The most runs (stretches of one character style) made over all stories.
pub(crate) const MAX_RUNS: usize = 200_000;
/// The deepest nesting of ranges and containers read in a story.
const MAX_TEXT_DEPTH: usize = 64;
/// The most fonts named in the missing-font warning; the rest are counted.
const NAMED_FONTS: usize = 10;
/// The paragraph style of text that names none.
const DEFAULT_PARAGRAPH_STYLE: &str = "ParagraphStyle/$ID/[No paragraph style]";

/// How [`Builder::para_style`] and [`Builder::char_style`] read a style key: [`Values::value`],
/// [`Values::num`], [`Values::boolean`] or [`Values::prop_el`].
#[derive(Clone, Copy)]
enum Read {
    Value,
    Num,
    Bool,
    El,
}

/// Every key [`Builder::para_style`] and [`Builder::char_style`] read, and how. A key read there
/// must be listed here, or styles will not give it.
const STYLE_KEYS: &[(&str, Read)] = &[
    ("Justification", Read::Value),
    ("ParagraphDirection", Read::Value),
    ("BulletsAndNumberingListType", Read::Value),
    ("LeftIndent", Read::Num),
    ("RightIndent", Read::Num),
    ("FirstLineIndent", Read::Num),
    ("SpaceBefore", Read::Num),
    ("SpaceAfter", Read::Num),
    ("DropCapCharacters", Read::Num),
    ("DropCapLines", Read::Num),
    ("Hyphenation", Read::Bool),
    ("RuleAbove", Read::Bool),
    ("RuleBelow", Read::Bool),
    ("ParagraphShadingOn", Read::Bool),
    ("ParagraphBorderOn", Read::Bool),
    ("TabList", Read::El),
    ("AllNestedStyles", Read::El),
    ("AllGREPStyles", Read::El),
    ("AppliedFont", Read::Value),
    ("FontStyle", Read::Value),
    ("Leading", Read::Value),
    ("Capitalization", Read::Value),
    ("Position", Read::Value),
    ("FillColor", Read::Value),
    ("StrokeColor", Read::Value),
    ("PointSize", Read::Num),
    ("AutoLeading", Read::Num),
    ("Tracking", Read::Num),
    ("BaselineShift", Read::Num),
    ("HorizontalScale", Read::Num),
    ("VerticalScale", Read::Num),
    ("CharacterRotation", Read::Num),
    ("Skew", Read::Num),
    ("FillTint", Read::Num),
    ("StrokeTint", Read::Num),
    ("StrokeWeight", Read::Num),
    ("Underline", Read::Bool),
    ("StrikeThru", Read::Bool),
];

/// `levels` (nearest first) as one level that reads the same for every key of [`STYLE_KEYS`]:
/// each key taken, as written, from the nearest level where it reads as something. Reading a run
/// through a few flattened levels costs the same however long and large its style chains are.
fn flatten(levels: &[&Values]) -> Values {
    let mut out = Values::default();
    for &(key, how) in STYLE_KEYS {
        let found = levels.iter().find(|v| match how {
            Read::Value => v.value(key).is_some(),
            Read::Num => v.num(key).is_some(),
            Read::Bool => v.boolean(key).is_some(),
            Read::El => v.prop_el(key).is_some(),
        });
        match (found, how) {
            (Some(v), Read::El) => out.properties.extend(v.prop_el(key).cloned()),
            (Some(v), _) => out.attrs.extend(v.prop(key).map(|raw| (key.to_string(), raw))),
            (None, _) => {}
        }
    }
    out
}

/// A story made into type: its runs and one paragraph style for each paragraph.
pub(super) struct StoryText {
    runs: Vec<TextRun>,
    paras: Vec<ParaStyle>,
    vertical: bool,
}

/// A text frame on a page, as the pass before the build finds it.
#[derive(Clone, Debug, Default)]
pub(super) struct FrameLink {
    story: Option<String>,
    previous: Option<String>,
    next: Option<String>,
}

/// The text frames of the spreads (pages, not parent pages) and their threads, and the stories
/// made into type.
#[derive(Default)]
pub(super) struct TextState {
    /// Frames by `Self`, and their `Self`s in document order.
    links: HashMap<String, FrameLink>,
    order: Vec<String>,
    /// The stories some text frame anywhere names: on a page, a parent page or anchored in text.
    named: HashSet<String>,
    /// Stories made into type, until a frame takes them.
    stories: HashMap<String, StoryText>,
    /// The node each frame became, by `Self`.
    nodes: HashMap<String, NodeId>,
    /// The stories a frame has been made for.
    given: HashSet<String>,
    /// Paragraph and character styles by `Self` and by name.
    para_styles: HashMap<String, Values>,
    char_styles: HashMap<String, Values>,
    /// Each style chain flattened ([`flatten`]), by kind (`true`: character styles) and the
    /// `Self` or name it starts from.
    flat: HashMap<(bool, String), Rc<Values>>,
    chars_left: usize,
    runs_left: usize,
    /// Story content of other kinds, by element name.
    pub(super) other_content: BTreeMap<String, usize>,
}

impl TextState {
    pub(super) fn new(top: &[El]) -> Self {
        let mut s = TextState { chars_left: MAX_CHARS, runs_left: MAX_RUNS, ..TextState::default() };
        for g in im::style_groups(top) {
            let into = match g.kind {
                im::StyleKind::Paragraph => &mut s.para_styles,
                im::StyleKind::Character => &mut s.char_styles,
                _ => continue,
            };
            // `BasedOn` names a style by its `Self`, or a built-in style by its name
            // (`$ID/[No paragraph style]`): both find it.
            for (_, style) in g.styles() {
                for key in [style.values.self_id(), style.values.name()].into_iter().flatten() {
                    into.entry(key.to_string()).or_insert_with(|| style.values.clone());
                }
            }
        }
        s
    }
}

/// The context text is read in: the paragraph style and the character style the current range
/// gives, and the values of the paragraph range (character styles fall back to them).
#[derive(Clone)]
struct Ctx<'a> {
    para_values: Option<&'a Values>,
    /// The paragraph range's values and its paragraph style chain, flattened ([`flatten`]).
    para_flat: Rc<Values>,
    para: ParaStyle,
    style: CharStyle,
}

/// A story being written out as runs and paragraphs.
struct Out {
    runs: Vec<TextRun>,
    paras: Vec<ParaStyle>,
    /// The next character starts a paragraph, which takes the paragraph style then in force.
    para_open: bool,
    /// The story was cut short at the import limits.
    cut: bool,
}

impl Builder {
    /// Finds the text frames of `spreads` (with their stories and threads) and of `masters`
    /// (their stories only), and the stories that frames anchored in text name.
    pub(super) fn find_frames(&mut self, spreads: &[&Spread], masters: &[&Spread], top: &[El]) {
        let mut seen = 0usize;
        let mut stack: Vec<(&PageItem, bool)> = Vec::new();
        for s in spreads {
            stack.extend(s.items().map(|i| (i, true)));
        }
        for s in masters {
            stack.extend(s.items().map(|i| (i, false)));
        }
        while let Some((it, on_page)) = stack.pop() {
            seen += 1;
            if seen > MAX_ITEMS {
                break;
            }
            if it.kind == ItemKind::TextFrame {
                if let Some(story) = it.parent_story() {
                    self.text.named.insert(story.to_string());
                }
                if on_page
                    && let Some(id) = it.self_id()
                    && !self.text.links.contains_key(id)
                {
                    let link = FrameLink {
                        story: it.parent_story().map(str::to_string),
                        previous: it.previous_text_frame().map(str::to_string),
                        next: it.next_text_frame().map(str::to_string),
                    };
                    self.text.links.insert(id.to_string(), link);
                    self.text.order.push(id.to_string());
                }
            }
            stack.extend(it.items().map(|i| (i, on_page)));
        }
        // Frames anchored in stories name stories too.
        let mut seen = 0usize;
        let mut els: Vec<&El> = top.iter().filter(|e| e.local() == "Story").collect();
        while let Some(e) = els.pop() {
            seen += 1;
            if seen > super::MAX_SCAN * 10 {
                break;
            }
            if e.local() == "TextFrame"
                && let Some(story) = e.attr("ParentStory").filter(|s| *s != "n")
            {
                self.text.named.insert(story.to_string());
            }
            els.extend(e.elements());
        }
    }

    /// Makes the stories the frames on the pages name into type, and counts the stories no frame
    /// names.
    pub(super) fn read_stories(&mut self, top: &[El]) {
        let wanted: HashSet<String> = self.text.links.values().filter_map(|l| l.story.clone()).collect();
        let mut unplaced = 0usize;
        for e in top.iter().filter(|e| e.local() == "Story") {
            let Some(id) = e.attr("Self") else { continue };
            if !self.text.named.contains(id) {
                unplaced += 1;
                continue;
            }
            if !wanted.contains(id) || self.text.stories.contains_key(id) {
                continue;
            }
            let story = Story::from_el(e);
            let text = self.story_text(&story);
            self.text.stories.insert(id.to_string(), text);
        }
        self.lose(Loss::UnplacedStories, unplaced);
    }

    /// The text frame `it` placed by `m` (its inner space into the document) as area type in its
    /// frame, with the whole story when it is the first frame of the story made, else empty until
    /// the thread flows; `None` when its frame cannot be read.
    pub(super) fn text_frame(&mut self, it: &PageItem, m: Affine) -> Option<Node> {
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
        let frame = PathData::from_bezpath(&bez(&geometry));
        let placed = m.as_coeffs().iter().all(|v| v.is_finite()) && m.determinant().abs() > 1e-12;
        if frame.is_empty() || !placed || !in_range(&frame.transformed(m)) {
            self.lose(Loss::Damaged, 1);
            return None;
        }
        let story_id = it.parent_story();
        let story = match story_id {
            Some(id) => self.text.stories.remove(id),
            None => None,
        };
        // Only the first frame made of a story takes its text; a story no frame can take is
        // missing from the package.
        let given = story_id.is_some_and(|id| !self.text.given.insert(id.to_string()));
        if story.is_none() && !given {
            self.lose(Loss::MissingStories, 1);
        }
        let base = self.base_style();
        let mut obj = TextObject::point(Point::ZERO, "", base);
        obj.kind = TextKind::Area { frame };
        obj.xf = m;
        if let Some(st) = story {
            if !st.runs.is_empty() {
                obj.runs = st.runs;
            }
            obj.set_paragraph_styles(st.paras);
            obj.vertical = st.vertical;
        }
        self.frame_options(it, &mut obj);
        let items = self.paint_items(it);
        if !items.is_empty() {
            obj.type_path_paint = Some(Box::new(Appearance { items, ..Appearance::default() }));
        }
        obj.keep_type_values_in_range();
        let node = Node::new(self.doc.alloc_id(), NodeKind::Text(Box::new(obj)));
        if let Some(id) = it.self_id() {
            self.text.nodes.entry(id.to_string()).or_insert(node.id);
        }
        Some(node)
    }

    /// Area Type Options from the frame's `TextFramePreference` and its object styles': columns,
    /// gutter, inset, vertical alignment and first baseline. What VectorCraft does not read is
    /// counted.
    fn frame_options(&mut self, it: &PageItem, obj: &mut TextObject) {
        let styles = self.style_chain(it);
        let p = frame_preferences(it.other("TextFramePreference"), &styles.frame);
        let a = &mut obj.area;
        if let Some(c) = p.column_count.filter(|c| *c >= 1.0) {
            a.columns = (c.round() as usize).min(vectorcraft_doc::text::AreaOptions::MAX_ROWS_COLUMNS);
        }
        // InDesign's own default gutter, 1 pica.
        a.gutter = p.column_gutter.filter(|g| *g >= 0.0 && *g <= vectorcraft_doc::MAX_COORD).unwrap_or(12.0);
        let mut partly = false;
        if let Some(inset) = p.inset {
            let ok: Vec<f64> = inset.iter().copied().filter(|v| *v >= 0.0 && *v <= vectorcraft_doc::MAX_COORD).collect();
            if let Some(min) = ok.iter().copied().reduce(f64::min) {
                a.inset = min;
            }
            partly |= ok.len() != 4 || inset.iter().any(|v| (v - a.inset).abs() > 1e-9);
        }
        a.vertical_align = match p.vertical_justification.as_deref() {
            Some("CenterAlign") => VerticalAlign::Center,
            Some("BottomAlign") => VerticalAlign::Bottom,
            Some("JustifyAlign") => VerticalAlign::Justify,
            _ => VerticalAlign::Top,
        };
        a.first_baseline = match p.first_baseline.as_deref() {
            Some("CapHeight") => FirstBaseline::CapHeight,
            Some("XHeight") => FirstBaseline::XHeight,
            Some("LeadingOffset") => FirstBaseline::Leading,
            Some("EmboxHeight") => FirstBaseline::EmBoxHeight,
            Some("FixedHeight") => FirstBaseline::Fixed,
            _ => FirstBaseline::Ascent,
        };
        if let Some(min) = p.minimum_first_baseline.filter(|v| *v >= 0.0 && *v <= vectorcraft_doc::MAX_COORD) {
            a.first_baseline_min = min;
        }
        partly |= p.fixed_width || p.flexible_width || p.balance_columns || p.ignore_wrap || p.column_rule_override;
        partly |= p.auto_sizing_type.as_deref().is_some_and(|t| t != "Off");
        if partly {
            self.lose(Loss::FrameOptions, 1);
        }
    }

    /// The character style of text that sets nothing: the package's default paragraph style's
    /// character attributes, else VectorCraft's default type in black.
    fn base_style(&mut self) -> CharStyle {
        let flat = self.flat_chain(false, Some(DEFAULT_PARAGRAPH_STYLE));
        self.char_style(&[&*flat])
    }

    /// The style `id` in `styles` and the styles it is based on, nearest first.
    fn chain(&self, styles: &HashMap<String, Values>, id: Option<&str>) -> Vec<Values> {
        let mut out = Vec::new();
        let mut next = id.map(str::to_string);
        while let Some(id) = next.take() {
            if out.len() >= MAX_STYLE_CHAIN {
                break;
            }
            let Some(v) = styles.get(&id) else { break };
            out.push(v.clone());
            next = v.value("BasedOn").filter(|b| *b != id);
        }
        out
    }

    /// Story `story` as runs and paragraphs.
    fn story_text(&mut self, story: &Story) -> StoryText {
        let mut out = Out { runs: Vec::new(), paras: Vec::new(), para_open: true, cut: false };
        let rtl = story.right_to_left();
        let ctx = self.para_ctx(None, rtl);
        self.walk(&story.children, &ctx, &mut out, 0, rtl);
        // The paragraph after the last break, empty, takes the last style in force.
        if out.para_open {
            let last = out.paras.last().cloned().unwrap_or(ctx.para);
            out.paras.push(last);
        }
        if out.cut {
            self.lose(Loss::PastLimits, 1);
        }
        // One style for each paragraph the runs hold, also when the story was cut short.
        let count = 1 + out.runs.iter().map(|r| r.text.matches('\n').count()).sum::<usize>();
        let last = out.paras.last().cloned().unwrap_or_default();
        out.paras.resize(count, last);
        StoryText { runs: out.runs, paras: out.paras, vertical: story.vertical() }
    }

    /// Writes `nodes` read in `ctx` to `out`.
    fn walk<'a>(&mut self, nodes: &'a [TextNode], ctx: &Ctx<'a>, out: &mut Out, depth: usize, rtl: bool) {
        if depth > MAX_TEXT_DEPTH {
            out.cut = true;
            return;
        }
        for n in nodes {
            if out.cut {
                return;
            }
            match n {
                TextNode::Paragraph(r) => {
                    let inner = self.para_ctx(Some(r), rtl);
                    self.walk(&r.children, &inner, out, depth + 1, rtl);
                }
                TextNode::Character(r) => {
                    let inner = self.char_ctx(r, ctx);
                    self.walk(&r.children, &inner, out, depth + 1, rtl);
                }
                TextNode::Content(parts) => {
                    for p in parts {
                        match p {
                            ContentPart::Text(t) => self.emit(t, ctx, out),
                            ContentPart::Ace(_) => self.lose(Loss::SpecialCharacters, 1),
                            ContentPart::Pi { .. } => {}
                        }
                    }
                }
                TextNode::Break => self.emit("\n", ctx, out),
                TextNode::ProcessingInstruction { target, .. } if target == "ACE" => self.lose(Loss::SpecialCharacters, 1),
                TextNode::ProcessingInstruction { .. } => {}
                TextNode::Container(c) => match c.kind() {
                    ContainerKind::Footnote | ContainerKind::Note | ContainerKind::EndnoteRange => self.lose(Loss::Footnotes, 1),
                    ContainerKind::Change => {
                        self.lose(Loss::TrackedChanges, 1);
                        if c.change_kind() != Some(TrackedChangeKind::Deleted) {
                            self.walk(&c.children, ctx, out, depth + 1, rtl);
                        }
                    }
                    ContainerKind::HyperlinkTextSource | ContainerKind::CrossReferenceSource => {
                        self.lose(Loss::Hyperlinks, 1);
                        self.walk(&c.children, ctx, out, depth + 1, rtl);
                    }
                    ContainerKind::XMLElement => {
                        self.lose(Loss::XmlTags, 1);
                        self.walk(&c.children, ctx, out, depth + 1, rtl);
                    }
                },
                TextNode::TextVariable(v) => {
                    self.lose(Loss::TextVariables, 1);
                    if let Some(t) = v.get("ResultText") {
                        self.emit(t, ctx, out);
                    }
                }
                TextNode::Anchor(_) | TextNode::PageReference(_) => self.lose(Loss::Markers, 1),
                // Counted with the stories' tables and anchored items.
                TextNode::Table(_) | TextNode::Item(_) => {}
                TextNode::Other(e) => {
                    if !matches!(e.local(), "StoryPreference" | "InCopyExportOption" | "Properties") {
                        *self.text.other_content.entry(e.local().to_string()).or_insert(0) += 1;
                    }
                }
            }
        }
    }

    /// The context of paragraph range `r` (or of text outside any, for `None`): the range's
    /// values, then its paragraph style chain (outside any range, the default paragraph style's).
    fn para_ctx<'a>(&mut self, r: Option<&'a Range>, rtl: bool) -> Ctx<'a> {
        let para_flat = match r {
            Some(r) => {
                let chain = self.flat_chain(false, r.paragraph_style());
                Rc::new(flatten(&[&r.values, &*chain]))
            }
            None => self.flat_chain(false, Some(DEFAULT_PARAGRAPH_STYLE)),
        };
        let para = self.para_style(&[&*para_flat], rtl);
        let style = self.char_style(&[&*para_flat]);
        Ctx { para_values: r.map(|r| &r.values), para_flat, para, style }
    }

    /// The context of character range `r` inside `ctx`: the range's values, its character style
    /// chain, then the paragraph's ([`Ctx::para_flat`]).
    fn char_ctx<'a>(&mut self, r: &'a Range, ctx: &Ctx<'a>) -> Ctx<'a> {
        let chain = self.flat_chain(true, r.character_style());
        let style = self.char_style(&[&r.values, &*chain, &*ctx.para_flat]);
        Ctx { para_values: ctx.para_values, para_flat: ctx.para_flat.clone(), para: ctx.para.clone(), style }
    }

    /// The style chain from `id` (character styles when `chars`) flattened ([`flatten`]), worked
    /// out once for each style and kept: text whose ranges each apply a long chain of large styles
    /// costs the chain once, not once per range.
    fn flat_chain(&mut self, chars: bool, id: Option<&str>) -> Rc<Values> {
        let Some(id) = id else { return Rc::default() };
        let key = (chars, id.to_string());
        if let Some(flat) = self.text.flat.get(&key) {
            return flat.clone();
        }
        let styles = if chars { &self.text.char_styles } else { &self.text.para_styles };
        let chain = self.chain(styles, Some(id));
        let flat = Rc::new(flatten(&chain.iter().collect::<Vec<_>>()));
        self.text.flat.insert(key, flat.clone());
        flat
    }

    /// Writes `text` in `ctx`'s styles: `\n`, `\r` and U+2029 end a paragraph, U+2028 breaks a
    /// line, tabs stay, other control characters are left out.
    fn emit(&mut self, text: &str, ctx: &Ctx<'_>, out: &mut Out) {
        let mut piece = String::new();
        for c in text.chars() {
            if self.text.chars_left == 0 {
                out.cut = true;
                break;
            }
            let c = match c {
                '\r' | '\u{2029}' => '\n',
                c => c,
            };
            if c.is_control() && !matches!(c, '\n' | '\t') {
                continue;
            }
            self.text.chars_left -= 1;
            if out.para_open {
                out.paras.push(ctx.para.clone());
                out.para_open = false;
            }
            piece.push(c);
            if c == '\n' {
                out.para_open = true;
            }
        }
        if piece.is_empty() {
            return;
        }
        match out.runs.last_mut() {
            Some(last) if last.style == ctx.style => last.text.push_str(&piece),
            _ if self.text.runs_left == 0 => out.cut = true,
            _ => {
                self.text.runs_left -= 1;
                out.runs.push(TextRun::new(piece, ctx.style.clone()));
            }
        }
    }

    /// The paragraph attributes `vals` give, nearest first.
    fn para_style(&mut self, vals: &[&Values], rtl: bool) -> ParaStyle {
        let get = |k: &str| vals.iter().find_map(|v| v.value(k));
        let num = |k: &str| vals.iter().find_map(|v| v.num(k));
        let distance = |k: &str| num(k).filter(|v| v.abs() <= vectorcraft_doc::text::MAX_PARA_DISTANCE);
        let mut p = ParaStyle::default();
        let (justify, binding) = justify(get("Justification").as_deref());
        p.justify = justify;
        if binding {
            self.lose(Loss::BindingAlignment, 1);
        }
        p.left_indent = distance("LeftIndent").unwrap_or(0.0);
        p.right_indent = distance("RightIndent").unwrap_or(0.0);
        p.first_line_indent = distance("FirstLineIndent").unwrap_or(0.0);
        p.space_before = distance("SpaceBefore").unwrap_or(0.0);
        p.space_after = distance("SpaceAfter").unwrap_or(0.0);
        if let Some(h) = vals.iter().find_map(|v| v.boolean("Hyphenation")) {
            p.hyphenate = h;
        }
        let rtl = match get("ParagraphDirection").as_deref() {
            Some("RightToLeftDirection") => true,
            Some("LeftToRightDirection") => false,
            _ => rtl,
        };
        if rtl {
            p.direction = Some(ParaDirection::RightToLeft);
        }
        let on = |k: &str| vals.iter().find_map(|v| v.boolean(k)) == Some(true);
        let features = num("DropCapCharacters").is_some_and(|n| n > 0.0)
            || num("DropCapLines").is_some_and(|n| n > 0.0)
            || on("RuleAbove")
            || on("RuleBelow")
            || on("ParagraphShadingOn")
            || on("ParagraphBorderOn")
            || get("BulletsAndNumberingListType").is_some_and(|t| t != "NoList")
            || vals.iter().find_map(|v| v.prop_el("TabList")).is_some_and(|t| t.elements().next().is_some())
            || vals.iter().find_map(|v| v.prop_el("AllNestedStyles")).is_some_and(|t| t.elements().next().is_some())
            || vals.iter().find_map(|v| v.prop_el("AllGREPStyles")).is_some_and(|t| t.elements().next().is_some());
        if features {
            self.lose(Loss::ParagraphFeatures, 1);
        }
        p
    }

    /// The character attributes `vals` give, nearest first: font by name, size, leading,
    /// tracking, colours and the attributes VectorCraft has.
    fn char_style(&mut self, vals: &[&Values]) -> CharStyle {
        let get = |k: &str| vals.iter().find_map(|v| v.value(k));
        let num = |k: &str| vals.iter().find_map(|v| v.num(k));
        let on = |k: &str| vals.iter().find_map(|v| v.boolean(k)) == Some(true);
        let default = CharStyle::default();
        let mut s = CharStyle { fill: Paint::None, ..default.clone() };
        if let Some(family) = get("AppliedFont").as_deref().and_then(craft_idml::value::font_family) {
            s.font_family = family.trim().to_string();
            s.font_style = "Regular".into();
        }
        if let Some(style) = get("FontStyle").filter(|f| !f.starts_with("$ID/") || f.len() > 4) {
            s.font_style = style.strip_prefix("$ID/").unwrap_or(&style).to_string();
        }
        let range = vectorcraft_doc::text::FONT_SIZE;
        s.size = num("PointSize").filter(|v| range.contains(v)).unwrap_or(default.size);
        s.leading = match get("Leading").as_deref() {
            Some(l) if l.eq_ignore_ascii_case("auto") => {
                // Auto leading is 120 % of the size, as VectorCraft's; another percentage is
                // kept as the leading it gives at this size.
                match num("AutoLeading").filter(|p| *p > 0.0 && *p <= 500.0) {
                    Some(p) if (p - 120.0).abs() > 1e-9 => Some(s.size * p / 100.0),
                    _ => None,
                }
            }
            Some(l) => l.trim().parse::<f64>().ok().filter(|v| vectorcraft_doc::text::LEADING.contains(v)),
            None => None,
        };
        s.tracking = num("Tracking").filter(|v| vectorcraft_doc::text::CHAR_SPACING.contains(v)).unwrap_or(0.0);
        s.baseline_shift = num("BaselineShift").filter(|v| v.abs() <= vectorcraft_doc::text::MAX_BASELINE_SHIFT).unwrap_or(0.0);
        let scale = vectorcraft_doc::text::CHAR_SCALE;
        s.h_scale = num("HorizontalScale").filter(|v| scale.contains(v)).unwrap_or(100.0);
        s.v_scale = num("VerticalScale").filter(|v| scale.contains(v)).unwrap_or(100.0);
        s.rotation = num("CharacterRotation").filter(|v| vectorcraft_doc::text::CHAR_ROTATION.contains(v)).unwrap_or(0.0);
        s.underline = on("Underline");
        s.strikethrough = on("StrikeThru");
        let mut features = false;
        match get("Capitalization").as_deref() {
            Some("AllCaps") => s.all_caps = true,
            Some("SmallCaps" | "CapToSmallCap") => features = true,
            _ => {}
        }
        s.position = match get("Position").as_deref() {
            Some("Superscript") => CharPosition::Superscript(ScriptMetrics::DEFAULT),
            Some("Subscript") => CharPosition::Subscript(ScriptMetrics::DEFAULT),
            Some("OTSuperscript" | "OTSubscript" | "OTNumerator" | "OTDenominator") => {
                features = true;
                CharPosition::Normal
            }
            _ => CharPosition::Normal,
        };
        features |= num("Skew").is_some_and(|v| v != 0.0);
        if features {
            self.lose(Loss::CharacterFeatures, 1);
        }
        // Text is black unless something says otherwise.
        let fill = get("FillColor").unwrap_or_else(|| "Color/Black".into());
        s.fill = self.paint(&fill, num("FillTint")).unwrap_or(Paint::None);
        if let Some(stroke) = get("StrokeColor")
            && let Some(paint) = self.paint(&stroke, num("StrokeTint"))
        {
            let weight = num("StrokeWeight").filter(|w| *w >= 0.0 && *w <= super::MAX_STROKE).unwrap_or(1.0);
            if weight > 0.0 {
                s.stroke = paint;
                s.stroke_width = weight;
            }
        }
        s
    }

    /// Links the frames made into threads: each story's frames in the order their
    /// `PreviousTextFrame` and `NextTextFrame` give, frames those leave out after them in page
    /// order. A thread whose links do not agree both ways is counted.
    pub(super) fn threads(&mut self) -> Vec<Vec<NodeId>> {
        let mut by_story: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut story_order: Vec<String> = Vec::new();
        for id in &self.text.order {
            if let Some(story) = self.text.links.get(id).and_then(|l| l.story.clone()) {
                let frames = by_story.entry(story.clone()).or_default();
                if frames.is_empty() {
                    story_order.push(story);
                }
                frames.push(id.clone());
            }
        }
        let mut threads = Vec::new();
        let mut broken = 0usize;
        for story in story_order {
            let Some(frames) = by_story.get(&story) else { continue };
            if frames.len() < 2 {
                continue;
            }
            let set: HashSet<&str> = frames.iter().map(String::as_str).collect();
            let link = |id: &str| self.text.links.get(id).cloned().unwrap_or_default();
            let mut ordered: Vec<&str> = Vec::with_capacity(frames.len());
            let mut taken: HashSet<&str> = HashSet::new();
            let mut agree = true;
            // Heads: frames with no frame of the story before them.
            for head in frames.iter().map(String::as_str) {
                if taken.contains(head) || link(head).previous.as_deref().is_some_and(|p| set.contains(p)) {
                    continue;
                }
                let mut at = Some(head);
                while let Some(id) = at {
                    if !taken.insert(id) {
                        agree = false;
                        break;
                    }
                    ordered.push(id);
                    at = match link(id).next.as_deref().and_then(|n| set.get(n).copied()) {
                        Some(n) if link(n).previous.as_deref() == Some(id) => Some(n),
                        Some(_) => {
                            agree = false;
                            None
                        }
                        None => None,
                    };
                }
            }
            for id in frames.iter().map(String::as_str) {
                if taken.insert(id) {
                    ordered.push(id);
                    agree = false;
                }
            }
            // One story in several chains is a thread whose links do not agree either.
            let chains = frames.iter().filter(|f| !link(f).previous.as_deref().is_some_and(|p| set.contains(p))).count();
            if !agree || chains != 1 {
                broken += 1;
            }
            let ids: Vec<NodeId> = ordered.iter().filter_map(|f| self.text.nodes.get(*f).copied()).collect();
            if ids.len() >= 2 {
                threads.push(ids);
            }
        }
        self.lose(Loss::BrokenThreads, broken);
        threads
    }
}

/// The text frame preferences of a frame whose own `TextFramePreference` is `own` and whose
/// object style chain gives `styles`: each value from `own` when it sets it, else from the chain,
/// as reading the frame's and then the styles' preferences in one list does. Only the values
/// [`Builder::frame_options`] reads are merged; the chain's are kept for the rest.
fn frame_preferences(own: Option<&El>, styles: &im::TextFramePreferences) -> im::TextFramePreferences {
    let mut p = styles.clone();
    let Some(own) = own else { return p };
    let o = im::TextFramePreferences::from_elements(&[own]);
    let v = Values::of(own);
    let has = |key: &str| v.prop(key).is_some();
    if has("TextColumnCount") {
        p.column_count = o.column_count;
    }
    if has("TextColumnGutter") {
        p.column_gutter = o.column_gutter;
    }
    if has("InsetSpacing") {
        p.inset = o.inset;
    }
    if has("VerticalJustification") {
        p.vertical_justification = o.vertical_justification;
    }
    if has("FirstBaselineOffset") {
        p.first_baseline = o.first_baseline;
    }
    if has("MinimumFirstBaselineOffset") {
        p.minimum_first_baseline = o.minimum_first_baseline;
    }
    if has("UseFixedColumnWidth") {
        p.fixed_width = o.fixed_width;
    }
    if has("UseFlexibleColumnWidth") {
        p.flexible_width = o.flexible_width;
    }
    if has("VerticalBalanceColumns") {
        p.balance_columns = o.balance_columns;
    }
    if has("IgnoreWrap") {
        p.ignore_wrap = o.ignore_wrap;
    }
    if has("ColumnRuleOverride") {
        p.column_rule_override = o.column_rule_override;
    }
    if has("AutoSizingType") {
        p.auto_sizing_type = o.auto_sizing_type;
    }
    p
}

/// The alignment `j` (a `Justification`) gives, and whether it was toward or away from the spine
/// (opened as left or right alignment).
fn justify(j: Option<&str>) -> (Justify, bool) {
    match j {
        Some("CenterAlign") => (Justify::Center, false),
        Some("RightAlign") => (Justify::Right, false),
        Some("LeftJustified") => (Justify::JustifyLeft, false),
        Some("CenterJustified") => (Justify::JustifyCenter, false),
        Some("RightJustified") => (Justify::JustifyRight, false),
        Some("FullyJustified") => (Justify::JustifyAll, false),
        Some("ToBindingSide") => (Justify::Left, true),
        Some("AwayFromBindingSide") => (Justify::Right, true),
        _ => (Justify::Left, false),
    }
}

/// The warning for the fonts `doc`'s type names that are not available here, which draw in a
/// substitute; `None` when every font is available.
pub(super) fn missing_font_note(doc: &Document) -> Option<String> {
    let missing = crate::cmd::fontfiles::missing_fonts(doc);
    if missing.is_empty() {
        return None;
    }
    let mut names: Vec<String> = missing.iter().take(NAMED_FONTS).map(|f| format!("{} {}", f.family, f.style)).collect();
    if missing.len() > NAMED_FONTS {
        names.push(format!("and {} more", missing.len() - NAMED_FONTS));
    }
    Some(format!("IDML fonts that are not available here are drawn in a substitute font ({}): {}", missing.len(), names.join(", ")))
}

/// The warning for the text that does not fit: the frames (the last of a thread, or a frame of
/// its own) whose text runs past their end once the threads have flowed. That text is kept in the
/// frame as overset text. `None` when every story fits.
pub(super) fn overflow_note(doc: &Document) -> Option<String> {
    let not_last: HashSet<NodeId> = doc.text_threads.iter().flat_map(|t| t.iter().rev().skip(1).copied()).collect();
    let db = vectorcraft_text::FontDb::global();
    let mut over = 0usize;
    doc.walk(|n| {
        if let NodeKind::Text(t) = &n.kind
            && matches!(t.kind, TextKind::Area { .. })
            && !not_last.contains(&n.id)
            && vectorcraft_text::layout(db, t).overflow
        {
            over += 1;
        }
    });
    (over > 0)
        .then(|| format!("IDML text that does not fit its frames was kept as overset text after the end of the last frame of its story ({over})"))
}
