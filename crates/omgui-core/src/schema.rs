use omgui_core_api::{ElementKind, Value, schema::{ElementSpec, EXTENSION_PREFIX, TEXT}};
use omgui_util_api::error::{Errc, Result, fail};

fn required(kind: ElementKind, name: &str) -> Result<()> {
    fail(Errc::InvalidArgument, format!("<{kind}> requires attribute `{name}`"))
}

pub fn validate_insert<'a>(
    parent: Option<ElementKind>,
    kind: ElementKind,
    attrs: impl IntoIterator<Item = (&'a str, &'a Value)> + Clone,
) -> Result<()> {
    let spec = kind.spec();
    if !parent.map_or(spec.parents.is_empty(), |p| spec.parents.contains(&p)) {
        let under = parent.map_or("the document".to_owned(), |p| format!("<{p}>"));
        return fail(Errc::InvalidArgument, format!("<{kind}> can't sit under {under}"));
    }
    for (name, value) in attrs.clone() {
        validate_attr(spec, name, Some(value))?;
    }
    match spec.attrs.iter().find(|a| a.required && !attrs.clone().into_iter().any(|(n, _)| n == a.name)) {
        Some(missing) => required(kind, missing.name),
        None => Ok(()),
    }
}

pub fn validate_set(kind: ElementKind, name: &str, value: Option<&Value>) -> Result<()> {
    match (name, value) {
        (TEXT, None | Some(Value::Str(_))) => Ok(()),
        (TEXT, _) => fail(Errc::InvalidArgument, format!("`{TEXT}` takes a string")),
        _ => validate_attr(kind.spec(), name, value),
    }
}

fn validate_attr(spec: &ElementSpec, name: &str, value: Option<&Value>) -> Result<()> {
    let kind = spec.kind;
    let attr = match spec.attr(name) {
        Some(attr) => attr,
        None if spec.open || name.starts_with(EXTENSION_PREFIX) => return Ok(()),
        None => return fail(Errc::InvalidArgument, format!("<{kind}> has no attribute `{name}`")),
    };
    let Some(value) = value else {
        return if attr.required { required(kind, name) } else { Ok(()) };
    };
    let got = value.value_type();
    if got != attr.ty {
        return fail(Errc::InvalidArgument, format!("<{kind} {name}> expects {:?}, got {got:?}", attr.ty));
    }
    match value {
        Value::Str(text) if !attr.values.is_empty() && !attr.values.contains(&text.as_str()) => {
            fail(Errc::InvalidArgument, format!("<{kind} {name}> doesn't allow `{text}`"))
        }
        _ => Ok(()),
    }
}
