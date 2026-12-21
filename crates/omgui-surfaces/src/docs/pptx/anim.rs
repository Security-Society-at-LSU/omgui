use super::model::*;
use crate::docs::{AnimationStep, Transition, TransitionKind};
use std::collections::{HashMap, HashSet};

type Key = (u32, Option<usize>);

struct Item<'a> {
    begin: f32,
    dur: f32,
    bhv: &'a Behavior,
}

impl Item<'_> {
    fn total(&self) -> f32 {
        let repeat = self.bhv.common.repeat_count.unwrap_or(1.0);
        let cycles = if repeat.is_finite() { repeat.max(0.0) } else { 1.0 };
        self.dur * cycles * if self.bhv.common.auto_reverse { 2.0 } else { 1.0 }
    }

    fn progress(&self, t: f32, remove: bool) -> Option<f32> {
        if t <= self.begin {
            return None;
        }
        let local = t - self.begin;
        let finite = self.bhv.common.repeat_count.is_none_or(f32::is_finite);
        let finished = finite && local >= self.total();
        if (finished || t == f32::INFINITY) && (remove || self.bhv.common.fill.as_deref() == Some("remove")) {
            return None;
        }
        if self.dur <= 0.0 {
            return Some(1.0);
        }
        if finished || !finite && t == f32::INFINITY {
            return Some(if self.bhv.common.auto_reverse { 0.0 } else { 1.0 });
        }
        let span = self.dur * if self.bhv.common.auto_reverse { 2.0 } else { 1.0 };
        let phase = (local % span) / self.dur;
        Some(if phase > 1.0 { 2.0 - phase } else { phase })
    }
}

struct Effect<'a> {
    step: usize,
    common: &'a CommonTime,
    begin: f32,
    end: f32,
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
    interactive: Vec<String>,
    elements: HashMap<u32, &'a Element>,
    paragraphs: ParagraphCounts,
    size: (f32, f32),
}

#[derive(Default)]
pub(crate) struct Frame(HashMap<Key, Acc>);

