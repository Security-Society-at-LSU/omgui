use super::model::*;
use super::parse::{Loader, Scope, emu_attr, pt};
use super::text::{TextDefaults, anchor};
use super::theme::tinted;
use super::xml::Node;

const MEDIUM_STYLE_2: [(&str, &str); 7] = [
    ("{073A0DAA-6AF3-43AB-8588-CEC1D06C72B9}", "dk1"),
    ("{5C22544A-7EE6-4342-B048-85BDC9FD1C3A}", "accent1"),
    ("{21E4AEA4-8DFA-4A89-87EB-49C32662AFE8}", "accent2"),
    ("{F5AB1C69-6EDB-4FF4-983F-18BD219EF322}", "accent3"),
    ("{00A15C55-8517-42AA-B614-E9B94910E393}", "accent4"),
    ("{7DF18680-E054-41AD-8BC1-D1AEF772440D}", "accent5"),
    ("{93296810-A885-4BE3-A3E7-6D5BEEA58F35}", "accent6"),
];

const MEDIUM_STYLE_3: [(&str, &str); 7] = [
    ("{8EC20E35-A176-4012-BC5E-935CFFF8708E}", "dk1"),
    ("{6E25E649-3F16-4E02-A733-19D2CDBF48F0}", "accent1"),
    ("{85BE263C-DBD7-4A20-BB59-AAB30ACAA65A}", "accent2"),
    ("{EB344D84-9AFB-497E-A393-DC336BA19D2E}", "accent3"),
    ("{EB9631B5-78F2-41C9-869B-9F39066F8104}", "accent4"),
    ("{74C1A8A3-306A-4EB7-A6B1-4F7E0EB9C5D6}", "accent5"),
    ("{2A488322-F2BA-4B5B-9748-0D474271808F}", "accent6"),
];

#[derive(Clone, Copy)]
struct AxisStyle {
    count: usize,
    first: bool,
    last: bool,
    banded: bool,
}

#[derive(Clone, Copy)]
struct Position {
    start: bool,
    end: bool,
    first: bool,
    last: bool,
    band: Option<usize>,
}

impl AxisStyle {
    fn at(self, index: usize) -> Position {
        let (start, end) = (index == 0, index + 1 == self.count);
        let (first, last) = (start && self.first, end && self.last);
        let band = (self.banded && !first && !last).then(|| (index - usize::from(self.first)) % 2);
        Position { start, end, first, last, band }
    }
}

