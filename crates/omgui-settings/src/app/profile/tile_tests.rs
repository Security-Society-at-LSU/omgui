use super::*;
use crate::app::{Instances, ParamType};

#[test]
fn decode_keeps_valid_tiles_and_skips_bad_ones_with_reasons() {
    let mut text = String::from(r#"name = "X"
[[tiles]]
id = "actions"
api = 1
title = "GitHub Actions"
icon = "play"
file = 'sub\actions.rhai'
instances = "multi"
capabilities = ["shell", "timer"]
[tiles.params.limit]
type = "number"
label = "Runs to show"
default = 10
"#);
    for (id, api, title, file, extra) in [
        ("actions", 1, "Dup", "a.rhai", ""),
        ("Bad", 1, "B", "a.rhai", ""),
        ("zero", 0, "Z", "a.rhai", ""),
        ("abs", 1, "A", "../a.rhai", ""),
        ("param", 1, "P", "a.rhai", "params.flag = { type = 'bool', label = 'F', default = 'yes' }"),
        ("extra", 1, "E", "a.rhai", "bogus = 1"),
        ("nofile", 1, "N", "", ""),
    ] {
        use std::fmt::Write;
        writeln!(text, "[[tiles]]\nid = '{id}'\napi = {api}\ntitle = '{title}'").unwrap();
        if !file.is_empty() { writeln!(text, "file = '{file}'").unwrap(); }
        writeln!(text, "{extra}").unwrap();
    }
    let (profile, warnings) = ProfileStore::decode(text.as_bytes()).unwrap();
    let [tile] = profile.tiles.as_slice() else { panic!("{:?}", profile.tiles) };
    assert_eq!((tile.file.to_str(), tile.instances, tile.capabilities.len()), (Some("sub/actions.rhai"), Instances::Multi, 2));
    let limit = &tile.params["limit"];
    assert_eq!((limit.r#type, limit.label.as_str(), limit.default.as_ref()), (ParamType::Number, "Runs to show", Some(&10.into())));
    for expect in ["Tile `actions` skipped: duplicate id", "Tile `Bad` skipped: invalid id", "Tile `zero` skipped: api must be at least 1",
        "Tile `abs` skipped: script file", "Tile `param` skipped: param `flag`", "Tile #6 `extra` skipped", "Tile #7 `nofile` skipped"] {
        assert!(warnings.iter().any(|w| w.starts_with(expect)), "{expect}: {warnings:?}");
    }
    assert_eq!(warnings.len(), 7, "{warnings:?}");

    let encoded = ProfileStore::encode(&profile).unwrap();
    assert_eq!(ProfileStore::decode(encoded.as_bytes()).unwrap(), (profile, vec![]));
    let err = ProfileStore::decode(b"name = \"X\"\ntiles = 3\n").unwrap_err();
    assert!(err.message.contains("tiles"), "{err}", err = err.message);
}
