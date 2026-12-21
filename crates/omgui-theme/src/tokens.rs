use super::{AlphaRole, ColorRole, LayoutRole, LineRole, RadiusRole, SpaceRole, StyleState, TextRole, Variant};
use super::{Corners, Interaction, Rail};
use omgui_util_api::error::{Errc, Error, err};
use crate::model::font::{Family, Stretch, Style as FontStyle, Weight};
use crate::model::{Border, Color, Font, Shadow};
use std::collections::HashMap;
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
    fn over(self, base: Self) -> Self {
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

    fn without(self, inherited: Self) -> Self {
        let mut patch = self;
        macro_rules! subtract {
            ($($part:ident $(.$corner:ident)?),+ $(,)?) => {$(
                if patch.$part$(.$corner)? == inherited.$part$(.$corner)? { patch.$part$(.$corner)? = None; }
            )+};
        }
        subtract!(bg, fg, border, border_width, radius, shadow, shadow_x, shadow_y, shadow_blur,
            padding_x, padding_y, rail_color, rail_width, rail_gap,
            cut.top_left, cut.top_right, cut.bottom_left, cut.bottom_right);
        patch
    }

    fn is_empty(&self) -> bool { *self == Self::default() }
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
        if !self.is_explicit(r) {
            if let Some(source) = r.syntax_source().filter(|source| self.is_explicit(*source)) {
                return self.colors[source as usize];
            }
            if let Some(paint) = r.fallback() {
                return self.paint(paint);
            }
        }
        self.colors[r as usize]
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

    fn state_entry(&self, key: StyleKey, state: StyleState) -> Option<StyleSpec> {
        self.styles.get(&key)?.0[state as usize]
    }

    pub(super) fn recipe_slots(&self, key: StyleKey, state: StyleState) -> impl Iterator<Item = (StyleKey, StyleState)> {
        self.interaction_slots(key, state.into())
    }

    pub(super) fn interaction_slots(&self, key: StyleKey, interaction: Interaction) -> impl Iterator<Item = (StyleKey, StyleState)> {
        use StyleState::*;
        std::iter::successors(Some((key, interaction)), |&(key, mut state)| {
            if (key.component, key.part) == ("editor", "field") && self.state_entry(key, Hover).is_none() {
                state.hovered = false;
            }
            Some((key.fallback()?, state))
        })
        .flat_map(move |(key, state)| {
            let selected = state.selected.then_some(Selected);
            let states = if state.disabled {
                [Some(Disabled), selected, None, None, None, Some(Base)]
            } else {
                let pressed = state.pressed && self.state_entry(key, Pressed).is_some();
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
            states.into_iter().flatten().map(move |s| (key, s))
        })
    }

    fn merge_slots(&self, slots: impl Iterator<Item = (StyleKey, StyleState)>) -> StyleSpec {
        slots.filter_map(|(key, state)| self.state_entry(key, state))
            .fold(StyleSpec::default(), |stronger, weaker| stronger.over(weaker))
    }

    pub fn spec_of(&self, key: StyleKey, state: StyleState) -> StyleSpec {
        self.merge_slots(self.recipe_slots(key, state))
    }

    pub fn spec_with(&self, key: StyleKey, interaction: Interaction) -> StyleSpec {
        self.merge_slots(self.interaction_slots(key, interaction))
    }

    fn look_from(&self, s: StyleSpec) -> Look {
        let radius = s.radius.map_or(0.0, |r| self.radius(r));
        let (color, width) = s.border.map_or((Color::TRANSPARENT, 0.0), |p| (self.paint(p), s.border_width.unwrap_or(1.0)));
        let shadow = Shadow {
            color: s.shadow.map_or(Color::TRANSPARENT, |p| self.paint(p)),
            x: s.shadow_x.unwrap_or(0.0),
            y: s.shadow_y.unwrap_or(0.0),
            blur_radius: s.shadow_blur.unwrap_or(0.0),
        };
        Look {
            bg: s.bg.map(|p| self.paint(p)),
            fg: s.fg.map(|p| self.paint(p)),
            border: Border { color, width, radius },
            shadow,
            padding_x: s.padding_x.map(|x| x * self.space_scale),
            padding_y: s.padding_y.map(|y| y * self.space_scale),
            cut: s.cut.map(|size| size.unwrap_or_default()),
            rail: s.rail_color.filter(|_| s.rail_width != Some(0.0)).map(|p| Rail {
                color: self.paint(p),
                width: s.rail_width.unwrap_or(1.0),
                gap: s.rail_gap.unwrap_or_default(),
            }),
        }
    }

    pub fn look(&self, key: StyleKey, state: StyleState) -> Look {
        self.look_for(key, self.spec_of(key, state))
    }

    pub fn look_with(&self, key: StyleKey, interaction: Interaction) -> Look {
        self.look_for(key, self.spec_with(key, interaction))
    }

    fn look_for(&self, key: StyleKey, mut spec: StyleSpec) -> Look {
        if self.active_ground().is_some() && key.component == "container" && key.part == "ground" && spec.bg == Some(Paint::Role(ColorRole::Ground)) {
            spec.bg = None;
        }
        self.look_from(spec)
    }

    pub fn apply(&mut self, key: &str, v: TokenValue) -> Result<(), Error> {
        let bad = |why: &str| bad_value(key, why);
        let unknown = || unknown_key(key);
        let (kind, name) = key.split_once('.').ok_or_else(unknown)?;
        let num = |v: &TokenValue| match v {
            TokenValue::Number(n) if n.is_finite() => Ok(*n),
            _ => Err(bad("expected a finite number")),
        };
        let target = match kind {
            "color" => {
                let r = ColorRole::parse(name).ok_or_else(unknown)?;
                self.colors[r as usize] = self.paint(self.to_paint(&v).ok_or_else(|| bad("expected a colour"))?);
                self.explicit_colors |= 1 << r as usize;
                return Ok(());
            }
            "line" => {
                let role = match name {
                    "height" => None,
                    _ => Some(LineRole::parse(name.strip_prefix("height.").unwrap_or(name)).ok_or_else(unknown)?),
                };
                let n = num(&v)?;
                if !LINE_RANGE.contains(&n) {
                    return Err(err(Errc::InvalidArgument, format!("`{key}` must be within [0.8, 3.0]")));
                }
                match role {
                    Some(r) => self.lines[r as usize] = n,
                    None => self.line_height = n,
                }
                return Ok(());
            }
            "text" => TextRole::parse(name).map(|r| &mut self.text[r as usize].0),
            "space" => SpaceRole::parse(name).map(|r| &mut self.space[r as usize]),
            "radius" => RadiusRole::parse(name).map(|r| &mut self.radii[r as usize]),
            "alpha" => AlphaRole::parse(name).map(|r| &mut self.alphas[r as usize]),
            "layout" => LayoutRole::parse(name).map(|r| &mut self.layout[r as usize]),
            "style" => return self.apply_style(name, &v).ok_or_else(|| bad("unknown recipe or value")),
            _ => None,
        };
        let target = target.ok_or_else(unknown)?;
        let n = num(&v)?;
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
        let number = match v { TokenValue::Number(n) if n.is_finite() => Some(*n), _ => None };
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
        self.apply_table_in(t, None)
    }

    pub fn apply_table_in(&mut self, t: &toml::Table, folder: Option<&Path>) -> Vec<Error> {
        self.apply_table_traced(t, folder, |_, _| {})
    }

    pub(super) fn apply_table_traced(
        &mut self,
        t: &toml::Table,
        folder: Option<&Path>,
        mut declared: impl FnMut(&Self, &str),
    ) -> Vec<Error> {
        let mut flat = Vec::new();
        flatten("", t, &mut flat);
        let mut errors = Vec::new();
        let mut fonts: Vec<(&str, FontPatch<'_>)> = Vec::new();
        let mut font_keys = Vec::new();
        let mut scales = Vec::new();
        let mut rest = Vec::new();
        let mut alias = Vec::new();
        let mut settings = Vec::new();
        for (k, v) in &flat {
            if let Some(path) = k.strip_prefix("font.") {
                match font_entry(&mut fonts, k, path, v) {
                    Ok(()) => font_keys.push(k),
                    Err(e) => errors.push(e),
                }
            } else if k.starts_with("scale.") {
                match numeric(v) {
                    Some(n) => scales.push((k, n)),
                    None => errors.push(err(Errc::InvalidArgument, format!("bad value for `{k}`: {v}"))),
                }
            } else {
                match k.split('.').next() {
                    Some("ground") => alias.push((format!("window.{k}"), *v)),
                    Some("window" | "icon" | "motion" | "chat") => settings.push((k.as_str(), *v)),
                    _ => rest.push((k.as_str(), *v)),
                }
            }
        }
        for (k, v) in &alias {
            if !settings.iter().any(|(name, _)| *name == k.as_str()) {
                settings.push((k, *v));
            }
        }
        for (key, value) in settings {
            match self.apply_setting(key, value, folder) {
                Ok(()) => declared(self, key),
                Err(e) => errors.push(e),
            }
        }
        for (_, patch) in fonts.iter().filter(|(r, _)| *r == "ui") {
            for (i, role) in TextRole::ALL.iter().enumerate() {
                if *role != TextRole::Mono {
                    patch.apply(&mut self.text[i].1, false);
                }
            }
        }
        for (role, patch) in fonts.iter().filter(|(r, _)| *r != "ui") {
            if let Some(r) = TextRole::parse(role) {
                patch.apply(&mut self.text[r as usize].1, r == TextRole::Mono);
            }
        }
        font_keys.sort_by_key(|key| !(key.as_str() == "font.ui" || key.starts_with("font.ui.")));
        for key in font_keys { declared(self, key); }
        for (k, value) in scales {
            if !(0.5..=3.0).contains(&value) {
                errors.push(err(Errc::InvalidArgument, format!("`{k}` must be within [0.5, 3.0]")));
                continue;
            }
            match k.as_str() {
                "scale.text" => self.text_scale = value,
                "scale.space" => self.space_scale = value,
                _ => {
                    errors.push(unknown_key(k));
                    continue;
                }
            }
            declared(self, k);
        }
        let mut values: Vec<_> = rest.into_iter().filter_map(|(k, v)| {
            let value = TokenValue::from_toml(v);
            if value.is_none() { errors.push(err(Errc::InvalidArgument, format!("bad value for `{k}`: {v}"))); }
            Some((k, value?))
        }).collect();
        values.sort_by_key(|(_, v)| matches!(v, TokenValue::Ref(_) | TokenValue::Alpha { .. }));
        for (key, value) in values {
            match self.apply(key, value) {
                Ok(()) => declared(self, key),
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
        // Assignment evaluates the fallible value before inserting any ground defaults.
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
        fn section<R: Copy>(all: &[R], name: impl Fn(R) -> &'static str, value: impl Fn(R) -> toml::Value) -> toml::Value {
            toml::Value::Table(all.iter().map(|r| (name(*r).to_owned(), value(*r))).collect())
        }
        let mut out = toml::Table::new();
        out.insert("color".into(), section(ColorRole::ALL, ColorRole::as_str, |r| color_value(self.color(r))));
        out.insert("text".into(), section(TextRole::ALL, TextRole::as_str, |r| number(self.text_base(r))));
        out.insert("space".into(), section(SpaceRole::ALL, SpaceRole::as_str, |r| number(self.space_base(r))));
        out.insert("radius".into(), section(RadiusRole::ALL, RadiusRole::as_str, |r| number(self.radius(r))));
        out.insert("alpha".into(), section(AlphaRole::ALL, AlphaRole::as_str, |r| number(self.alpha(r))));
        out.insert("layout".into(), section(LayoutRole::ALL, LayoutRole::as_str, |r| number(self.layout(r))));
        let toml::Value::Table(mut line) = section(LineRole::ALL, LineRole::as_str, |r| number(self.line(r))) else { unreachable!() };
        line.insert("height".into(), number(self.line_height));
        out.insert("line".into(), toml::Value::Table(line));
        out.insert("scale".into(), toml::Value::Table([("text".to_owned(), number(self.text_scale)), ("space".to_owned(), number(self.space_scale))].into_iter().collect()));
        out.insert("font".into(), section(TextRole::ALL, TextRole::as_str, |r| export_font(self.font(r))));
        let window = {
            let mut window = toml::Table::new();
            window.insert("opacity".into(), number(self.window.opacity));
            window.insert("backdrop".into(), toml::Value::String(self.window.backdrop.as_str().into()));
            let chrome = |p: ChromePaint| match p {
                ChromePaint::System => toml::Value::String("system".into()),
                ChromePaint::Paint(p) => paint_value(p),
            };
            let mut caption = toml::Table::new();
            caption.insert("bg".into(), chrome(self.window.caption_bg));
            caption.insert("fg".into(), chrome(self.window.caption_fg));
            window.insert("caption".into(), toml::Value::Table(caption));
            window.insert("border".into(), chrome(self.window.border));
            window.insert("plain".into(), toml::Value::Boolean(self.window.plain));
            window.insert("glass".into(), toml::Value::Boolean(self.window.glass));
            if let Some(g) = &self.ground {
                let mut gt = toml::Table::new();
                if let Some(file) = g.image.as_ref().and_then(|image| image.file_name()) {
                    gt.insert("image".into(), toml::Value::String(format!("images/{}", file.to_string_lossy())));
                }
                gt.insert("fit".into(), toml::Value::String(g.fit.as_str().into()));
                gt.insert("align".into(), toml::Value::String(g.align.as_str().into()));
                gt.insert("opacity".into(), number(g.opacity));
                if let Some(tint) = &g.tint { gt.insert("tint".into(), paint_value(*tint)); }
                gt.insert("attach".into(), toml::Value::String(g.attach.as_str().into()));
                if let Some(grad) = &g.gradient {
                    let mut gg = toml::Table::new();
                    gg.insert("angle".into(), number(grad.angle));
                    let stops: Vec<toml::Value> = grad.stops.iter().map(|(p, o)| toml::Value::Array(vec![paint_value(*p), number(*o)])).collect();
                    gg.insert("stops".into(), toml::Value::Array(stops));
                    gt.insert("gradient".into(), toml::Value::Table(gg));
                }
                if let Some(pat) = &g.pattern {
                    let mut gp = toml::Table::new();
                    gp.insert("kind".into(), toml::Value::String(pat.kind.as_str().into()));
                    gp.insert("color".into(), paint_value(pat.color));
                    gp.insert("spacing".into(), number(pat.spacing));
                    gp.insert("size".into(), number(pat.size));
                    gp.insert("seed".into(), toml::Value::Integer(pat.seed as i64));
                    gt.insert("pattern".into(), toml::Value::Table(gp));
                }
                gt.insert("min_contrast".into(), number(g.min_contrast));
                window.insert("ground".into(), toml::Value::Table(gt));
            }
            toml::Value::Table(window)
        };
        out.insert("window".into(), window);
        let mut icon = toml::Table::new();
        if let Some(stroke) = self.icon.stroke { icon.insert("stroke".into(), number(stroke)); }
        icon.insert("scale".into(), number(self.icon.scale));
        if self.icon.dir.is_some() { icon.insert("set".into(), toml::Value::String("custom".into())); }
        out.insert("icon".into(), toml::Value::Table(icon));
        let mut motion = toml::Table::new();
        motion.insert("shimmer.cycle".into(), toml::Value::Integer(self.motion.shimmer_cycle_ms as i64));
        motion.insert("shimmer.band".into(), number(self.motion.shimmer_band));
        motion.insert("spinner.turns".into(), number(self.motion.spinner_turns));
        motion.insert("frame".into(), toml::Value::Integer(self.motion.frame_ms as i64));
        out.insert("motion".into(), toml::Value::Table(motion));
        let mut chat = toml::Table::new();
        chat.insert("thought_stream".into(), toml::Value::String(self.chat.thought_stream.as_str().into()));
        out.insert("chat".into(), toml::Value::Table(chat));
        out.insert("style".into(), toml::Value::Table(self.export_styles(None)));
        out
    }

    pub(super) fn export_styles(&self, baseline: Option<&Self>) -> toml::Table {
        let mut style = toml::Table::new();
        for (key, states) in &self.styles {
            for (i, spec) in states.0.iter().enumerate() {
                let Some(spec) = spec else { continue };
                let spec = baseline.and_then(|t| t.styles.get(key)).and_then(|s| s.0[i]).map_or(*spec, |base| spec.without(base));
                if spec.is_empty() { continue; }
                let path = [key.component, key.part, StyleState::ALL[i].as_str()];
                let mut table = &mut style;
                for segment in path {
                    let entry = table.entry(segment.to_owned()).or_insert_with(|| toml::Value::Table(toml::Table::new()));
                    let toml::Value::Table(inner) = entry else { unreachable!() };
                    table = inner;
                }
                export_spec(&spec, table);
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

fn export_spec(s: &StyleSpec, out: &mut toml::Table) {
    let paints = [("bg", s.bg), ("fg", s.fg), ("border", s.border), ("shadow", s.shadow)];
    for (field, p) in paints {
        if let Some(p) = p { out.insert(field.into(), paint_value(p)); }
    }
    if let Some(r) = s.radius { out.insert("radius".into(), toml::Value::String(r.as_str().to_owned())); }
    let numbers = [("border_width", s.border_width), ("shadow_x", s.shadow_x), ("shadow_y", s.shadow_y), ("shadow_blur", s.shadow_blur), ("padding_x", s.padding_x), ("padding_y", s.padding_y)];
    for (field, n) in numbers {
        if let Some(n) = n { out.insert(field.into(), number(n)); }
    }
    let cut = [
        ("top_left", s.cut.top_left), ("top_right", s.cut.top_right),
        ("bottom_left", s.cut.bottom_left), ("bottom_right", s.cut.bottom_right),
    ].into_iter().filter_map(|(k, v)| Some((k.to_owned(), number(v?)))).collect::<toml::Table>();
    if !cut.is_empty() { out.insert("cut".into(), toml::Value::Table(cut)); }
    let mut rail = toml::Table::new();
    if let Some(color) = s.rail_color { rail.insert("color".into(), paint_value(color)); }
    if let Some(width) = s.rail_width { rail.insert("width".into(), number(width)); }
    if let Some(gap) = s.rail_gap { rail.insert("gap".into(), number(gap)); }
    if !rail.is_empty() { out.insert("rail".into(), toml::Value::Table(rail)); }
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
    if f.weight != Weight::Normal { t.insert("weight".into(), toml::Value::String(weight_name(f.weight).into())); }
    if f.style != FontStyle::Normal { t.insert("style".into(), toml::Value::String(style_name(f.style).into())); }
    if f.stretch != Stretch::Normal { t.insert("stretch".into(), toml::Value::String(stretch_name(f.stretch).into())); }
    toml::Value::Table(t)
}

#[derive(Default)]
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

fn font_entry<'a>(fonts: &mut Vec<(&'a str, FontPatch<'a>)>, key: &str, path: &'a str, v: &'a toml::Value) -> Result<(), Error> {
    let bad = |why: &str| bad_value(key, why);
    let unknown = || unknown_key(key);
    let (role, field) = path.split_once('.').map_or((path, None), |(r, f)| (r, Some(f)));
    if role != "ui" && TextRole::parse(role).is_none() { return Err(unknown()) }
    let text = || v.as_str().ok_or_else(|| bad("expected a string"));
    let i = match fonts.iter().position(|(r, _)| *r == role) {
        Some(i) => i,
        None => {
            fonts.push((role, FontPatch::default()));
            fonts.len() - 1
        }
    };
    let patch = &mut fonts[i].1;
    match field {
        None | Some("family") => {
            let name = text()?;
            if name.trim().is_empty() || name.len() > 256 || name.chars().any(char::is_control) {
                return Err(bad("expected a nonempty font family name of at most 256 bytes"));
            }
            patch.family = Some(name);
        }
        Some("weight") => {
            patch.weight = Some(match v {
                toml::Value::Integer(n) => weight_number(*n),
                toml::Value::Float(n) if n.fract() == 0.0 => weight_number(*n as i64),
                toml::Value::String(s) => parse_weight(s),
                _ => None,
            }
            .ok_or_else(|| bad("expected thin, extralight, light, normal, medium, semibold, bold, extrabold, black or 100-900"))?)
        }
        Some("style") => patch.style = Some(parse_style(text()?).ok_or_else(|| bad("expected normal, italic or oblique"))?),
        Some("stretch") => patch.stretch = Some(parse_stretch(text()?).ok_or_else(|| bad("expected a stretch such as condensed, normal or expanded"))?),
        Some(_) => return Err(unknown()),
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

fn weight_number(n: i64) -> Option<Weight> {
    if !(100..=900).contains(&n) { return None }
    Some(WEIGHTS[((n + 50) / 100 - 1).clamp(0, 8) as usize].0)
}

fn parse_weight(s: &str) -> Option<Weight> {
    let s = s.trim().to_ascii_lowercase();
    if s == "regular" { return Some(Weight::Normal) }
    if let Ok(n) = s.parse::<i64>() { return weight_number(n) }
    WEIGHTS.iter().find(|(_, name)| *name == s).map(|(w, _)| *w)
}

fn weight_name(w: Weight) -> &'static str { WEIGHTS.iter().find(|(v, _)| *v == w).map_or("normal", |(_, n)| n) }

fn parse_style(s: &str) -> Option<FontStyle> {
    match s.trim().to_ascii_lowercase().as_str() {
        "normal" => Some(FontStyle::Normal),
        "italic" => Some(FontStyle::Italic),
        "oblique" => Some(FontStyle::Oblique),
        _ => None,
    }
}

fn style_name(s: FontStyle) -> &'static str {
    match s {
        FontStyle::Normal => "normal",
        FontStyle::Italic => "italic",
        FontStyle::Oblique => "oblique",
    }
}

fn parse_stretch(s: &str) -> Option<Stretch> {
    let s = s.trim().to_ascii_lowercase();
    STRETCHES.iter().find(|(_, name)| *name == s).map(|(v, _)| *v)
}

fn stretch_name(s: Stretch) -> &'static str { STRETCHES.iter().find(|(v, _)| *v == s).map_or("normal", |(_, n)| n) }

pub(super) fn flatten<'a>(prefix: &str, t: &'a toml::Table, out: &mut Vec<(String, &'a toml::Value)>) {
    for (k, v) in t {
        let key = if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") };
        match v {
            toml::Value::Table(inner) if key != "window.glass" => flatten(&key, inner, out),
            v => out.push((key, v)),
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
