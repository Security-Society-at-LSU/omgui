use super::model::*;
use super::xml::Node;

pub(crate) fn parse_timing(node: &Node) -> Option<TimeNode> {
    node.child("tnLst")?.children.iter().find_map(time_node)
}

fn time_node(node: &Node) -> Option<TimeNode> {
    Some(match node.name.as_str() {
        tag @ ("par" | "excl" | "seq") => {
            let ctn = node.child("cTn");
            let common = common_time(ctn);
            let mut children = Vec::new();
            for child in ctn.and_then(|c| c.child("childTnLst")).into_iter().flat_map(|list| &list.children) {
                children.extend(time_node(child));
            }
            let container = Container { common, children };
            if tag == "seq" { TimeNode::Seq(container) } else { TimeNode::Par(container) }
        }
        "audio" | "video" | "cmd" => {
            let base = node.child("cMediaNode").unwrap_or(node);
            let behavior = node.child("cBhvr").or_else(|| base.child("cBhvr"));
            TimeNode::Media(common_time(base.child("cTn").or_else(|| behavior?.child("cTn"))))
        }
        _ => TimeNode::Behavior(behavior(node)?),
    })
}

fn behavior(node: &Node) -> Option<Behavior> {
    let bhvr = node.child("cBhvr")?;
    let point = |name: &str| {
        let p = node.child(name)?;
        let p = p.child("pt").unwrap_or(p);
        Some((p.percent("x", 1.0), p.percent("y", 1.0)))
    };
    let angle = |name: &str| node.num(name).map(|v| v as f32 / 60_000.0);
    let str_attr = |name: &str| node.attr(name).map(str::to_owned);
    let kind = match node.name.as_str() {
        "set" => BehaviorKind::Set(node.child("to").map_or(AnimValue::None, value)),
        "anim" => BehaviorKind::Anim {
            calc_mode: str_attr("calcmode"),
            from: str_attr("from"),
            to: str_attr("to"),
            by: str_attr("by"),
            keyframes: node.items("tavLst", "tav").map(|tav| Keyframe {
                time: tav.attr("tm").and_then(|t| t.parse::<f32>().ok()).map(|t| t / 100_000.0),
                value: tav.child("val").map_or(AnimValue::None, value),
                formula: tav.attr("fmla").map(str::to_owned),
            }).collect(),
        },
        "animEffect" => BehaviorKind::Effect {
            transition: str_attr("transition"),
            filter: str_attr("filter"),
        },
        "animScale" => BehaviorKind::Scale {
            from: point("from"),
            to: point("to"),
            by: point("by"),
        },
        "animRot" => BehaviorKind::Rotate { from: angle("from"), to: angle("to"), by: angle("by") },
        "animMotion" => BehaviorKind::Motion {
            path: node.attr("path").map_or_else(Vec::new, motion_path),
        },
        "animClr" => BehaviorKind::Color,
        _ => return None,
    };
    Some(Behavior {
        common: common_time(bhvr.child("cTn")),
        target: bhvr.child("tgtEl").and_then(target),
        attributes: bhvr.items("attrNameLst", "attrName").map(|a| a.text.trim().to_owned()).collect(),
        kind,
    })
}

fn value(node: &Node) -> AnimValue {
    let Some(v) = node.children.first() else { return AnimValue::None };
    let val = v.attr("val");
    match v.name.as_str() {
        "strVal" => AnimValue::Str(val.unwrap_or_default().to_owned()),
        "fltVal" => val.and_then(|s| s.parse().ok()).map_or(AnimValue::None, AnimValue::Float),
        "intVal" => val.and_then(|s| s.parse().ok()).map_or(AnimValue::None, AnimValue::Int),
        "boolVal" => AnimValue::Bool(matches!(val, Some("1" | "true"))),
        _ => AnimValue::None,
    }
}

fn time(v: Option<&str>) -> Option<Time> {
    match v? {
        "indefinite" => Some(Time::Indefinite),
        v => v.trim().parse::<i64>().ok().map(|ms| Time::Ms(ms.max(0) as u32)),
    }
}

