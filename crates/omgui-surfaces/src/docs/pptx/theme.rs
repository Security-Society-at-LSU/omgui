use super::model::Color;
use super::xml::Node;
use std::collections::HashMap;

const SCHEME_NAMES: [&str; 12] =
    ["dk1", "lt1", "dk2", "lt2", "accent1", "accent2", "accent3", "accent4", "accent5", "accent6", "hlink", "folHlink"];
const OFFICE_COLORS: [u32; 12] =
    [0x000000, 0xFFFFFF, 0x44546A, 0xE7E6E6, 0x4472C4, 0xED7D31, 0xA5A5A5, 0xFFC000, 0x5B9BD5, 0x70AD47, 0x0563C1, 0x954F72];

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Theme {
    pub colors: HashMap<String, [u8; 3]>,
    pub major: String,
    pub minor: String,
    pub fills: Vec<Node>,
    pub lines: Vec<Node>,
    pub effects: Vec<Node>,
    pub bg_fills: Vec<Node>,
}

impl Default for Theme {
    fn default() -> Self {
        let colors = SCHEME_NAMES.iter().zip(OFFICE_COLORS).map(|(n, c)| ((*n).to_owned(), rgb_of(c))).collect();
        Self {
            colors,
            major: "Calibri Light".into(),
            minor: "Calibri".into(),
            fills: Vec::new(),
            lines: Vec::new(),
            effects: Vec::new(),
            bg_fills: Vec::new(),
        }
    }
}

fn rgb_of(c: u32) -> [u8; 3] {
    [(c >> 16) as u8, (c >> 8) as u8, c as u8]
}

fn hex(v: &str) -> Option<[u8; 3]> {
    let v = u32::from_str_radix(v.trim(), 16).ok().filter(|_| v.trim().len() == 6)?;
    Some(rgb_of(v))
}

impl Theme {
    pub fn parse(root: &Node) -> Self {
        let mut theme = Self::default();
        let Some(elements) = root.child("themeElements") else { return theme };
        if let Some(scheme) = elements.child("clrScheme") {
            for entry in &scheme.children {
                let rgb = entry.children.iter().find_map(|c| match c.name.as_str() {
                    "srgbClr" => hex(c.attr("val")?),
                    "sysClr" => c.attr("lastClr").and_then(hex).or_else(|| system_color(c.attr("val")?)),
                    _ => None,
                });
                if let Some(rgb) = rgb {
                    theme.colors.insert(entry.name.clone(), rgb);
                }
            }
        }
        if let Some(fonts) = elements.child("fontScheme") {
            let latin = |name| fonts.path(&[name, "latin"]).and_then(|l| l.attr("typeface")).filter(|t| !t.is_empty());
            if let Some(major) = latin("majorFont") {
                theme.major = major.to_owned();
            }
            if let Some(minor) = latin("minorFont") {
                theme.minor = minor.to_owned();
            }
        }
        if let Some(fmt) = elements.child("fmtScheme") {
            let list = |name| fmt.child(name).map(|l| l.children.clone()).unwrap_or_default();
            theme.fills = list("fillStyleLst");
            theme.lines = list("lnStyleLst");
            theme.effects = list("effectStyleLst");
            theme.bg_fills = list("bgFillStyleLst");
        }
        theme
    }

    pub fn font_ref(&self, reference: &Node) -> Option<&str> {
        match reference.attr("idx")? {
            "major" => Some(&self.major),
            "minor" => Some(&self.minor),
            _ => None,
        }
    }

    pub fn font(&self, typeface: &str) -> String {
        match typeface {
            t if t.starts_with("+mj") => self.major.clone(),
            t if t.starts_with("+mn") => self.minor.clone(),
            t => t.to_owned(),
        }
    }
}

