use super::model::*;
use super::text::TextDefaults;
use super::theme::{ClrMap, Colors, Theme};
use super::timing::{parse_timing, parse_transition};
use super::xml::{self, Node, UNSUPPORTED};
use crate::docs::ooxml::{Package, resolve_target};
use crate::docs::{Format, PageSize, Result, invalid};
use std::rc::Rc;
use std::collections::HashMap;
use std::sync::Arc;

pub(crate) const EMU_PER_POINT: f64 = 12700.0;
pub(crate) const PRESENTATION_PART: &str = "ppt/presentation.xml";
const DEFAULT_SLIDE_SIZE: PageSize = PageSize { width: 720.0, height: 540.0 };

pub(crate) fn pt(emu: f64) -> f32 {
    (emu / EMU_PER_POINT) as f32
}

pub(crate) fn emu_attr(node: &Node, name: &str) -> Option<f32> {
    node.num(name).map(pt)
}

pub(crate) struct Rel {
    pub kind: String,
    pub target: String,
    pub external: bool,
}

#[derive(Default)]
pub(crate) struct Rels {
    entries: Vec<Rel>,
    ids: HashMap<String, usize>,
}

impl Rels {
    pub fn get(&self, id: &str) -> Option<&Rel> {
        self.entries.get(*self.ids.get(id)?)
    }

    pub fn kind(&self, suffix: &str) -> Option<&Rel> {
        self.entries.iter().find(|r| r.kind.ends_with(suffix))
    }

    pub fn part(&self, id: &str) -> Option<&str> {
        self.get(id).filter(|r| !r.external).map(|r| r.target.as_str())
    }
}

#[derive(Default)]
pub(crate) struct Master {
    pub root: Node,
    pub rels: Rels,
    pub theme: Theme,
    pub clr_map: ClrMap,
}

impl Master {
    pub fn text_style(&self, kind: &str) -> Option<&Node> {
        let name = match placeholder_family(kind) {
            "title" => "titleStyle",
            "body" => "bodyStyle",
            _ => "otherStyle",
        };
        self.root.path(&["txStyles", name])
    }
}

#[derive(Default)]
pub(crate) struct Layout {
    pub root: Node,
    pub rels: Rels,
    pub master: Rc<Master>,
}

struct ShapeContext<'a> {
    sources: [Option<&'a Node>; 2],
    placeholder: Option<&'a Placeholder>,
    map: &'a Map,
    raw: &'a RawXfrm,
    group_fill: &'a Fill,
}

pub(crate) struct Scope<'a> {
    pub rels: &'a Rels,
    pub colors: Colors<'a>,
    pub origin: Origin,
    pub layout: &'a Layout,
    pub index: usize,
    depth: usize,
}

#[derive(Copy, Clone, Debug)]
pub(crate) struct Map {
    sx: f64,
    sy: f64,
    tx: f64,
    ty: f64,
}

#[derive(Copy, Clone, Debug, Default)]
pub(crate) struct RawXfrm {
    x: f64,
    y: f64,
    cx: f64,
    cy: f64,
    rot: f64,
    flip_h: bool,
    flip_v: bool,
    child: Option<(f64, f64, f64, f64)>,
}

pub(crate) fn raw_xfrm(xfrm: &Node) -> RawXfrm {
    let pair = |name: &str, a: &str, b: &str| xfrm.child(name).map(|n| (n.num(a).unwrap_or(0.0), n.num(b).unwrap_or(0.0)));
    let (x, y) = pair("off", "x", "y").unwrap_or_default();
    let (cx, cy) = pair("ext", "cx", "cy").unwrap_or_default();
    let child = match (pair("chOff", "x", "y"), pair("chExt", "cx", "cy")) {
        (Some((a, b)), Some((c, d))) => Some((a, b, c, d)),
        _ => None,
    };
    RawXfrm {
        x,
        y,
        cx,
        cy,
        rot: xfrm.num("rot").unwrap_or(0.0) / 60_000.0,
        flip_h: xfrm.flag("flipH").unwrap_or(false),
        flip_v: xfrm.flag("flipV").unwrap_or(false),
        child,
    }
}

impl Map {
    pub const ROOT: Map = Map { sx: 1.0 / EMU_PER_POINT, sy: 1.0 / EMU_PER_POINT, tx: 0.0, ty: 0.0 };

    pub fn xfrm(&self, r: &RawXfrm) -> Xfrm {
        Xfrm {
            x: (self.tx + self.sx * r.x) as f32,
            y: (self.ty + self.sy * r.y) as f32,
            width: (self.sx * r.cx) as f32,
            height: (self.sy * r.cy) as f32,
            rotation: r.rot as f32,
            flip_h: r.flip_h,
            flip_v: r.flip_v,
        }
    }

    pub fn group(&self, r: &RawXfrm) -> Map {
        let (chx, chy, chcx, chcy) = r.child.unwrap_or((r.x, r.y, r.cx, r.cy));
        let kx = if chcx > 0.0 { r.cx / chcx } else { 1.0 };
        let ky = if chcy > 0.0 { r.cy / chcy } else { 1.0 };
        Map {
            sx: self.sx * kx,
            sy: self.sy * ky,
            tx: self.tx + self.sx * (r.x - chx * kx),
            ty: self.ty + self.sy * (r.y - chy * ky),
        }
    }

