//! Evidence-backed delegation qualification registry: the single table every delegation gate reads.
use crate::{DelegationSupport, LevelStatus, SessionConfig};
use omgui_base_api::delegation::AccessLevel;
use omgui_util_api::error::{Errc, Result};
#[cfg(any(test, feature = "testing"))]
use std::sync::Mutex;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os { Linux, Windows, Macos, Other }

impl Os {
    pub const fn current() -> Os {
        if cfg!(target_os = "windows") { Os::Windows }
        else if cfg!(target_os = "macos") { Os::Macos }
        else if cfg!(target_os = "linux") { Os::Linux }
        else { Os::Other }
    }
}

/// One immutable, evidence-backed entry. Exact version line match unless a range is used (agy window).
#[derive(Clone, Debug)]
pub struct Profile {
    pub harness: &'static str,
    pub agent: Option<&'static str>,
    pub os: Os,
    pub versions: Versions,
    pub target: &'static [AccessLevel],
    /// Caller injection and native-mode ceilings are qualified separately from target grants.
    pub caller: bool,
    pub auto_approval: bool,
    pub usage: bool,
    pub evidence: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Versions {
    Exact(std::borrow::Cow<'static, str>),
    Range { min: (u64, u64, u64), below: (u64, u64, u64) },
}

#[derive(Clone, Debug)]
pub enum Qualification {
    Available(Profile),
    Unavailable(String),
}

impl Qualification {
    pub fn available(&self) -> Option<&Profile> { match self { Self::Available(profile) => Some(profile), Self::Unavailable(_) => None } }
    pub fn unavailable(&self) -> Option<&str> { match self { Self::Unavailable(reason) => Some(reason), Self::Available(_) => None } }
}

pub const ALL: &[AccessLevel] = &AccessLevel::ALL;
/// No Edits: through Codex 0.179.0 no approval policy auto-approves workspace edits while still asking for
/// in-workspace shell commands (`on-request` runs them unprompted; `granular` only gates escalation) (#1296).
pub const CODEX_TARGET: &[AccessLevel] = &[AccessLevel::ReadOnly, AccessLevel::Ask, AccessLevel::Full];

// caller is true for these rows because caller access was governed by interop settings and approval-mode
// ceilings before the registry existed; keep that behaviour when a consumer gates caller injection.
static SHIPPED: &[Profile] = &[
    Profile { harness: "claude-code", agent: None, os: Os::Linux, versions: Versions::Exact(std::borrow::Cow::Borrowed("2.1.346 (Claude Code)")), target: ALL, caller: true, auto_approval: false, usage: false, evidence: "#1147 (Linux)" },
    Profile { harness: "codex", agent: None, os: Os::Linux, versions: Versions::Exact(std::borrow::Cow::Borrowed("codex-cli 0.177.3")), target: CODEX_TARGET, caller: true, auto_approval: false, usage: false, evidence: "#1147 (Linux)" },
    Profile { harness: "antigravity", agent: None, os: Os::Linux, versions: Versions::Range { min: (1, 5, 25), below: (1, 6, 0) }, target: ALL, caller: true, auto_approval: true, usage: true, evidence: "#893 (Linux)" },
    Profile { harness: "antigravity", agent: None, os: Os::Windows, versions: Versions::Range { min: (1, 5, 25), below: (1, 6, 0) }, target: ALL, caller: true, auto_approval: true, usage: true, evidence: "#893 (Windows)" },
    Profile { harness: "antigravity", agent: None, os: Os::Macos, versions: Versions::Range { min: (1, 5, 25), below: (1, 6, 0) }, target: ALL, caller: true, auto_approval: true, usage: true, evidence: "#893 (MacOS)" },
    // Windows rows list only levels with passing live enforcement evidence (#1294 live run 5); other levels stay unverified.
    Profile { harness: "claude-code", agent: None, os: Os::Windows, versions: Versions::Exact(std::borrow::Cow::Borrowed("2.1.353 (Claude Code)")), target: WINDOWS_ASK_FULL, caller: true, auto_approval: false, usage: false, evidence: "#1292 (Windows)" },
    Profile { harness: "codex", agent: None, os: Os::Windows, versions: Versions::Exact(std::borrow::Cow::Borrowed("codex-cli 0.179.0")), target: &[AccessLevel::Full], caller: true, auto_approval: false, usage: false, evidence: "#1292 (Windows)" },
    Profile { harness: "antigravity", agent: None, os: Os::Windows, versions: Versions::Exact(std::borrow::Cow::Borrowed("1.6.1")), target: &[AccessLevel::Edits, AccessLevel::Full], caller: true, auto_approval: true, usage: true, evidence: "#893/#1136 (Windows)" },
];
const WINDOWS_ASK_FULL: &[AccessLevel] = &[AccessLevel::Ask, AccessLevel::Full];

fn display_harness(harness: &str) -> &str {
    match harness {
        "claude-code" => "Claude Code",
        "codex" => "Codex",
        "antigravity" => "Antigravity",
        "acp" => "ACP",
        "opencode" => "OpenCode",
        "omp" => "OMP",
        other => other,
    }
}

pub fn display_os(os: Os) -> &'static str {
    match os { Os::Linux => "Linux", Os::Windows => "Windows", Os::Macos => "MacOS", Os::Other => "an unrecognized OS" }
}

/// Shipped profiles for an exact `(os, harness, agent)` triple, any version.
pub fn shipped(os: Os, harness: &str, agent: Option<&str>) -> impl Iterator<Item = &'static Profile> {
    SHIPPED.iter().filter(move |profile| profile.os == os && profile.harness == harness && profile.agent == agent)
}

