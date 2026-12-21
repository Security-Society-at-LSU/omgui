use super::model::*;
use crate::docs::{AnimationStep, Transition, TransitionKind};
use std::collections::{HashMap, HashSet};

type Key = (u32, Option<usize>);

struct Item<'a> {
    begin: f32,
    dur: f32,
    repeat: f32,
    reverse: bool,
    bhv: &'a Behavior,
}

impl Item<'_> {
    fn total(&self) -> f32 {
        let cycles = if self.repeat.is_finite() { self.repeat.max(0.0) } else { 1.0 };
        self.dur * cycles * if self.reverse { 2.0 } else { 1.0 }
    }

    fn progress(&self, t: f32) -> f32 {
        let local = t - self.begin;
        if self.dur <= 0.0 {
            return 1.0;
        }
        if self.repeat.is_finite() && local >= self.total() {
            return if self.reverse { 0.0 } else { 1.0 };
        }
        if !self.repeat.is_finite() && t == f32::INFINITY {
            return if self.reverse { 0.0 } else { 1.0 };
        }
        let span = self.dur * if self.reverse { 2.0 } else { 1.0 };
        let phase = (local % span) / self.dur;
        if phase > 1.0 { 2.0 - phase } else { phase }
    }

    fn ended(&self, t: f32) -> bool {
        t == f32::INFINITY || self.repeat.is_finite() && t - self.begin >= self.total()
    }
}

struct Effect<'a> {
    step: usize,
    class: Option<PresetClass>,
    preset_id: Option<u32>,
    begin: f32,
    end: f32,
    remove: bool,
    supported: bool,
    media: bool,
    items: Vec<Item<'a>>,
}

type ParagraphCounts = HashMap<u32, usize>;

impl Effect<'_> {
    fn keys(&self, counts: &ParagraphCounts) -> impl Iterator<Item = Key> {
        self.items.iter().filter_map(|item| item.bhv.target.as_ref()).flat_map(move |target| target_keys(target, counts))
    }
}

fn target_keys(target: &Target, counts: &ParagraphCounts) -> impl Iterator<Item = Key> {
    let id = target.shape;
    let range = if let TargetSub::Paragraphs(start, end) = target.sub {
        let count = counts.get(&id).copied().unwrap_or(0);
        let last = (end as usize).min(count.saturating_sub(1).max(start as usize));
        Some(start as usize..=last)
    } else {
        None
    };
    let whole = range.is_none().then_some((id, None));
    whole.into_iter().chain(range.into_iter().flatten().map(move |i| (id, Some(i))))
}

struct Plan {
    auto: bool,
    duration: f32,
}

#[derive(Default)]
pub(crate) struct SlideAnimation<'a> {
    effects: Vec<Effect<'a>>,
    plans: Vec<Plan>,
    hidden: HashSet<Key>,
    interactive: Vec<String>,
    elements: HashMap<u32, &'a Element>,
    paragraphs: ParagraphCounts,
    size: (f32, f32),
}

pub(crate) struct Frame(HashMap<Key, Acc>);

impl Frame {
    pub fn shape(&self, id: u32) -> ShapeState {
        self.0.get(&(id, None)).map(Acc::state).unwrap_or_default()
    }

    pub fn paragraph(&self, id: u32, index: usize) -> Option<ShapeState> {
        let paragraph = self.0.get(&(id, Some(index)))?;
        Some(self.shape(id).combine(paragraph.state()))
    }
}

impl ShapeState {
    fn combine(self, other: Self) -> Self {
        Self {
            visible: self.visible && other.visible,
            opacity: self.opacity * other.opacity,
            offset: (self.offset.0 + other.offset.0, self.offset.1 + other.offset.1),
            scale: (self.scale.0 * other.scale.0, self.scale.1 * other.scale.1),
            rotation: self.rotation + other.rotation,
            reveal: other.reveal.or(self.reveal),
        }
    }
}

fn index_elements<'a>(elements: &'a [Element], anim: &mut SlideAnimation<'a>) {
    for e in elements {
        anim.elements.entry(e.id).or_insert(e);
        match &e.kind {
            ElementKind::Shape(s) => {
                anim.paragraphs.entry(e.id).or_insert(s.text.as_ref().map_or(0, |t| t.paragraphs.len()));
            }
            ElementKind::Group(children) => index_elements(children, anim),
            _ => {}
        }
    }
}

