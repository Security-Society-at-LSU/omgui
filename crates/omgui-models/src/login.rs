use serde::Serialize;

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

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Removal {
    Listed,
    // Only the command capability is public. The method revalidates sign-out.
    Command(#[serde(skip)] omgui_account_api::SignInMethod),
    Unsupported,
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Credential {
    #[serde(skip)]
    pub id: Option<i64>,
    pub label: String,
    pub detail: String,
    pub active: bool,
}