/// The unverified native delegation caveat for `harness` on the current OS.
pub fn unverified_caveat(harness: &str, version: &str) -> String {
    format!("{} {version} on {}: delegated enforcement not verified", display_harness(harness), display_os(Os::current()))
}

/// Exact admission for a prepared launch: returns the admitted caveat and refuses a changed status.
pub fn admit(support: &DelegationSupport, config: &SessionConfig, level: AccessLevel) -> Result<Option<String>> {
    let caveat = support.admit(level, config.allow_unverified)
        .map_err(|reason| omgui_util_api::error::err(Errc::Unsupported, format!("target_access_unsupported: {reason}")))?;
    if caveat != config.delegated_caveat {
        return omgui_util_api::error::fail(Errc::Unsupported, "target_access_unsupported: delegated access status changed");
    }
    Ok(caveat)
}

pub fn qualify(harness: &str, agent: Option<&str>, version: &str) -> Qualification {
    qualify_on(Os::current(), harness, agent, version)
}

/// Candidate-first, version-filtered profile match shared by `qualify_on` and `support`.
fn matched_profile(os: Os, harness: &str, agent: Option<&str>, version: &str) -> Option<Profile> {
    candidate(os, harness, agent)
        .filter(|profile| matches_version(&profile.versions, version))
        .or_else(|| shipped(os, harness, agent).find(|profile| matches_version(&profile.versions, version)).cloned())
}

pub fn qualify_on(os: Os, harness: &str, agent: Option<&str>, version: &str) -> Qualification {
    let version = version.trim_end_matches(['\r', '\n']);
    if let Some(profile) = matched_profile(os, harness, agent, version) {
        return Qualification::Available(profile);
    }
    let name = display_harness(harness);
    let os = display_os(os);
    Qualification::Unavailable(if version.is_empty() {
        format!("{name} on {os} has not been qualified for delegated access")
    } else {
        format!("{name} {version} on {os} has not been qualified for delegated access")
    })
}

fn matches_version(versions: &Versions, version: &str) -> bool {
    match versions {
        Versions::Exact(line) => line.as_ref() == version,
        Versions::Range { min, below } => parse_range_version(version).is_some_and(|found| found >= *min && found < *below),
    }
}

