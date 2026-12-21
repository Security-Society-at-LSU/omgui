use super::*;
use crate::docs::PageSize;

pub(super) fn shape(id: u32, xfrm: Xfrm, fill: Fill, text: Option<TextBody>) -> Element {
    Element {
        id,
        name: format!("Shape {id}"),
        origin: Origin::Slide,
        hidden: false,
        xfrm,
        placeholder: None,
        link: None,
        kind: ElementKind::Shape(ShapeElement {
            geometry: Geometry::Preset { name: "rect".into(), adjust: Vec::new() },
            fill,
            line: None,
            shadow: None,
            text,
            connector: false,
        }),
    }
}

pub(super) fn deck(elements: Vec<Element>) -> (Arc<Presentation>, SlideModel) {
    let slide = SlideModel { elements, ..SlideModel::default() };
    (Arc::new(Presentation { size: PageSize { width: 200.0, height: 100.0 }, slides: Vec::new(), sections: Vec::new(), media: HashMap::new() }), slide)
}

pub(super) fn xf(x: f32, y: f32, w: f32, h: f32) -> Xfrm {
    Xfrm { x, y, width: w, height: h, ..Xfrm::default() }
}

pub(super) const RED: Color = Color([255, 0, 0, 255]);

#[test]
fn shape_states_groups_and_gradients_apply() {
    let fonts = Fonts::none();
    let opts = RenderOpts::default();
    let (pres, slide) = deck(vec![shape(1, xf(10.0, 10.0, 20.0, 20.0), Fill::Solid(RED), None)]);
    let draw = |state: ShapeState| render_slide(&pres, &slide, 1.0, &fonts, &opts, &Frame::single(1, None, state)).unwrap();
    let base = draw(ShapeState::default());
    assert_eq!(base.pixel(20, 20), Some([255, 0, 0, 255]));
    let moved = draw(ShapeState { offset: (100.0, 0.0), ..ShapeState::default() });
    assert_eq!((moved.pixel(20, 20), moved.pixel(120, 20)), (Some([255, 255, 255, 255]), Some([255, 0, 0, 255])));
    let faded = draw(ShapeState { opacity: 0.5, ..ShapeState::default() });
    let [r, g, _, _] = faded.pixel(20, 20).unwrap();
    assert!(r == 255 && (120..=135).contains(&g), "{g}");
    let big = draw(ShapeState { scale: (2.0, 2.0), ..ShapeState::default() });
    assert_eq!(big.pixel(2, 2), Some([255, 0, 0, 255]));
    let reveal = Some(Reveal { progress: 0.5, from: (-1.0, 0.0) });
    let wiped = draw(ShapeState { reveal, ..ShapeState::default() });
    assert_eq!((wiped.pixel(12, 20), wiped.pixel(27, 20)), (Some([255, 0, 0, 255]), Some([255, 255, 255, 255])));
    let child = shape(2, xf(0.0, 0.0, 20.0, 20.0), Fill::Solid(RED), None);
    let group = Element { id: 3, kind: ElementKind::Group(vec![child]), xfrm: Xfrm { flip_h: true, ..xf(0.0, 0.0, 100.0, 20.0) }, ..shape(3, xf(0.0, 0.0, 0.0, 0.0), Fill::Solid(RED), None) };
    let (pres, slide) = deck(vec![group]);
    let frame = Frame::single(3, None, ShapeState { offset: (0.0, 50.0), ..ShapeState::default() });
    let page = render_slide(&pres, &slide, 1.0, &fonts, &opts, &frame).unwrap();
    assert_eq!((page.pixel(90, 60), page.pixel(10, 60), page.pixel(90, 10)), (Some([255, 0, 0, 255]), Some([255; 4]), Some([255; 4])));
    let g = element_transform(&Xfrm { rotation: 180.0, ..xf(0.0, 0.0, 100.0, 20.0) }, true);
    let (x, y) = map(&g, 0.0, 0.0);
    assert!((x - 100.0).abs() < 1e-3 && (y - 20.0).abs() < 1e-3);
    let grad = Gradient { stops: vec![(0.0, Color([0, 0, 0, 255])), (1.0, Color([255, 255, 255, 255]))], kind: GradientKind::Linear { angle: 90.0, scaled: false }, rotate_with_shape: true };
    let (pres, slide) = deck(vec![shape(1, xf(0.0, 0.0, 200.0, 100.0), Fill::Gradient(grad), None)]);
    let page = render_slide(&pres, &slide, 1.0, &fonts, &opts, &Frame::default()).unwrap();
    let (top, bottom, left, right) = (page.pixel(100, 2).unwrap()[0], page.pixel(100, 97).unwrap()[0], page.pixel(2, 50).unwrap()[0], page.pixel(197, 50).unwrap()[0]);
    assert!(top < 20 && bottom > 235 && left.abs_diff(right) < 3, "{top} {bottom} {left} {right}");
}

#[test]
fn text_boxes_follow_layout_and_paragraph_states() {
    let fonts = Fonts::none();
    let mut body = text_layout::tests_support::body(&["one", "two"]);
    body.body.insets = (10.0, 5.0, 10.0, 5.0);
    let (pres, slide) = deck(vec![shape(7, xf(20.0, 10.0, 160.0, 80.0), Fill::Solid(Color([255, 255, 255, 255])), Some(body))]);
    let boxes = text_boxes(&pres, &slide, &fonts);
    assert_eq!(boxes.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(), ["one", "two"]);
    assert!((boxes[0].x - 30.0).abs() < 0.01 && (boxes[0].y - 15.0).abs() < 0.01 && (boxes[0].width - 36.0).abs() < 0.01);
    assert!((boxes[1].y - 35.0).abs() < 0.01);
    let opts = RenderOpts::default();
    let second = |state: ShapeState| {
        render_slide(&pres, &slide, 1.0, &fonts, &opts, &Frame::single(7, Some(1), state)).unwrap()
    };
    let page = second(ShapeState { visible: false, ..ShapeState::default() });
    assert!(page.has_ink(30..70, 15..35) && !page.has_ink(30..70, 36..55));

    let page = second(ShapeState { offset: (50.0, 0.0), ..ShapeState::default() });
    let ink = |x: u32, y: u32| page.has_ink(x..x + 36, y..y + 19);
    assert!(ink(30, 15) && !ink(80, 15) && !ink(30, 36) && ink(80, 36));
}

#[test]
fn media_cache_keys_are_local_to_their_deck() {
    let cache = Mutex::default();
    let (first, _) = deck(Vec::new());
    let (second, _) = deck(Vec::new());
    assert_eq!(cached(&first, &cache, 0, true, || Some(1)).as_deref(), Some(&1));
    assert_eq!(cached(&first, &cache, 0, true, || panic!()).as_deref(), Some(&1));
    drop(first);
    assert_eq!(cached(&second, &cache, 0, true, || Some(2)).as_deref(), Some(&2));
}