fn system_color(name: &str) -> Option<[u8; 3]> {
    Some(match name {
        "windowText" | "btnText" | "captionText" | "menuText" | "infoText" => [0, 0, 0],
        "window" | "btnHighlight" | "menu" | "highlightText" => [255, 255, 255],
        "btnFace" | "menuBar" | "3dLight" => [240, 240, 240],
        "highlight" | "hotLight" => [0, 120, 215],
        "grayText" | "btnShadow" => [109, 109, 109],
        "infoBk" => [255, 255, 225],
        _ => return None,
    })
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ClrMap(pub HashMap<String, String>);

impl Default for ClrMap {
    fn default() -> Self {
        let pairs = [("bg1", "lt1"), ("tx1", "dk1"), ("bg2", "lt2"), ("tx2", "dk2")];
        Self(pairs.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).collect())
    }
}

impl ClrMap {
    pub fn parse(node: &Node) -> Self {
        let mut map = Self::default();
        for (k, v) in &node.attrs {
            if !k.contains(':') {
                map.0.insert(k.clone(), v.clone());
            }
        }
        map
    }

    pub fn overridden(&self, ovr: Option<&Node>) -> Self {
        match ovr.and_then(|o| o.child("overrideClrMapping")) {
            Some(map) => Self::parse(map),
            None => self.clone(),
        }
    }
}

#[derive(Copy, Clone)]
pub(crate) struct Colors<'a> {
    pub theme: &'a Theme,
    pub map: &'a ClrMap,
    pub placeholder: Option<Color>,
}

impl<'a> Colors<'a> {
    pub fn with_placeholder(self, placeholder: Option<Color>) -> Self {
        Self { placeholder, ..self }
    }

    pub fn scheme(&self, name: &str) -> Color {
        let slot = self.map.0.get(name).map_or(name, String::as_str);
        let [r, g, b] = self.theme.colors.get(slot).copied().unwrap_or([0, 0, 0]);
        Color([r, g, b, 255])
    }

    pub fn color_in(&self, parent: &Node) -> Option<Color> {
        parent.children.iter().find_map(|c| self.color(c))
    }

    pub fn color(&self, node: &Node) -> Option<Color> {
        let base = match node.name.as_str() {
            "srgbClr" => {
                let [r, g, b] = hex(node.attr("val")?)?;
                Color([r, g, b, 255])
            }
            "schemeClr" => match node.attr("val")? {
                "phClr" => self.placeholder.unwrap_or(Color([0, 0, 0, 255])),
                name => self.scheme(name),
            },
            "sysClr" => {
                let [r, g, b] = node.attr("lastClr").and_then(hex).or_else(|| system_color(node.attr("val")?))?;
                Color([r, g, b, 255])
            }
            "prstClr" => {
                let [r, g, b] = preset_color(node.attr("val")?)?;
                Color([r, g, b, 255])
            }
            "hslClr" => {
                let pct = |n| node.num(n).unwrap_or(0.0) / 100_000.0;
                let (r, g, b) = hsl_to_rgb(node.num("hue").unwrap_or(0.0) / 60_000.0, pct("sat"), pct("lum"));
                Color([to_byte(r), to_byte(g), to_byte(b), 255])
            }
            "scrgbClr" => {
                let pct = |n| linear_to_srgb(node.num(n).unwrap_or(0.0) / 100_000.0);
                Color([to_byte(pct("r")), to_byte(pct("g")), to_byte(pct("b")), 255])
            }
            _ => return None,
        };
        Some(transform(base, &node.children))
    }
}

fn to_byte(v: f64) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn srgb_to_linear(c: f64) -> f64 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn linear_to_srgb(c: f64) -> f64 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.0031308 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
}

fn tint(c: f64, fraction: f64) -> f64 {
    linear_to_srgb(srgb_to_linear(c) * fraction + (1.0 - fraction))
}

pub(super) fn tinted(color: Color, fraction: f64) -> Color {
    let [r, g, b, a] = color.0;
    let [r, g, b] = [r, g, b].map(|c| to_byte(tint(f64::from(c) / 255.0, fraction)));
    Color([r, g, b, a])
}