enum Style<'a> {
    Xml {
        whole: Option<&'a Node>,
        rows: [Option<&'a Node>; 4],
        cols: [Option<&'a Node>; 4],
    },
    Medium { accent: Color, base: Color, band: Color, light: Color, dark: Color, third: bool },
}

impl Loader<'_> {
    fn table_style<'a>(&'a self, s: &Scope<'_>, pr: Option<&'a Node>) -> Option<Style<'a>> {
        let pr = pr?;
        let id = pr.child("tableStyleId").map(|n| n.text.trim());
        let custom = pr.child("tableStyle").or_else(|| {
            let id = id?;
            self.table_styles.as_ref()?.all("tblStyle").find(|style| style.attr("styleId") == Some(id))
        });
        if let Some(st) = custom {
            return Some(Style::Xml {
                whole: st.child("wholeTbl"),
                rows: ["band1H", "band2H", "lastRow", "firstRow"].map(|name| st.child(name)),
                cols: ["band1V", "band2V", "lastCol", "firstCol"].map(|name| st.child(name)),
            });
        }
        let id = id?;
        for (third, styles) in [(false, &MEDIUM_STYLE_2), (true, &MEDIUM_STYLE_3)] {
            if let Some((_, name)) = styles.iter().find(|(key, _)| key.eq_ignore_ascii_case(id)) {
                let accent = s.colors.scheme(name);
                let light = s.colors.scheme("lt1");
                let dark = s.colors.scheme("dk1");
                let base = if third { light } else { tinted(accent, 0.2) };
                let band = if third { tinted(dark, 0.2) } else { tinted(accent, 0.4) };
                return Some(Style::Medium { accent, base, band, light, dark, third });
            }
        }
        None
    }

    pub(crate) fn table(&self, s: &Scope<'_>, tbl: &Node) -> Table {
        let columns: Vec<f32> = tbl.child("tblGrid").into_iter().flat_map(|g| g.all("gridCol")).map(|c| emu_attr(c, "w").unwrap_or(0.0)).collect();
        let pr = tbl.child("tblPr");
        let flag = |name| pr.and_then(|p| p.flag(name)).unwrap_or(false);
        let style = self.table_style(s, pr);
        let rows_xml: Vec<&Node> = tbl.all("tr").collect();
        let (n, m) = (rows_xml.len(), columns.len().max(rows_xml.iter().map(|r| r.all("tc").count()).max().unwrap_or(0)));
        let rows = AxisStyle { count: n, first: flag("firstRow"), last: flag("lastRow"), banded: flag("bandRow") };
        let cols = AxisStyle { count: m, first: flag("firstCol"), last: flag("lastCol"), banded: flag("bandCol") };
        let rows = rows_xml
            .iter()
            .enumerate()
            .map(|(r, tr)| TableRow {
                height: emu_attr(tr, "h").unwrap_or(0.0),
                cells: tr.all("tc").enumerate().map(|(c, tc)| self.cell(s, tc, style.as_ref(), rows.at(r), cols.at(c))).collect(),
            })
            .collect();
        Table { columns, rows }
    }

    fn cell(&self, s: &Scope<'_>, tc: &Node, style: Option<&Style<'_>>, row: Position, col: Position) -> TableCell {
        let pr = tc.child("tcPr");
        let mut defaults = TextDefaults { list: self.default_text.as_ref(), ..Default::default() };
        let mut borders: [Option<Line>; 4] = Default::default();
        let direct_fill = || pr.and_then(|p| self.fill_in(s, s.colors, p, &Fill::None));
        let fill = match style {
            Some(Style::Medium { accent, base, band, light, dark, third }) => {
                let strong = row.first || col.first || col.last || (!*third && row.last);
                let color = if *third && row.last && !row.first {
                    base
                } else if strong {
                    accent
                } else if row.band == Some(0) || col.band == Some(0) {
                    band
                } else {
                    base
                };
                defaults.font = Some(&s.theme().minor);
                defaults.color = Some(if strong { *light } else { *dark });
                defaults.bold = (strong || row.last).then_some(true);
                let widths = if *third {
                    [0, 0, if row.last { 4 } else if row.start { 2 } else { 0 }, if row.end || row.first { 2 } else { 0 }]
                } else {
                    [1, 1, if row.last { 3 } else { 1 }, if row.first { 3 } else { 1 }]
                };
                let rule = if *third { *dark } else { *light };
                borders = widths.map(|w| (w > 0).then(|| Line::new(w as f32, Fill::Solid(rule))));
                direct_fill().unwrap_or(Fill::Solid(*color))
            }
            Some(Style::Xml { whole, rows, cols }) => {
                // Whole table, bands, columns, then rows in increasing precedence.
                let applies = [
                    (*whole, false, false),
                    (row.band.and_then(|i| rows[i]), true, false),
                    (col.band.and_then(|i| cols[i]), false, true),
                    (cols[2].filter(|_| col.last), false, true),
                    (cols[3].filter(|_| col.first), false, true),
                    (rows[2].filter(|_| row.last), true, false),
                    (rows[3].filter(|_| row.first), true, false),
                ].into_iter().filter_map(|(node, horizontal, vertical)| Some((node?, horizontal, vertical)));
                let inherited = applies.clone().rev().find_map(|(g, _, _)| {
                    let st = g.child("tcStyle")?;
                    if let Some(f) = st.child("fill") {
                        return self.fill_in(s, s.colors, f, &Fill::None);
                    }
                    let r = st.child("fillRef")?;
                    let idx = r.int("idx").filter(|i| *i > 0)?;
                    let entry = s.theme().fills.get((idx - 1) as usize)?;
                    self.fill_node(s, s.colors.with_placeholder(s.colors.color_in(r)), entry, &Fill::None)
                });
                let fill = direct_fill().or(inherited).unwrap_or_default();
                for (region, horizontal, vertical) in applies {
                    if let Some(tx) = region.child("tcTxStyle") {
                        let font_ref = tx.child("fontRef");
                        let color = s.colors.color_in(tx).or_else(|| font_ref.and_then(|f| s.colors.color_in(f)));
                        defaults.font = font_ref.and_then(|f| s.theme().font_ref(f)).or(defaults.font);
                        defaults.color = color.or(defaults.color);
                        defaults.bold = tx.attr("b").map(|b| b == "on").or(defaults.bold);
                        defaults.italic = tx.attr("i").map(|i| i == "on").or(defaults.italic);
                    }
                    let Some(bdr) = region.path(&["tcStyle", "tcBdr"]) else { continue };
                    let sides = [
                        if vertical || col.start { "left" } else { "insideV" },
                        if vertical || col.end { "right" } else { "insideV" },
                        if horizontal || row.start { "top" } else { "insideH" },
                        if horizontal || row.end { "bottom" } else { "insideH" },
                    ];
                    for (slot, side) in borders.iter_mut().zip(sides) {
                        if let Some(b) = bdr.child(side) {
                            *slot = match b.child("ln") {
                                Some(ln) => self.line(s, None, [ln]),
                                None => self.line(s, Some(b), []),
                            };
                        }
                    }
                }
                fill
            }
            None => direct_fill().unwrap_or_default(),
        };
        if let Some(pr) = pr {
            for (slot, name) in borders.iter_mut().zip(["lnL", "lnR", "lnT", "lnB"]) {
                if let Some(ln) = pr.child(name) {
                    *slot = self.line(s, None, [ln]);
                }
            }
        }

        let margin = |name, default: f64| pr.and_then(|p| p.num(name)).map_or(pt(default), pt);
        let margins = (margin("marL", 91_440.0), margin("marR", 91_440.0), margin("marT", 45_720.0), margin("marB", 45_720.0));
        let empty = Node::default();
        let mut text = self.text_body(s, tc.child("txBody").unwrap_or(&empty), defaults);
        text.body.insets = (margins.0, margins.2, margins.1, margins.3);
        text.body.anchor = pr.and_then(|p| p.attr("anchor")).map_or(Anchor::Top, anchor);
        if let Some(v) = pr.and_then(|p| p.attr("vert")) {
            text.body.vertical = v.to_owned();
        }
        TableCell {
            grid_span: tc.int("gridSpan").unwrap_or(1).max(1) as u32,
            row_span: tc.int("rowSpan").unwrap_or(1).max(1) as u32,
            h_merge: tc.flag("hMerge").unwrap_or(false),
            v_merge: tc.flag("vMerge").unwrap_or(false),
            fill,
            borders,
            margins,
            text,
        }
    }
}

#[cfg(test)]
mod tests;