    fn offset(&self, r: &RawXfrm) -> Map {
        Map { tx: self.tx + self.sx * r.x, ty: self.ty + self.sy * r.y, ..*self }
    }
}

pub(crate) fn placeholder_family(kind: &str) -> &str {
    match kind {
        "ctrTitle" | "title" => "title",
        "subTitle" | "obj" | "body" => "body",
        other => other,
    }
}

fn non_visual(node: &Node) -> Option<&Node> {
    node.children.iter().find(|c| c.name.starts_with("nv") && c.name.ends_with("Pr"))
}

fn placeholder_of(node: &Node) -> Option<(&str, Option<u32>)> {
    let ph = non_visual(node)?.path(&["nvPr", "ph"])?;
    Some((ph.attr("type").unwrap_or("obj"), ph.uint("idx")))
}

fn find_placeholder<'n>(root: &'n Node, kind: &str, idx: Option<u32>) -> Option<&'n Node> {
    let tree = root.path(&["cSld", "spTree"])?;
    let (mut exact, mut family) = (None, None);
    for node in &tree.children {
        let Some((candidate, index)) = placeholder_of(node) else { continue };
        if idx.is_some() && idx == index {
            return Some(node);
        }
        if candidate == kind {
            if idx.is_none() {
                return Some(node);
            }
            exact.get_or_insert(node);
        } else if placeholder_family(candidate) == placeholder_family(kind) {
            family.get_or_insert(node);
        }
    }
    exact.or(family)
}

fn placeholder_sources<'a>(s: &Scope<'a>, ph: &Placeholder) -> [Option<&'a Node>; 2] {
    if s.origin == Origin::Master {
        return [None; 2];
    }
    let layout = if s.origin == Origin::Slide { find_placeholder(&s.layout.root, &ph.kind, ph.idx) } else { None };
    let kind = layout.and_then(placeholder_of).map_or(ph.kind.as_str(), |(kind, _)| kind);
    [find_placeholder(&s.layout.master.root, kind, None), layout]
}

pub(crate) struct Loader<'b, 'doc> {
    pkg: Package<'b>,
    slide_parts: &'doc [(&'doc str, Option<&'doc str>)],
    pub default_text: Option<&'doc Node>,
    pub table_styles: Option<&'doc Node>,
    masters: HashMap<String, Rc<Master>>,
    layouts: HashMap<String, Rc<Layout>>,
    media: HashMap<String, Arc<[u8]>>,
    notices: Vec<String>,
}

pub(crate) const MAX_GROUP_DEPTH: usize = 64;

pub(crate) fn parse_presentation(bytes: &[u8]) -> Result<Presentation> {
    let mut pkg = Package::open(bytes, Format::Pptx)?;
    let root = pkg.parsed(PRESENTATION_PART, xml::parse)?.ok_or_else(|| pkg.invalid(format!("{PRESENTATION_PART} is missing")))?;
    let size = match root.child("sldSz") {
        Some(sz) => {
            let (Some(cx), Some(cy)) = (sz.num("cx"), sz.num("cy")) else {
                return Err(pkg.invalid("p:sldSz lacks cx or cy"));
            };
            if cx <= 0.0 || cy <= 0.0 {
                return Err(pkg.invalid(format!("slide size {cx} x {cy} EMU is not positive")));
            }
            PageSize { width: pt(cx), height: pt(cy) }
        }
        None => DEFAULT_SLIDE_SIZE,
    };
    let rels = read_rels(&mut pkg, PRESENTATION_PART)?;
    let mut by_id = HashMap::new();
    let mut slide_parts = Vec::new();
    for sld in root.items("sldIdLst", "sldId") {
        let rid = sld.rel_attr("id").ok_or_else(|| pkg.invalid("p:sldId lacks r:id"))?;
        by_id.entry(sld.attr("id").unwrap_or_default()).or_insert(slide_parts.len());
        let part = rels.get(rid).filter(|r| r.kind.ends_with("/slide")).map(|r| r.target.as_str());
        slide_parts.push((rid, part));
    }
    let mut slide_sections = vec![None; slide_parts.len()];
    let mut sections = Vec::new();
    for ext in root.items("extLst", "ext") {
        for section in ext.items("sectionLst", "section") {
            let slides = section
                .items("sldIdLst", "sldId")
                .filter_map(|s| by_id.get(s.attr("id")?).copied())
                .inspect(|&i| { slide_sections[i].get_or_insert(sections.len()); })
                .collect();
            sections.push(Section { name: section.attr("name").unwrap_or_default().to_owned(), slides });
        }
    }
    let table_styles = rels.kind("/tableStyles").and_then(|r| pkg.parsed(&r.target, xml::parse).ok().flatten());
    let mut loader = Loader {
        pkg,
        default_text: root.child("defaultTextStyle"),
        table_styles: table_styles.as_ref(),
        slide_parts: &slide_parts,
        masters: HashMap::new(),
        layouts: HashMap::new(),
        media: HashMap::new(),
        notices: Vec::new(),
    };
    let mut slides = Vec::with_capacity(slide_parts.len());
    for (index, &(rid, part)) in slide_parts.iter().enumerate() {
        let parsed = match part {
            Some(part) => loader.slide(index, part),
            None => Err(invalid(Format::Pptx, format!("slide relationship {rid} is missing"))),
        };
        let mut slide = parsed.unwrap_or_else(|e| SlideModel {
            index, part: part.unwrap_or_default().to_owned(), error: Some(e.message), ..SlideModel::default()
        });
        slide.section = slide_sections[index];
        slide.unsupported = std::mem::take(&mut loader.notices);
        slides.push(slide);
    }
    Ok(Presentation { size, slides, sections, media: loader.media })
}

