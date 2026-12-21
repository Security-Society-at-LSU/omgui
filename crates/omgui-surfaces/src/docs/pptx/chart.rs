use super::model::*;
use super::theme::Colors;
use super::xml::Node;

pub(crate) fn parse_chart(root: &Node, colors: Colors<'_>) -> Chart {
    let empty = Node::default();
    let chart = root.child("chart").unwrap_or(&empty);
    let plot_area = chart.child("plotArea").unwrap_or(&empty);
    let plots: Vec<ChartPlot> = plot_area.children.iter().filter(|c| c.name.ends_with("Chart")).map(|p| plot(p, colors)).collect();
    let deleted = chart.child("autoTitleDeleted").and_then(|d| d.flag("val")).unwrap_or(false);
    let title = chart.child("title").and_then(|t| {
        let rich = rich_text(t);
        if !rich.is_empty() {
            return Some(rich);
        }
        let mut series = plots.iter().flat_map(|p| &p.series);
        match (series.next(), series.next(), deleted) {
            (Some(only), None, false) => only.name.clone(),
            _ => None,
        }
    });
    let legend = chart.child("legend").map(|l| match val(l, "legendPos") {
        Some("l") => LegendPosition::Left,
        Some("t") => LegendPosition::Top,
        Some("b") => LegendPosition::Bottom,
        Some("tr") => LegendPosition::TopRight,
        _ => LegendPosition::Right,
    });
    let axes = plot_area
        .children
        .iter()
        .filter(|c| matches!(c.name.as_str(), "catAx" | "valAx" | "dateAx" | "serAx"))
        .map(|a| Axis {
            kind: a.name.clone(),
            deleted: a.child("delete").and_then(|d| d.flag("val")).unwrap_or(false),
            position: val(a, "axPos").unwrap_or("b").to_owned(),
        })
        .collect();
    let text_size = root.path(&["txPr", "p", "pPr", "defRPr"]).and_then(|d| d.int("sz")).map(|sz| sz as f32 / 100.0);
    Chart { title, legend, plots, axes, text_size }
}

fn rich_text(title: &Node) -> String {
    let Some(rich) = title.path(&["tx", "rich"]) else { return String::new() };
    rich.all("p")
        .map(|p| {
            let mut ts = Vec::new();
            p.descendants("t", &mut ts);
            ts.iter().map(|t| t.text.as_str()).collect::<String>()
        })
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn val<'a>(n: &'a Node, name: &str) -> Option<&'a str> {
    n.child(name)?.attr("val")
}

fn plot(p: &Node, colors: Colors<'_>) -> ChartPlot {
    let kind = match p.name.as_str() {
        "barChart" | "bar3DChart" => ChartKind::Bar { horizontal: val(p, "barDir") == Some("bar") },
        "lineChart" | "line3DChart" => ChartKind::Line,
        "pieChart" | "pie3DChart" | "ofPieChart" => ChartKind::Pie { doughnut: false },
        "doughnutChart" => ChartKind::Pie { doughnut: true },
        "areaChart" | "area3DChart" => ChartKind::Area,
        "scatterChart" => ChartKind::Scatter,
        "radarChart" => ChartKind::Radar,
        "bubbleChart" => ChartKind::Bubble,
        other => ChartKind::Other(other.to_owned()),
    };
    let bar = matches!(kind, ChartKind::Bar { .. });
    let pie = matches!(kind, ChartKind::Pie { .. });
    let vary_colors = p.child("varyColors").map(|v| v.flag("val").unwrap_or(true)).unwrap_or(false);
    let vary = vary_colors && (pie || p.all("ser").nth(1).is_none());
    let series = p.all("ser").enumerate().map(|(i, s)| series(s, i, vary, colors)).collect();
    ChartPlot {
        grouping: val(p, "grouping").unwrap_or(if bar { "clustered" } else { "standard" }).to_owned(),
        kind,
        vary_colors,
        series,
    }
}

fn accent(colors: Colors<'_>, i: usize) -> Color {
    let accents = ["accent1", "accent2", "accent3", "accent4", "accent5", "accent6"];
    colors.scheme(accents[i % accents.len()])
}

const MAX_POINTS: usize = 100_000;

fn cache<'a, T: Default>(source: Option<&'a Node>, parse: impl Fn(&'a str) -> T) -> Vec<T> {
    let Some(source) = source else { return Vec::new() };
    let data = source.children.iter().find_map(|r| match r.name.as_str() {
        "strRef" => r.child("strCache"),
        "numRef" => r.child("numCache"),
        "multiLvlStrRef" => r.path(&["multiLvlStrCache", "lvl"]),
        "strLit" | "numLit" => Some(r),
        _ => None,
    });
    let Some(data) = data else { return Vec::new() };
    let count = data.child("ptCount").and_then(|c| c.int("val")).unwrap_or(0).clamp(0, MAX_POINTS as i64);
    let mut out = Vec::new();
    out.resize_with(count as usize, T::default);
    for p in data.all("pt") {
        let Some(index) = p.int("idx").map(|i| i.max(0)).filter(|&i| i < MAX_POINTS as i64) else { continue };
        let Some(value) = p.child("v") else { continue };
        let i = index as usize;
        if i >= out.len() { out.resize_with(i + 1, T::default); }
        out[i] = parse(value.text.trim());
    }
    out
}

fn numbers(source: Option<&Node>) -> Vec<Option<f64>> {
    cache(source, |v| v.parse::<f64>().ok().filter(|v| v.is_finite()))
}

fn fill_color(sp_pr: Option<&Node>, colors: Colors<'_>) -> Option<Color> {
    let sp_pr = sp_pr?;
    sp_pr
        .child("solidFill")
        .or_else(|| sp_pr.path(&["ln", "solidFill"]))
        .and_then(|f| colors.color_in(f))
}

fn series(s: &Node, position: usize, vary: bool, colors: Colors<'_>) -> Series {
    let index = s.child("idx").and_then(|i| i.int("val")).map_or(position, |i| i.max(0) as usize);
    let name = s.child("tx").and_then(|tx| match tx.child("v") {
        Some(v) => Some(v.text.trim().to_owned()),
        None => cache(Some(tx), Some).into_iter().flatten().next().map(str::to_owned),
    });
    let scatter = s.child("xVal").is_some() || s.child("yVal").is_some();
    let (categories, values, x_values) = if scatter {
        (Vec::new(), numbers(s.child("yVal")), numbers(s.child("xVal")))
    } else {
        (cache(s.child("cat"), str::to_owned), numbers(s.child("val")), Vec::new())
    };
    let color = fill_color(s.child("spPr"), colors).unwrap_or_else(|| accent(colors, index));
    let mut explicit = s.all("dPt").rev().filter_map(|d| {
        Some((d.child("idx")?.int("val")?.max(0) as usize, fill_color(d.child("spPr"), colors)?))
    }).peekable();
    let mut point_colors = if vary {
        (0..values.len()).map(|i| accent(colors, i)).collect()
    } else if explicit.peek().is_some() {
        vec![color; values.len()]
    } else {
        Vec::new()
    };
    for (i, color) in explicit {
        if let Some(slot) = point_colors.get_mut(i) { *slot = color; }
    }
    let line = s.child("spPr").and_then(|sp| sp.child("ln")).is_none_or(|ln| ln.child("noFill").is_none());
    Series { name, categories, values, x_values, color, point_colors, line }
}

#[cfg(test)]
mod tests;