fn delay(c: &CommonTime) -> Option<f32> {
    if c.start.is_empty() {
        return Some(0.0);
    }
    c.start.iter().find_map(|c| match c.delay {
        Time::Ms(d) => Some(d as f32),
        Time::Indefinite => None,
    })
}

fn find_interactive<'a>(node: &'a TimeNode, out: &mut Vec<&'a Sequence>) {
    match node {
        TimeNode::Seq(s) if s.common.node_type == Some(NodeType::InteractiveSequence) => out.push(s),
        TimeNode::Seq(Sequence { children, .. }) | TimeNode::Par(Container { children, .. }) | TimeNode::Excl(Container { children, .. }) => {
            children.iter().for_each(|c| find_interactive(c, out));
        }
        _ => {}
    }
}

fn find_main(node: &TimeNode) -> Option<&Sequence> {
    match node {
        TimeNode::Seq(s) if s.common.node_type == Some(NodeType::MainSequence) => Some(s),
        TimeNode::Seq(Sequence { children, .. }) | TimeNode::Par(Container { children, .. }) | TimeNode::Excl(Container { children, .. }) => {
            children.iter().find_map(find_main)
        }
        _ => None,
    }
}

const SUPPORTED_ATTRS: &[&str] = &["style.visibility", "style.opacity", "ppt_x", "ppt_y", "ppt_w", "ppt_h", "r", "style.rotation"];

fn supported(b: &Behavior) -> bool {
    match &b.kind {
        BehaviorKind::Set(_) | BehaviorKind::Anim { .. } => b.attributes.iter().all(|a| SUPPORTED_ATTRS.contains(&a.as_str())),
        BehaviorKind::Effect { filter, .. } => filter.as_deref().is_none_or(|f| f == "fade" || f.starts_with("wipe") || f.starts_with("barn")),
        BehaviorKind::Scale { .. } | BehaviorKind::Rotate { .. } | BehaviorKind::Motion { .. } => true,
        BehaviorKind::Color { .. } => false,
    }
}

struct Builder<'a> {
    effects: Vec<Effect<'a>>,
    step: usize,
}

impl<'a> Builder<'a> {
    fn new_effect(&mut self, c: &CommonTime, begin: f32) -> usize {
        self.effects.push(Effect {
            step: self.step,
            class: c.preset_class,
            preset_id: c.preset_id,
            begin,
            end: begin,
            remove: c.fill.as_deref() == Some("remove"),
            supported: !matches!(c.preset_class, Some(PresetClass::Verb | PresetClass::MediaCall)),
            media: false,
            items: Vec::new(),
        });
        self.effects.len() - 1
    }

    fn walk(&mut self, node: &'a TimeNode, begin: f32, inherited: Option<f32>, effect: Option<usize>) -> f32 {
        match node {
            TimeNode::Par(Container { common, children }) | TimeNode::Excl(Container { common, children }) => {
                let b = begin + delay(common).unwrap_or(0.0);
                let effect = match effect {
                    None if common.preset_class.is_some() => Some(self.new_effect(common, b)),
                    e => e,
                };
                let own = match common.duration {
                    Some(Time::Ms(d)) => Some(d as f32),
                    _ => None,
                };
                let mut end = b;
                for child in children {
                    end = end.max(self.walk(child, b, own.or(inherited), effect));
                }
                let end = own.map_or(end, |d| b + d);
                if let Some(e) = effect.filter(|&e| self.effects[e].begin == b && common.preset_class.is_some()) {
                    self.effects[e].end = self.effects[e].end.max(end);
                }
                end
            }
            TimeNode::Seq(s) => {
                let mut t = begin + delay(&s.common).unwrap_or(0.0);
                for child in &s.children {
                    t = self.walk(child, t, inherited, effect);
                }
                t
            }
            TimeNode::Behavior(bhv) => {
                let c = &bhv.common;
                let b = begin + delay(c).unwrap_or(0.0);
                let effect = effect.unwrap_or_else(|| self.new_effect(c, b));
                let dur = match c.duration {
                    Some(Time::Ms(d)) => d as f32,
                    Some(Time::Indefinite) => 0.0,
                    None => inherited.unwrap_or(0.0),
                };
                let item = Item { begin: b, dur, repeat: c.repeat_count.unwrap_or(1.0), reverse: c.auto_reverse, bhv };
                let end = b + item.total();
                let e = &mut self.effects[effect];
                e.supported &= supported(bhv);
                e.end = e.end.max(end);
                e.items.push(item);
                end
            }
            TimeNode::Media { common, .. } => {
                let b = begin + delay(common).unwrap_or(0.0);
                let e = match effect {
                    Some(e) => e,
                    None => self.new_effect(common, b),
                };
                self.effects[e].supported = false;
                self.effects[e].media = true;
                b
            }
        }
    }
}