fn parse_range_version(version: &str) -> Option<(u64, u64, u64)> {
    parse_version(version)
}

#[cfg(any(test, feature = "testing"))]
static CANDIDATES: Mutex<Vec<(u64, Profile)>> = Mutex::new(Vec::new());
#[cfg(any(test, feature = "testing"))]
static NEXT_CANDIDATE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

#[cfg(any(test, feature = "testing"))]
fn candidate(os: Os, harness: &str, agent: Option<&str>) -> Option<Profile> {
    CANDIDATES.lock().unwrap_or_else(std::sync::PoisonError::into_inner).iter()
        .rev().find(|(_, profile)| profile.os == os && profile.harness == harness && profile.agent == agent)
        .map(|(_, profile)| profile.clone())
}

#[cfg(not(any(test, feature = "testing")))]
fn candidate(_: Os, _: &str, _: Option<&str>) -> Option<Profile> { None }

/// Whether a version line is a well-formed identity for `harness`.
fn parsed_version(harness: &str, version: &str) -> bool {
    if harness == "antigravity" {
        return parse_version(version).is_some();
    }
    omgui_exec::exec::parse_version(version).is_some()
}

/// Strict version parser shared with Antigravity's qualifying range (agy prefixes and +build metadata).
pub fn parse_version(version: &str) -> Option<(u64, u64, u64)> {
    let text = version.trim();
    let start = text.find(|c: char| c.is_ascii_digit())?;
    if !matches!(&text[..start], "" | "v" | "agy-" | "agy_" | "agy_acp_server_") { return None; }
    let (major, rest) = range_number(&text[start..])?;
    let (minor, rest) = range_number(rest.strip_prefix('.')?)?;
    let (patch, rest) = range_number(rest.strip_prefix('.')?)?;
    if let Some(build) = rest.strip_prefix('+') {
        if build.split('.').any(|part| part.is_empty() || !part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')) { return None; }
    } else if !rest.is_empty() { return None; }
    Some((major, minor, patch))
}

fn range_number(text: &str) -> Option<(u64, &str)> {
    let end = text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len());
    if end > 1 && text.starts_with('0') { return None; }
    Some((text[..end].parse().ok()?, &text[end..]))
}

/// Central builder: profile match => Verified for profile.target levels; `native(level)` returns Some((caveat, effective)) when the
/// harness has an implementable native mapping without evidence => Unverified{caveat, effective}; None => Unsupported{reason}.
pub fn support(os: Os, harness: &str, agent: Option<&str>, version: Option<&str>, native: impl Fn(AccessLevel) -> Option<(String, AccessLevel)>) -> DelegationSupport {
    if os == Os::Other {
        return DelegationSupport::unsupported(&format!("{} on {} has not been qualified for delegated access", display_harness(harness), display_os(os)));
    }
    let Some(version) = version.map(|version| version.trim_end_matches(['\r', '\n'])).filter(|version| !version.is_empty()) else {
        return DelegationSupport::unsupported(&format!("{} on {} has not been qualified for delegated access", display_harness(harness), display_os(os)));
    };
    if !parsed_version(harness, version) {
        return DelegationSupport::unsupported(&format!("Could not identify the {} version", display_harness(harness)));
    }
    let profile = matched_profile(os, harness, agent, version);
    let unlisted = format!("{} {} on {} has not been qualified for delegated access", display_harness(harness), version, display_os(os));
    DelegationSupport(AccessLevel::ALL.map(|level| {
        if profile.as_ref().is_some_and(|profile| profile.target.contains(&level)) {
            return LevelStatus::Verified;
        }
        match native(level) {
            Some((caveat, effective)) => LevelStatus::Unverified { caveat, effective },
            None => LevelStatus::Unsupported { reason: unlisted.clone() },
        }
    }))
}

/// Test/live-qualification only: register a candidate profile for the current process. The guard removes it on drop.
#[cfg(any(test, feature = "testing"))]
pub struct CandidateGuard(u64);

