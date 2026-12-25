use super::super::xml::parse;
use super::*;

#[test]
fn cached_numbers_drop_non_finite_values_and_bound_point_counts() {
    let pt = |i: u64, v: &str| format!("<c:pt idx=\"{i}\"><c:v>{v}</c:v></c:pt>");
    let xml = format!(
        "<c:val xmlns:c=\"c\"><c:numRef><c:numCache><c:ptCount val=\"999999999999\"/>{}{}{}{}{}</c:numCache></c:numRef></c:val>",
        pt(0, "1.5"),
        pt(1, "NaN"),
        pt(2, "inf"),
        pt(3, "1e999"),
        pt(u64::MAX / 2, "7"),
    );
    let val = parse(&xml).unwrap();
    let values = numbers(Some(&val));
    assert_eq!(values.len(), MAX_POINTS);
    assert_eq!(values[..5], [Some(1.5), None, None, None, None]);
}

#[test]
fn sparse_points_keep_the_last_value_but_the_first_color_override() {
    let source = parse(r#"<ser>
        <val><numLit><pt idx="2"><v>1</v></pt><pt idx="2"><v>9</v></pt></numLit></val>
        <dPt><idx val="2"/><spPr><solidFill><srgbClr val="ff0000"/></solidFill></spPr></dPt>
        <dPt><idx val="2"/><spPr><solidFill><srgbClr val="0000ff"/></solidFill></spPr></dPt>
    </ser>"#).unwrap();
    let colors = Colors { theme: &Default::default(), map: &Default::default(), placeholder: None };
    let row = series(&source, 0, false, colors);
    assert_eq!(row.values, [None, None, Some(9.0)]);
    assert_eq!(row.point_colors, [row.color, row.color, Color([255, 0, 0, 255])]);
}