fn read_rels(pkg: &mut Package<'_>, part: &str) -> Result<Rels> {
    let path = resolve_target(part, &format!("_rels/{}.rels", part.rsplit('/').next().unwrap_or(part)));
    let Some(root) = pkg.parsed(&path, xml::parse)? else { return Ok(Rels::default()) };
    let mut rels = Rels::default();
    for r in root.all("Relationship") {
        let (Some(id), Some(kind), Some(target)) = (r.attr("Id"), r.attr("Type"), r.attr("Target")) else {
            return Err(pkg.invalid(format!("{path}: Relationship lacks Id, Type or Target")));
        };
        let external = r.attr("TargetMode") == Some("External");
        let target = if external { target.to_owned() } else { resolve_target(part, target) };
        rels.ids.entry(id.to_owned()).or_insert(rels.entries.len());
        rels.entries.push(Rel { kind: kind.to_owned(), target, external });
    }
    Ok(rels)
}

impl Line {
    pub(super) fn new(width: f32, fill: Fill) -> Self {
        Self {
            width,
            fill,
            dash: Dash::Solid,
            cap: LineCap::Flat,
            join: LineJoin::Round,
            head: None,
            tail: None,
            compound: "sng".into(),
        }
    }
}

impl Loader<'_, '_> {
    fn xml(&mut self, part: &str) -> Result<Option<Node>> {
        self.pkg.parsed(part, xml::parse)
    }

    fn related_xml(&mut self, rels: &Rels, kind: &str) -> Result<Option<Node>> {
        rels.kind(kind).map_or(Ok(None), |r| self.xml(&r.target))
    }

    fn layer(&mut self, part: &str, kind: &str) -> Result<(Node, Rels)> {
        let root = self.xml(part)?.ok_or_else(|| self.pkg.invalid(format!("slide {kind} {part} is missing")))?;
        Ok((root, read_rels(&mut self.pkg, part)?))
    }

    fn notice(&mut self, message: String) {
        if !self.notices.contains(&message) {
            self.notices.push(message);
        }
    }

    fn skip<T>(&mut self, message: String) -> Result<Option<T>> {
        self.notice(message);
        Ok(None)
    }

    pub fn want(&mut self, part: &str) -> Option<String> {
        if !self.media.contains_key(part) {
            let bytes = match self.pkg.read(part) {
                Ok(Some(bytes)) => bytes,
                Ok(None) => {
                    self.notice(format!("{part} is missing"));
                    return None;
                }
                Err(e) => {
                    self.notice(e.message);
                    return None;
                }
            };
            self.media.insert(part.to_owned(), bytes.into());
        }
        Some(part.to_owned())
    }

    fn master(&mut self, part: &str) -> Result<Rc<Master>> {
        if let Some(m) = self.masters.get(part) {
            return Ok(m.clone());
        }
        let (root, rels) = self.layer(part, "master")?;
        let theme = self.related_xml(&rels, "/theme")?.map(Theme::parse).unwrap_or_default();
        let clr_map = root.child("clrMap").map(ClrMap::parse).unwrap_or_default();
        let master = Rc::new(Master { root, rels, theme, clr_map });
        self.masters.insert(part.to_owned(), master.clone());
        Ok(master)
    }

    fn layout(&mut self, part: &str) -> Result<Rc<Layout>> {
        if let Some(l) = self.layouts.get(part) {
            return Ok(l.clone());
        }
        let (root, rels) = self.layer(part, "layout")?;
        let master = rels.kind("/slideMaster").map(|r| self.master(&r.target)).transpose()?.unwrap_or_default();
        let layout = Rc::new(Layout { root, rels, master });
        self.layouts.insert(part.to_owned(), layout.clone());
        Ok(layout)
    }

