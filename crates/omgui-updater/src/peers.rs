use crate::model::Standing;
use semver::Version;
use std::cmp::Ordering;

pub fn parse_version(v: &str) -> Result<Version, semver::Error> {
    Version::parse(v.trim_start_matches('v'))
}
pub fn standing(local: &Version, peer: Option<&Version>) -> Standing {
    let Some(peer) = peer else { return Standing::Unknown };
    match peer.cmp_precedence(local) {
        Ordering::Equal => Standing::Current,
        Ordering::Greater => Standing::Ahead,
        Ordering::Less if peer.major != local.major => Standing::Behind { majors: local.major - peer.major, minors: 0, patches: 0 },
        Ordering::Less if peer.minor != local.minor => Standing::Behind { majors: 0, minors: local.minor - peer.minor, patches: 0 },
        Ordering::Less => Standing::Behind { majors: 0, minors: 0, patches: local.patch - peer.patch },
    }
}
