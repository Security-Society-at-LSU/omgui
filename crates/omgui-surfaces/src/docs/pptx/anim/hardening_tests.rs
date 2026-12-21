use super::*;
use crate::docs::pptx::PptxDoc;
use crate::docs::pptx::theme::{ClrMap, Colors, Theme};
use crate::docs::pptx::{timing, xml};

pub(super) fn fixture() -> PptxDoc {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/pptx/animations.pptx");
    PptxDoc::parse(&std::fs::read(path).unwrap()).unwrap()
}

pub(super) fn with_seqs(doc: &PptxDoc, seqs: &str) -> SlideModel {
    let src = format!(r#"<p:timing xmlns:p="p"><p:tnLst><p:par><p:cTn id="1" dur="indefinite" nodeType="tmRoot"><p:childTnLst>{seqs}</p:childTnLst></p:cTn></p:par></p:tnLst></p:timing>"#);
    let n = xml::parse(&src).unwrap();
    let (theme, map) = (Theme::default(), ClrMap::default());
    let mut slide = doc.model().slides[0].clone();
    slide.timing = Some(timing::parse_timing(&n, Colors { theme: &theme, map: &map, placeholder: None }));
    slide
}

pub(super) fn click(delay: impl std::fmt::Display, inner: &str) -> String {
    format!(r#"<p:par><p:cTn fill="hold"><p:stCondLst><p:cond delay="{delay}"/></p:stCondLst><p:childTnLst>{inner}</p:childTnLst></p:cTn></p:par>"#)
}

pub(super) fn bhvr(spid: u32, dur: u32, delay: u32, attrs: &str) -> String {
    let attrs = if attrs.is_empty() { String::new() } else { format!("<p:attrNameLst>{}</p:attrNameLst>", attrs.split(',').map(|a| format!("<p:attrName>{a}</p:attrName>")).collect::<String>()) };
    format!(r#"<p:cBhvr><p:cTn dur="{dur}" fill="hold"><p:stCondLst><p:cond delay="{delay}"/></p:stCondLst></p:cTn><p:tgtEl><p:spTgt spid="{spid}"/></p:tgtEl>{attrs}</p:cBhvr>"#)
}

pub(super) fn show(spid: u32, val: &str, delay: u32) -> String {
    format!(r#"<p:set>{}<p:to><p:strVal val="{val}"/></p:to></p:set>"#, bhvr(spid, 1, delay, "style.visibility"))
}

fn appear(spid: u32) -> String {
    let behavior = show(spid, "visible", 0);
    format!(r#"<p:par><p:cTn presetID="1" presetClass="entr" nodeType="clickEffect" fill="hold"><p:stCondLst><p:cond delay="0"/></p:stCondLst><p:childTnLst>{behavior}</p:childTnLst></p:cTn></p:par>"#)
}

pub(super) fn main_seq(pars: &str) -> String {
    format!(r#"<p:seq concurrent="1" nextAc="seek"><p:cTn id="2" dur="indefinite" nodeType="mainSeq"><p:childTnLst>{pars}</p:childTnLst></p:cTn></p:seq>"#)
}

fn interactive_seq(trigger: u32, spid: u32) -> String {
    format!(
        r#"<p:seq concurrent="1" nextAc="seek"><p:cTn id="30" restart="whenNotActive" fill="hold" evtFilter="cancelBubble" nodeType="interactiveSeq"><p:stCondLst><p:cond evt="onClick" delay="0"><p:tgtEl><p:spTgt spid="{trigger}"/></p:tgtEl></p:cond></p:stCondLst><p:endSync evt="end" delay="0"><p:rtn val="all"/></p:endSync><p:childTnLst><p:par><p:cTn id="31" fill="hold"><p:stCondLst><p:cond delay="0"/></p:stCondLst><p:childTnLst>{}</p:childTnLst></p:cTn></p:par></p:childTnLst></p:cTn><p:nextCondLst><p:cond evt="onClick" delay="0"><p:tgtEl><p:spTgt spid="{trigger}"/></p:tgtEl></p:cond></p:nextCondLst></p:seq>"#,
        appear(spid)
    )
}

#[test]
fn with_previous_first_effect_makes_an_auto_step() {
    let doc = fixture();
    let par = format!(
        r#"<p:par><p:cTn id="3" fill="hold"><p:stCondLst><p:cond delay="indefinite"/><p:cond evt="onBegin" delay="0"><p:tn val="2"/></p:cond></p:stCondLst><p:childTnLst><p:par><p:cTn id="4" fill="hold"><p:stCondLst><p:cond delay="0"/></p:stCondLst><p:childTnLst>{}</p:childTnLst></p:cTn></p:par></p:childTnLst></p:cTn></p:par>"#,
        appear(3)
    );
    let slide = with_seqs(&doc, &main_seq(&par));
    let anim = SlideAnimation::new(doc.model(), &slide);
    let steps = anim.steps();
    assert_eq!(steps.len(), 1);
    assert!(steps[0].auto);
}

#[test]
fn trigger_effects_stay_visible_and_are_reported() {
    let doc = fixture();
    let model = doc.model();
    let original = SlideAnimation::new(model, &model.slides[0]);
    let expected = format!("Appear in {} on click of {} (not animated)", original.name(3), original.name(4));
    let main = main_seq(&click("indefinite", &click(0, &appear(5))));
    let both = with_seqs(&doc, &(main + &interactive_seq(4, 3)));
    let anim = SlideAnimation::new(model, &both);
    let steps = anim.steps();
    assert_eq!(steps.len(), 1);
    assert!(steps[0].summary.contains(&expected), "{:?}", steps[0].summary);
    assert!(anim.notices().is_empty());
    assert!(anim.frame(0, 0).shape(3).visible);

    let only = with_seqs(&doc, &interactive_seq(4, 3));
    let anim = SlideAnimation::new(model, &only);
    assert!(anim.steps().is_empty());
    assert_eq!(anim.notices(), [expected]);
    assert!(anim.frame(0, 0).shape(3).visible);
}

#[test]
fn hostile_formulas_are_rejected_without_overflowing() {
    let vars = Vars { x: 0.5, y: 0.5, w: 0.1, h: 0.1 };
    assert_eq!(eval("(1+2)*-3", &vars, None), Some(-9.0));
    assert_eq!(eval("-2^2^3 + 1.2e+1 / 3", &vars, None), Some(260.0));
    assert_eq!(eval("1e - 2", &vars, None), None);
    assert_eq!(eval("max(1,2,3)", &vars, None), Some(2.0));
    assert_eq!(eval("max(1,2,)", &vars, None), None);
    let parens = format!("{}1{}", "(".repeat(2000), ")".repeat(2000));
    assert_eq!(eval(&parens, &vars, None), None);
    assert_eq!(eval(&"-".repeat(4000), &vars, None), None);
    assert_eq!(eval(&format!("{}2", "2^".repeat(1500)), &vars, None), None);
    assert_eq!(eval(&format!("1{}", "+1".repeat(3000)), &vars, None), None);
    assert_eq!(eval(&format!("{}1{}", "(".repeat(64), ")".repeat(64)), &vars, None), None);
    assert_eq!(eval(&format!("{}1{}", "(".repeat(30), ")".repeat(30)), &vars, None), Some(1.0));
}