impl<'a> SlideAnimation<'a> {
    pub fn new(pres: &Presentation, slide: &'a SlideModel) -> Self {
        let mut anim = Self { size: (pres.size.width, pres.size.height), ..Self::default() };
        let Some(root) = slide.timing.as_ref().and_then(|t| t.root.as_ref()) else { return anim };
        index_elements(&slide.elements, &mut anim);
        let mut seqs = Vec::new();
        find_interactive(root, &mut seqs);
        for seq in seqs {
            let trigger = seq.common.start.iter().find_map(|c| c.target.as_ref()).map_or_else(|| "a shape".to_owned(), |t| anim.name(t.shape));
            let mut builder = Builder { effects: Vec::new(), step: 0 };
            for child in &seq.children {
                builder.walk(child, 0.0, None, None);
            }
            for e in builder.effects.iter().filter(|e| e.class.is_some() || e.media) {
                anim.interactive.push(format!("{} on click of {trigger} (not animated)", anim.describe(e)));
            }
        }
        let Some(main) = find_main(root) else { return anim };
        let mut builder = Builder { effects: Vec::new(), step: 0 };
        for (step, click) in main.children.iter().enumerate() {
            builder.step = step;
            let (auto, end) = match click {
                TimeNode::Par(c) | TimeNode::Excl(c) => {
                    let delay = delay(&c.common);
                    let start = delay.unwrap_or(0.0);
                    let end = c.children.iter().fold(start, |end, child| end.max(builder.walk(child, start, None, None)));
                    (delay.is_some(), end)
                }
                node => (false, builder.walk(node, 0.0, None, None)),
            };
            anim.plans.push(Plan { auto, duration: end });
        }
        anim.effects = builder.effects;
        anim.effects.sort_by(|a, b| (a.step, a.begin).partial_cmp(&(b.step, b.begin)).unwrap_or(std::cmp::Ordering::Equal));
        let mut seen = HashSet::new();
        for e in &anim.effects {
            for key in e.keys(&anim.paragraphs) {
                if seen.insert(key) && e.class == Some(PresetClass::Entrance) {
                    anim.hidden.insert(key);
                }
            }
        }
        anim
    }

    pub fn steps(&self) -> Vec<AnimationStep> {
        let mut steps: Vec<_> = self.plans.iter().map(|plan| AnimationStep {
            duration_ms: plan.duration.max(0.0).round() as u32,
            auto: plan.auto,
            summary: Vec::new(),
        }).collect();
        for effect in self.effects.iter().filter(|e| e.class.is_some() || e.media) {
            steps[effect.step].summary.push(self.summary(effect));
        }
        if let Some(first) = steps.first_mut() {
            first.summary.extend(self.interactive.iter().cloned());
        }
        steps
    }

    pub fn notices(&self) -> Vec<String> {
        if self.plans.is_empty() { self.interactive.clone() } else { Vec::new() }
    }

    fn name(&self, id: u32) -> String {
        self.elements.get(&id).filter(|e| !e.name.is_empty()).map_or_else(|| format!("shape {id}"), |e| e.name.clone())
    }

    fn summary(&self, e: &Effect<'_>) -> String {
        let text = self.describe(e);
        if e.supported { text } else { format!("{text} (not animated)") }
    }