#[cfg(any(test, feature = "testing"))]
impl Drop for CandidateGuard {
    fn drop(&mut self) {
        CANDIDATES.lock().unwrap_or_else(std::sync::PoisonError::into_inner).retain(|(id, _)| *id != self.0);
    }
}

#[cfg(any(test, feature = "testing"))]
pub fn install_candidate(profile: Profile) -> CandidateGuard {
    let id = NEXT_CANDIDATE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    CANDIDATES.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push((id, profile));
    CandidateGuard(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_version_lines_only_match_after_trimming_crlf() {
        for (harness, line) in [("claude-code", "2.1.346 (Claude Code)"), ("codex", "codex-cli 0.177.3")] {
            assert!(matches!(qualify_on(Os::Linux, harness, None, &format!("{line}\r\n")), Qualification::Available(_)));
            for malformed in ["".to_owned(), format!("{line}-beta"), format!("warning\n{line}"), format!("v{line}"), format!("{line}1")] {
                assert!(matches!(qualify_on(Os::Linux, harness, None, &malformed), Qualification::Unavailable(reason) if !reason.is_empty()));
            }
        }
        assert!(matches!(qualify_on(Os::Linux, "codex", None, "codex-cli 0.178.0"), Qualification::Unavailable(_)));
        assert!(matches!(qualify_on(Os::Linux, "codex", None, "2.1.346 (Claude Code)"), Qualification::Unavailable(_)));
        assert!(matches!(qualify_on(Os::Linux, "antigravity", None, "2.1.346 (Claude Code)"), Qualification::Unavailable(_)));
    }

    #[test]
    fn agy_range_boundaries() {
        for (version, available) in [("1.5.24", false), ("1.5.25", true), ("1.5.99", true), ("1.6.0", false), ("not-a-version", false)] {
            let qualification = qualify_on(Os::Windows, "antigravity", None, version);
            assert_eq!(matches!(qualification, Qualification::Available(_)), available, "{version}");
            if let Qualification::Available(profile) = qualification {
                assert!(profile.auto_approval && profile.usage && profile.target == ALL, "{version}");
            }
        }
    }

    #[test]
    fn native_cli_profiles_match_their_exact_platform_and_version() {
        assert!(shipped(Os::Macos, "claude-code", None).next().is_none());
        assert!(shipped(Os::Macos, "codex", None).next().is_none());
        assert_eq!(shipped(Os::Linux, "claude-code", None).next().unwrap().target, ALL);
        assert_eq!(shipped(Os::Linux, "codex", None).next().unwrap().target, CODEX_TARGET);
        let windows = |harness, version| qualify_on(Os::Windows, harness, None, version).available().map(|profile| profile.target);
        assert_eq!(windows("claude-code", "2.1.353 (Claude Code)"), Some(WINDOWS_ASK_FULL));
        assert_eq!(windows("codex", "codex-cli 0.179.0"), Some(&[AccessLevel::Full][..]));
        assert_eq!(windows("antigravity", "1.6.1"), Some(&[AccessLevel::Edits, AccessLevel::Full][..]));
        assert_eq!(windows("antigravity", "1.5.30"), Some(ALL), "the verified 1.5.x window still applies");
        assert!(windows("antigravity", "1.6.0").is_none() && windows("antigravity", "1.6.2").is_none());
        assert!(matches!(qualify_on(Os::Windows, "claude-code", None, "2.1.346 (Claude Code)"), Qualification::Unavailable(reason) if reason.contains("Windows")));
        assert!(matches!(qualify_on(Os::Windows, "codex", None, "codex-cli 0.177.3"), Qualification::Unavailable(reason) if reason.contains("Windows")));
    }

    #[test]
    fn an_unknown_os_matches_no_profile() {
        assert!(shipped(Os::Other, "antigravity", None).next().is_none());
        assert!(shipped(Os::Other, "claude-code", None).next().is_none());
        assert!(shipped(Os::Other, "codex", None).next().is_none());
        assert!(matches!(qualify_on(Os::Other, "codex", None, "codex-cli 0.177.3"), Qualification::Unavailable(reason) if !reason.contains("Linux")));
        assert!(matches!(qualify_on(Os::Other, "antigravity", None, "1.5.25"), Qualification::Unavailable(_)));
    }

    #[test]
    fn candidate_profiles_qualify_until_dropped() {
        let profile = || Profile {
            harness: "codex", agent: None, os: Os::Windows, versions: Versions::Exact("codex-cli 0.172.0".into()),
            target: CODEX_TARGET, caller: true, auto_approval: false, usage: false, evidence: "test",
        };
        assert!(matches!(qualify_on(Os::Windows, "codex", None, "codex-cli 0.172.0"), Qualification::Unavailable(_)));
        {
            let _guard = install_candidate(profile());
            let Qualification::Available(profile) = qualify_on(Os::Windows, "codex", None, "codex-cli 0.172.0\r\n") else { panic!("candidate must qualify") };
            assert_eq!(profile.evidence, "test");
            assert_eq!(qualify_on(Os::Windows, "codex", None, "codex-cli 0.173.0").unavailable(),
                Some("Codex codex-cli 0.173.0 on Windows has not been qualified for delegated access"));
        }
        assert!(matches!(qualify_on(Os::Windows, "codex", None, "codex-cli 0.172.0"), Qualification::Unavailable(_)));
        assert_eq!(qualify_on(Os::Linux, "codex", None, "codex-cli 0.177.3").unavailable(), None);
    }
}

#[cfg(test)]
mod support_tests {
    use super::*;

    #[test]
    fn support_never_rounds_down_and_marks_native_mappings_unverified() {
        use omgui_base_api::delegation::AccessLevel::*;
        let caveat = |level: AccessLevel| (level != Full).then(|| (format!("{level:?} unverified"), level));
        let listed = support(Os::Linux, "codex", None, Some("codex-cli 0.177.3"), caveat);
        assert_eq!(listed.status(ReadOnly), &LevelStatus::Verified);
        assert_eq!(listed.status(Ask), &LevelStatus::Verified);
        assert_eq!(listed.status(Edits), &LevelStatus::Unverified { caveat: "Edits unverified".into(), effective: Edits }, "levels outside profile.target use the native mapping");
        assert_eq!(listed.status(Full), &LevelStatus::Verified);
        // Unlisted valid version => Unverified where a native mapping exists, no rounding down.
        let unlisted = support(Os::Linux, "codex", None, Some("codex-cli 0.178.0"), caveat);
        assert_eq!(unlisted.status(ReadOnly), &LevelStatus::Unverified { caveat: "ReadOnly unverified".into(), effective: ReadOnly });
        assert!(!unlisted.admit(ReadOnly, false).unwrap_err().is_empty());
        assert_eq!(unlisted.admit(ReadOnly, true), Ok(Some("ReadOnly unverified".into())));
        assert_eq!(unlisted.status(Full), &LevelStatus::Unsupported { reason: "Codex codex-cli 0.178.0 on Linux has not been qualified for delegated access".into() });
        assert_eq!(unlisted.admit(Full, true).unwrap_err(), "Codex codex-cli 0.178.0 on Linux has not been qualified for delegated access");
        assert_eq!(unlisted.allowed(false), Vec::<AccessLevel>::new());
        assert_eq!(unlisted.allowed(true), vec![ReadOnly, Ask, Edits]);
        // Failed/malformed/unknown identities are Unsupported without consulting native coverage.
        for (version, os) in [(None, Os::Linux), (Some(""), Os::Linux), (Some("not a version"), Os::Linux), (Some("codex-cli 0.178.0"), Os::Other)] {
            let result = support(os, "codex", None, version, |level| Some(("caveat".into(), level)));
            assert_eq!(result.allowed(true), Vec::<AccessLevel>::new(), "{version:?} {os:?}");
            assert!(result.admit(ReadOnly, true).is_err());
        }
    }
}
