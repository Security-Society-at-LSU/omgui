use crate::{DelegationSupport, LevelStatus, SessionConfig};
use omgui_base_api::delegation::AccessLevel;
use omgui_util_api::error::{Errc, Result};
#[cfg(any(test, feature = "testing"))]
use std::sync::{Arc, Mutex};
#[cfg(any(test, feature = "testing"))]
use omgui_util_api::LockExt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os { Linux, Windows, Macos, Other }

impl Os {
    pub fn current() -> Os {
        crate::platform::current_os()
    }
}

#[derive(Clone, Debug)]
pub struct Profile {
    pub harness: &'static str,
    pub agent: Option<&'static str>,
    pub os: Os,
    pub versions: Versions,
    pub target: &'static [AccessLevel],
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
pub const CODEX_TARGET: &[AccessLevel] = &[AccessLevel::ReadOnly, AccessLevel::Ask, AccessLevel::Full];
pub const OPENCODE_TARGET: &[AccessLevel] = CODEX_TARGET;

static SHIPPED: &[Profile] = &[
    Profile { harness: "claude-code", agent: None, os: Os::Linux, versions: Versions::Exact(std::borrow::Cow::Borrowed("2.1.346 (Claude Code)")), target: ALL, caller: true, auto_approval: false, usage: false, evidence: "#1147 (Linux)" },
    Profile { harness: "codex", agent: None, os: Os::Linux, versions: Versions::Exact(std::borrow::Cow::Borrowed("codex-cli 0.177.3")), target: CODEX_TARGET, caller: true, auto_approval: false, usage: false, evidence: "#1147 (Linux)" },
    Profile { harness: "antigravity", agent: None, os: Os::Linux, versions: Versions::Range { min: (1, 5, 25), below: (1, 6, 0) }, target: ALL, caller: true, auto_approval: true, usage: true, evidence: "#893 (Linux)" },
    Profile { harness: "antigravity", agent: None, os: Os::Windows, versions: Versions::Range { min: (1, 5, 25), below: (1, 6, 0) }, target: ALL, caller: true, auto_approval: true, usage: true, evidence: "#893 (Windows)" },
    Profile { harness: "antigravity", agent: None, os: Os::Macos, versions: Versions::Range { min: (1, 5, 25), below: (1, 6, 0) }, target: ALL, caller: true, auto_approval: true, usage: true, evidence: "#893 (MacOS)" },
    Profile { harness: "claude-code", agent: None, os: Os::Windows, versions: Versions::Exact(std::borrow::Cow::Borrowed("2.1.353 (Claude Code)")), target: ALL, caller: true, auto_approval: false, usage: false, evidence: "#1292 (Windows)" },
    Profile { harness: "codex", agent: None, os: Os::Windows, versions: Versions::Exact(std::borrow::Cow::Borrowed("codex-cli 0.179.0")), target: CODEX_TARGET, caller: true, auto_approval: false, usage: false, evidence: "#1292 (Windows)" },
    Profile { harness: "antigravity", agent: None, os: Os::Windows, versions: Versions::Exact(std::borrow::Cow::Borrowed("1.6.1")), target: &[AccessLevel::Edits, AccessLevel::Full], caller: true, auto_approval: true, usage: true, evidence: "#893/#1136 (Windows)" },
    Profile { harness: "antigravity", agent: None, os: Os::Windows, versions: Versions::Exact(std::borrow::Cow::Borrowed("1.6.4")), target: ALL, caller: true, auto_approval: true, usage: true, evidence: "#893/#1136 (Windows)" },
    Profile { harness: "antigravity", agent: None, os: Os::Linux, versions: Versions::Exact(std::borrow::Cow::Borrowed("1.6.4")), target: ALL, caller: true, auto_approval: true, usage: true, evidence: "#893 (Linux)" },
    Profile { harness: "antigravity", agent: None, os: Os::Macos, versions: Versions::Exact(std::borrow::Cow::Borrowed("1.6.4")), target: ALL, caller: true, auto_approval: true, usage: true, evidence: "#893 (MacOS)" },
    Profile { harness: "opencode", agent: None, os: Os::Windows, versions: Versions::Exact(std::borrow::Cow::Borrowed("1.19.6")), target: OPENCODE_TARGET, caller: true, auto_approval: false, usage: false, evidence: "#1295, #1448 (Windows)" },
    Profile { harness: "acp", agent: Some("opencode"), os: Os::Windows, versions: Versions::Exact(std::borrow::Cow::Borrowed("1.19.6")), target: &[AccessLevel::ReadOnly], caller: false, auto_approval: false, usage: false, evidence: "#1293 (Windows)" },
];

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

pub fn shipped(os: Os, harness: &str, agent: Option<&str>) -> impl Iterator<Item = &'static Profile> {
    SHIPPED.iter().filter(move |profile| profile.os == os && profile.harness == harness && profile.agent == agent)
}