    fn describe(&self, e: &Effect<'_>) -> String {
        let mut keys = e.keys(&self.paragraphs).peekable();
        let name = keys.peek().map(|(id, _)| self.name(*id)).unwrap_or_else(|| "slide".to_owned());
        let mut seen = HashSet::new();
        let mut paragraphs = keys.filter(|k| k.1.is_some() && seen.insert(*k)).filter_map(|k| k.1);
        let target = match (paragraphs.next(), paragraphs.last()) {
            (None, _) => name,
            (Some(p), None) => format!("{name} (paragraph {})", p + 1),
            (Some(first), Some(last)) => format!("{name} (paragraphs {}–{})", first + 1, last + 1),
        };
        match e.class {
            Some(PresetClass::Entrance) => format!("{} in {target}", preset_name(PresetClass::Entrance, e.preset_id)),
            Some(PresetClass::Exit) => format!("{} out {target}", preset_name(PresetClass::Exit, e.preset_id)),
            Some(PresetClass::Emphasis) => format!("{} {target}", preset_name(PresetClass::Emphasis, e.preset_id)),
            Some(PresetClass::Path) => format!("Motion path {target}"),
            Some(PresetClass::Verb) => format!("Verb {target}"),
            Some(PresetClass::MediaCall) | None => format!("Play media {target}"),
        }
    }

    pub fn frame(&self, step: usize, elapsed_ms: u32) -> Frame {
        let mut acc = HashMap::<Key, Acc>::with_capacity(self.hidden.len());
        for &key in &self.hidden {
            acc.entry(key).or_default().base.visible = false;
        }
        for e in self.effects.iter().filter(|e| e.step <= step) {
            let t = if e.step < step { f32::INFINITY } else { elapsed_ms as f32 };
            if t <= e.begin {
                continue;
            }
            if e.class == Some(PresetClass::Entrance) {
                for key in e.keys(&self.paragraphs) {
                    acc.entry(key).or_default().base.visible = true;
                }
            }
            for item in &e.items {
                if t <= item.begin || item.ended(t) && (e.remove || item.bhv.common.fill.as_deref() == Some("remove")) {
                    continue;
                }
                let p = item.progress(t);
                let Some(target) = item.bhv.target.as_ref() else { continue };
                let xf = self.elements.get(&target.shape).map(|e| e.xfrm).unwrap_or_default();
                let (sw, sh) = self.size;
                let vars = Vars { x: (xf.x + xf.width / 2.0) / sw, y: (xf.y + xf.height / 2.0) / sh, w: xf.width / sw, h: xf.height / sh };
                for key in target_keys(target, &self.paragraphs) {
                    self.apply(acc.entry(key).or_default(), item.bhv, p, &vars);
                }
            }
            if e.class == Some(PresetClass::Exit) && t >= e.end && !e.remove {
                for key in e.keys(&self.paragraphs) {
                    acc.entry(key).or_default().base.visible = false;
                }
            }
        }
        Frame(acc)
    }

    fn apply(&self, acc: &mut Acc, bhv: &Behavior, p: f32, vars: &Vars) {
        let (sw, sh) = self.size;
        match &bhv.kind {
            BehaviorKind::Set(value) => {
                for attr in &bhv.attributes {
                    acc.set(attr, value_of(value, vars, None), str_of(value), vars, (sw, sh));
                }
            }
            BehaviorKind::Anim { calc_mode, from, to, by, keyframes, .. } => {
                let discrete = calc_mode.as_deref() == Some("discrete");
                for attr in &bhv.attributes {
                    let base = vars.base(attr);
                    let (num, text) = if keyframes.is_empty() {
                        let from = from.as_deref().and_then(|f| eval(f, vars, None)).unwrap_or(base);
                        let to = to.as_deref().and_then(|f| eval(f, vars, None)).or_else(|| by.as_deref().and_then(|b| eval(b, vars, None)).map(|b| from + b));
                        (to.map(|to| if discrete { if p >= 1.0 { to } else { from } } else { from + (to - from) * p }), None)
                    } else {
                        keyframe_value(keyframes, p, discrete, vars)
                    };
                    acc.set(attr, num, text, vars, (sw, sh));
                }
            }
            BehaviorKind::Effect { transition, filter, .. } => {
                let out = transition.as_deref() == Some("out");
                let shown = if out { 1.0 - p } else { p };
                match filter.as_deref() {
                    Some("fade") => acc.effects.opacity = shown,
                    Some(f) if f.starts_with("wipe") => {
                        let from = match f {
                            "wipe(up)" => (0.0, 1.0),
                            "wipe(left)" => (1.0, 0.0),
                            "wipe(right)" => (-1.0, 0.0),
                            _ => (0.0, -1.0),
                        };
                        acc.effects.reveal = (shown < 1.0).then_some(Reveal { progress: shown, from });
                    }
                    Some(f) if f.starts_with("barn") => {
                        acc.split = if f.contains("Horizontal") { (1.0, shown) } else { (shown, 1.0) };
                    }
                    _ => {}
                }
            }
            BehaviorKind::Scale { from, to, by, .. } => {
                let from = from.unwrap_or((1.0, 1.0));
                let to = to.or_else(|| by.map(|b| (from.0 * b.0, from.1 * b.1))).unwrap_or(from);
                acc.effects.scale.0 *= from.0 + (to.0 - from.0) * p;
                acc.effects.scale.1 *= from.1 + (to.1 - from.1) * p;
            }
            BehaviorKind::Rotate { from, to, by } => {
                let from = from.unwrap_or(0.0);
                let to = to.or(by.map(|b| from + b)).unwrap_or(from);
                acc.effects.rotation += from + (to - from) * p;
            }
            BehaviorKind::Motion { path, .. } => {
                let (x, y) = path_point(path, p);
                acc.effects.offset.0 += x * sw;
                acc.effects.offset.1 += y * sh;
            }
            BehaviorKind::Color { .. } => {}
        }
    }
}

