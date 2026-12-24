use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(untagged)]
pub enum McpTransport {
    Stdio {
        command: String,
        #[serde(skip_serializing_if = "Vec::is_empty")] args: Vec<String>,
        #[serde(skip_serializing_if = "BTreeMap::is_empty")] env: BTreeMap<String, String>,
    },
    Http {
        url: String,
        #[serde(skip_serializing_if = "BTreeMap::is_empty")] headers: BTreeMap<String, String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpServerSpec {
    pub name: String,
    pub transport: McpTransport,
}