    fn slide(&mut self, index: usize, part: &str) -> Result<SlideModel> {
        let (root, rels) = self.layer(part, "part")?;
        let layout = rels.kind("/slideLayout").map(|r| self.layout(&r.target)).transpose()?.unwrap_or_default();
        let master = &layout.master;
        let layers = [
            (&master.root, &master.rels, Origin::Master),
            (&layout.root, &layout.rels, Origin::Layout),
            (&root, &rels, Origin::Slide),
        ];
        let map = [&root, &layout.root].into_iter().find_map(|node| node.path(&["clrMapOvr", "overrideClrMapping"])).map(ClrMap::parse);
        let colors = Colors { theme: &master.theme, map: map.as_ref().unwrap_or(&master.clr_map), placeholder: None };
        let scope = |rels, origin| Scope { rels, colors, origin, layout: &layout, index, depth: 0 };
        let mut elements = Vec::new();
        let show_master = root.flag("showMasterSp").unwrap_or(true);
        for (node, rels, origin) in layers {
            if origin != Origin::Slide && !show_master { continue; }
            if origin == Origin::Master && layout.root.flag("showMasterSp") == Some(false) { continue; }
            if let Some(tree) = node.path(&["cSld", "spTree"]) {
                elements.extend(self.tree(&scope(rels, origin), tree, &Map::ROOT, &Fill::None)?);
            }
        }
        let background = layers.into_iter().rev().find_map(|(node, rels, _)| self.background(&scope(rels, Origin::Slide), node));
        let notes = self.related_xml(&rels, "/notesSlide")?.as_ref().and_then(notes_text);
        Ok(SlideModel {
            index,
            part: part.to_owned(),
            hidden: root.attr("show").is_some_and(|v| v == "0" || v == "false"),
            background,
            elements,
            notes,
            timing: root.child("timing").map(|t| parse_timing(t, colors)),
            transition: root.child("transition").map(parse_transition),
            ..SlideModel::default()
        })
    }

    fn background(&mut self, s: &Scope<'_>, root: &Node) -> Option<Fill> {
        let bg = root.path(&["cSld", "bg"])?;
        if let Some(pr) = bg.child("bgPr") {
            return self.fill_in(s, s.colors, pr, &Fill::None);
        }
        self.fill_ref(s, bg.child("bgRef")?)
    }

    fn fill_ref(&mut self, s: &Scope<'_>, r: &Node) -> Option<Fill> {
        let idx = r.int("idx")?;
        let theme = s.colors.theme;
        let entry = match idx {
            1001.. => theme.bg_fills.get((idx - 1001) as usize),
            1..=999 => theme.fills.get((idx - 1) as usize),
            _ => None,
        }?;
        self.fill_node(s, s.colors.with_placeholder(s.colors.color_in(r)), entry, &Fill::None)
    }

    pub fn tree(&mut self, s: &Scope<'_>, tree: &Node, map: &Map, group_fill: &Fill) -> Result<Vec<Element>> {
        if s.depth > MAX_GROUP_DEPTH {
            self.notice(format!("groups nested deeper than {MAX_GROUP_DEPTH} levels are not shown"));
            return Ok(Vec::new());
        }
        let child_scope = Scope { depth: s.depth + 1, ..*s };
        let mut out = Vec::new();
        for child in &tree.children {
            if s.origin != Origin::Slide && placeholder_of(child).is_some() {
                continue;
            }
            if let Some(element) = self.element(&child_scope, child, map, group_fill)? {
                out.push(element);
            }
        }
        Ok(out)
    }

    fn element(&mut self, s: &Scope<'_>, node: &Node, map: &Map, group_fill: &Fill) -> Result<Option<Element>> {
        match node.name.as_str() {
            "sp" | "cxnSp" | "pic" | "graphicFrame" | "grpSp" => {}
            "contentPart" => return self.skip("ink (p:contentPart) is not drawn".to_owned()),
            UNSUPPORTED => return self.skip(unsupported_message(node.attr("requires").unwrap_or_default())),
            _ => return Ok(None),
        }
        let nv = non_visual(node);
        let c_nv = nv.and_then(|n| n.child("cNvPr"));
        let placeholder = placeholder_of(node).map(|(kind, idx)| Placeholder { kind: kind.to_owned(), idx });
        let sources = placeholder.as_ref().map(|ph| placeholder_sources(s, ph)).unwrap_or_default();
        let own_xfrm = match node.name.as_str() {
            "graphicFrame" => node.child("xfrm"),
            "grpSp" => node.path(&["grpSpPr", "xfrm"]),
            _ => node.path(&["spPr", "xfrm"]),
        };
        let raw = own_xfrm
            .or_else(|| sources.iter().rev().flatten().find_map(|n| n.path(&["spPr", "xfrm"])))
            .map(raw_xfrm)
            .unwrap_or_default();
        let name = c_nv.and_then(|c| c.attr("name")).unwrap_or_default().to_owned();
        let kind = match node.name.as_str() {
            "grpSp" => {
                let pr = node.child("grpSpPr");
                let fill = pr.and_then(|p| self.fill_in(s, s.colors, p, group_fill)).unwrap_or_else(|| group_fill.clone());
                ElementKind::Group(self.tree(s, node, &map.group(&raw), &fill)?)
            }
            "graphicFrame" => match self.graphic_frame(s, node, map, &raw, &name)? {
                Some(kind) => kind,
                None => return Ok(None),
            },
            _ => {
                let context = ShapeContext { sources, placeholder: placeholder.as_ref(), map, raw: &raw, group_fill };
                self.shape(s, node, context)
            }
        };
        Ok(Some(Element {
            id: c_nv.and_then(|c| c.uint("id")).unwrap_or(0),
            name,
            origin: s.origin,
            hidden: c_nv.and_then(|c| c.flag("hidden")).unwrap_or(false),
            xfrm: map.xfrm(&raw),
            placeholder,
            link: c_nv.and_then(|c| c.child("hlinkClick")).and_then(|h| self.link(s, h)),
            kind,
        }))
    }