// Attribute setters replace base values while effects accumulate independently.
struct Acc {
    base: ShapeState,
    effects: ShapeState,
    split: (f32, f32),
}

impl Default for Acc {
    fn default() -> Self {
        Self { base: ShapeState::default(), effects: ShapeState::default(), split: (1.0, 1.0) }
    }
}

impl Acc {
    fn set(&mut self, attr: &str, num: Option<f32>, text: Option<&str>, vars: &Vars, (sw, sh): (f32, f32)) {
        match attr {
            "style.visibility" => {
                if let Some(t) = text {
                    self.base.visible = t == "visible";
                }
            }
            "style.opacity" => self.base.opacity = num.unwrap_or(self.base.opacity).clamp(0.0, 1.0),
            "ppt_x" => self.base.offset.0 = num.map_or(self.base.offset.0, |v| (v - vars.x) * sw),
            "ppt_y" => self.base.offset.1 = num.map_or(self.base.offset.1, |v| (v - vars.y) * sh),
            "ppt_w" if vars.w > 0.0 => self.base.scale.0 = num.map_or(self.base.scale.0, |v| v / vars.w),
            "ppt_h" if vars.h > 0.0 => self.base.scale.1 = num.map_or(self.base.scale.1, |v| v / vars.h),
            "r" | "style.rotation" => self.base.rotation = num.unwrap_or(self.base.rotation),
            _ => {}
        }
    }

    fn state(&self) -> ShapeState {
        let mut state = self.base.combine(self.effects);
        state.opacity = state.opacity.clamp(0.0, 1.0);
        state.scale.0 *= self.split.0;
        state.scale.1 *= self.split.1;
        state
    }
}

struct Vars {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Vars {
    fn base(&self, attr: &str) -> f32 {
        match attr {
            "ppt_x" => self.x,
            "ppt_y" => self.y,
            "ppt_w" => self.w,
            "ppt_h" => self.h,
            "style.opacity" => 1.0,
            _ => 0.0,
        }
    }
}

fn str_of(v: &AnimValue) -> Option<&str> {
    match v {
        AnimValue::Str(s) => Some(s),
        _ => None,
    }
}

fn value_of(v: &AnimValue, vars: &Vars, dollar: Option<f32>) -> Option<f32> {
    match v {
        AnimValue::Str(s) => eval(s, vars, dollar),
        AnimValue::Float(f) => Some(*f as f32),
        AnimValue::Int(i) => Some(*i as f32),
        AnimValue::Bool(b) => Some(f32::from(u8::from(*b))),
        AnimValue::Color(_) | AnimValue::None => None,
    }
}

fn keyframe_value<'v>(keys: &'v [Keyframe], p: f32, discrete: bool, vars: &Vars) -> (Option<f32>, Option<&'v str>) {
    let n = keys.len();
    let time = |i: usize| keys[i].time.unwrap_or(if n > 1 { i as f32 / (n - 1) as f32 } else { 0.0 });
    let mut i = 0;
    while i + 1 < n && time(i + 1) <= p {
        i += 1;
    }
    let text = str_of(&keys[i].value).filter(|s| eval(s, vars, None).is_none());
    let a = value_of(&keys[i].value, vars, None);
    let value = if discrete || i + 1 >= n {
        a
    } else {
        let b = value_of(&keys[i + 1].value, vars, None);
        let span = time(i + 1) - time(i);
        let f = if span > 0.0 { ((p - time(i)) / span).clamp(0.0, 1.0) } else { 1.0 };
        match (a, b) {
            (Some(a), Some(b)) => Some(a + (b - a) * f),
            (a, _) => a,
        }
    };
    let value = match (&keys[i].formula, value) {
        (Some(fmla), Some(v)) => eval(fmla, vars, Some(v)),
        _ => value,
    };
    (value, text)
}

