use serde_json::{Map, Number, Value as Json};

#[derive(Clone, Debug, PartialEq)]
pub enum FieldType { String, Number, Integer, Boolean, Enum { values: Vec<Json> }, Multi { values: Vec<Json> } }

#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub name: String,
    pub ty: FieldType,
    pub required: bool,
    default: Option<Json>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Form { pub fields: Vec<Field> }

impl Form {
    pub fn parse(schema: &str) -> Result<Self, String> {
        let mut schema: Json = serde_json::from_str(schema).map_err(|e| format!("the field schema is not valid JSON: {e}"))?;
        let properties = schema.get_mut("properties").and_then(Json::as_object_mut)
            .ok_or("the field schema is not an object schema with `properties`")?;
        let properties = std::mem::take(properties);
        let required = schema.get("required").and_then(Json::as_array);
        let mut fields = Vec::with_capacity(properties.len());
        for (name, mut prop) in properties {
            let ty = field_type(&name, &prop)?;
            let default = prop.get_mut("default").map(Json::take);
            let required = required.is_some_and(|keys| keys.iter().any(|key| key.as_str() == Some(name.as_str())));
            fields.push(Field { name, ty, required, default });
        }
        Ok(Self { fields })
    }

    // A policy uses the whole set of defaults only when it forms a valid submission.
    pub(super) fn defaults(self) -> Option<Map<String, Json>> {
        let mut object = Map::new();
        for Field { name, ty, required, default } in self.fields {
            let raw = default.as_ref().unwrap_or(&Json::Null);
            let value = match ty {
                FieldType::Boolean => Some(Json::Bool(raw.as_bool().unwrap_or(false))),
                FieldType::Enum { values } => values.into_iter().find(|value| Some(value) == default.as_ref()),
                FieldType::Multi { values } => {
                    let chosen: Vec<_> = values.into_iter().filter(|v| raw.as_array().is_some_and(|a| a.contains(v))).collect();
                    (!chosen.is_empty()).then_some(Json::Array(chosen))
                }
                _ => {
                    let text = match default.unwrap_or(Json::Null) {
                        Json::String(s) => s,
                        Json::Null => String::new(),
                        other => other.to_string(),
                    };
                    match ty {
                        _ if text.trim().is_empty() => None,
                        FieldType::Number => Some(Json::Number(Number::from_f64(text.trim().parse().ok()?)?)),
                        FieldType::Integer => Some(Json::from(text.trim().parse::<i64>().ok()?)),
                        _ => Some(Json::String(text)),
                    }
                }
            };
            if let Some(value) = value {
                object.insert(name, value);
            } else if required {
                return None;
            }
        }
        Some(object)
    }
}

fn unsupported(field: &str, ty: impl std::fmt::Display) -> String { format!("field `{field}` has unsupported type `{ty}`") }

fn choices(prop: &Json) -> Option<Vec<Json>> {
    if let Some(values) = prop.get("enum").and_then(Json::as_array) { return Some(values.clone()); }
    let items = prop.get("oneOf").or_else(|| prop.get("anyOf")).and_then(Json::as_array)?;
    if items.is_empty() { return None; }
    items.iter().map(|item| item.get("const").cloned()).collect()
}

fn field_type(name: &str, prop: &Json) -> Result<FieldType, String> {
    if let Some(values) = choices(prop) { return Ok(FieldType::Enum { values }); }
    if prop.get("type").and_then(Json::as_str) == Some("array")
        && let Some(values) = prop.get("items").and_then(choices)
    {
        return Ok(FieldType::Multi { values });
    }
    let ty = match prop.get("type") {
        None => "string",
        Some(Json::String(t)) => t.as_str(),
        Some(Json::Array(types)) => match types.iter().filter_map(Json::as_str).filter(|t| *t != "null").collect::<Vec<_>>()[..] {
            [t] => t,
            _ => return Err(unsupported(name, Json::Array(types.clone()))),
        },
        Some(other) => return Err(unsupported(name, other)),
    };
    Ok(match ty {
        "string" => FieldType::String,
        "number" => FieldType::Number,
        "integer" => FieldType::Integer,
        "boolean" => FieldType::Boolean,
        other => return Err(unsupported(name, other)),
    })
}

#[cfg(test)]
mod tests;