    fn shape(&mut self, s: &Scope<'_>, node: &Node, context: ShapeContext<'_>) -> ElementKind {
        let ShapeContext { sources, placeholder, map, raw, group_fill } = context;
        let props = [sources[0], sources[1], Some(node)].map(|n| n?.child("spPr"));
        let style = node.child("style");
        let appearance = |loader: &mut Self| {
            let geometry = props.iter().rev().flatten().find_map(|p| geometry(p, raw)).unwrap_or_else(rect_geometry);
            let line = loader.line(s, style, props.iter().flatten().filter_map(|p| p.child("ln")));
            (geometry, line, loader.shadow(s, style, &props))
        };
        if node.name == "pic" {
            let fill = node.child("blipFill").map_or(
                ImageFill { image: None, svg: None, crop: (0.0, 0.0, 0.0, 0.0), alpha: 1.0, tile: false },
                |b| self.image_fill(s, b),
            );
            let media = non_visual(node).and_then(|n| n.child("nvPr")).and_then(|pr| {
                let (kind, el) = [("videoFile", MediaKind::Video), ("quickTimeFile", MediaKind::Video), ("audioFile", MediaKind::Audio), ("wavAudioFile", MediaKind::Audio)]
                    .into_iter()
                    .find_map(|(name, kind)| pr.child(name).map(|el| (kind, el)))?;
                let rid = pr.find("media").and_then(|m| m.rel_attr("embed")).or_else(|| el.rel_attr("link").or_else(|| el.rel_attr("embed")));
                Some(Media { kind, target: rid.and_then(|id| s.rels.get(id)).map(|r| r.target.clone()) })
            });
            let (geometry, line, shadow) = appearance(self);
            return ElementKind::Picture(Picture { fill, geometry, line, shadow, media });
        }
        let fill = props.iter().rev().flatten()
            .find_map(|p| self.fill_in(s, s.colors, p, group_fill))
            .or_else(|| self.fill_ref(s, style?.child("fillRef")?))
            .unwrap_or_default();
        let (geometry, line, shadow) = appearance(self);
        let text = node.child("txBody").map(|tx| {
            let list = match placeholder {
                Some(ph) => s.layout.master.text_style(&ph.kind),
                None => self.default_text,
            };
            let font = style.and_then(|st| st.child("fontRef"));
            let mut body = self.text_body(s, tx, TextDefaults {
                list,
                parents: sources.map(|n| n?.child("txBody")),
                font: font.and_then(|r| s.colors.theme.font_ref(r)),
                color: font.and_then(|r| s.colors.color_in(r)),
                ..Default::default()
            });
            body.rect = node.child("txXfrm").map(|t| map.xfrm(&raw_xfrm(t)));
            body
        });
        ElementKind::Shape(ShapeElement { geometry, fill, line, shadow, text, connector: node.name == "cxnSp" })
    }