fn path_point(path: &[MotionSegment], p: f32) -> (f32, f32) {
    let mut points: Vec<((f32, f32), bool)> = Vec::new();
    let mut cur = (0.0, 0.0);
    let mut start = cur;
    for seg in path {
        match *seg {
            MotionSegment::Move(x, y) => {
                cur = (x, y);
                start = cur;
                points.push((cur, false));
            }
            MotionSegment::Line(x, y) => {
                cur = (x, y);
                points.push((cur, true));
            }
            MotionSegment::Cubic(c1, c2, end) => {
                let p0 = cur;
                for k in 1..=16 {
                    let t = k as f32 / 16.0;
                    let u = 1.0 - t;
                    let w = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
                    points.push(((w[0] * p0.0 + w[1] * c1.0 + w[2] * c2.0 + w[3] * end.0, w[0] * p0.1 + w[1] * c1.1 + w[2] * c2.1 + w[3] * end.1), true));
                }
                cur = end;
            }
            MotionSegment::Close => {
                cur = start;
                points.push((cur, true));
            }
        }
    }
    let Some(first) = points.first().map(|p| p.0) else { return (0.0, 0.0) };
    let length: f32 = points.windows(2).filter(|w| w[1].1).map(|w| dist(w[0].0, w[1].0)).sum();
    if length <= 0.0 {
        return points.last().map_or(first, |p| p.0);
    }
    let mut left = p.clamp(0.0, 1.0) * length;
    for w in points.windows(2).filter(|w| w[1].1) {
        let d = dist(w[0].0, w[1].0);
        if left <= d && d > 0.0 {
            let f = left / d;
            return (w[0].0.0 + (w[1].0.0 - w[0].0.0) * f, w[0].0.1 + (w[1].0.1 - w[0].0.1) * f);
        }
        left -= d;
    }
    points.last().map_or(first, |p| p.0)
}

fn dist(a: (f32, f32), b: (f32, f32)) -> f32 {
    ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt()
}

const MAX_FORMULA_LEN: usize = 4096;
const MAX_FORMULA_DEPTH: u32 = 64;

fn eval(src: &str, vars: &Vars, dollar: Option<f32>) -> Option<f32> {
    if src.len() > MAX_FORMULA_LEN {
        return None;
    }
    let mut parser = Expr { s: src.as_bytes(), i: 0, depth: 0, vars, dollar };
    let v = parser.sum()?;
    parser.ws();
    (parser.i == parser.s.len()).then_some(v)
}

struct Expr<'s> {
    s: &'s [u8],
    i: usize,
    vars: &'s Vars,
    dollar: Option<f32>,
    depth: u32,
}

