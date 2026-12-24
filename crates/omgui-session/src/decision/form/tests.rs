use super::*;

#[test]
fn forms_validate_and_answer_one_object() {
    let schema = r#"{"properties":{"n":{"type":"integer"},"ok":{"type":"boolean","default":true},"pick":{"enum":["a","b"]}},"required":["n"]}"#;
    let cases: [(&str, Option<&str>); 3] = [("", None), ("x", None), ("4", Some(r#"{"n":4,"ok":true}"#))];
    for (typed, want) in cases {
        let mut form = Form::parse(schema).unwrap();
        form.fields[0].default = Some(Json::from(typed));
        assert_eq!(form.defaults().map(|values| Json::Object(values).to_string()).as_deref(), want, "typed {typed:?}");
    }
    assert!(Form::parse(r#"{"properties":{"x":{"type":"object"}}}"#).unwrap_err().contains("unsupported type"));
}

#[test]
fn defaults_distinguish_missing_from_null_and_follow_schema_order() {
    let form = Form::parse(r#"{"properties":{
        "missing":{"enum":[null]},
        "pick":{"oneOf":[{"const":null}],"default":null},
        "multi":{"type":"array","items":{"enum":[1,2]},"default":[2,1,2,4]},
        "ratio":{"type":["number","null"],"default":" 0.25 "},
        "flag":{"type":"boolean"}
    }}"#).unwrap();
    assert_eq!(Json::Object(form.defaults().unwrap()).to_string(), r#"{"pick":null,"multi":[1,2],"ratio":0.25,"flag":false}"#);
}
