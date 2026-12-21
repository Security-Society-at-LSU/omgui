use super::{AlphaRole, ColorRole, LayoutRole, LineRole, RadiusRole, SpaceRole, StyleState, TextRole, Variant};
use super::{Corners, Interaction, Rail};
use crate::recipe::{FIELDS, Value};
use omgui_util_api::error::{Errc, Error, err};
use crate::model::font::{Family, Stretch, Style as FontStyle, Weight};
use crate::model::{Border, Color, Font, Shadow};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Paint {
    Role(ColorRole),
    Alpha(ColorRole, AlphaRole),
    Scaled(ColorRole, f32),
    Literal(Color),
}
omgui_util_api::str_enum! { pub GroundFit { Cover => "cover", Contain => "contain", Fill => "fill", Tile => "tile", Center => "center" } }
omgui_util_api::str_enum! { pub GroundAlign { Center => "center", Top => "top", Bottom => "bottom", Left => "left", Right => "right", TopLeft => "top-left", TopRight => "top-right", BottomLeft => "bottom-left", BottomRight => "bottom-right" } }
omgui_util_api::str_enum! { pub GroundAttach { Window => "window", Tile => "tile" } }
omgui_util_api::str_enum! { pub PatternKind { Dots => "dots", Grid => "grid", Stars => "stars" } }
omgui_util_api::str_enum! { pub Backdrop { None => "none", Mica => "mica", MicaAlt => "mica-alt", Acrylic => "acrylic", Blur => "blur" } }
omgui_util_api::str_enum! { pub ThoughtStreamMode { Omgui => "omgui", Omp => "omp", Codex => "codex", Claude => "claude" } }

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ChromePaint { System, Paint(Paint) }

#[derive(Clone, Debug, Default, PartialEq)]
pub struct GroundGradient { pub angle: f32, pub stops: Vec<(Paint, f32)> }

#[derive(Clone, Debug, PartialEq)]
pub struct GroundPattern { pub kind: PatternKind, pub color: Paint, pub spacing: f32, pub size: f32, pub seed: u64 }

#[derive(Clone, Debug, PartialEq)]
pub struct GroundSpec {
    pub image: Option<PathBuf>,
    pub fit: GroundFit,
    pub align: GroundAlign,
    pub opacity: f32,
    pub tint: Option<Paint>,
    pub attach: GroundAttach,
    pub gradient: Option<GroundGradient>,
    pub pattern: Option<GroundPattern>,
    pub min_contrast: f32,
}

