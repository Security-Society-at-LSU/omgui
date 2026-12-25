pub fn v(s: &str) -> semver::Version {
    semver::Version::parse(s).unwrap()
}