impl Frame {
    #[cfg(test)]
    pub(super) fn single(id: u32, paragraph: Option<usize>, base: ShapeState) -> Self {
        Self(HashMap::from([((id, paragraph), Acc { base, ..Acc::default() })]))
    }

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

fn delay(c: &CommonTime) -> Option<f32> {
    if c.start.is_empty() {
        return Some(0.0);
    }
    c.start.iter().find_map(|c| match c.delay {
        Time::Ms(d) => Some(d as f32),
        Time::Indefinite => None,
    })
}

fn sequences<'a>(node: &'a TimeNode, main: &mut Option<&'a Sequence>, interactive: &mut Vec<&'a Sequence>, nested: bool) {
    let (children, nested) = match node {
        TimeNode::Seq(s) => {
            let trigger = s.common.node_type == Some(NodeType::InteractiveSequence);
            if trigger && !nested {
                interactive.push(s);
            } else if s.common.node_type == Some(NodeType::MainSequence) && main.is_none() {
                *main = Some(s);
            }
            (&s.children, nested || trigger)
        }
        TimeNode::Par(c) | TimeNode::Excl(c) => (&c.children, nested),
        _ => return,
    };
    if !nested || main.is_none() {
        for child in children {
            sequences(child, main, interactive, nested);
        }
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
    fn new_effect(&mut self, c: &'a CommonTime, begin: f32) -> usize {
        self.effects.push(Effect {
            step: self.step,
            common: c,
            begin,
            end: begin,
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
                let end = children.iter().fold(b, |end, child| end.max(self.walk(child, b, own.or(inherited), effect)));
                let end = own.map_or(end, |d| b + d);
                if let Some(e) = effect.filter(|&e| self.effects[e].begin == b && common.preset_class.is_some()) {
                    self.effects[e].end = self.effects[e].end.max(end);
                }
                end
            }
            TimeNode::Seq(s) => {
                let start = begin + delay(&s.common).unwrap_or(0.0);
                s.children.iter().fold(start, |t, child| self.walk(child, t, inherited, effect))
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
                let item = Item { begin: b, dur, bhv };
                let end = b + item.total();
                let e = &mut self.effects[effect];
                e.supported &= supported(bhv);
                e.end = e.end.max(end);
                e.items.push(item);
                end
            }
            TimeNode::Media { common, .. } => {
                let b = begin + delay(common).unwrap_or(0.0);
                let e = effect.unwrap_or_else(|| self.new_effect(common, b));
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
        super::visit_elements(&slide.elements, false, &mut |e| {
            anim.elements.entry(e.id).or_insert(e);
            if let ElementKind::Shape(s) = &e.kind {
                anim.paragraphs.entry(e.id).or_insert(s.text.as_ref().map_or(0, |t| t.paragraphs.len()));
            }
        });
        let mut seqs = Vec::new();
        let mut main = None;
        sequences(root, &mut main, &mut seqs, false);
        for seq in seqs {
            let trigger = seq.common.start.iter().find_map(|c| c.target.as_ref()).map_or_else(|| "a shape".to_owned(), |t| anim.name(t.shape));
            let mut builder = Builder { effects: Vec::new(), step: 0 };
            for child in &seq.children {
                builder.walk(child, 0.0, None, None);
            }
            for e in builder.effects.iter().filter(|e| e.common.preset_class.is_some() || e.media) {
                anim.interactive.push(format!("{} on click of {trigger} (not animated)", anim.describe(e)));
            }
        }
        let Some(main) = main else { return anim };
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
        anim
    }

    pub fn steps(&self) -> Vec<AnimationStep> {
        let mut steps: Vec<_> = self.plans.iter().map(|plan| AnimationStep {
            duration_ms: plan.duration.max(0.0).round() as u32,
            auto: plan.auto,
            summary: Vec::new(),
        }).collect();
        for effect in self.effects.iter().filter(|e| e.common.preset_class.is_some() || e.media) {
            let mut summary = self.describe(effect);
            if !effect.supported {
                summary.push_str(" (not animated)");
            }
            steps[effect.step].summary.push(summary);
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
        let class = e.common.preset_class.unwrap_or(PresetClass::MediaCall);
        let name = preset_name(class, e.common.preset_id);
        match class {
            PresetClass::Entrance => format!("{name} in {target}"),
            PresetClass::Exit => format!("{name} out {target}"),
            _ => format!("{name} {target}"),
        }
    }

    pub fn frame(&self, step: usize, elapsed_ms: u32) -> Frame {
        let mut acc = HashMap::<Key, Acc>::new();
        let mut seen = HashSet::new();
        for e in &self.effects {
            for key in e.keys(&self.paragraphs) {
                if seen.insert(key) && e.common.preset_class == Some(PresetClass::Entrance) {
                    acc.entry(key).or_default().base.visible = false;
                }
            }
        }
        drop(seen);
        for e in self.effects.iter().take_while(|e| e.step <= step) {
            let t = if e.step < step { f32::INFINITY } else { elapsed_ms as f32 };
            if t <= e.begin {
                continue;
            }
            if e.common.preset_class == Some(PresetClass::Entrance) {
                for key in e.keys(&self.paragraphs) {
                    acc.entry(key).or_default().base.visible = true;
                }
            }
            let remove = e.common.fill.as_deref() == Some("remove");
            for item in &e.items {
                let Some(target) = item.bhv.target.as_ref() else { continue };
                let Some(p) = item.progress(t, remove) else { continue };
                let xf = self.elements.get(&target.shape).map(|e| e.xfrm).unwrap_or_default();
                let (sw, sh) = self.size;
                let vars = Vars { x: (xf.x + xf.width / 2.0) / sw, y: (xf.y + xf.height / 2.0) / sh, w: xf.width / sw, h: xf.height / sh };
                for key in target_keys(target, &self.paragraphs) {
                    self.apply(acc.entry(key).or_default(), item.bhv, p, &vars);
                }
            }
            if e.common.preset_class == Some(PresetClass::Exit) && t >= e.end && !remove {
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
                let (number, text) = value_of(value, vars);
                for attr in &bhv.attributes {
                    acc.set(attr, number, text, vars, self.size);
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

fn value_of<'a>(v: &'a AnimValue, vars: &Vars) -> (Option<f32>, Option<&'a str>) {
    match v {
        AnimValue::Str(s) => (eval(s, vars, None), Some(s)),
        AnimValue::Float(f) => (Some(*f as f32), None),
        AnimValue::Int(i) => (Some(*i as f32), None),
        AnimValue::Bool(b) => (Some(f32::from(u8::from(*b))), None),
        AnimValue::Color(_) | AnimValue::None => (None, None),
    }
}

fn keyframe_value<'v>(keys: &'v [Keyframe], p: f32, discrete: bool, vars: &Vars) -> (Option<f32>, Option<&'v str>) {
    let n = keys.len();
    let time = |i: usize| keys[i].time.unwrap_or(if n > 1 { i as f32 / (n - 1) as f32 } else { 0.0 });
    let mut i = 0;
    while i + 1 < n && time(i + 1) <= p {
        i += 1;
    }
    let (a, text) = value_of(&keys[i].value, vars);
    let value = if discrete || i + 1 >= n {
        a
    } else {
        let b = value_of(&keys[i + 1].value, vars).0;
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
    (value, text.filter(|_| a.is_none()))
}

fn path_point(path: &[MotionSegment], p: f32) -> (f32, f32) {
    let mut points: Vec<((f32, f32), f32)> = Vec::with_capacity(path.len());
    let mut length = 0.0;
    let mut push = |point, connected| {
        let d = if connected { points.last().map_or(0.0, |&(previous, _)| dist(previous, point)) } else { 0.0 };
        length += d;
        points.push((point, d));
    };
    let mut cur = (0.0, 0.0);
    let mut start = cur;
    for seg in path {
        cur = match *seg {
            MotionSegment::Move(x, y) => {
                start = (x, y);
                start
            }
            MotionSegment::Line(x, y) => (x, y),
            MotionSegment::Close => start,
            MotionSegment::Cubic(c1, c2, end) => {
                let p0 = cur;
                for k in 1..=16 {
                    let t = k as f32 / 16.0;
                    let u = 1.0 - t;
                    let w = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
                    push((w[0] * p0.0 + w[1] * c1.0 + w[2] * c2.0 + w[3] * end.0, w[0] * p0.1 + w[1] * c1.1 + w[2] * c2.1 + w[3] * end.1), true);
                }
                cur = end;
                continue;
            }
        };
        push(cur, !matches!(seg, MotionSegment::Move(..)));
    }
    let mut left = p.clamp(0.0, 1.0) * length;
    for w in points.windows(2) {
        let d = w[1].1;
        if left <= d && d > 0.0 {
            let f = left / d;
            return (w[0].0.0 + (w[1].0.0 - w[0].0.0) * f, w[0].0.1 + (w[1].0.1 - w[0].0.1) * f);
        }
        left -= d;
    }
    points.last().map_or((0.0, 0.0), |p| p.0)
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
    let mut parser = Expr { rest: src, depth: 0, vars, dollar };
    let v = parser.sum()?;
    parser.rest.trim_ascii_start().is_empty().then_some(v)
}

struct Expr<'s> {
    rest: &'s str,
    vars: &'s Vars,
    dollar: Option<f32>,
    depth: u32,
}

impl Expr<'_> {
    fn eat(&mut self, c: char) -> bool {
        self.rest = self.rest.trim_ascii_start();
        let Some(rest) = self.rest.strip_prefix(c) else { return false };
        self.rest = rest;
        true
    }

    fn sum(&mut self) -> Option<f32> {
        let mut v = self.product()?;
        loop {
            if self.eat('+') {
                v += self.product()?;
            } else if self.eat('-') {
                v -= self.product()?;
            } else {
                return Some(v);
            }
        }
    }

    fn product(&mut self) -> Option<f32> {
        let mut v = self.factor(true)?;
        loop {
            if self.eat('*') {
                v *= self.factor(true)?;
            } else if self.eat('/') {
                v /= self.factor(true)?;
            } else if self.eat('%') {
                v %= self.factor(true)?;
            } else {
                return Some(v);
            }
        }
    }

    fn factor(&mut self, allow_power: bool) -> Option<f32> {
        if self.depth >= MAX_FORMULA_DEPTH {
            return None;
        }
        self.depth += 1;
        let mut v = if self.eat('-') {
            -self.factor(false)?
        } else if self.eat('+') {
            self.factor(false)?
        } else {
            self.atom()?
        };
        if allow_power && self.eat('^') {
            v = v.powf(self.factor(true)?);
        }
        self.depth -= 1;
        Some(v)
    }

    fn atom(&mut self) -> Option<f32> {
        if self.eat('(') {
            let v = self.sum()?;
            return self.eat(')').then_some(v);
        }
        if self.eat('$') {
            return self.dollar;
        }
        let token = self.rest;
        if token.starts_with(|c: char| c.is_ascii_digit() || c == '.') {
            self.rest = token.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
            if let Some(exp) = self.rest.strip_prefix(['e', 'E']) {
                self.rest = exp.strip_prefix(['-', '+']).unwrap_or(exp).trim_start_matches(|c: char| c.is_ascii_digit());
            }
            return token[..token.len() - self.rest.len()].parse().ok();
        }
        self.rest = token.strip_prefix('#').unwrap_or(token).trim_start_matches(|c: char| c.is_ascii_alphanumeric() || c == '_');
        let name = &token[..token.len() - self.rest.len()];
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
                if !self.eat('(') {
                    return None;
                }
                let a = self.sum()?;
                let mut second = None;
                while self.eat(',') {
                    second.get_or_insert(self.sum()?);
                }
                if !self.eat(')') {
                    return None;
                }
                Some(match (func, second) {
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
                    ("max", Some(b)) => a.max(b),
                    ("min", Some(b)) => a.min(b),
                    _ => return None,
                })
            }
        }
    }
}

fn preset_name(class: PresetClass, id: Option<u32>) -> &'static str {
    const ENTRANCE_EXIT: [&str; 59] = [
        "Effect", "Appear", "Fly", "Blinds", "Box",
        "Checkerboard", "Circle", "Crawl", "Diamond", "Dissolve",
        "Fade", "Flash", "Peek", "Plus", "Random bars",
        "Spiral", "Split", "Stretch", "Strips", "Swivel",
        "Wedge", "Wheel", "Wipe", "Zoom", "Random effect",
        "Boomerang", "Bounce", "Colour typewriter", "Credits", "Ease",
        "Float", "Grow & turn", "Effect", "Effect", "Light speed",
        "Pinwheel", "Effect", "Rise", "Swish", "Thin line",
        "Unfold", "Whip", "Float", "Centre revolve", "Effect",
        "Fade swivel", "Effect", "Float down", "Sling", "Spinner",
        "Compress", "Zip", "Arc", "Zoom", "Glide",
        "Expand", "Flip", "Effect", "Fold",
    ];
    const EMPHASIS: [&str; 37] = [
        "Emphasis", "Fill colour", "Font change", "Font colour", "Font size",
        "Font style", "Grow/shrink", "Line colour", "Spin", "Transparency",
        "Bold flash", "Emphasis", "Emphasis", "Emphasis", "Blast",
        "Bold reveal", "Brush on colour", "Emphasis", "Brush on underline", "Colour blend",
        "Colour wave", "Complementary colour", "Complementary colour", "Contrasting colour", "Darken",
        "Desaturate", "Flash bulb", "Flicker", "Grow with colour", "Emphasis",
        "Lighten", "Style emphasis", "Teeter", "Vertical grow", "Wave",
        "Blink", "Shimmer",
    ];
    let id = id.unwrap_or_default() as usize;
    match class {
        PresetClass::Exit if id == 1 => "Disappear",
        PresetClass::Entrance | PresetClass::Exit => ENTRANCE_EXIT.get(id).copied().unwrap_or("Effect"),
        PresetClass::Emphasis => EMPHASIS.get(id).copied().unwrap_or("Emphasis"),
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