impl Expr<'_> {
    fn ws(&mut self) {
        while self.s.get(self.i).is_some_and(u8::is_ascii_whitespace) {
            self.i += 1;
        }
    }

    fn eat(&mut self, c: u8) -> bool {
        self.ws();
        let hit = self.s.get(self.i) == Some(&c);
        if hit {
            self.i += 1;
        }
        hit
    }

    fn sum(&mut self) -> Option<f32> {
        let mut v = self.product()?;
        loop {
            if self.eat(b'+') {
                v += self.product()?;
            } else if self.eat(b'-') {
                v -= self.product()?;
            } else {
                return Some(v);
            }
        }
    }

    fn product(&mut self) -> Option<f32> {
        let mut v = self.power()?;
        loop {
            if self.eat(b'*') {
                v *= self.power()?;
            } else if self.eat(b'/') {
                v /= self.power()?;
            } else if self.eat(b'%') {
                v %= self.power()?;
            } else {
                return Some(v);
            }
        }
    }

    fn power(&mut self) -> Option<f32> {
        let base = self.unary()?;
        if !self.eat(b'^') {
            return Some(base);
        }
        if self.depth >= MAX_FORMULA_DEPTH {
            return None;
        }
        self.depth += 1;
        let exp = self.power();
        self.depth -= 1;
        Some(base.powf(exp?))
    }

    fn unary(&mut self) -> Option<f32> {
        if self.depth >= MAX_FORMULA_DEPTH {
            return None;
        }
        self.depth += 1;
        let v = if self.eat(b'-') {
            self.unary().map(|v| -v)
        } else if self.eat(b'+') {
            self.unary()
        } else {
            self.atom()
        };
        self.depth -= 1;
        v
    }

    fn atom(&mut self) -> Option<f32> {
        self.ws();
        let c = *self.s.get(self.i)?;
        if c == b'(' {
            self.i += 1;
            let v = self.sum()?;
            return self.eat(b')').then_some(v);
        }
        if c == b'$' {
            self.i += 1;
            return self.dollar;
        }
        if c.is_ascii_digit() || c == b'.' {
            let start = self.i;
            while self.s.get(self.i).is_some_and(|c| c.is_ascii_digit() || *c == b'.') {
                self.i += 1;
            }
            if self.s.get(self.i).is_some_and(|c| *c == b'e' || *c == b'E') {
                let save = self.i;
                self.i += 1;
                if self.s.get(self.i).is_some_and(|c| *c == b'-' || *c == b'+') {
                    self.i += 1;
                }
                if self.s.get(self.i).is_some_and(u8::is_ascii_digit) {
                    while self.s.get(self.i).is_some_and(u8::is_ascii_digit) {
                        self.i += 1;
                    }
                } else {
                    self.i = save;
                }
            }
            return std::str::from_utf8(&self.s[start..self.i]).ok()?.parse().ok();
        }
        let start = self.i;
        if c == b'#' {
            self.i += 1;
        }
        while self.s.get(self.i).is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_') {
            self.i += 1;
        }
        let name = std::str::from_utf8(&self.s[start..self.i]).ok()?;
        let v = self.vars;
        match name {
            "#ppt_x" => Some(v.x),
            "#ppt_y" => Some(v.y),
            "#ppt_w" => Some(v.w),
            "#ppt_h" => Some(v.h),
            "pi" => Some(std::f32::consts::PI),
            "e" => Some(std::f32::consts::E),
            "" => None,
            func => {
                if !self.eat(b'(') {
                    return None;
                }
                let mut args = vec![self.sum()?];
                while self.eat(b',') {
                    args.push(self.sum()?);
                }
                if !self.eat(b')') {
                    return None;
                }
                let a = args[0];
                Some(match (func, args.get(1)) {
                    ("abs", _) => a.abs(),
                    ("acos", _) => a.acos(),
                    ("asin", _) => a.asin(),
                    ("atan", _) => a.atan(),
                    ("ceil", _) => a.ceil(),
                    ("cos", _) => a.cos(),
                    ("deg", _) => a.to_degrees(),
                    ("exp", _) => a.exp(),
                    ("floor", _) => a.floor(),
                    ("ln", _) => a.ln(),
                    ("rad", _) => a.to_radians(),
                    ("sin", _) => a.sin(),
                    ("sqrt", _) => a.sqrt(),
                    ("tan", _) => a.tan(),
                    ("rand", _) => a / 2.0,
                    ("max", Some(b)) => a.max(*b),
                    ("min", Some(b)) => a.min(*b),
                    _ => return None,
                })
            }
        }
    }
}

