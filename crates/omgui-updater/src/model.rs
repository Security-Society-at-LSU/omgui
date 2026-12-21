use semver::Version;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "harness", rename_all = "lowercase")]
pub enum ProductKind {
    App,
    Omp,
    Harness(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "algorithm", content = "hex", rename_all = "lowercase")]
pub enum Checksum {
    Sha256(String),
    Sha512(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchiveFormat {
    TarGz,
    Zip,
    NpmTarball,
    Raw,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artifact {
    pub name: String,
    pub url: String,
    pub size: Option<u64>,
    pub checksum: Option<Checksum>,
    pub format: ArchiveFormat,
    pub signature_url: Option<String>,
    #[serde(default)]
    pub attestation_url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    pub product: String,
    pub version: Version,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub published_at: Option<String>,
    pub artifact: Option<Artifact>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RateLimit {
    pub remaining: u64,
    pub reset_unix: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldUpdate {
    pub version: Version,
    pub report: GateReport,
    pub held_at_unix: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Active {
    pub current: Version,
    pub previous: Option<Version>,
    #[serde(default)]
    pub restored_from: Option<Version>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstalledStatus {
    Unknown,
    Running,
    Managed(PathBuf),
    System(PathBuf),
    Missing(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SignatureStatus {
    Attested,
    Signed,
    Unsigned,
    NothingTrusted,
    Rejected(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProductStatus {
    pub id: String,
    pub label: String,
    pub kind: ProductKind,
    pub source: String,
    pub current: Option<Version>,
    pub installed: InstalledStatus,
    pub offer: Option<Release>,
    pub newest: Option<Version>,
    pub changelog: String,
    pub last_check_unix: Option<u64>,
    pub staged: Vec<Version>,
    pub report: Option<GateReport>,
    pub held: Option<HeldUpdate>,
    pub pending_swap: Option<Version>,
    pub signature: Option<SignatureStatus>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Overview {
    pub products: Vec<ProductStatus>,
    pub github_rate_limit: Option<RateLimit>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateCheck {
    ToolSchemas,
    SessionFormat,
    ConfigSchema,
    RpcProtocol,
    ContractTests,
    Changelog,
}

impl GateCheck {
    pub fn label(self) -> &'static str {
        match self {
            Self::ToolSchemas => "Tool schemas",
            Self::SessionFormat => "Session format version",
            Self::ConfigSchema => "Config schema",
            Self::RpcProtocol => "RPC protocol version",
            Self::ContractTests => "Adapter contract tests",
            Self::Changelog => "Changelog",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Pass,
    Harmful,
    Unrun,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckResult {
    pub check: GateCheck,
    pub verdict: Verdict,
    pub details: Vec<String>,
}

impl CheckResult {
    pub fn pass(check: GateCheck, details: Vec<String>) -> Self {
        Self { check, verdict: Verdict::Pass, details }
    }

    pub fn harmful(check: GateCheck, details: Vec<String>) -> Self {
        Self { check, verdict: Verdict::Harmful, details }
    }

    pub fn flag(check: GateCheck, details: Vec<String>) -> Self {
        if details.is_empty() { Self::pass(check, details) } else { Self::harmful(check, details) }
    }

    pub fn failed_to_run(check: GateCheck, error: impl fmt::Display) -> Self {
        Self { check, verdict: Verdict::Unrun, details: vec![format!("check could not run: {error}")] }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateReport {
    pub product: String,
    pub from: Version,
    pub to: Version,
    pub checks: Vec<CheckResult>,
    #[serde(default)]
    pub gated_by: Option<Version>,
}

impl GateReport {
    pub fn is_clean(&self) -> bool {
        self.checks.iter().all(|c| c.verdict == Verdict::Pass)
    }

    pub fn harmful(&self) -> impl Iterator<Item = &CheckResult> {
        self.checks.iter().filter(|c| c.verdict == Verdict::Harmful)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HoldChoice {
    UpdateAnyway,
    PinCurrent,
    Wait,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Standing {
    Current,
    Behind { majors: u64, minors: u64, patches: u64 },
    Ahead,
    Unknown,
}
