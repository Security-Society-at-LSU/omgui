use super::*;
use crate::{ColorRole, StyleState, Variant, hex_string};
use omgui_settings_api::theme::ThemeRef;

fn inspected(chain: &[(&str, &str)], overrides: &str, key: StyleKey, state: impl Into<Interaction>) -> (TokenSet, Vec<Field>) {
    let dir = tempfile::tempdir().unwrap();
    let mut base = "base = 'dark'".to_owned();
    for &(id, table) in chain {
        std::fs::write(dir.path().join(format!("{id}.toml")), format!("{base}\n{table}")).unwrap();
        base = format!("extends = '{id}'");
    }
    let (catalog, notices) = ThemeCatalog::scan(dir.path());
    assert!(notices.is_empty(), "{notices:?}");
    let appearance = Appearance { theme: ThemeRef(chain.last().unwrap().0.into()), overrides: toml::from_str(overrides).unwrap() };
    let set = catalog.resolve(&appearance, Variant::Dark).0;
    let fields = inspect(&catalog, &set, &appearance, key, state.into());
    (set, fields)
}

fn expect(fields: &[Field], name: &str, value: &str, source: &str) {
    let field = fields.iter().find(|f| f.name == name).unwrap();
    assert_eq!(field.value, value, "{name}");
    assert_eq!(field.source, source, "{name}");
}

#[test]
fn precedence_is_per_field_and_uses_the_state_slot_before_the_layer() {
    let chain = [
        ("root", r#"
                [style.button.secondary.hover]
                bg = "accent@hover"
                "border.width" = 2
                [style.button.secondary.base]
                padding = 8
            "#),
        ("middle", r#"
                [alpha]
                hover = 0.4
            "#),
        ("active", r##"
                [color]
                accent = "#112233"
                [style.button.secondary.hover]
                fg = "#aabbcc"
                [style.button.secondary.base]
                padding_x = 8
            "##),
    ];
    let overrides = r##"
            [scale]
            space = 1.5
            [style.button.secondary.base]
            bg = "#000000"
            [style.button.secondary.hover]
            "border.width" = -1
            padding_y = 4
        "##;
    let key = StyleKey { component: "button", part: "secondary" };
    let (set, fields) = inspected(&chain, overrides, key, StyleState::Hover);
    expect(&fields, "bg", "#11223366", "Parent theme: root · button.secondary.hover\ncolor.accent: Active theme: active\nalpha.hover: Parent theme: middle");
    expect(&fields, "fg", "#aabbcc", "Active theme: active · button.secondary.hover");
    expect(&fields, "border_width", "2 px", "Parent theme: root · button.secondary.hover");
    expect(&fields, "padding_x", "12 px", "Active theme: active · button.secondary.base\nscale.space: Profile override");
    expect(&fields, "padding_y", "6 px", "Profile override · button.secondary.hover\nscale.space: Profile override");
    expect(&fields, "border", &hex_string(set.color(ColorRole::ControlBorder)),
        "Built-in (dark) · button.secondary.base\ncolor.line.control: Built-in (dark)");
}

#[test]
fn syntax_color_reports_the_terminal_override_only_when_it_supplies_the_color() {
    let chain = [("paper", r##"
            [style.button.secondary.base]
            fg = "syntax.keyword"
        "##)];
    let key = StyleKey { component: "button", part: "secondary" };
    let overrides = r##"color."term.5" = "#5f4a90""##;
    let (_, with_override) = inspected(&chain, overrides, key, StyleState::Base);
    expect(&with_override, "fg", "#5f4a90", "Active theme: paper · button.secondary.base\ncolor.term.5: Profile override");

    let (set, from_builtin) = inspected(&chain, "", key, StyleState::Base);
    expect(&from_builtin, "fg", &hex_string(set.color(ColorRole::SyntaxKeyword)),
        "Active theme: paper · button.secondary.base\ncolor.syntax.keyword: Built-in (dark)");
}

#[test]
fn editor_hover_uses_the_input_base_until_an_editor_hover_entry_exists() {
    let chain = [("blue", r##"
            [style.input.base]
            border = "#123456"
            [style.input.hover]
            border = "#abcdef"
        "##)];
    let key = StyleKey { component: "editor", part: "field" };
    let inspect_hover = |overrides: &str| inspected(&chain, overrides, key, StyleState::Hover).1;
    expect(&inspect_hover(""), "border", "#123456", "Active theme: blue · input.field.base");
    expect(&inspect_hover(r#""style.editor.field.hover.fg" = "text""#), "border", "#abcdef", "Active theme: blue · input.field.hover");
}

#[test]
fn selected_hover_combines_selected_fields_with_hover_feedback() {
    let chain = [("blue", r##"
            [style.button.tab.selected]
            border = "#003399"
            bg = "#112233"
            [style.button.tab.hover]
            bg = "#333333"
            shadow_x = 2
            [style.tile.tab.selected_hover.cut]
            top_left = 6
        "##)];
    let overrides = r##"
            [style.tile.tab.selected_hover]
            fg = "#aaddff"
        "##;
    let key = StyleKey { component: "tile", part: "tab" };
    let (_, fields) = inspected(&chain, overrides, key, StyleState::SelectedHover);
    expect(&fields, "border", "#003399", "Active theme: blue · button.tab.selected");
    expect(&fields, "bg", "#112233", "Active theme: blue · button.tab.selected");
    expect(&fields, "shadow_x", "2 px", "Active theme: blue · button.tab.hover");
    expect(&fields, "fg", "#aaddff", "Profile override · tile.tab.selected_hover");
    expect(&fields, "cut.top_left", "6 px", "Active theme: blue · tile.tab.selected_hover");
}

#[test]
fn disabled_fields_win_over_pointer_and_focus_feedback_but_keep_selection() {
    let chain = [("blue", r##"
            [style.button.tab.selected]
            bg = "#112233"
            [style.button.tab.selected_hover]
            bg = "#445566"
            [style.button.tab.focused]
            fg = "#778899"
        "##)];
    let overrides = r##"
            [style.button.tab.disabled]
            fg = "#aabbcc"
        "##;
    let key = StyleKey { component: "button", part: "tab" };
    let state = Interaction { selected: true, hovered: true, focused: true, disabled: true, ..Default::default() };
    let (_, fields) = inspected(&chain, overrides, key, state);
    expect(&fields, "bg", "#112233", "Active theme: blue · button.tab.selected");
    expect(&fields, "fg", "#aabbcc", "Profile override · button.tab.disabled");
}
