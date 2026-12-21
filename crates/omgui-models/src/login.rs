use serde::{Serialize, Serializer};

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize)]
pub struct ProviderKey { pub harness: String, pub provider: String }

impl ProviderKey {
    pub fn new(harness: impl Into<String>, provider: impl Into<String>) -> Self { Self { harness: harness.into(), provider: provider.into() } }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Auth {
    Login { signed_in: bool, account: Option<String> },
    ApiKey { configured_via: Option<String>, instructions: String },
    Unavailable { reason: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Removal { Listed, Command(omgui_account_api::SignInMethod), Unsupported }

// The sign-in method is private state used to revalidate a sign-out.
impl Serialize for Removal {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(match self {
            Self::Listed => "listed",
            Self::Command(_) => "command",
            Self::Unsupported => "unsupported",
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderEntry {
    pub key: ProviderKey,
    pub name: String,
    pub harness_name: String,
    pub removal: Removal,
    pub auth: Auth,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Credential {
    pub id: Option<i64>,
    pub label: String,
    pub detail: String,
    pub active: bool,
}
