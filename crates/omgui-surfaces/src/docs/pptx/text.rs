use super::model::*;
use super::parse::{Loader, Scope, emu_attr};
use super::xml::Node;
use crate::docs::ooxml::{letters, roman};

#[derive(Default)]
pub(super) struct TextDefaults<'a> {
    pub list: Option<&'a Node>,
    pub parents: [Option<&'a Node>; 2],
    pub font: Option<&'a str>,
    pub color: Option<Color>,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
}

pub(super) fn default_body() -> BodyProps {
    BodyProps {
        insets: (7.2, 3.6, 7.2, 3.6),
        anchor: Anchor::Top,
        anchor_center: false,
        vertical: "horz".into(),
        wrap: true,
        autofit: Autofit::None,
        rotation: 0.0,
        columns: 1,
    }
}

pub(super) fn anchor(value: &str) -> Anchor {
    match value {
        "ctr" => Anchor::Middle,
        "b" => Anchor::Bottom,
        _ => Anchor::Top,
    }
}

fn apply_body(body: &mut BodyProps, b: &Node) {
    let insets = &mut body.insets;
    for (name, slot) in [("lIns", &mut insets.0), ("tIns", &mut insets.1), ("rIns", &mut insets.2), ("bIns", &mut insets.3)] {
        *slot = emu_attr(b, name).unwrap_or(*slot);
    }
    body.anchor = b.attr("anchor").map_or(body.anchor, anchor);
    body.anchor_center = b.flag("anchorCtr").unwrap_or(body.anchor_center);
    if let Some(v) = b.attr("vert") {
        body.vertical = v.to_owned();
    }
    body.wrap = b.attr("wrap").map_or(body.wrap, |w| w != "none");
    body.rotation = b.num("rot").map_or(body.rotation, |r| r as f32 / 60_000.0);
    body.columns = b.int("numCol").map_or(body.columns, |n| n.max(1) as u32);
    for c in &b.children {
        match c.name.as_str() {
            "noAutofit" => body.autofit = Autofit::None,
            "spAutoFit" => body.autofit = Autofit::Shape,
            "normAutofit" => {
                body.autofit = Autofit::Normal {
                    font_scale: c.num("fontScale").unwrap_or(100_000.0) as f32 / 100_000.0,
                    line_reduction: c.num("lnSpcReduction").unwrap_or(0.0) as f32 / 100_000.0,
                }
            }
            _ => {}
        }
    }
}

fn spacing(n: &Node) -> Option<Spacing> {
    if let Some(p) = n.child("spcPct") {
        return Some(Spacing::Percent(p.num("val").unwrap_or(100_000.0) as f32 / 100_000.0));
    }
    n.child("spcPts").map(|p| Spacing::Points(p.num("val").unwrap_or(0.0) as f32 / 100.0))
}

pub(crate) fn auto_number(scheme: &str, n: u32) -> String {
    let (body, rest) = if let Some(r) = scheme.strip_prefix("alphaLc") {
        (letters(n, false), r)
    } else if let Some(r) = scheme.strip_prefix("alphaUc") {
        (letters(n, true), r)
    } else if let Some(r) = scheme.strip_prefix("romanLc") {
        (roman(n, false), r)
    } else if let Some(r) = scheme.strip_prefix("romanUc") {
        (roman(n, true), r)
    } else {
        (n.to_string(), scheme.strip_prefix("arabic").unwrap_or("Period"))
    };
    match rest {
        "ParenR" => format!("{body})"),
        "ParenBoth" => format!("({body})"),
        "Plain" => body,
        "Minus" => format!("- {body} -"),
        _ => format!("{body}."),
    }
}

pub(super) fn paragraph_props(level: u32) -> ParaProps {
    ParaProps {
        level,
        align: Align::Left,
        indent: 0.0,
        margin_left: 0.0,
        space_before: Spacing::Points(0.0),
        space_after: Spacing::Points(0.0),
        line_spacing: Spacing::Percent(1.0),
        rtl: false,
        bullet: Bullet { kind: BulletKind::None, font: None, color: None, size: 1.0, size_points: None },
    }
}

pub(super) fn run_props(size: f32, font: String, color: Color) -> RunProps {
    RunProps {
        size,
        bold: false,
        italic: false,
        underline: None,
        strike: None,
        baseline: 0.0,
        caps: None,
        font,
        color,
        highlight: None,
        spacing: 0.0,
        link: None,
    }
}