impl Default for GroundSpec {
    fn default() -> Self {
        Self { image: None, fit: GroundFit::Cover, align: GroundAlign::Center, opacity: 1.0, tint: None, attach: GroundAttach::Window, gradient: None, pattern: None, min_contrast: 4.5 }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct WindowSpec {
    pub opacity: f32,
    pub backdrop: Backdrop,
    pub caption_bg: ChromePaint,
    pub caption_fg: ChromePaint,
    pub border: ChromePaint,
    pub plain: bool,
    pub glass: bool,
}

impl Default for WindowSpec {
    fn default() -> Self {
        Self { opacity: 1.0, backdrop: Backdrop::None, caption_bg: ChromePaint::System, caption_fg: ChromePaint::System, border: ChromePaint::System, plain: false, glass: false }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct IconSpec {
    pub stroke: Option<f32>,
    pub scale: f32,
    pub dir: Option<PathBuf>,
}

impl Default for IconSpec { fn default() -> Self { Self { stroke: None, scale: 1.0, dir: None } } }

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MotionSpec {
    pub shimmer_cycle_ms: u32,
    pub shimmer_band: f32,
    pub spinner_turns: f32,
    pub frame_ms: u32,
}

impl Default for MotionSpec { fn default() -> Self { Self { shimmer_cycle_ms: 1800, shimmer_band: 3.0, spinner_turns: 2.0, frame_ms: 16 } } }

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChatSpec {
    pub thought_stream: ThoughtStreamMode,
}

impl Default for ChatSpec { fn default() -> Self { Self { thought_stream: ThoughtStreamMode::Omgui } } }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct StyleKey {
    pub component: &'static str,
    pub part: &'static str,
}

impl StyleKey {
    pub fn fallback(self) -> Option<Self> {
        Some(match (self.component, self.part) {
            ("editor", "field") | ("input", "bare") => Self { component: "input", part: "field" },
            ("editor", "bare") => Self { component: "editor", part: "field" },
            ("button", "new_session" | "activity") => Self { component: "button", part: "row" },
            ("tile", "tab") => Self { component: "button", part: "tab" },
            ("container", "activity") => Self { component: "container", part: "side" },
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StyleSpec {
    pub bg: Option<Paint>,
    pub fg: Option<Paint>,
    pub border: Option<Paint>,
    pub border_width: Option<f32>,
    pub radius: Option<RadiusRole>,
    pub shadow: Option<Paint>,
    pub shadow_x: Option<f32>,
    pub shadow_y: Option<f32>,
    pub shadow_blur: Option<f32>,
    pub padding_x: Option<f32>,
    pub padding_y: Option<f32>,
    pub cut: Corners<Option<f32>>,
    pub rail_color: Option<Paint>,
    pub rail_width: Option<f32>,
    pub rail_gap: Option<f32>,
}

impl StyleSpec {
    pub(super) fn with_defaults(mut self) -> Self {
        if self.border.is_some() { self.border_width.get_or_insert(1.0); }
        if self.rail_color.is_some() && self.rail_width != Some(0.0) {
            self.rail_width.get_or_insert(1.0);
            self.rail_gap.get_or_insert(0.0);
        }
        self
    }

    fn over(self, base: &Self) -> Self {
        Self {
            bg: self.bg.or(base.bg),
            fg: self.fg.or(base.fg),
            border: self.border.or(base.border),
            border_width: self.border_width.or(base.border_width),
            radius: self.radius.or(base.radius),
            shadow: self.shadow.or(base.shadow),
            shadow_x: self.shadow_x.or(base.shadow_x),
            shadow_y: self.shadow_y.or(base.shadow_y),
            shadow_blur: self.shadow_blur.or(base.shadow_blur),
            padding_x: self.padding_x.or(base.padding_x),
            padding_y: self.padding_y.or(base.padding_y),
            cut: self.cut.over(base.cut),
            rail_color: self.rail_color.or(base.rail_color),
            rail_width: self.rail_width.or(base.rail_width),
            rail_gap: self.rail_gap.or(base.rail_gap),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StyleStates(pub [Option<StyleSpec>; StyleState::COUNT]);

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Look {
    pub bg: Option<Color>,
    pub fg: Option<Color>,
    pub border: Border,
    pub shadow: Shadow,
    pub padding_x: Option<f32>,
    pub padding_y: Option<f32>,
    pub cut: Corners<f32>,
    pub rail: Option<Rail>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TokenValue {
    Color(Color),
    Number(f32),
    Ref(String),
    Alpha { base: String, alpha: String },
}

#[derive(Clone, Debug, PartialEq)]
pub struct TokenSet {
    pub name: String,
    pub variant: Variant,
    pub colors: [Color; ColorRole::COUNT],
    pub text: [(f32, Font); TextRole::COUNT],
    pub space: [f32; SpaceRole::COUNT],
    pub radii: [f32; RadiusRole::COUNT],
    pub alphas: [f32; AlphaRole::COUNT],
    pub layout: [f32; LayoutRole::COUNT],
    pub styles: HashMap<StyleKey, StyleStates>,
    pub line_height: f32,
    pub lines: [f32; LineRole::COUNT],
    pub text_scale: f32,
    pub space_scale: f32,
    pub explicit_colors: u128,
    pub fonts: Vec<PathBuf>,
    pub ground: Option<GroundSpec>,
    pub window: WindowSpec,
    pub icon: IconSpec,
    pub motion: MotionSpec,
    pub chat: ChatSpec,
}

const LINE_RANGE: std::ops::RangeInclusive<f32> = 0.8..=3.0;

impl TokenSet {
    pub fn color(&self, r: ColorRole) -> Color {
        match r.inherited(|role| self.is_explicit(role)) {
            Some(paint) => self.paint(paint),
            None => self.colors[r as usize],
        }
    }

    pub fn active_ground(&self) -> Option<&GroundSpec> {
        if self.window.plain { None } else { self.ground.as_ref() }
    }

    pub fn window_opacity(&self) -> f32 {
        if self.window.plain { 1.0 } else { self.window.opacity }
    }

    pub fn window_backdrop(&self) -> Backdrop {
        if self.window.plain { Backdrop::None } else { self.window.backdrop }
    }

    pub fn chrome(&self, p: ChromePaint) -> Option<Color> {
        match p {
            ChromePaint::System => None,
            ChromePaint::Paint(p) => Some(self.paint(p)),
        }
    }
    pub fn is_explicit(&self, r: ColorRole) -> bool { self.explicit_colors & (1 << r as usize) != 0 }
    pub fn text(&self, r: TextRole) -> f32 { self.text[r as usize].0 * self.text_scale }
    pub fn text_base(&self, r: TextRole) -> f32 { self.text[r as usize].0 }
    pub fn font(&self, r: TextRole) -> &Font { &self.text[r as usize].1 }
    pub fn space(&self, r: SpaceRole) -> f32 { self.space[r as usize] * self.space_scale }
    pub fn space_base(&self, r: SpaceRole) -> f32 { self.space[r as usize] }
    pub fn radius(&self, r: RadiusRole) -> f32 { self.radii[r as usize] }
    pub fn alpha(&self, r: AlphaRole) -> f32 { self.alphas[r as usize] }
    pub fn layout(&self, r: LayoutRole) -> f32 { self.layout[r as usize] }
    pub fn line(&self, r: LineRole) -> f32 { self.lines[r as usize] }
    pub fn is_dark(&self) -> bool { self.variant == Variant::Dark }

    pub fn paint(&self, p: Paint) -> Color {
        match p {
            Paint::Role(r) => self.color(r),
            Paint::Alpha(r, a) => self.color(r).scale_alpha(self.alpha(a)),
            Paint::Scaled(r, a) => self.color(r).scale_alpha(a),
            Paint::Literal(c) => c,
        }
    }

    pub(super) fn field_slot(&self, key: StyleKey, state: Interaction, get: fn(&StyleSpec) -> Option<Value>) -> Option<(StyleKey, StyleState)> {
        self.interaction_slots(key, state).find_map(|(key, state, spec)| get(spec).map(|_| (key, state)))
    }

    fn interaction_slots(&self, key: StyleKey, interaction: Interaction) -> impl Iterator<Item = (StyleKey, StyleState, &StyleSpec)> {
        use StyleState::*;
        let slot = move |key, state| (key, state, self.styles.get(&key));
        std::iter::successors(Some(slot(key, interaction)), move |&(key, mut state, entry)| {
            if (key.component, key.part) == ("editor", "field") && entry.is_none_or(|e| e.0[Hover as usize].is_none()) {
                state.hovered = false;
            }
            Some(slot(key.fallback()?, state))
        })
        .flat_map(|(key, state, entry)| {
            let selected = state.selected.then_some(Selected);
            let states = if state.disabled {
                [Some(Disabled), selected, None, None, None, Some(Base)]
            } else {
                let pressed = state.pressed && entry.is_some_and(|e| e.0[Pressed as usize].is_some());
                let hovered = state.hovered || (state.pressed && !pressed);
                [
                    state.focused.then_some(Focused),
                    pressed.then_some(Pressed),
                    (state.selected && hovered).then_some(SelectedHover),
                    selected,
                    hovered.then_some(Hover),
                    Some(Base),
                ]
            };
            states.into_iter().flatten().filter_map(move |s| Some((key, s, entry?.0[s as usize].as_ref()?)))
        })
    }

    pub fn spec_of(&self, key: StyleKey, state: StyleState) -> StyleSpec {
        self.spec_with(key, state.into())
    }

    pub fn spec_with(&self, key: StyleKey, interaction: Interaction) -> StyleSpec {
        self.interaction_slots(key, interaction)
            .fold(StyleSpec::default(), |stronger, (_, _, weaker)| stronger.over(weaker))
    }

    pub(super) fn transparent_ground(&self, key: StyleKey, bg: Option<Paint>) -> bool {
        (key.component, key.part) == ("container", "ground") && bg == Some(Paint::Role(ColorRole::Ground)) && self.active_ground().is_some()
    }

    pub fn look(&self, key: StyleKey, state: StyleState) -> Look {
        self.look_with(key, state.into())
    }

    pub fn look_with(&self, key: StyleKey, interaction: Interaction) -> Look {
        let s = self.spec_with(key, interaction).with_defaults();
        let radius = s.radius.map_or(0.0, |r| self.radius(r));
        let (color, width) = s.border.map_or((Color::TRANSPARENT, 0.0), |p| (self.paint(p), s.border_width.unwrap_or_default()));
        let shadow = Shadow {
            color: s.shadow.map_or(Color::TRANSPARENT, |p| self.paint(p)),
            x: s.shadow_x.unwrap_or(0.0),
            y: s.shadow_y.unwrap_or(0.0),
            blur_radius: s.shadow_blur.unwrap_or(0.0),
        };
        Look {
            bg: s.bg.filter(|_| !self.transparent_ground(key, s.bg)).map(|p| self.paint(p)),
            fg: s.fg.map(|p| self.paint(p)),
            border: Border { color, width, radius },
            shadow,
            padding_x: s.padding_x.map(|x| x * self.space_scale),
            padding_y: s.padding_y.map(|y| y * self.space_scale),
            cut: s.cut.map(|size| size.unwrap_or_default()),
            rail: s.rail_color.filter(|_| s.rail_width != Some(0.0)).map(|p| Rail {
                color: self.paint(p),
                width: s.rail_width.unwrap_or_default(),
                gap: s.rail_gap.unwrap_or_default(),
            }),
        }
    }

    pub fn apply(&mut self, key: &str, v: TokenValue) -> Result<(), Error> {
        let bad = |why: &str| bad_value(key, why);
        let unknown = || unknown_key(key);
        let (kind, name) = key.split_once('.').ok_or_else(unknown)?;
        let target = match kind {
            "color" => {
                let r = ColorRole::parse(name).ok_or_else(unknown)?;
                self.colors[r as usize] = self.paint(self.to_paint(&v).ok_or_else(|| bad("expected a colour"))?);
                self.explicit_colors |= 1 << r as usize;
                return Ok(());
            }
            "line" if name == "height" => Some(&mut self.line_height),
            "line" => LineRole::parse(name.strip_prefix("height.").unwrap_or(name)).map(|r| &mut self.lines[r as usize]),
            "text" => TextRole::parse(name).map(|r| &mut self.text[r as usize].0),
            "space" => SpaceRole::parse(name).map(|r| &mut self.space[r as usize]),
            "radius" => RadiusRole::parse(name).map(|r| &mut self.radii[r as usize]),
            "alpha" => AlphaRole::parse(name).map(|r| &mut self.alphas[r as usize]),
            "layout" => LayoutRole::parse(name).map(|r| &mut self.layout[r as usize]),
            "style" => return self.apply_style(name, &v).ok_or_else(|| bad("unknown recipe or value")),
            _ => None,
        };
        let target = target.ok_or_else(unknown)?;
        let n = v.finite_number().ok_or_else(|| bad("expected a finite number"))?;
        if kind == "line" && !LINE_RANGE.contains(&n) {
            return Err(err(Errc::InvalidArgument, format!("`{key}` must be within [0.8, 3.0]")));
        }
        if kind == "alpha" && !(0.0..=1.0).contains(&n) { return Err(bad("must be within [0, 1]")); }
        *target = n;
        Ok(())
    }

    fn style_path<'a>(&self, path: &'a str) -> Option<(StyleKey, StyleState, &'a str)> {
        let (component, tail) = path.split_once('.')?;
        let (part_or_state, tail) = tail.split_once('.')?;
        let (key, state, field) = if let Some(state) = StyleState::parse(part_or_state) {
            let mut candidates = self.styles.keys().filter(|k| k.component == component);
            let key = if let Some(key) = candidates.clone().find(|k| k.part == "field") {
                key
            } else {
                let first = candidates.next()?;
                if candidates.next().is_some() { return None }
                first
            };
            (*key, state, tail)
        } else {
            let (state, field) = tail.split_once('.')?;
            let key = self.styles.keys().find(|k| k.component == component && k.part == part_or_state)?;
            (*key, StyleState::parse(state)?, field)
        };
        Some((key, state, field))
    }

    fn apply_style(&mut self, path: &str, v: &TokenValue) -> Option<()> {
        let (key, state, field) = self.style_path(path)?;
        let number = v.finite_number();
        let size = number.filter(|n| *n >= 0.0);
        let mut spec = self.styles.get(&key)?.0[state as usize].unwrap_or_default();
        let cut = matches!((key.component, key.part), ("button", "new_session") | ("tile", "tab"));
        let rail = (key.component, key.part) == ("sidebar", "list");
        if rail && (state != StyleState::Base || !field.starts_with("rail.")) { return None; }
        match field {
            "bg" => spec.bg = Some(self.to_paint(v)?),
            "fg" => spec.fg = Some(self.to_paint(v)?),
            "border" => spec.border = Some(self.to_paint(v)?),
            "shadow" => spec.shadow = Some(self.to_paint(v)?),
            "radius" => spec.radius = Some(match v { TokenValue::Ref(r) => RadiusRole::parse(r)?, _ => return None }),
            "border_width" | "border.width" => spec.border_width = Some(size?),
            "shadow_x" => spec.shadow_x = Some(number?),
            "shadow_y" => spec.shadow_y = Some(number?),
            "shadow_blur" => spec.shadow_blur = Some(size?),
            "padding" => {
                spec.padding_x = Some(size?);
                spec.padding_y = Some(size?);
            }
            "padding_x" => spec.padding_x = Some(size?),
            "padding_y" => spec.padding_y = Some(size?),
            "cut.top_left" if cut => spec.cut.top_left = Some(size?),
            "cut.top_right" if cut => spec.cut.top_right = Some(size?),
            "cut.bottom_left" if cut => spec.cut.bottom_left = Some(size?),
            "cut.bottom_right" if cut => spec.cut.bottom_right = Some(size?),
            "rail.color" if rail => spec.rail_color = Some(self.to_paint(v)?),
            "rail.width" if rail => spec.rail_width = Some(size?),
            "rail.gap" if rail => spec.rail_gap = Some(size?),
            _ => return None,
        }
        self.styles.get_mut(&key)?.0[state as usize] = Some(spec);
        Some(())
    }

    pub fn to_paint(&self, v: &TokenValue) -> Option<Paint> {
        Some(match v {
            TokenValue::Color(c) => Paint::Literal(*c),
            TokenValue::Ref(r) => Paint::Role(ColorRole::parse(r)?),
            TokenValue::Alpha { base, alpha } => match (ColorRole::parse(base)?, alpha.parse::<f32>()) {
                (r, Ok(a)) if (0.0..=1.0).contains(&a) => Paint::Scaled(r, a),
                (_, Ok(_)) => return None,
                (r, Err(_)) => Paint::Alpha(r, AlphaRole::parse(alpha)?),
            },
            TokenValue::Number(_) => return None,
        })
    }

    pub fn apply_table(&mut self, t: &toml::Table) -> Vec<Error> {
        self.apply_table_traced(t, None, |_, _| {})
    }

    pub(super) fn apply_table_traced<'a, K: AsRef<str>>(
        &mut self,
        t: impl IntoIterator<Item = (K, &'a toml::Value)>,
        folder: Option<&Path>,
        mut declared: impl FnMut(&Self, &str),
    ) -> Vec<Error> {
        let mut errors = Vec::new();
        let mut ui = FontPatch::default();
        let mut fonts = [FontPatch::default(); TextRole::COUNT];
        let mut font_keys = Vec::new();
        let mut scales = Vec::new();
        let mut aliases = Vec::new();
        let mut settings = Vec::new();
        let mut literals = Vec::new();
        let mut references = Vec::new();
        let mut invalid = Vec::new();
        visit("", t, &mut |key, value| {
            let bad = || err(Errc::InvalidArgument, format!("bad value for `{key}`: {value}"));
            let path = key.split_once('.').map_or((key.as_str(), None), |(head, rest)| (head, Some(rest)));
            match path {
                ("font", Some(path)) => match font_entry(&mut ui, &mut fonts, &key, path, value) {
                    Ok(()) => font_keys.push(key),
                    Err(e) => errors.push(e),
                },
                ("scale", Some(_)) => match numeric(value) {
                    Some(n) => scales.push((key, n)),
                    None => errors.push(bad()),
                },
                ("ground", _) => aliases.push((format!("window.{key}"), value)),
                ("window" | "icon" | "motion" | "chat", _) => settings.push((key, value)),
                _ => match TokenValue::from_toml(value) {
                    Some(v @ (TokenValue::Ref(_) | TokenValue::Alpha { .. })) => references.push((key, v)),
                    Some(v) => literals.push((key, v)),
                    None => invalid.push(bad()),
                },
            }
        });
        let mut seen = HashSet::<&str>::new();
        if !aliases.is_empty() { seen.extend(settings.iter().map(|(key, _)| key.as_str())); }
        let aliases = aliases.iter().filter(|&entry| seen.insert(entry.0.as_str()));
        for (key, value) in settings.iter().chain(aliases) {
            match self.apply_setting(key, value, folder) {
                Ok(()) => declared(self, key),
                Err(e) => errors.push(e),
            }
        }
        if !font_keys.is_empty() {
            for &role in TextRole::ALL {
                let font = &mut self.text[role as usize].1;
                if role != TextRole::Mono { ui.apply(font, false); }
                fonts[role as usize].apply(font, role == TextRole::Mono);
            }
        }
        font_keys.sort_by_key(|key| !(key.as_str() == "font.ui" || key.starts_with("font.ui.")));
        for key in font_keys { declared(self, &key); }
        for (k, value) in scales {
            if !(0.5..=3.0).contains(&value) {
                errors.push(err(Errc::InvalidArgument, format!("`{k}` must be within [0.5, 3.0]")));
                continue;
            }
            match k.as_str() {
                "scale.text" => self.text_scale = value,
                "scale.space" => self.space_scale = value,
                _ => {
                    errors.push(unknown_key(&k));
                    continue;
                }
            }
            declared(self, &k);
        }
        errors.append(&mut invalid);
        for (key, value) in literals.into_iter().chain(references) {
            match self.apply(&key, value) {
                Ok(()) => declared(self, &key),
                Err(error) => errors.push(error),
            }
        }
        errors
    }

    fn apply_setting(&mut self, key: &str, v: &toml::Value, folder: Option<&Path>) -> Result<(), Error> {
        let bad = |why: &str| bad_value(key, why);
        let boolean = || v.as_bool().ok_or_else(|| bad("expected a boolean"));
        let range = |low: f32, high: f32| {
            let n = numeric(v).ok_or_else(|| bad("expected a number"))?;
            if !(low..=high).contains(&n) { return Err(bad(&format!("must be within [{low:?}, {high:?}]"))); }
            Ok(n)
        };
        let millis = |low: u32, high: u32| {
            let n = match v {
                toml::Value::Integer(i) if *i >= 0 => *i as u32,
                toml::Value::Float(f) if f.fract() == 0.0 && *f >= 0.0 => *f as u32,
                _ => return Err(bad("expected an integer")),
            };
            if !(low..=high).contains(&n) { return Err(bad(&format!("must be within [{low}, {high}]"))); }
            Ok(n)
        };
        let chrome = || {
            if v.as_str() == Some("system") { return Ok(ChromePaint::System); }
            self.paint_from(v).map(ChromePaint::Paint).ok_or_else(|| bad("expected a colour or \"system\""))
        };
        match key {
            "window.opacity" => self.window.opacity = range(0.3, 1.0)?,
            "window.backdrop" => self.window.backdrop = v.as_str().and_then(Backdrop::parse)
                .ok_or_else(|| bad("expected \"none\", \"mica\", \"mica-alt\", \"acrylic\" or \"blur\""))?,
            "window.caption.bg" => self.window.caption_bg = chrome()?,
            "window.caption.fg" => self.window.caption_fg = chrome()?,
            "window.border" => self.window.border = chrome()?,
            "window.plain" => self.window.plain = boolean()?,
            "window.glass" => self.window.glass = boolean()?,
            "icon.stroke" => self.icon.stroke = Some(range(0.5, 4.0)?),
            "icon.scale" => self.icon.scale = range(0.5, 2.0)?,
            "icon.set" => self.icon.dir = match v.as_str() {
                Some("lucide") => None,
                Some("custom") => Some(folder.ok_or_else(|| err(Errc::InvalidArgument, "icon.set = \"custom\" needs a folder theme"))?.join("icons")),
                _ => return Err(bad("expected \"lucide\" or \"custom\"")),
            },
            "motion.shimmer.cycle" => self.motion.shimmer_cycle_ms = millis(400, 10_000)?,
            "motion.shimmer.band" => self.motion.shimmer_band = range(0.5, 10.0)?,
            "motion.spinner.turns" => self.motion.spinner_turns = range(0.0, 8.0)?,
            "motion.frame" => self.motion.frame_ms = millis(16, 500)?,
            "chat.thought_stream" => self.chat.thought_stream = v.as_str().and_then(ThoughtStreamMode::parse)
                .ok_or_else(|| bad("expected \"omgui\", \"omp\", \"codex\" or \"claude\""))?,
            _ => return self.apply_ground(key, v, folder),
        }
        Ok(())
    }

    fn apply_ground(&mut self, key: &str, v: &toml::Value, folder: Option<&Path>) -> Result<(), Error> {
        let part = key.strip_prefix("window.ground.").ok_or_else(|| unknown_key(key))?;
        let bad = |why: &str| bad_value(key, why);
        let finite = || numeric(v).filter(|n| n.is_finite()).ok_or_else(|| bad("expected a number"));
        let paint = || self.paint_from(v).ok_or_else(|| bad("expected a colour"));
        let positive = || {
            let n = finite()?;
            if n <= 0.0 { return Err(bad("must be greater than 0")); }
            Ok(n)
        };
        match part {
            "image" => {
                let rel = v.as_str().ok_or_else(|| bad("expected a path string"))?;
                self.ground_mut().image = Some(resolve_ground_image(rel, folder).map_err(|why| bad(&why))?);
            }
            "fit" => self.ground_mut().fit = v.as_str().and_then(GroundFit::parse)
                .ok_or_else(|| bad("expected cover, contain, fill, tile or center"))?,
            "align" => self.ground_mut().align = v.as_str().and_then(GroundAlign::parse)
                .ok_or_else(|| bad("expected an alignment such as center or top-left"))?,
            "opacity" => {
                let n = finite()?;
                if !(0.0..=1.0).contains(&n) { return Err(bad("must be within [0.0, 1.0]")); }
                self.ground_mut().opacity = n;
            }
            "tint" => self.ground_mut().tint = Some(paint()?),
            "attach" => self.ground_mut().attach = v.as_str().and_then(GroundAttach::parse)
                .ok_or_else(|| bad("expected window or tile"))?,
            "min_contrast" => {
                let n = finite()?;
                if n < 0.0 { return Err(bad("must be at least 0")); }
                self.ground_mut().min_contrast = n;
            }
            "gradient.angle" => self.gradient_mut().angle = finite()?,
            "gradient.stops" => self.gradient_mut().stops = self.gradient_stops(v).map_err(bad)?,
            "pattern.kind" => self.pattern_mut().kind = v.as_str().and_then(PatternKind::parse)
                .ok_or_else(|| bad("expected dots, grid or stars"))?,
            "pattern.color" => self.pattern_mut().color = paint()?,
            "pattern.spacing" => self.pattern_mut().spacing = positive()?,
            "pattern.size" => self.pattern_mut().size = positive()?,
            "pattern.seed" => {
                let n = v.as_integer().ok_or_else(|| bad("expected an integer"))?;
                self.pattern_mut().seed = u64::try_from(n).map_err(|_| bad("must be a non-negative integer"))?;
            }
            _ => return Err(unknown_key(key)),
        }
        Ok(())
    }

    fn ground_mut(&mut self) -> &mut GroundSpec { self.ground.get_or_insert_default() }

    fn gradient_mut(&mut self) -> &mut GroundGradient { self.ground_mut().gradient.get_or_insert_default() }

    fn pattern_mut(&mut self) -> &mut GroundPattern {
        self.ground_mut().pattern.get_or_insert(GroundPattern {
            kind: PatternKind::Dots, color: Paint::Role(ColorRole::Text), spacing: 24.0, size: 1.5, seed: 0,
        })
    }

    fn paint_from(&self, v: &toml::Value) -> Option<Paint> {
        self.to_paint(&TokenValue::from_toml(v)?)
    }

    fn gradient_stops(&self, v: &toml::Value) -> Result<Vec<(Paint, f32)>, &'static str> {
        let arr = v.as_array().ok_or("expected an array of colours or [colour, offset] pairs")?;
        if arr.len() > 256 { return Err("at most 256 stops are supported"); }
        if arr.len() < 2 { return Err("need at least 2 stops"); }
        let paired = arr[0].is_array();
        let mut stops = Vec::with_capacity(arr.len());
        for (i, item) in arr.iter().enumerate() {
            let pair = match item {
                toml::Value::String(_) => None,
                toml::Value::Array(pair) if pair.len() == 2 => Some(pair),
                _ => return Err("expected a colour or [colour, offset] pair"),
            };
            if pair.is_some() != paired { return Err("mix colour names and [colour, offset] pairs"); }
            let paint = self.paint_from(pair.map_or(item, |p| &p[0])).ok_or("expected a colour")?;
            let offset = if let Some(pair) = pair {
                let n = numeric(&pair[1]).ok_or("expected a number offset")?;
                if !(0.0..=1.0).contains(&n) { return Err("offset must be within [0.0, 1.0]"); }
                n
            } else {
                i as f32 / (arr.len() - 1) as f32
            };
            stops.push((paint, offset));
        }
        if stops.windows(2).any(|w| w[0].1 > w[1].1) { return Err("offsets must be ascending"); }
        Ok(stops)
    }

    pub fn export_table(&self) -> toml::Table {
        fn section<R: Copy>(all: &[R], name: impl Fn(R) -> &'static str, value: impl Fn(R) -> toml::Value) -> toml::Table {
            all.iter().map(|&r| (name(r).to_owned(), value(r))).collect()
        }
        let mut out = toml::Table::new();
        out.insert("color".into(), section(ColorRole::ALL, ColorRole::as_str, |r| color_value(self.color(r))).into());
        out.insert("text".into(), section(TextRole::ALL, TextRole::as_str, |r| number(self.text_base(r))).into());
        out.insert("space".into(), section(SpaceRole::ALL, SpaceRole::as_str, |r| number(self.space_base(r))).into());
        out.insert("radius".into(), section(RadiusRole::ALL, RadiusRole::as_str, |r| number(self.radius(r))).into());
        out.insert("alpha".into(), section(AlphaRole::ALL, AlphaRole::as_str, |r| number(self.alpha(r))).into());
        out.insert("layout".into(), section(LayoutRole::ALL, LayoutRole::as_str, |r| number(self.layout(r))).into());
        let mut line = section(LineRole::ALL, LineRole::as_str, |r| number(self.line(r)));
        line.insert("height".into(), number(self.line_height));
        out.insert("line".into(), toml::Value::Table(line));
        let scale = subtable(&mut out, "scale");
        scale.insert("text".into(), number(self.text_scale));
        scale.insert("space".into(), number(self.space_scale));
        out.insert("font".into(), section(TextRole::ALL, TextRole::as_str, |r| export_font(self.font(r))).into());
        let window = subtable(&mut out, "window");
        window.insert("opacity".into(), number(self.window.opacity));
        window.insert("backdrop".into(), self.window.backdrop.as_str().into());
        let chrome = |p: ChromePaint| match p {
            ChromePaint::System => "system".into(),
            ChromePaint::Paint(p) => paint_value(p),
        };
        let caption = subtable(window, "caption");
        caption.insert("bg".into(), chrome(self.window.caption_bg));
        caption.insert("fg".into(), chrome(self.window.caption_fg));
        window.insert("border".into(), chrome(self.window.border));
        window.insert("plain".into(), self.window.plain.into());
        window.insert("glass".into(), self.window.glass.into());
        if let Some(g) = &self.ground {
            let ground = subtable(window, "ground");
            if let Some(file) = g.image.as_ref().and_then(|image| image.file_name()) {
                ground.insert("image".into(), toml::Value::String(format!("images/{}", file.to_string_lossy())));
            }
            ground.insert("fit".into(), g.fit.as_str().into());
            ground.insert("align".into(), g.align.as_str().into());
            ground.insert("opacity".into(), number(g.opacity));
            if let Some(tint) = &g.tint { ground.insert("tint".into(), paint_value(*tint)); }
            ground.insert("attach".into(), g.attach.as_str().into());
            if let Some(grad) = &g.gradient {
                let gradient = subtable(ground, "gradient");
                gradient.insert("angle".into(), number(grad.angle));
                let stops: Vec<toml::Value> = grad.stops.iter().map(|(p, o)| toml::Value::Array(vec![paint_value(*p), number(*o)])).collect();
                gradient.insert("stops".into(), toml::Value::Array(stops));
            }
            if let Some(pat) = &g.pattern {
                let pattern = subtable(ground, "pattern");
                pattern.insert("kind".into(), pat.kind.as_str().into());
                pattern.insert("color".into(), paint_value(pat.color));
                pattern.insert("spacing".into(), number(pat.spacing));
                pattern.insert("size".into(), number(pat.size));
                pattern.insert("seed".into(), toml::Value::Integer(pat.seed as i64));
            }
            ground.insert("min_contrast".into(), number(g.min_contrast));
        }
        let icon = subtable(&mut out, "icon");
        if let Some(stroke) = self.icon.stroke { icon.insert("stroke".into(), number(stroke)); }
        icon.insert("scale".into(), number(self.icon.scale));
        if self.icon.dir.is_some() { icon.insert("set".into(), "custom".into()); }
        let motion = subtable(&mut out, "motion");
        motion.insert("shimmer.cycle".into(), toml::Value::Integer(self.motion.shimmer_cycle_ms as i64));
        motion.insert("shimmer.band".into(), number(self.motion.shimmer_band));
        motion.insert("spinner.turns".into(), number(self.motion.spinner_turns));
        motion.insert("frame".into(), toml::Value::Integer(self.motion.frame_ms as i64));
        let chat = subtable(&mut out, "chat");
        chat.insert("thought_stream".into(), self.chat.thought_stream.as_str().into());
        out.insert("style".into(), toml::Value::Table(self.export_styles(None)));
        out
    }

    pub(super) fn export_styles(&self, baseline: Option<&HashMap<StyleKey, StyleStates>>) -> toml::Table {
        let mut style = toml::Table::new();
        for (key, states) in &self.styles {
            let base = baseline.and_then(|styles| styles.get(key));
            for (i, spec) in states.0.iter().enumerate() {
                let Some(spec) = spec else { continue };
                let inherited = base.and_then(|s| s.0[i].as_ref());
                if inherited == Some(spec) { continue; }
                let patch = export_spec(spec, inherited);
                if !patch.is_empty() {
                    let part = subtable(subtable(&mut style, key.component), key.part);
                    part.insert(StyleState::ALL[i].as_str().into(), toml::Value::Table(patch));
                }
            }
        }
        style
    }

    pub(super) fn canonical_keys(&self, key: &str, mut add: impl FnMut(&str)) {
        if let Some(path) = key.strip_prefix("style.") {
            if let Some((key, state, field)) = self.style_path(path) {
                let prefix = format!("style.{}.{}.{}", key.component, key.part, state.as_str());
                if field == "padding" {
                    add(&format!("{prefix}.padding_x"));
                    add(&format!("{prefix}.padding_y"));
                } else {
                    add(&format!("{prefix}.{}", if field == "border.width" { "border_width" } else { field }));
                }
            }
        } else if let Some(key) = key.strip_prefix("line.height.") {
            add(&format!("line.{key}"));
        } else if let Some(path) = key.strip_prefix("font.") {
            let (role, field) = path.split_once('.').unwrap_or((path, "family"));
            add(&format!("font.{role}.{field}"));
            if role == "ui" {
                for role in TextRole::ALL.iter().filter(|&&r| r != TextRole::Mono) {
                    add(&format!("font.{role}.{field}"));
                }
            }
        } else {
            add(key);
        }
    }
}
fn resolve_ground_image(rel: &str, folder: Option<&Path>) -> Result<PathBuf, String> {
    let Some(folder) = folder else { return Err("needs a folder theme".into()) };
    use std::path::Component;
    let image = Path::new(rel);
    let mut components = image.components();
    if components.next() != Some(Component::Normal("images".as_ref())) {
        return Err("expected a path under images/".into());
    }
    let mut path = folder.join("images");
    let mut parts = components.peekable();
    if parts.peek().is_none() || parts.clone().count() > 8 { return Err("invalid image path depth".into()); }
    for part in parts {
        let Component::Normal(name) = part else { return Err("only normal path components are allowed".into()); };
        if !super::local_metadata(&path).is_ok_and(|meta| meta.is_dir()) {
            return Err(format!("image folder for `{rel}` does not exist or is linked"));
        }
        path.push(name);
    }
    if !super::local_metadata(&path).is_ok_and(|meta| meta.is_file()) {
        return Err(format!("file `{rel}` not found in the theme folder"));
    }
    omgui_exec::paths::canonicalize(&path).map_err(|e| e.to_string())
}

fn number(v: f32) -> toml::Value {
    toml::Value::Float(v.to_string().parse::<f64>().unwrap_or(f64::from(v)))
}

fn paint_value(p: Paint) -> toml::Value {
    toml::Value::String(match p {
        Paint::Role(r) => r.as_str().to_owned(),
        Paint::Alpha(r, a) => format!("{r}@{a}"),
        Paint::Scaled(r, f) => format!("{r}@{f}"),
        Paint::Literal(c) => return color_value(c),
    })
}

pub(super) fn color_value(c: Color) -> toml::Value {
    let rounded = hex_string(c);
    if hex(&rounded[1..]) == Some(c) { return toml::Value::String(rounded) }
    toml::Value::Array([c.r, c.g, c.b, c.a].into_iter().map(number).collect())
}

fn color_array(values: &[toml::Value]) -> Option<Color> {
    let [r, g, b, a] = values else { return None };
    let component = |v: &toml::Value| {
        let n = v.as_float().or_else(|| v.as_integer().map(|n| n as f64))?;
        (0.0..=1.0).contains(&n).then_some(n as f32)
    };
    Some(Color::from_rgba(component(r)?, component(g)?, component(b)?, component(a)?))
}

fn subtable<'a>(table: &'a mut toml::Table, key: &str) -> &'a mut toml::Table {
    let entry = table.entry(key.to_owned()).or_insert_with(|| toml::Value::Table(toml::Table::new()));
    entry.as_table_mut().expect("theme section is a table")
}

fn export_spec(spec: &StyleSpec, inherited: Option<&StyleSpec>) -> toml::Table {
    let mut out = toml::Table::new();
    for (name, get) in FIELDS {
        let Some(value) = get(spec) else { continue };
        if inherited.and_then(get) == Some(value) { continue; }
        let value = match value {
            Value::Paint(p) => paint_value(p),
            Value::Radius(r) => toml::Value::String(r.as_str().to_owned()),
            Value::Pixels(n) | Value::Padding(n) => number(n),
        };
        if let Some((group, field)) = name.split_once('.') {
            subtable(&mut out, group).insert(field.into(), value);
        } else {
            out.insert(name.into(), value);
        }
    }
    out
}

pub fn font_name(f: &Font) -> Option<&str> {
    match &f.family {
        Family::Name(name) => Some(name),
        Family::Monospace => None,
    }
}

pub fn export_font(f: &Font) -> toml::Value {
    let family = toml::Value::String(font_name(f).unwrap_or("default").to_owned());
    if (f.weight, f.style, f.stretch) == (Weight::Normal, FontStyle::Normal, Stretch::Normal) { return family }
    let mut t = toml::Table::new();
    t.insert("family".into(), family);
    if f.weight != Weight::Normal { t.insert("weight".into(), WEIGHTS[f.weight as usize].1.into()); }
    if f.style != FontStyle::Normal { t.insert("style".into(), STYLES[f.style as usize].1.into()); }
    if f.stretch != Stretch::Normal { t.insert("stretch".into(), STRETCHES[f.stretch as usize].1.into()); }
    toml::Value::Table(t)
}

#[derive(Clone, Copy, Default)]
struct FontPatch<'a> {
    family: Option<&'a str>,
    weight: Option<Weight>,
    style: Option<FontStyle>,
    stretch: Option<Stretch>,
}

impl FontPatch<'_> {
    fn apply(&self, font: &mut Font, mono: bool) {
        if let Some(fam) = self.family {
            font.family = match fam {
                "default" if mono => Family::Monospace,
                "default" => super::DEFAULT_FONT.family,
                name => Family::Name(name.to_owned().into()),
            };
        }
        if let Some(w) = self.weight { font.weight = w; }
        if let Some(s) = self.style { font.style = s; }
        if let Some(s) = self.stretch { font.stretch = s; }
    }
}

fn font_entry<'a>(ui: &mut FontPatch<'a>, fonts: &mut [FontPatch<'a>; TextRole::COUNT], key: &str, path: &str, v: &'a toml::Value) -> Result<(), Error> {
    let bad = |why: &str| bad_value(key, why);
    let unknown = || unknown_key(key);
    let (role, field) = path.split_once('.').unwrap_or((path, "family"));
    let text = || v.as_str().ok_or_else(|| bad("expected a string"));
    let patch = if role == "ui" { ui } else { &mut fonts[TextRole::parse(role).ok_or_else(unknown)? as usize] };
    match field {
        "family" => {
            let name = text()?;
            if name.trim().is_empty() || name.len() > 256 || name.chars().any(char::is_control) {
                return Err(bad("expected a nonempty font family name of at most 256 bytes"));
            }
            patch.family = Some(name);
        }
        "weight" => patch.weight = Some(parse_weight(v)
            .ok_or_else(|| bad("expected thin, extralight, light, normal, medium, semibold, bold, extrabold, black or 100-900"))?),
        "style" => patch.style = Some(font_value(text()?, &STYLES).ok_or_else(|| bad("expected normal, italic or oblique"))?),
        "stretch" => patch.stretch = Some(font_value(text()?, &STRETCHES).ok_or_else(|| bad("expected a stretch such as condensed, normal or expanded"))?),
        _ => return Err(unknown()),
    }
    Ok(())
}

const WEIGHTS: [(Weight, &str); 9] = [
    (Weight::Thin, "thin"), (Weight::ExtraLight, "extralight"), (Weight::Light, "light"), (Weight::Normal, "normal"), (Weight::Medium, "medium"),
    (Weight::Semibold, "semibold"), (Weight::Bold, "bold"), (Weight::ExtraBold, "extrabold"), (Weight::Black, "black"),
];

const STRETCHES: [(Stretch, &str); 9] = [
    (Stretch::UltraCondensed, "ultracondensed"), (Stretch::ExtraCondensed, "extracondensed"), (Stretch::Condensed, "condensed"),
    (Stretch::SemiCondensed, "semicondensed"), (Stretch::Normal, "normal"), (Stretch::SemiExpanded, "semiexpanded"),
    (Stretch::Expanded, "expanded"), (Stretch::ExtraExpanded, "extraexpanded"), (Stretch::UltraExpanded, "ultraexpanded"),
];

pub(super) const STYLES: [(FontStyle, &str); 3] = [
    (FontStyle::Normal, "normal"), (FontStyle::Italic, "italic"), (FontStyle::Oblique, "oblique"),
];

fn font_value<T: Copy>(text: &str, choices: &[(T, &str)]) -> Option<T> {
    let text = text.trim();
    choices.iter().find(|(_, name)| text.eq_ignore_ascii_case(name)).map(|&(value, _)| value)
}

fn parse_weight(value: &toml::Value) -> Option<Weight> {
    let n = match value {
        toml::Value::Integer(n) => *n,
        toml::Value::Float(n) if n.fract() == 0.0 => *n as i64,
        toml::Value::String(s) if s.trim().eq_ignore_ascii_case("regular") => return Some(Weight::Normal),
        toml::Value::String(s) => match s.trim().parse::<i64>() {
            Ok(n) => n,
            Err(_) => return font_value(s, &WEIGHTS),
        },
        _ => return None,
    };
    if !(100..=900).contains(&n) { return None }
    Some(WEIGHTS[((n + 50) / 100 - 1) as usize].0)
}

pub(super) fn visit<'a, K: AsRef<str>>(prefix: &str, t: impl IntoIterator<Item = (K, &'a toml::Value)>, leaf: &mut impl FnMut(String, &'a toml::Value)) {
    for (k, v) in t {
        let k = k.as_ref();
        let key = if prefix.is_empty() { k.to_owned() } else { format!("{prefix}.{k}") };
        match v {
            toml::Value::Table(inner) if key != "window.glass" => visit(&key, inner, leaf),
            v => leaf(key, v),
        }
    }
}

fn bad_value(key: &str, why: &str) -> Error {
    err(Errc::InvalidArgument, format!("bad value for `{key}`: {why}"))
}

fn unknown_key(key: &str) -> Error {
    err(Errc::NotFound, format!("unknown theme key `{key}`"))
}

fn numeric(v: &toml::Value) -> Option<f32> {
    match v {
        toml::Value::Integer(i) => Some(*i as f32),
        toml::Value::Float(f) => Some(*f as f32),
        _ => None,
    }
}

impl TokenValue {
    fn finite_number(&self) -> Option<f32> {
        match self {
            Self::Number(n) if n.is_finite() => Some(*n),
            _ => None,
        }
    }

    fn from_toml(v: &toml::Value) -> Option<Self> {
        match v {
            toml::Value::String(s) => Some(Self::parse(s)),
            toml::Value::Array(channels) => color_array(channels).map(Self::Color),
            _ => numeric(v).map(Self::Number),
        }
    }

    pub fn parse(s: &str) -> Self {
        let s = s.trim();
        if let Some(c) = s.strip_prefix('#').and_then(hex) { return Self::Color(c) }
        if let Ok(n) = s.parse() { return Self::Number(n) }
        match s.split_once('@') {
            Some((base, alpha)) => Self::Alpha { base: base.trim().to_owned(), alpha: alpha.trim().to_owned() },
            None => Self::Ref(s.to_owned()),
        }
    }
}

fn hex(s: &str) -> Option<Color> {
    let v = u32::from_str_radix(s, 16).ok()?;
    let b = |shift: u32| ((v >> shift) & 0xff) as u8;
    match s.len() {
        6 => Some(Color::from_rgb8(b(16), b(8), b(0))),
        8 => Some(Color::from_rgba8(b(24), b(16), b(8), f32::from(b(0)) / 255.0)),
        _ => None,
    }
}

pub fn override_value<'a>(t: &'a toml::Table, key: &str) -> Option<&'a toml::Value> {
    if let Some(v) = t.get(key) { return Some(v) }
    key.rmatch_indices('.').find_map(|(i, _)| {
        let inner = t.get(&key[..i])?.as_table()?;
        override_value(inner, &key[i + 1..])
    })
}

pub fn set_override(t: &mut toml::Table, key: &str, value: Option<toml::Value>) {
    t.remove(key);
    for (i, _) in key.match_indices('.') {
        let head = &key[..i];
        if let Some(toml::Value::Table(inner)) = t.get_mut(head) {
            set_override(inner, &key[i + 1..], None);
            if inner.is_empty() { t.remove(head); }
        }
    }
    if let Some(v) = value { t.insert(key.to_owned(), v); }
}

pub fn hex_string(c: Color) -> String {
    let [r, g, b, a] = c.into_rgba8();
    if a == 255 {
        format!("#{r:02x}{g:02x}{b:02x}")
    } else {
        format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
    }
}