    pub fn line<'n>(&mut self, s: &Scope<'_>, style: Option<&Node>, lines: impl IntoIterator<Item = &'n Node>) -> Option<Line> {
        let mut line = Line::new(0.75, Fill::None);
        if let Some(r) = style.and_then(|st| st.child("lnRef"))
            && let Some(idx) = r.int("idx").filter(|i| *i > 0)
            && let Some(entry) = s.colors.theme.lines.get((idx - 1) as usize)
        {
            self.apply_line(s, s.colors.with_placeholder(s.colors.color_in(r)), &mut line, entry);
        }
        for ln in lines {
            self.apply_line(s, s.colors, &mut line, ln);
        }
        (line.fill != Fill::None).then_some(line)
    }

    pub fn apply_line(&mut self, s: &Scope<'_>, colors: Colors<'_>, line: &mut Line, ln: &Node) {
        line.width = emu_attr(ln, "w").unwrap_or(line.width);
        match ln.attr("cap") {
            Some("rnd") => line.cap = LineCap::Round,
            Some("sq") => line.cap = LineCap::Square,
            Some("flat") => line.cap = LineCap::Flat,
            _ => {}
        }
        if let Some(c) = ln.attr("cmpd") {
            line.compound = c.to_owned();
        }
        for c in &ln.children {
            match c.name.as_str() {
                "prstDash" => {
                    line.dash = match c.attr("val") {
                        Some("solid") | None => Dash::Solid,
                        Some(v) => Dash::Preset(v.to_owned()),
                    }
                }
                "custDash" => {
                    line.dash = Dash::Custom(c.all("ds").map(|d| (d.percent("d", 0.0), d.percent("sp", 0.0))).collect());
                }
                "round" => line.join = LineJoin::Round,
                "bevel" => line.join = LineJoin::Bevel,
                "miter" => line.join = LineJoin::Miter(c.percent("lim", 8.0)),
                "headEnd" | "tailEnd" => {
                    let end = c.attr("type").filter(|t| *t != "none").map(|kind| LineEnd {
                        kind: kind.to_owned(),
                        width: c.attr("w").unwrap_or("med").to_owned(),
                        length: c.attr("len").unwrap_or("med").to_owned(),
                    });
                    if c.name == "headEnd" { line.head = end } else { line.tail = end }
                }
                _ => {
                    if let Some(fill) = self.fill_node(s, colors, c, &Fill::None) {
                        line.fill = fill;
                    }
                }
            }
        }
    }

    fn shadow(&self, s: &Scope<'_>, style: Option<&Node>, props: &[Option<&Node>]) -> Option<Shadow> {
        if let Some(effects) = props.iter().rev().flatten().find_map(|p| p.child("effectLst")) {
            return effects.child("outerShdw").map(|o| outer_shadow(s.colors, o));
        }
        let r = style?.child("effectRef")?;
        let idx = r.int("idx").filter(|i| *i > 0)?;
        let entry = s.colors.theme.effects.get((idx - 1) as usize)?;
        let o = entry.path(&["effectLst", "outerShdw"])?;
        Some(outer_shadow(s.colors.with_placeholder(s.colors.color_in(r)), o))
    }

    pub fn fill_in(&mut self, s: &Scope<'_>, colors: Colors<'_>, parent: &Node, group_fill: &Fill) -> Option<Fill> {
        parent.children.iter().find_map(|c| self.fill_node(s, colors, c, group_fill))
    }

    pub fn fill_node(&mut self, s: &Scope<'_>, colors: Colors<'_>, node: &Node, group_fill: &Fill) -> Option<Fill> {
        Some(match node.name.as_str() {
            "noFill" => Fill::None,
            "solidFill" => Fill::Solid(colors.color_in(node).unwrap_or(Color([0, 0, 0, 255]))),
            "gradFill" => {
                let mut stops: Vec<(f32, Color)> = node
                    .items("gsLst", "gs")
                    .filter_map(|g| Some((g.percent("pos", 0.0), colors.color_in(g)?)))
                    .collect();
                stops.sort_by(|a, b| a.0.total_cmp(&b.0));
                let kind = match node.child("path") {
                    Some(p) => GradientKind::Path {
                        shape: p.attr("path").unwrap_or("circle").to_owned(),
                        focus: rect_percent(p.child("fillToRect")),
                    },
                    None => {
                        let lin = node.child("lin");
                        GradientKind::Linear {
                            angle: lin.and_then(|l| l.num("ang")).unwrap_or(0.0) as f32 / 60_000.0,
                            scaled: lin.and_then(|l| l.flag("scaled")).unwrap_or(false),
                        }
                    }
                };
                Fill::Gradient(Gradient { stops, kind, rotate_with_shape: node.flag("rotWithShape").unwrap_or(true) })
            }
            "pattFill" => {
                let color = |name, default| node.child(name).and_then(|c| colors.color_in(c)).unwrap_or(Color(default));
                Fill::Pattern {
                    preset: node.attr("prst").unwrap_or("pct5").to_owned(),
                    foreground: color("fgClr", [0, 0, 0, 255]),
                    background: color("bgClr", [255, 255, 255, 255]),
                }
            }
            "blipFill" => Fill::Image(self.image_fill(s, node)),
            "grpFill" => group_fill.clone(),
            _ => return None,
        })
    }

    pub fn image_fill(&mut self, s: &Scope<'_>, blip_fill: &Node) -> ImageFill {
        let blip = blip_fill.child("blip");
        let part = |n: Option<&Node>| n.and_then(|b| b.rel_attr("embed")).and_then(|id| s.rels.part(id));
        let image = part(blip);
        let svg = part(blip.and_then(|b| b.find("svgBlip"))).and_then(|p| self.want(p));
        let lower = image.unwrap_or_default().to_ascii_lowercase();
        if svg.is_none() && [".emf", ".wmf", ".emz", ".wmz"].iter().any(|e| lower.ends_with(e)) {
            self.notice(format!("{} is an EMF/WMF picture and is not drawn", image.unwrap_or_default()));
        }
        if blip.is_some_and(|b| b.rel_attr("link").is_some() && b.rel_attr("embed").is_none()) {
            self.notice("a linked (external) picture is not drawn".to_owned());
        }
        ImageFill {
            image: image.and_then(|p| self.want(p)),
            svg,
            crop: rect_percent(blip_fill.child("srcRect")),
            alpha: blip.and_then(|b| b.child("alphaModFix")).map_or(1.0, |a| a.percent("amt", 1.0)),
            tile: blip_fill.child("tile").is_some(),
        }
    }

    fn graphic_frame(&mut self, s: &Scope<'_>, node: &Node, map: &Map, raw: &RawXfrm, name: &str) -> Result<Option<ElementKind>> {
        let Some(data) = node.path(&["graphic", "graphicData"]) else { return Ok(None) };
        if let Some(tbl) = data.child("tbl") {
            return Ok(Some(ElementKind::Table(self.table(s, tbl))));
        }
        if let Some(chart) = data.child("chart") {
            let Some(part) = chart.rel_attr("id").and_then(|id| s.rels.part(id)) else {
                return self.skip(format!("chart {name} has no chart part"));
            };
            return match self.xml(part)? {
                Some(root) => Ok(Some(ElementKind::Chart(super::chart::parse_chart(&root, s.colors)))),
                None => self.skip(format!("chart part {part} is missing")),
            };
        }
        if let Some(ids) = data.child("relIds") {
            return self.smart_art(s, ids, map, raw, name);
        }
        if let Some(ole) = data.find("oleObj") {
            let prog = ole.attr("progId").unwrap_or("object");
            let Some(pic) = ole.find("pic") else {
                return self.skip(format!("OLE object {name} ({prog}) has no preview picture and is not drawn"));
            };
            self.notice(format!("OLE object {name} ({prog}) is shown as its preview picture"));
            return Ok(Some(self.shape(s, pic, ShapeContext {
                sources: [None, None], placeholder: None, map, raw, group_fill: &Fill::default(),
            })));
        }
        let uri = data.attr("uri").unwrap_or("unknown");
        self.skip(format!("{name}: graphic {uri} is not drawn"))
    }

    fn smart_art(&mut self, s: &Scope<'_>, ids: &Node, map: &Map, raw: &RawXfrm, name: &str) -> Result<Option<ElementKind>> {
        let mut drawing = None;
        if let Some(data_part) = ids.rel_attr("dm").and_then(|id| s.rels.part(id))
            && let Some(data) = self.xml(data_part)?
        {
            drawing = data.find("dataModelExt").and_then(|e| e.attr("relId")).and_then(|id| s.rels.part(id));
        }
        let drawing = drawing.or_else(|| {
            let mut all = s.rels.entries.iter().filter(|r| r.kind.ends_with("/diagramDrawing"));
            match (all.next(), all.next()) {
                (Some(only), None) => Some(only.target.as_str()),
                _ => None,
            }
        });
        let Some(part) = drawing else {
            return self.skip(format!("SmartArt {name} has no drawing part and is not drawn"));
        };
        let Some(root) = self.xml(part)? else {
            return self.skip(format!("SmartArt drawing {part} is missing"));
        };
        let rels = read_rels(&mut self.pkg, part)?;
        let inner = Scope { rels: &rels, ..*s };
        let empty = Node::default();
        let tree = root.find("spTree").unwrap_or(&empty);
        Ok(Some(ElementKind::Group(self.tree(&inner, tree, &map.offset(raw), &Fill::None)?)))
    }

    pub fn link(&self, s: &Scope<'_>, h: &Node) -> Option<LinkTarget> {
        let action = h.attr("action").unwrap_or_default();
        let last = self.slide_parts.len().saturating_sub(1);
        if let Some(jump) = action.strip_prefix("ppaction://hlinkshowjump?jump=") {
            return Some(LinkTarget::Page(match jump {
                "nextslide" => (s.index + 1).min(last),
                "previousslide" => s.index.saturating_sub(1),
                "firstslide" => 0,
                "lastslide" => last,
                _ => return None,
            }));
        }
        let rel = s.rels.get(h.rel_attr("id")?)?;
        if action.starts_with("ppaction://hlinksldjump") || (!rel.external && rel.kind.ends_with("/slide")) {
            return self.slide_parts.iter().position(|&(_, p)| p == Some(rel.target.as_str())).map(LinkTarget::Page);
        }
        if action.starts_with("ppaction://") {
            return None;
        }
        rel.external.then(|| LinkTarget::Url(rel.target.clone()))
    }
}