fn preset_name(class: PresetClass, id: Option<u32>) -> &'static str {
    let id = id.unwrap_or(0);
    match class {
        PresetClass::Entrance | PresetClass::Exit => {
            let appear = if class == PresetClass::Entrance { "Appear" } else { "Disappear" };
            match id {
                1 => appear,
                2 => "Fly",
                3 => "Blinds",
                4 => "Box",
                5 => "Checkerboard",
                6 => "Circle",
                7 => "Crawl",
                8 => "Diamond",
                9 => "Dissolve",
                10 => "Fade",
                11 => "Flash",
                12 => "Peek",
                13 => "Plus",
                14 => "Random bars",
                15 => "Spiral",
                16 => "Split",
                17 => "Stretch",
                18 => "Strips",
                19 => "Swivel",
                20 => "Wedge",
                21 => "Wheel",
                22 => "Wipe",
                23 => "Zoom",
                24 => "Random effect",
                25 => "Boomerang",
                26 => "Bounce",
                27 => "Colour typewriter",
                28 => "Credits",
                29 => "Ease",
                30 => "Float",
                31 => "Grow & turn",
                34 => "Light speed",
                35 => "Pinwheel",
                37 => "Rise",
                38 => "Swish",
                39 => "Thin line",
                40 => "Unfold",
                41 => "Whip",
                42 => "Float",
                43 => "Centre revolve",
                45 => "Fade swivel",
                47 => "Float down",
                48 => "Sling",
                49 => "Spinner",
                50 => "Compress",
                51 => "Zip",
                52 => "Arc",
                53 => "Zoom",
                54 => "Glide",
                55 => "Expand",
                56 => "Flip",
                58 => "Fold",
                _ => "Effect",
            }
        }
        PresetClass::Emphasis => match id {
            1 => "Fill colour",
            2 => "Font change",
            3 => "Font colour",
            4 => "Font size",
            5 => "Font style",
            6 => "Grow/shrink",
            7 => "Line colour",
            8 => "Spin",
            9 => "Transparency",
            10 => "Bold flash",
            14 => "Blast",
            15 => "Bold reveal",
            16 => "Brush on colour",
            18 => "Brush on underline",
            19 => "Colour blend",
            20 => "Colour wave",
            21 | 22 => "Complementary colour",
            23 => "Contrasting colour",
            24 => "Darken",
            25 => "Desaturate",
            26 => "Flash bulb",
            27 => "Flicker",
            28 => "Grow with colour",
            30 => "Lighten",
            31 => "Style emphasis",
            32 => "Teeter",
            33 => "Vertical grow",
            34 => "Wave",
            35 => "Blink",
            36 => "Shimmer",
            _ => "Emphasis",
        },
        PresetClass::Path => "Motion path",
        PresetClass::Verb => "Verb",
        PresetClass::MediaCall => "Play media",
    }
}

pub(crate) fn transition(t: &SlideTransition) -> (Transition, Option<String>) {
    let effect = t.effect.as_deref();
    let (kind, exact) = match effect {
        None | Some("cut") => (TransitionKind::Cut, true),
        Some("fade") => (TransitionKind::Fade, true),
        Some("push") => (TransitionKind::Push, true),
        Some("wipe") => (TransitionKind::Wipe, true),
        Some("cover") => (TransitionKind::Cover, true),
        Some("pull") => (TransitionKind::Uncover, true),
        Some("split") => (TransitionKind::Split, true),
        Some("zoom") => (TransitionKind::Zoom, true),
        Some("morph") => (TransitionKind::Fade, true),
        Some("pan" | "conveyor") => (TransitionKind::Push, false),
        Some("reveal") => (TransitionKind::Uncover, false),
        Some("warp" | "flythrough" | "newsflash") => (TransitionKind::Zoom, false),
        Some(_) => (TransitionKind::Fade, false),
    };
    let direction = match kind {
        TransitionKind::Push | TransitionKind::Wipe | TransitionKind::Cover | TransitionKind::Uncover => {
            let dir = t.direction.as_deref().unwrap_or("l");
            let (x, y): (f32, f32) = match dir {
                "r" => (1.0, 0.0),
                "u" => (0.0, -1.0),
                "d" => (0.0, 1.0),
                "lu" => (-1.0, -1.0),
                "ru" => (1.0, -1.0),
                "ld" => (-1.0, 1.0),
                "rd" => (1.0, 1.0),
                _ => (-1.0, 0.0),
            };
            let len = (x * x + y * y).sqrt();
            (x / len, y / len)
        }
        _ => (0.0, 0.0),
    };
    let note = (!exact).then(|| format!("transition \"{}\" is shown as {}", effect.unwrap_or_default(), format!("{kind:?}").to_lowercase()));
    (Transition { kind, duration_ms: if kind == TransitionKind::Cut { 0 } else { t.duration_ms }, direction }, note)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod hardening_tests;