fn common_time(ctn: Option<&Node>) -> CommonTime {
    let Some(ctn) = ctn else { return CommonTime::default() };
    CommonTime {
        preset_class: match ctn.attr("presetClass") {
            Some("entr") => Some(PresetClass::Entrance),
            Some("exit") => Some(PresetClass::Exit),
            Some("emph") => Some(PresetClass::Emphasis),
            Some("path") => Some(PresetClass::Path),
            Some("verb") => Some(PresetClass::Verb),
            Some("mediacall") => Some(PresetClass::MediaCall),
            _ => None,
        },
        preset_id: ctn.uint("presetID"),
        node_type: match ctn.attr("nodeType") {
            Some("mainSeq") => Some(NodeType::MainSequence),
            Some("interactiveSeq") => Some(NodeType::InteractiveSequence),
            _ => None,
        },
        duration: time(ctn.attr("dur")),
        repeat_count: ctn.attr("repeatCount").and_then(|r| match r {
            "indefinite" => Some(f32::INFINITY),
            r => r.parse::<f32>().ok().map(|v| v / 1000.0),
        }),
        fill: ctn.attr("fill").map(str::to_owned),
        auto_reverse: ctn.flag("autoRev").unwrap_or(false),
        start: ctn.items("stCondLst", "cond").map(|c| Condition {
            delay: time(c.attr("delay")).unwrap_or(Time::Ms(0)),
            target: c.child("tgtEl").and_then(target),
        }).collect(),
    }
}

fn target(tgt: &Node) -> Option<Target> {
    let sp = tgt.child("spTgt")?;
    let shape = sp.attr("spid")?.trim().parse().ok()?;
    let range = sp.child("txEl").filter(|_| sp.child("bg").is_none()).and_then(|el| el.child("pRg"));
    let sub = range.map_or(TargetSub::Whole, |p| TargetSub::Paragraphs(p.uint("st").unwrap_or(0), p.uint("end").unwrap_or(0)));
    Some(Target { shape, sub })
}

pub(crate) fn motion_path(mut path: &str) -> Vec<MotionSegment> {
    let separator = |c: char| c.is_whitespace() || c == ',';
    let command = |c: char| c.is_ascii_alphabetic() && c != 'e';
    let mut tokens = std::iter::from_fn(|| {
        path = path.trim_start_matches(separator);
        let end = if command(path.chars().next()?) {
            1
        } else {
            path.char_indices().skip(1).find(|&(i, c)| {
                separator(c) || command(c) || c == '-' && path.as_bytes()[i - 1] != b'e'
            }).map_or(path.len(), |(i, _)| i)
        };
        let (token, rest) = path.split_at(end);
        path = rest;
        Some(token)
    });
    let mut out = Vec::new();
    let mut cmd = 'M';
    let mut cur = (0.0f32, 0.0f32);
    let mut start = cur;
    while let Some(token) = tokens.next() {
        if let [c] = token.as_bytes() && c.is_ascii_alphabetic() {
            cmd = char::from(*c);
            if matches!(cmd, 'Z' | 'z') {
                out.push(MotionSegment::Close);
                cur = start;
            }
            continue;
        }
        if !matches!(cmd, 'M' | 'm' | 'L' | 'l' | 'C' | 'c') {
            continue;
        }
        let mut nums = std::iter::once(token).chain(&mut tokens).map_while(|s| s.parse::<f32>().ok());
        let mut point = || {
            let (x, y) = (nums.next()?, nums.next()?);
            Some(if cmd.is_ascii_lowercase() { (cur.0 + x, cur.1 + y) } else { (x, y) })
        };
        let Some((x, y)) = point() else { break };
        cur = match cmd {
            'M' | 'm' => {
                start = (x, y);
                out.push(MotionSegment::Move(x, y));
                cmd = if cmd == 'm' { 'l' } else { 'L' };
                start
            }
            'C' | 'c' => {
                let (Some(b), Some(end)) = (point(), point()) else { break };
                out.push(MotionSegment::Cubic((x, y), b, end));
                end
            }
            _ => {
                out.push(MotionSegment::Line(x, y));
                (x, y)
            }
        };
    }
    out
}

pub(crate) fn parse_transition(node: &Node) -> SlideTransition {
    let speed_ms = match node.attr("spd") {
        Some("slow") => 1000,
        Some("med") => 750,
        _ => 500,
    };
    let effect = node.children.iter().find(|c| !matches!(c.name.as_str(), "sndAc" | "extLst" | super::xml::UNSUPPORTED));
    SlideTransition {
        effect: effect.map(|e| e.name.clone()),
        duration_ms: node
            .attr("dur")
            .or_else(|| node.rel_attr("dur"))
            .and_then(|d| d.trim().parse::<u32>().ok())
            .unwrap_or(speed_ms),
        direction: effect.and_then(|e| e.attr("dir")).map(str::to_owned),
    }
}

#[cfg(test)]
mod tests;
