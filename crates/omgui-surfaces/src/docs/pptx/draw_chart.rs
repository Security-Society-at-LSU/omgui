use super::model::*;
use super::text_layout;
use crate::docs::raster::Fonts;
use std::borrow::Cow;
use std::f32::consts::PI;
use tiny_skia::{FillRule, PathBuilder, PixmapMut, Stroke, Transform};

const FONT: &str = "Calibri";
const LABEL: f32 = 10.0;
const TITLE: f32 = 12.0;
const TEXT: Color = Color([0, 0, 0, 255]);
const GRID: Color = Color([179, 179, 179, 255]);
const PAD: f32 = 7.0;

struct Pen<'a, 'p> {
    px: &'a mut PixmapMut<'p>,
    ts: Transform,
    alpha: f32,
    fonts: &'a Fonts,
    text_scale: f32,
}

impl Pen<'_, '_> {
    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, c: Color) {
        let (x, w) = if w < 0.0 { (x + w, -w) } else { (x, w) };
        let (y, h) = if h < 0.0 { (y + h, -h) } else { (y, h) };
        text_layout::fill_rect(self.px, (x, y, w, h), c, self.alpha, self.ts);
    }

    fn polyline(&mut self, points: &[(f32, f32)], width: f32, c: Color, close: bool, fill: bool) {
        if points.len() < 2 {
            return;
        }
        let Some(path) = super::geometry::polyline(points, close) else { return };
        let paint = text_layout::paint(c, self.alpha);
        if fill {
            self.px.fill_path(&path, &paint, FillRule::Winding, self.ts, None);
        } else {
            let stroke = Stroke { width, line_join: tiny_skia::LineJoin::Round, line_cap: tiny_skia::LineCap::Round, ..Stroke::default() };
            self.px.stroke_path(&path, &paint, &stroke, self.ts, None);
        }
    }

    fn marker(&mut self, x: f32, y: f32, c: Color) {
        if let Some(circle) = PathBuilder::from_circle(x, y, 2.5) {
            let paint = text_layout::paint(c, self.alpha);
            self.px.fill_path(&circle, &paint, FillRule::Winding, self.ts, None);
        }
    }

    fn plot_line(&mut self, series: &Series, points: impl Iterator<Item = Option<(f32, f32)>>) {
        let mut markers = Vec::new();
        let mut start = 0;
        for point in points.chain([None]) {
            if let Some(point) = point {
                markers.push(point);
            } else if series.line {
                self.polyline(&markers[start..], 2.25, series.color, false, false);
                start = markers.len();
            }
        }
        for (x, y) in markers {
            self.marker(x, y, series.color);
        }
    }

    fn text_width(&self, text: &str) -> f32 {
        text_layout::measure(self.fonts, FONT, false, LABEL * self.text_scale, text)
    }

    fn label(&self, text: &str, size: f32, color: Color) -> text_layout::Line {
        let style = text_layout::LabelStyle { family: FONT, bold: false, size: size * self.text_scale, color };
        text_layout::label(self.fonts, text, (0.0, 0.0), style)
    }

    fn text(&mut self, text: &str, (x, y): (f32, f32), (ax, ay): (f32, f32), size: f32, color: Color) {
        let line = self.label(text, size, color);
        let (dx, dy) = (x - line.width * ax, y - line.height * ay);
        text_layout::draw_line(self.px, &line, self.ts.pre_translate(dx, dy), self.alpha);
    }

    fn line_height(&self, size: f32) -> f32 {
        self.label("Ag", size, TEXT).height
    }
}