pub fn unverified_caveat(harness: &str, version: &str) -> String {
    format!("{} {version} on {}: delegated enforcement not verified", display_harness(harness), display_os(Os::current()))
}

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

fn matched_profile(os: Os, harness: &str, agent: Option<&str>, version: &str) -> Option<Profile> {
    let matches = |profile: &Profile| match &profile.versions {
        Versions::Exact(line) => line.as_ref() == version,
        Versions::Range { min, below } => parse_version(version).is_some_and(|found| found >= *min && found < *below),
    };
    #[cfg(any(test, feature = "testing"))]
    if let Some(profile) = CANDIDATES.locked().iter()
        .rfind(|profile| profile.os == os && profile.harness == harness && profile.agent == agent)
        .filter(|profile| matches(profile))
    {
        return Some(Profile::clone(profile));
    }
    shipped(os, harness, agent).find(|profile| matches(profile)).cloned()
}

fn unqualified(os: Os, harness: &str, version: &str) -> String {
    let separator = if version.is_empty() { "" } else { " " };
    format!("{}{separator}{version} on {} has not been qualified for delegated access", display_harness(harness), display_os(os))
}

pub fn qualify_on(os: Os, harness: &str, agent: Option<&str>, version: &str) -> Qualification {
    let version = version.trim_end_matches(['\r', '\n']);
    if let Some(profile) = matched_profile(os, harness, agent, version) {
        return Qualification::Available(profile);
    }
    Qualification::Unavailable(unqualified(os, harness, version))
}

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

pub fn support(os: Os, harness: &str, agent: Option<&str>, version: Option<&str>, native: impl Fn(AccessLevel) -> Option<(String, AccessLevel)>) -> DelegationSupport {
    let version = version.unwrap_or_default().trim_end_matches(['\r', '\n']);
    if os == Os::Other || version.is_empty() {
        return DelegationSupport::unsupported(&unqualified(os, harness, ""));
    }
    let identified = match harness {
        "antigravity" => parse_version(version).is_some(),
        _ => omgui_exec::exec::parse_version(version).is_some(),
    };
    if !identified {
        return DelegationSupport::unsupported(&format!("Could not identify the {} version", display_harness(harness)));
    }
    let profile = matched_profile(os, harness, agent, version);
    let unlisted = std::cell::LazyCell::new(|| unqualified(os, harness, version));
    DelegationSupport(AccessLevel::ALL.map(|level| {
        if profile.as_ref().is_some_and(|profile| profile.target.contains(&level)) {
            return LevelStatus::Verified;
        }
        match native(level) {
            Some((caveat, effective)) => LevelStatus::Unverified { caveat, effective },
            None => LevelStatus::Unsupported { reason: (*unlisted).clone() },
        }
    }))
}

#[cfg(any(test, feature = "testing"))]
static CANDIDATES: Mutex<Vec<Arc<Profile>>> = Mutex::new(Vec::new());

#[cfg(any(test, feature = "testing"))]
pub struct CandidateGuard(Arc<Profile>);

#[cfg(any(test, feature = "testing"))]
impl Drop for CandidateGuard {
    fn drop(&mut self) {
        CANDIDATES.locked().retain(|profile| !Arc::ptr_eq(profile, &self.0));
    }
}