fn unsupported_message(requires: &str) -> String {
    let what = match requires.split_whitespace().next().unwrap_or_default() {
        "am3d" => "3D model",
        "cx" | "cx1" | "cx2" | "cx3" | "cx4" | "cx5" | "cx6" | "cx7" | "cx8" => "chart (chartex)",
        "a14" => "equation",
        "aink" | "p14ink" => "ink",
        "v" => "VML object",
        _ => "content",
    };
    format!("{what} requiring \"{requires}\" is shown as its fallback")
}

fn rect_percent(node: Option<&Node>) -> (f32, f32, f32, f32) {
    let Some(rect) = node else { return Default::default() };
    ["l", "t", "r", "b"].map(|key| rect.percent(key, 0.0)).into()
}

fn outer_shadow(colors: Colors<'_>, o: &Node) -> Shadow {
    Shadow {
        blur: emu_attr(o, "blurRad").unwrap_or(0.0),
        distance: emu_attr(o, "dist").unwrap_or(0.0),
        direction: o.num("dir").unwrap_or(0.0) as f32 / 60_000.0,
        color: colors.color_in(o).unwrap_or(Color([0, 0, 0, 255])),
        scale: (o.percent("sx", 1.0), o.percent("sy", 1.0)),
        rotate_with_shape: o.flag("rotWithShape").unwrap_or(true),
    }
}

fn notes_text(root: &Node) -> Option<String> {
    let tree = root.path(&["cSld", "spTree"])?;
    let bodies = tree.children.iter().filter(|sp| matches!(placeholder_of(sp), Some(("body", _))));
    let mut notes = String::new();
    for p in bodies.flat_map(|sp| sp.items("txBody", "p")) {
        let start = notes.len();
        if start > 0 { notes.push('\n'); }
        for run in &p.children {
            match run.name.as_str() {
                "r" | "fld" => notes.push_str(run.child("t").map_or("", |t| &t.text)),
                "br" => notes.push('\n'),
                _ => {}
            }
        }
        if notes[start..].trim().is_empty() { notes.truncate(start); }
    }
    (!notes.is_empty()).then_some(notes)
}

fn rect_geometry() -> Geometry {
    Geometry::Preset { name: "rect".into(), adjust: Vec::new() }
}