fn format_value(v: f64, percent: bool) -> String {
    if percent {
        return format!("{}%", (v * 100.0).round());
    }
    if (v - v.round()).abs() < 1e-9 {
        return format!("{}", v.round() as i64);
    }
    let s = format!("{v:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}

const MAX_TICKS: usize = 100;

fn nice_scale(min: f64, max: f64) -> (f64, f64, f64) {
    let (min, max) = if (max - min).abs() < 1e-12 { (min.min(0.0), max.max(min + 1.0)) } else { (min, max) };
    let raw = (max - min) / 8.0;
    if !raw.is_finite() || raw <= 0.0 {
        return (0.0, 1.0, 0.2);
    }
    let mag = 10f64.powf(raw.log10().floor());
    let step = [1.0, 2.0, 2.5, 5.0, 10.0].iter().map(|m| m * mag).find(|s| *s >= raw).unwrap_or(10.0 * mag);
    let scale = ((min / step).floor() * step, (max / step).ceil() * step, step);
    if [scale.0, scale.1, scale.2].iter().all(|v| v.is_finite()) && scale.2 > 0.0 { scale } else { (0.0, 1.0, 0.2) }
}

fn ticks(min: f64, max: f64, step: f64) -> Vec<f64> {
    let count = (max - min) / step;
    if !count.is_finite() || count < 0.0 || step <= 0.0 {
        return Vec::new();
    }
    let count = count.round() as usize;
    let stride = count.div_ceil(MAX_TICKS).max(1);
    (0..=count).step_by(stride).map(|i| min + step * i as f64).collect()
}

fn is_stacked(p: &ChartPlot) -> bool {
    matches!(p.grouping.as_str(), "stacked" | "percentStacked")
}

fn point_color(s: &Series, i: usize) -> Color {
    s.point_colors.get(i).copied().unwrap_or(s.color)
}

pub(crate) fn draw(px: &mut PixmapMut, chart: &Chart, w: f32, h: f32, fonts: &Fonts, ts: Transform, alpha: f32) {
    let text_scale = chart.text_size.unwrap_or(10.0).clamp(4.0, 72.0) / 10.0;
    let mut pen = Pen { px, ts, alpha, fonts, text_scale };
    let (mut l, mut t, mut r, mut b) = (PAD, PAD, w - PAD, h - PAD);
    if let Some(title) = &chart.title {
        pen.text(title, (w / 2.0, t), (0.5, 0.0), TITLE, TEXT);
        t += pen.line_height(TITLE) + 4.0;
    }
    let Some(first) = chart.plots.first() else { return };
    if let Some(pos) = chart.legend {
        let entries: Vec<(Cow<'_, str>, Color)> = if matches!(first.kind, ChartKind::Pie { .. }) || (first.vary_colors && first.series.len() == 1) {
            first.series.first().into_iter().flat_map(|s| s.categories.iter().enumerate()
                .map(move |(i, c)| (Cow::Borrowed(c.as_str()), point_color(s, i)))).collect()
        } else {
            chart.plots.iter().flat_map(|p| &p.series).enumerate().map(|(i, s)| {
                let name = s.name.as_deref().map(Cow::Borrowed).unwrap_or_else(|| format!("Series {}", i + 1).into());
                (name, s.color)
            }).collect()
        };
        if !entries.is_empty() {
            let lh = pen.line_height(LABEL);
            let key = LABEL * 0.7;
            let widths: Vec<_> = entries.iter().map(|(n, _)| pen.text_width(n) + key + 4.0).collect();
            let across = matches!(pos, LegendPosition::Top | LegendPosition::Bottom);
            let width = if across {
                widths.iter().sum::<f32>() + 10.0 * (entries.len() as f32 - 1.0)
            } else {
                widths.iter().copied().fold(0.0, f32::max)
            };
            let mut x = if across { (l + r - width) / 2.0 } else if pos == LegendPosition::Left { l } else { r - width };
            let mut y = match pos {
                LegendPosition::TopRight | LegendPosition::Top => t,
                LegendPosition::Bottom => b - lh,
                _ => (t + b - entries.len() as f32 * lh) / 2.0,
            };
            for ((name, color), advance) in entries.iter().zip(widths) {
                pen.rect(x, y + (lh - key) / 2.0, key, key, *color);
                pen.text(name, (x + key + 4.0, y), (0.0, 0.0), LABEL, TEXT);
                if across {
                    x += advance + 10.0;
                } else {
                    y += lh;
                }
            }
            match pos {
                LegendPosition::Left => l += width + 8.0,
                LegendPosition::Right | LegendPosition::TopRight => r -= width + 8.0,
                LegendPosition::Top => t += lh + 6.0,
                LegendPosition::Bottom => b -= lh + 6.0,
            }
        }
    }
    if r <= l || b <= t {
        return;
    }
    match &first.kind {
        ChartKind::Pie { doughnut } => draw_pie(&mut pen, first, *doughnut, (l, t, r, b)),
        ChartKind::Scatter | ChartKind::Bubble => draw_xy(&mut pen, chart, (l, t, r, b)),
        ChartKind::Radar => draw_radar(&mut pen, first, (l, t, r, b)),
        _ => draw_category(&mut pen, chart, (l, t, r, b)),
    }
}

fn draw_pie(pen: &mut Pen, plot: &ChartPlot, doughnut: bool, (l, t, r, b): (f32, f32, f32, f32)) {
    let Some(series) = plot.series.first() else { return };
    let values: Vec<f64> = series.values.iter().map(|v| v.unwrap_or(0.0).max(0.0)).collect();
    let total: f64 = values.iter().sum();
    if total <= 0.0 {
        return;
    }
    let (cx, cy) = ((l + r) / 2.0, (t + b) / 2.0);
    let radius = ((r - l).min(b - t) / 2.0 - 2.0).max(1.0);
    let inner = if doughnut { radius * 0.5 } else { 0.0 };
    let mut angle = -PI / 2.0;
    let at = |a: f32, rad: f32| (cx + rad * a.cos(), cy + rad * a.sin());
    for (i, v) in values.iter().enumerate() {
        let sweep = (*v / total) as f32 * 2.0 * PI;
        if sweep <= 0.0 {
            continue;
        }
        let steps = ((sweep / (PI / 90.0)).ceil() as usize).max(2);
        let mut pts: Vec<(f32, f32)> = (0..=steps).map(|k| at(angle + sweep * k as f32 / steps as f32, radius)).collect();
        if doughnut {
            pts.extend((0..=steps).rev().map(|k| at(angle + sweep * k as f32 / steps as f32, inner)));
        } else {
            pts.push((cx, cy));
        }
        pen.polyline(&pts, 0.0, point_color(series, i), true, true);
        pen.polyline(&pts, 0.75, Color([255, 255, 255, 255]), true, false);
        let (lx, ly) = at(angle + sweep / 2.0, if doughnut { (radius + inner) / 2.0 } else { radius * 0.65 });
        pen.text(&format_value(*v, false), (lx, ly), (0.5, 0.5), LABEL, Color([64, 64, 64, 255]));
        angle += sweep;
    }
}

fn axis_deleted(chart: &Chart, kinds: &[&str]) -> bool {
    chart.axes.iter().filter(|a| kinds.contains(&a.kind.as_str())).all(|a| a.deleted) && chart.axes.iter().any(|a| kinds.contains(&a.kind.as_str()))
}

fn draw_category(pen: &mut Pen, chart: &Chart, (l, t, r, b): (f32, f32, f32, f32)) {
    let categories = chart.plots.iter().flat_map(|p| &p.series)
        .map(|s| s.categories.as_slice()).max_by_key(|c| c.len()).unwrap_or_default();
    let ncat = chart.plots.iter().flat_map(|p| &p.series).map(|s| s.values.len()).max().unwrap_or(0).max(categories.len());
    if ncat == 0 {
        return;
    }
    let horizontal = chart.plots.iter().any(|p| matches!(p.kind, ChartKind::Bar { horizontal: true }));
    let percent = chart.plots.iter().any(|p| p.grouping == "percentStacked");
    let (mut lo, mut hi) = (0.0f64, 0.0f64);
    for p in chart.plots.iter().filter(|p| !percent || p.grouping == "percentStacked") {
        if is_stacked(p) {
            for c in 0..ncat {
                let (pos, neg) = p.series.iter().filter_map(|s| s.values.get(c).copied().flatten()).fold((0.0, 0.0), |(a, b), v| if v >= 0.0 { (a + v, b) } else { (a, b + v) });
                let total = pos - neg;
                if percent {
                    if total > 0.0 && total.is_finite() {
                        (lo, hi) = (lo.min(neg / total), hi.max(pos / total));
                    }
                } else {
                    (lo, hi) = (lo.min(neg), hi.max(pos));
                }
            }
        } else {
            for v in p.series.iter().flat_map(|s| &s.values).flatten() {
                (lo, hi) = (lo.min(*v), hi.max(*v));
            }
        }
    }
    let (vmin, vmax, step) = if percent { (lo.min(0.0).floor(), 1.0f64.max(hi), 0.2) } else { nice_scale(lo, hi) };
    let ticks = ticks(vmin, vmax, step);
    let show_val = !axis_deleted(chart, &["valAx"]);
    let show_cat = !axis_deleted(chart, &["catAx", "dateAx"]);
    let lh = pen.line_height(LABEL);
    let val_w = if show_val { ticks.iter().map(|v| pen.text_width(&format_value(*v, percent))).fold(0.0, f32::max) + 6.0 } else { 0.0 };
    let widest = if show_cat { categories.iter().map(|c| pen.text_width(c)).fold(0.0, f32::max) } else { 0.0 };
    let cat_w = if show_cat { widest + 6.0 } else { 0.0 };
    let (pl, pt, pr, pb) = if horizontal {
        (l + cat_w, t, r - 4.0, b - if show_val { lh + 4.0 } else { 0.0 })
    } else {
        (l + val_w, t + 4.0, r, b - if show_cat { lh + 4.0 } else { 0.0 })
    };
    if pr <= pl || pb <= pt {
        return;
    }
    let (len, span) = if horizontal { (pb - pt, pr - pl) } else { (pr - pl, pb - pt) };
    let band = len / ncat as f32;
    let val = |v: f64| {
        let f = ((v - vmin) / (vmax - vmin)) as f32;
        if horizontal { pl + f * span } else { pb - f * span }
    };
    let cat = |i: usize| if horizontal { pb - band * (i + 1) as f32 } else { pl + band * i as f32 };
    let edge = |i: usize| if horizontal { pb - band * i as f32 } else { pl + band * i as f32 };
    let grid = |pen: &mut Pen, at: f32| {
        if horizontal {
            pen.rect(at - 0.375, pt, 0.75, pb - pt, GRID);
        } else {
            pen.rect(pl, at - 0.375, pr - pl, 0.75, GRID);
        }
    };
    let label = |pen: &mut Pen, text: &str, at: f32, below: bool| {
        let (point, anchor) = if below { ((at, pb + 4.0), (0.5, 0.0)) } else { ((pl - 4.0, at), (1.0, 0.5)) };
        pen.text(text, point, anchor, LABEL, TEXT);
    };
    for v in ticks {
        grid(pen, val(v));
        if show_val { label(pen, &format_value(v, percent), val(v), horizontal); }
    }
    let zero = val(0.0f64.clamp(vmin, vmax));
    grid(pen, zero);
    for i in 0..=ncat {
        let p = edge(i);
        if horizontal {
            pen.rect(zero - 4.0, p - 0.375, 4.0, 0.75, GRID);
        } else {
            pen.rect(p - 0.375, zero, 0.75, 4.0, GRID);
        }
    }
    if show_cat {
        let span = if horizontal { lh } else { widest + 4.0 };
        let stride = ((span / band).ceil() as usize).max(1);
        for (i, c) in categories.iter().enumerate().step_by(stride) {
            label(pen, c, cat(i) + band / 2.0, !horizontal);
        }
    }
    let point = |i: usize, v: f64| {
        let along = cat(i) + band / 2.0;
        if horizontal { (val(v), along) } else { (along, val(v)) }
    };
    for p in &chart.plots {
        let stacked = is_stacked(p);
        let pct = p.grouping == "percentStacked";
        let count = if pct { ncat } else { 0 };
        let totals: Vec<f64> = (0..count)
            .map(|c| p.series.iter().filter_map(|s| s.values.get(c).copied().flatten()).map(f64::abs).sum()).collect();
        let norm = |c: usize, v: f64| if pct && totals[c] > 0.0 { v / totals[c] } else { v };
        match p.kind {
            ChartKind::Bar { .. } => {
                let n = if stacked { 1 } else { p.series.len().max(1) };
                let group = band / 2.5;
                let bar = group / n as f32;
                let mut pos_base = vec![0.0f64; ncat];
                let mut neg_base = vec![0.0f64; ncat];
                for (si, s) in p.series.iter().enumerate() {
                    for (c, v) in s.values.iter().enumerate().take(ncat) {
                        let Some(v) = v.map(|v| norm(c, v)) else { continue };
                        let (from, to) = if stacked {
                            let base = if v >= 0.0 { &mut pos_base[c] } else { &mut neg_base[c] };
                            let from = *base;
                            *base += v;
                            (from, *base)
                        } else {
                            (0.0f64.clamp(vmin, vmax), v)
                        };
                        let start = cat(c) + (band - group) / 2.0 + if stacked { 0.0 } else { bar * si as f32 };
                        let color = point_color(s, c);
                        if horizontal {
                            pen.rect(val(from), start, val(to) - val(from), bar, color);
                        } else {
                            pen.rect(start, val(to), bar, val(from) - val(to), color);
                        }
                    }
                }
            }
            ChartKind::Area => {
                let mut base = vec![0.0f64; ncat];
                for s in &p.series {
                    let tops: Vec<f64> = (0..ncat).map(|c| norm(c, s.values.get(c).copied().flatten().unwrap_or(0.0)) + if stacked { base[c] } else { 0.0 }).collect();
                    let mut pts: Vec<(f32, f32)> = tops.iter().enumerate().map(|(c, v)| point(c, *v)).collect();
                    pts.extend((0..ncat).rev().map(|c| point(c, if stacked { base[c] } else { 0.0 })));
                    pen.polyline(&pts, 0.0, s.color, true, true);
                    if stacked {
                        base = tops;
                    }
                }
            }
            _ => {
                let mut base = vec![0.0f64; ncat];
                for s in &p.series {
                    pen.plot_line(s, base.iter_mut().enumerate().map(|(c, base)| {
                        let v = norm(c, s.values.get(c).copied().flatten()?) + *base;
                        if stacked { *base = v; }
                        Some(point(c, v))
                    }));
                }
            }
        }
    }
}

fn draw_xy(pen: &mut Pen, chart: &Chart, (l, t, r, b): (f32, f32, f32, f32)) {
    fn xs(s: &Series) -> impl Iterator<Item = Option<f64>> + '_ {
        let implicit = if s.x_values.is_empty() { s.values.len() } else { 0 };
        (0..implicit).map(|i| Some(i as f64 + 1.0)).chain(s.x_values.iter().copied())
    }
    fn range(mut values: impl Iterator<Item = f64>) -> Option<(f64, f64, f64)> {
        let first = values.next()?;
        let (lo, hi) = values.fold((0.0f64.min(first), f64::MIN.max(first)), |(a, b), x| (a.min(x), b.max(x)));
        Some(nice_scale(lo, hi))
    }
    let series = || chart.plots.iter().flat_map(|p| &p.series);
    let Some((x0, x1, xs_step)) = range(series().flat_map(xs).flatten()) else { return };
    let Some((y0, y1, ys_step)) = range(series().flat_map(|s| &s.values).flatten().copied()) else { return };
    let lh = pen.line_height(LABEL);
    let yticks = ticks(y0, y1, ys_step);
    let xticks = ticks(x0, x1, xs_step);
    let yw = yticks.iter().map(|v| pen.text_width(&format_value(*v, false))).fold(0.0, f32::max) + 6.0;
    let (pl, pt, pr, pb) = (l + yw, t + 4.0, r - 4.0, b - lh - 4.0);
    if pr <= pl || pb <= pt {
        return;
    }
    let px = |x: f64| pl + ((x - x0) / (x1 - x0)) as f32 * (pr - pl);
    let py = |y: f64| pb - ((y - y0) / (y1 - y0)) as f32 * (pb - pt);
    for v in &yticks {
        pen.rect(pl, py(*v) - 0.375, pr - pl, 0.75, GRID);
        pen.text(&format_value(*v, false), (pl - 4.0, py(*v)), (1.0, 0.5), LABEL, TEXT);
    }
    for v in &xticks {
        pen.rect(px(*v) - 0.375, pb, 0.75, 4.0, GRID);
        pen.text(&format_value(*v, false), (px(*v), pb + 4.0), (0.5, 0.0), LABEL, TEXT);
    }
    pen.rect(pl, pb - 0.375, pr - pl, 0.75, GRID);
    for s in series() {
        let points = xs(s).zip(&s.values).filter_map(|(x, y)| Some((px(x?), py((*y)?))));
        pen.plot_line(s, points.map(Some));
    }
}

fn draw_radar(pen: &mut Pen, plot: &ChartPlot, (l, t, r, b): (f32, f32, f32, f32)) {
    let ncat = plot.series.iter().map(|s| s.values.len()).max().unwrap_or(0);
    if ncat < 3 {
        return;
    }
    let hi = plot.series.iter().flat_map(|s| s.values.iter().flatten().copied()).fold(0.0f64, f64::max);
    let (_, vmax, step) = nice_scale(0.0, hi);
    let lh = pen.line_height(LABEL);
    let (cx, cy) = ((l + r) / 2.0, (t + b) / 2.0);
    let radius = ((r - l).min(b - t) / 2.0 - lh - 4.0).max(1.0);
    let at = |c: usize, v: f64| {
        let a = -PI / 2.0 + 2.0 * PI * c as f32 / ncat as f32;
        let f = (v / vmax) as f32 * radius;
        (cx + f * a.cos(), cy + f * a.sin())
    };
    let mut v = step;
    while v <= vmax + 1e-9 {
        let ring: Vec<(f32, f32)> = (0..ncat).map(|c| at(c, v)).collect();
        pen.polyline(&ring, 0.75, GRID, true, false);
        v += step;
    }
    let categories = plot.series.first().map(|s| s.categories.as_slice()).unwrap_or_default();
    for c in 0..ncat {
        let end = at(c, vmax);
        pen.polyline(&[(cx, cy), end], 0.75, GRID, false, false);
        if let Some(name) = categories.get(c) {
            let (dx, dy) = (end.0 - cx, end.1 - cy);
            let anchor = |d: f32| if d.abs() < 1.0 { 0.5 } else if d > 0.0 { 0.0 } else { 1.0 };
            let position = (end.0 + dx.signum() * 2.0, end.1 + dy.signum() * 2.0);
            pen.text(name, position, (anchor(dx), anchor(dy)), LABEL, TEXT);
        }
    }
    for s in &plot.series {
        let pts: Vec<(f32, f32)> = (0..ncat).map(|c| at(c, s.values.get(c).copied().flatten().unwrap_or(0.0))).collect();
        pen.polyline(&pts, 2.25, s.color, true, false);
    }
}

#[cfg(test)]
mod tests;