fn rgb_to_hsl(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let l = (max + min) / 2.0;
    let d = max - min;
    if d <= f64::EPSILON {
        return (0.0, 0.0, l);
    }
    let s = d / (1.0 - (2.0 * l - 1.0).abs());
    let h = if max == r {
        ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    (h * 60.0, s, l)
}

fn hsl_to_rgb(h: f64, s: f64, l: f64) -> (f64, f64, f64) {
    let (s, l) = (s.clamp(0.0, 1.0), l.clamp(0.0, 1.0));
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = h.rem_euclid(360.0) / 60.0;
    let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
    let (r, g, b) = match hp as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    (r + m, g + m, b + m)
}

pub(crate) fn transform(base: Color, transforms: &[Node]) -> Color {
    let [r, g, b, a] = base.0.map(|v| f64::from(v) / 255.0);
    let (mut rgb, mut a) = ([r, g, b], a);
    for t in transforms {
        let v = t.num("val").unwrap_or(0.0) / 100_000.0;
        let hsl = |rgb: [f64; 3], f: &dyn Fn(f64, f64, f64) -> (f64, f64, f64)| {
            let (h, s, l) = rgb_to_hsl(rgb[0], rgb[1], rgb[2]);
            let (h, s, l) = f(h, s, l);
            let (r, g, b) = hsl_to_rgb(h, s, l);
            [r, g, b]
        };
        let degrees = t.num("val").unwrap_or(0.0) / 60_000.0;
        rgb = match t.name.as_str() {
            "lumMod" => hsl(rgb, &|h, s, l| (h, s, l * v)),
            "lumOff" => hsl(rgb, &|h, s, l| (h, s, l + v)),
            "lum" => hsl(rgb, &|h, s, _| (h, s, v)),
            "satMod" => hsl(rgb, &|h, s, l| (h, s * v, l)),
            "satOff" => hsl(rgb, &|h, s, l| (h, s + v, l)),
            "sat" => hsl(rgb, &|h, _, l| (h, v, l)),
            "hueMod" => hsl(rgb, &|h, s, l| (h * v, s, l)),
            "hueOff" => hsl(rgb, &|h, s, l| (h + degrees, s, l)),
            "hue" => hsl(rgb, &|_, s, l| (degrees, s, l)),
            "comp" => hsl(rgb, &|h, s, l| (h + 180.0, s, l)),
            "tint" => rgb.map(|c| tint(c, v)),
            "shade" => rgb.map(|c| linear_to_srgb(srgb_to_linear(c) * v)),
            "inv" => rgb.map(|c| 1.0 - c),
            "gray" => [0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2]; 3],
            "red" => [v, rgb[1], rgb[2]],
            "green" => [rgb[0], v, rgb[2]],
            "blue" => [rgb[0], rgb[1], v],
            "redMod" => [rgb[0] * v, rgb[1], rgb[2]],
            "greenMod" => [rgb[0], rgb[1] * v, rgb[2]],
            "blueMod" => [rgb[0], rgb[1], rgb[2] * v],
            "redOff" => [rgb[0] + v, rgb[1], rgb[2]],
            "greenOff" => [rgb[0], rgb[1] + v, rgb[2]],
            "blueOff" => [rgb[0], rgb[1], rgb[2] + v],
            "alpha" => {
                a = v;
                rgb
            }
            "alphaMod" => {
                a *= v;
                rgb
            }
            "alphaOff" => {
                a += v;
                rgb
            }
            _ => rgb,
        }
        .map(|c| c.clamp(0.0, 1.0));
    }
    Color([to_byte(rgb[0]), to_byte(rgb[1]), to_byte(rgb[2]), to_byte(a)])
}

fn preset_color(name: &str) -> Option<[u8; 3]> {
    // Preset names do not include other CSS syntax such as hex or rgb().
    if !name.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    let lower = name.to_ascii_lowercase();
    let full = if let Some(rest) = lower.strip_prefix("dk") {
        format!("dark{rest}")
    } else if let Some(rest) = lower.strip_prefix("lt") {
        format!("light{rest}")
    } else if let Some(rest) = lower.strip_prefix("med") {
        if rest.starts_with("ium") { lower.clone() } else { format!("medium{rest}") }
    } else {
        lower
    };
    let full = full.replace("grey", "gray");
    let color = full.parse::<svgtypes::Color>().ok()?;
    (color.alpha == 255).then_some([color.red, color.green, color.blue])
}

#[cfg(test)]
mod tests;