fn list_properties<'a>(list: &'a Node, level: &str) -> [Option<&'a Node>; 2] {
    [list.child("defPPr"), list.child(level)]
}

impl Loader<'_> {
    pub(super) fn text_body(&self, s: &Scope<'_>, tx: &Node, defaults: TextDefaults<'_>) -> TextBody {
        let mut body = default_body();
        for node in defaults.parents.into_iter().flatten().chain([tx]) {
            if let Some(b) = node.child("bodyPr") {
                apply_body(&mut body, b);
            }
        }
        let [master, layout] = defaults.parents.map(|n| n?.child("lstStyle"));
        let local = tx.child("lstStyle");
        let mut counters = [const { None }; 9];
        let mut paragraphs = Vec::new();
        for p in tx.all("p") {
            let ppr = p.child("pPr");
            let level = ppr.and_then(|n| n.int("lvl")).unwrap_or(0).clamp(0, 8) as usize;
            let mut props = paragraph_props(level as u32);
            let mut base = run_props(18.0, s.theme().minor.clone(), s.colors.scheme("tx1"));
            let lvl = format!("lvl{}pPr", level + 1);
            for pr in [defaults.list, master, layout].into_iter().flatten().flat_map(|list| list_properties(list, &lvl)).flatten() {
                self.apply_ppr(s, &mut props, &mut base, pr);
            }
            if let Some(font) = defaults.font {
                base.font = font.to_owned();
            }
            base.color = defaults.color.unwrap_or(base.color);
            base.bold = defaults.bold.unwrap_or(base.bold);
            base.italic = defaults.italic.unwrap_or(base.italic);
            for pr in local.into_iter().flat_map(|list| list_properties(list, &lvl)).flatten().chain(ppr) {
                self.apply_ppr(s, &mut props, &mut base, pr);
            }
            let mut runs = Vec::new();
            let mut end = base.clone();
            for c in &p.children {
                let mut rp = base.clone();
                if let Some(r) = c.child("rPr") {
                    self.apply_rpr(s, &mut rp, r);
                }
                let text = || c.child("t").map(|t| t.text.clone()).unwrap_or_default();
                let (text, kind) = match c.name.as_str() {
                    "r" => (text(), RunKind::Text),
                    "br" => ("\n".to_owned(), RunKind::Break),
                    "fld" => match c.attr("type").unwrap_or_default() {
                        "slidenum" => ((s.index + 1).to_string(), RunKind::Field(Field::SlideNumber)),
                        t if t.starts_with("datetime") => (text(), RunKind::Field(Field::DateTime(t.to_owned()))),
                        t => (text(), RunKind::Field(Field::Other(t.to_owned()))),
                    },
                    "endParaRPr" => {
                        self.apply_rpr(s, &mut end, c);
                        continue;
                    }
                    _ => continue,
                };
                runs.push(Run { text, kind, props: rp });
            }
            counters[level + 1..].fill(None);
            let bullet = self.bullet_text(&props.bullet, &runs, &mut counters[level]);
            paragraphs.push(Paragraph { props, runs, end, bullet });
        }
        TextBody { body, paragraphs, rect: None }
    }

    fn bullet_text(&self, b: &Bullet, runs: &[Run], counter: &mut Option<(String, u32)>) -> Option<BulletText> {
        if !matches!(b.kind, BulletKind::AutoNumber { .. }) {
            *counter = None;
        }
        let first = &runs.iter().find(|r| !r.text.trim().is_empty())?.props;
        let (text, image) = match &b.kind {
            BulletKind::None => return None,
            BulletKind::Char(c) => (c.clone(), None),
            BulletKind::Picture(img) => (String::new(), img.clone()),
            BulletKind::AutoNumber { scheme, start_at } => {
                let n = match counter {
                    Some((s, n)) if s == scheme => {
                        *n += 1;
                        *n
                    }
                    _ => counter.insert((scheme.clone(), *start_at)).1,
                };
                (auto_number(scheme, n), None)
            }
        };
        Some(BulletText {
            text,
            font: b.font.clone().or_else(|| Some(first.font.clone())),
            color: b.color.unwrap_or(first.color),
            size: b.size_points.unwrap_or(first.size * b.size),
            image,
        })
    }

    fn apply_ppr(&self, s: &Scope<'_>, p: &mut ParaProps, run: &mut RunProps, n: &Node) {
        if let Some(a) = n.attr("algn") {
            p.align = match a {
                "ctr" => Align::Center,
                "r" => Align::Right,
                "just" | "justLow" => Align::Justify,
                "dist" | "thaiDist" => Align::Distributed,
                _ => Align::Left,
            };
        }
        p.indent = emu_attr(n, "indent").unwrap_or(p.indent);
        p.margin_left = emu_attr(n, "marL").unwrap_or(p.margin_left);
        p.rtl = n.flag("rtl").unwrap_or(p.rtl);
        for c in &n.children {
            let b = &mut p.bullet;
            match c.name.as_str() {
                "spcBef" => p.space_before = spacing(c).unwrap_or(p.space_before),
                "spcAft" => p.space_after = spacing(c).unwrap_or(p.space_after),
                "lnSpc" => p.line_spacing = spacing(c).unwrap_or(p.line_spacing),
                "buNone" => b.kind = BulletKind::None,
                "buChar" => b.kind = BulletKind::Char(c.attr("char").unwrap_or("•").to_owned()),
                "buAutoNum" => {
                    b.kind = BulletKind::AutoNumber {
                        scheme: c.attr("type").unwrap_or("arabicPeriod").to_owned(),
                        start_at: c.int("startAt").unwrap_or(1).max(1) as u32,
                    }
                }
                "buBlip" => {
                    let part = c.find("blip").and_then(|bl| bl.rel_attr("embed")).and_then(|id| s.rels.part(id)).map(str::to_owned);
                    b.kind = BulletKind::Picture(part.and_then(|p| self.want(&p)));
                }
                "buFont" => b.font = c.attr("typeface").map(|t| s.theme().font(t)),
                "buFontTx" => b.font = None,
                "buClr" => b.color = s.colors.color_in(c),
                "buClrTx" => b.color = None,
                "buSzPct" => {
                    b.size = c.num("val").unwrap_or(100_000.0) as f32 / 100_000.0;
                    b.size_points = None;
                }
                "buSzPts" => b.size_points = c.num("val").map(|v| v as f32 / 100.0),
                "buSzTx" => {
                    b.size = 1.0;
                    b.size_points = None;
                }
                _ => {}
            }
        }
        if let Some(rpr) = n.child("defRPr") {
            self.apply_rpr(s, run, rpr);
        }
    }

    pub(crate) fn apply_rpr(&self, s: &Scope<'_>, r: &mut RunProps, n: &Node) {
        r.size = n.num("sz").filter(|v| *v > 0.0).map_or(r.size, |v| v as f32 / 100.0);
        r.bold = n.flag("b").unwrap_or(r.bold);
        r.italic = n.flag("i").unwrap_or(r.italic);
        r.baseline = n.num("baseline").map_or(r.baseline, |v| v as f32 / 100_000.0);
        r.spacing = n.num("spc").map_or(r.spacing, |v| v as f32 / 100.0);
        for (name, off, slot) in [("u", "none", &mut r.underline), ("strike", "noStrike", &mut r.strike), ("cap", "none", &mut r.caps)] {
            if let Some(value) = n.attr(name) {
                *slot = (value != off).then(|| value.to_owned());
            }
        }
        for c in &n.children {
            match c.name.as_str() {
                "latin" => {
                    if let Some(t) = c.attr("typeface").filter(|t| !t.is_empty()) {
                        r.font = s.theme().font(t);
                    }
                }
                "solidFill" => r.color = s.colors.color_in(c).unwrap_or(r.color),
                "gradFill" => {
                    let stop = c.child("gsLst").and_then(|l| l.children.first());
                    r.color = stop.and_then(|g| s.colors.color_in(g)).unwrap_or(r.color);
                }
                "noFill" => r.color.0[3] = 0,
                "highlight" => r.highlight = s.colors.color_in(c),
                "hlinkClick" => {
                    r.link = self.link(s, c);
                    if r.link.is_some() && n.child("solidFill").is_none() {
                        r.color = s.colors.scheme("hlink");
                        r.underline.get_or_insert_with(|| "sng".to_owned());
                    }
                }
                _ => {}
            }
        }
    }
}