fn geometry(sp_pr: &Node, raw: &RawXfrm) -> Option<Geometry> {
    if let Some(p) = sp_pr.child("prstGeom") {
        let adjust = p
            .items("avLst", "gd")
            .filter_map(|g| {
                let v = g.attr("fmla")?.strip_prefix("val ")?.trim().parse().ok()?;
                Some((g.attr("name")?.to_owned(), v))
            })
            .collect();
        return Some(Geometry::Preset { name: p.attr("prst").unwrap_or("rect").to_owned(), adjust });
    }
    let c = sp_pr.child("custGeom")?;
    let (w, h) = (raw.cx, raw.cy);
    let mut guides = builtin_guides(w, h);
    for list in ["avLst", "gdLst"] {
        for g in c.items(list, "gd") {
            if let (Some(name), Some(fmla)) = (g.attr("name"), g.attr("fmla")) {
                let v = eval_guide(fmla, &guides);
                guides.insert(name.to_owned(), v);
            }
        }
    }
    let val = |s: Option<&str>| s.map_or(0.0, |s| s.trim().parse().unwrap_or_else(|_| guides.get(s).copied().unwrap_or(0.0)));
    let paths = c
        .items("pathLst", "path")
        .map(|p| {
            let commands = p
                .children
                .iter()
                .filter_map(|cmd| {
                    let mut points = cmd.all("pt").map(|q| (val(q.attr("x")), val(q.attr("y"))));
                    Some(match cmd.name.as_str() {
                        "moveTo" | "lnTo" => {
                            let (x, y) = points.next().unwrap_or_default();
                            if cmd.name == "moveTo" { PathCommand::MoveTo(x, y) } else { PathCommand::LineTo(x, y) }
                        }
                        "cubicBezTo" | "quadBezTo" => {
                            let (a, b) = (points.next()?, points.next()?);
                            let curve = if cmd.name == "cubicBezTo" { PathCommand::CubicTo(a, b, points.next()?) } else { PathCommand::QuadTo(a, b) };
                            return points.next().is_none().then_some(curve);
                        }
                        "arcTo" => PathCommand::ArcTo {
                            wr: val(cmd.attr("wR")),
                            hr: val(cmd.attr("hR")),
                            start: val(cmd.attr("stAng")) / 60_000.0,
                            sweep: val(cmd.attr("swAng")) / 60_000.0,
                        },
                        "close" => PathCommand::Close,
                        _ => return None,
                    })
                })
                .collect();
            let size = |a, d| p.num(a).filter(|v| *v > 0.0).unwrap_or(d);
            GeomPath {
                width: size("w", w),
                height: size("h", h),
                fill: p.attr("fill") != Some("none"),
                stroke: p.flag("stroke").unwrap_or(true),
                commands,
            }
        })
        .collect();
    Some(Geometry::Custom(paths))
}

fn builtin_guides(w: f64, h: f64) -> HashMap<String, f64> {
    let (ss, ls) = (w.min(h), w.max(h));
    let mut g: HashMap<String, f64> = [
        ("w", w), ("h", h), ("ss", ss), ("ls", ls), ("l", 0.0), ("t", 0.0), ("r", w), ("b", h),
        ("hc", w / 2.0), ("vc", h / 2.0), ("cd2", 10_800_000.0), ("cd4", 5_400_000.0), ("cd8", 2_700_000.0),
        ("3cd4", 16_200_000.0), ("3cd8", 8_100_000.0), ("5cd8", 13_500_000.0), ("7cd8", 18_900_000.0),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v))
    .collect();
    for d in [2.0, 3.0, 4.0, 5.0, 6.0, 8.0, 10.0, 12.0, 16.0, 24.0, 32.0] {
        g.insert(format!("wd{d}"), w / d);
        g.insert(format!("hd{d}"), h / d);
        g.insert(format!("ssd{d}"), ss / d);
    }
    g
}

pub(crate) fn eval_guide(fmla: &str, guides: &HashMap<String, f64>) -> f64 {
    let mut parts = fmla.split_whitespace();
    let op = parts.next().unwrap_or("val");
    let mut args = parts.map(|t| t.parse().unwrap_or_else(|_| guides.get(t).copied().unwrap_or(0.0)));
    let [a, b, c] = std::array::from_fn(|_| args.next().unwrap_or_default());
    let rad = |v: f64| (v / 60_000.0).to_radians();
    match op {
        "*/" => if c == 0.0 { 0.0 } else { a * b / c },
        "+-" => a + b - c,
        "+/" => if c == 0.0 { 0.0 } else { (a + b) / c },
        "?:" => if a > 0.0 { b } else { c },
        "abs" => a.abs(),
        "at2" => b.atan2(a).to_degrees() * 60_000.0,
        "cat2" => a * c.atan2(b).cos(),
        "sat2" => a * c.atan2(b).sin(),
        "cos" => a * rad(b).cos(),
        "sin" => a * rad(b).sin(),
        "tan" => a * rad(b).tan(),
        "max" => a.max(b),
        "min" => a.min(b),
        "mod" => (a * a + b * b + c * c).sqrt(),
        "pin" => b.clamp(a.min(c), c.max(a)),
        "sqrt" => a.max(0.0).sqrt(),
        _ => a,
    }
}
