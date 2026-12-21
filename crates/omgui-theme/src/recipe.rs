use super::{Paint, RadiusRole, StyleSpec, StyleState, TokenSet, hex_string};
use crate::model::Color;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Interaction {
    pub selected: bool,
    pub hovered: bool,
    pub pressed: bool,
    pub focused: bool,
    pub disabled: bool,
}

impl From<StyleState> for Interaction {
    fn from(state: StyleState) -> Self {
        Self {
            selected: matches!(state, StyleState::Selected | StyleState::SelectedHover),
            hovered: matches!(state, StyleState::Hover | StyleState::SelectedHover),
            pressed: state == StyleState::Pressed,
            focused: state == StyleState::Focused,
            disabled: state == StyleState::Disabled,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Corners<T> {
    pub top_left: T,
    pub top_right: T,
    pub bottom_left: T,
    pub bottom_right: T,
}

impl<T> Corners<T> {
    pub(super) fn zip<U, V>(self, other: Corners<U>, f: impl Fn(T, U) -> V) -> Corners<V> {
        Corners {
            top_left: f(self.top_left, other.top_left),
            top_right: f(self.top_right, other.top_right),
            bottom_left: f(self.bottom_left, other.bottom_left),
            bottom_right: f(self.bottom_right, other.bottom_right),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rail {
    pub color: Color,
    pub width: f32,
    pub gap: f32,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Value {
    Paint(Paint),
    Radius(RadiusRole),
    Pixels(f32),
    Padding(f32),
}

impl Value {
    pub(super) fn display(self, set: &TokenSet, number: impl FnOnce(f32) -> String) -> String {
        number(match self {
            Self::Paint(p) => return hex_string(set.paint(p)),
            Self::Radius(r) => set.radius(r),
            Self::Padding(n) => n * set.space_scale,
            Self::Pixels(n) => n,
        })
    }
}

use Value::{Padding, Pixels};
pub(super) type RecipeField = (&'static str, fn(&StyleSpec) -> Option<Value>);
pub(super) const BG: RecipeField = ("bg", |s| s.bg.map(Value::Paint));
pub(super) const BORDER: RecipeField = ("border", |s| s.border.map(Value::Paint));
pub(super) const BORDER_WIDTH: RecipeField = ("border_width", |s| s.border_width.map(Pixels));
pub(super) const FIELDS: [RecipeField; 18] = [
    BG,
    ("fg", |s| s.fg.map(Value::Paint)),
    BORDER,
    BORDER_WIDTH,
    ("radius", |s| s.radius.map(Value::Radius)),
    ("shadow", |s| s.shadow.map(Value::Paint)),
    ("shadow_x", |s| s.shadow_x.map(Pixels)),
    ("shadow_y", |s| s.shadow_y.map(Pixels)),
    ("shadow_blur", |s| s.shadow_blur.map(Pixels)),
    ("padding_x", |s| s.padding_x.map(Padding)),
    ("padding_y", |s| s.padding_y.map(Padding)),
    ("cut.top_left", |s| s.cut.top_left.map(Pixels)),
    ("cut.top_right", |s| s.cut.top_right.map(Pixels)),
    ("cut.bottom_left", |s| s.cut.bottom_left.map(Pixels)),
    ("cut.bottom_right", |s| s.cut.bottom_right.map(Pixels)),
    ("rail.color", |s| s.rail_color.map(Value::Paint)),
    ("rail.width", |s| s.rail_width.map(Pixels)),
    ("rail.gap", |s| s.rail_gap.map(Pixels)),
];