#[cfg(any(test, feature = "testing"))]
pub fn install_candidate(profile: Profile) -> CandidateGuard {
    let guard = CandidateGuard(Arc::new(profile));
    CANDIDATES.locked().push(guard.0.clone());
    guard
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
        let windows = |harness, version| qualify_on(Os::Windows, harness, None, version).available().map(|profile| profile.target);
        for (harness, linux, linux_target, win, win_target) in [
            ("claude-code", "2.1.346 (Claude Code)", ALL, "2.1.353 (Claude Code)", ALL),
            ("codex", "codex-cli 0.177.3", CODEX_TARGET, "codex-cli 0.179.0", CODEX_TARGET),
        ] {
            assert!(shipped(Os::Macos, harness, None).next().is_none());
            assert_eq!(shipped(Os::Linux, harness, None).next().unwrap().target, linux_target);
            assert_eq!(windows(harness, win), Some(win_target));
            assert!(matches!(qualify_on(Os::Windows, harness, None, linux), Qualification::Unavailable(reason) if reason.contains("Windows")));
        }
        assert_eq!(windows("antigravity", "1.6.1"), Some(&[AccessLevel::Edits, AccessLevel::Full][..]));
        assert_eq!(windows("antigravity", "1.6.4"), Some(ALL));
        let profile = qualify_on(Os::Windows, "antigravity", None, "1.6.4").available().cloned().expect("1.6.4 qualifies on Windows");
        assert!(profile.caller && profile.auto_approval && profile.usage);
        assert_eq!(profile.evidence, "#893/#1136 (Windows)");
        assert_eq!(windows("antigravity", "1.5.30"), Some(ALL), "the verified 1.5.x window still applies");
        for unlisted in ["1.6.0", "1.6.2", "1.6.3", "1.6.5", "1.6.4-beta", "1.06.4", "1.6.4.0", " 1.6.4", "1.6.4+build", ""] {
            assert!(windows("antigravity", unlisted).is_none(), "{unlisted:?}");
            assert!(matches!(qualify_on(Os::Windows, "antigravity", None, unlisted), Qualification::Unavailable(_)), "{unlisted:?}");
        }
        assert!(windows("antigravity", "1.6.1").is_some(), "the 1.6.1 row is unchanged");
        for os in [Os::Linux, Os::Macos] {
            assert_eq!(qualify_on(os, "antigravity", None, "1.6.4").available().map(|profile| profile.target), Some(ALL), "{os:?}");
            assert!(qualify_on(os, "antigravity", None, "1.6.1").available().is_none(), "1.6.1 is Windows-only, not {os:?}");
        }
    }

    #[test]
    fn opencode_rows_cover_one_version_and_never_qualify_acp_callers_or_other_agents() {
        let row = |os, harness, agent, version| qualify_on(os, harness, agent, version).available().map(|profile| (profile.target, profile.caller));
        assert_eq!(row(Os::Windows, "opencode", None, "1.19.6"), Some((OPENCODE_TARGET, true)));
        assert!(!OPENCODE_TARGET.contains(&AccessLevel::Edits), "Edits can create files through a link that leaves the project");
        assert_eq!(row(Os::Windows, "acp", Some("opencode"), "1.19.6"), Some((&[AccessLevel::ReadOnly][..], false)));
        for (harness, agent) in [("acp", None), ("acp", Some("gemini")), ("opencode", Some("opencode"))] {
            assert_eq!(row(Os::Windows, harness, agent, "1.19.6"), None, "{harness} {agent:?}");
        }
        for version in ["1.19.5", "1.19.7", "1.19.6-beta", "v1.19.6", ""] {
            assert_eq!(row(Os::Windows, "opencode", None, version), None, "{version:?}");
        }
        assert_eq!(row(Os::Macos, "opencode", None, "1.19.6"), None);
    }

    #[test]
    fn an_unknown_os_matches_no_profile() {
        for (harness, version) in [("antigravity", "1.5.25"), ("claude-code", "2.1.346 (Claude Code)"), ("codex", "codex-cli 0.177.3")] {
            assert!(shipped(Os::Other, harness, None).next().is_none());
            assert!(matches!(qualify_on(Os::Other, harness, None, version), Qualification::Unavailable(reason) if !reason.contains("Linux")));
        }
    }

    #[test]
    fn candidate_profiles_qualify_until_dropped() {
        let profile = || Profile {
            harness: "codex", agent: None, os: Os::Windows, versions: Versions::Exact("codex-cli 0.172.0".into()),
            target: CODEX_TARGET, caller: true, auto_approval: false, usage: false, evidence: "test",
        };
        assert!(matches!(qualify_on(Os::Windows, "codex", None, "codex-cli 0.172.0"), Qualification::Unavailable(_)));
        {
            let older = install_candidate(Profile { evidence: "older", ..profile() });
            let _guard = install_candidate(profile());
            drop(older);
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
        let unlisted = support(Os::Linux, "codex", None, Some("codex-cli 0.178.0"), caveat);
        assert_eq!(unlisted.status(ReadOnly), &LevelStatus::Unverified { caveat: "ReadOnly unverified".into(), effective: ReadOnly });
        assert!(!unlisted.admit(ReadOnly, false).unwrap_err().is_empty());
        assert_eq!(unlisted.admit(ReadOnly, true), Ok(Some("ReadOnly unverified".into())));
        assert_eq!(unlisted.status(Full), &LevelStatus::Unsupported { reason: "Codex codex-cli 0.178.0 on Linux has not been qualified for delegated access".into() });
        assert_eq!(unlisted.admit(Full, true).unwrap_err(), "Codex codex-cli 0.178.0 on Linux has not been qualified for delegated access");
        assert_eq!(unlisted.allowed(false), Vec::<AccessLevel>::new());
        assert_eq!(unlisted.allowed(true), vec![ReadOnly, Ask, Edits]);
        for (version, os) in [(None, Os::Linux), (Some(""), Os::Linux), (Some("not a version"), Os::Linux), (Some("codex-cli 0.178.0"), Os::Other)] {
            let result = support(os, "codex", None, version, |level| Some(("caveat".into(), level)));
            assert_eq!(result.allowed(true), Vec::<AccessLevel>::new(), "{version:?} {os:?}");
            assert!(result.admit(ReadOnly, true).is_err());
        }
    }
}
