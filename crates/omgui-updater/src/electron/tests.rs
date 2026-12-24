#[test]
#[ignore = "requires the local release archive produced by .github/ci/stage-release.sh"]
fn real_archive_is_accepted_by_the_updater() {
    let archive = std::env::var_os("OMGUI_TEST_RELEASE_ARCHIVE").unwrap();
    let output = tempfile::tempdir().unwrap();
    let payload = output.path().join("payload");
    crate::unpack::unpack(crate::model::ArchiveFormat::TarGz, std::path::Path::new(&archive), &payload).unwrap();
    let version = semver::Version::parse(env!("CARGO_PKG_VERSION")).unwrap();
    super::executable(&payload, &version).unwrap();
}

#[cfg(unix)]
#[test]
fn a_darwin_bundle_needs_every_inventoried_file_and_exact_framework_links() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let layout = super::darwin_layout();
    let version = semver::Version::parse("1.2.3").unwrap();
    let build = || {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join(&layout.bundle);
        for rel in layout.files.iter().chain(&layout.libraries).chain(&layout.executables) {
            let path = bundle.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"x").unwrap();
        }
        for rel in &layout.executables {
            std::fs::set_permissions(bundle.join(rel), std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::write(bundle.join("Contents/Resources/app/package.json"), r#"{"version":"1.2.3","main":"dist/main.cjs"}"#).unwrap();
        for (rel, target) in &layout.links {
            std::fs::create_dir_all(bundle.join(rel).parent().unwrap()).unwrap();
            symlink(target, bundle.join(rel)).unwrap();
        }
        (dir, bundle)
    };
    let (dir, bundle) = build();
    assert_eq!(
        super::darwin_executable(dir.path(), &version).unwrap(),
        dir.path().canonicalize().unwrap().join(&layout.bundle).join("Contents/MacOS/omgui"),
    );

    let link = bundle.join("Contents/Frameworks/Electron Framework.framework/Versions/Current");
    std::fs::remove_file(&link).unwrap();
    symlink("../../..", &link).unwrap();
    assert!(super::darwin_executable(dir.path(), &version).is_err(), "a retargeted framework link is refused");

    let (dir, bundle) = build();
    let link = bundle.join("Contents/Frameworks/Mantle.framework/Mantle");
    std::fs::remove_file(&link).unwrap();
    symlink("Versions/Current/Mantle/", &link).unwrap();
    assert!(super::darwin_executable(dir.path(), &version).is_err(), "a link target is compared exactly as written");

    let (dir, bundle) = build();
    std::fs::remove_file(bundle.join("Contents/MacOS/omgui-files")).unwrap();
    assert!(super::darwin_executable(dir.path(), &version).is_err(), "a missing helper is refused");

    let (dir, bundle) = build();
    std::fs::remove_file(bundle.join("Contents/Resources/app/dist/renderer/workspace.css")).unwrap();
    assert!(super::darwin_executable(dir.path(), &version).is_err(), "a missing renderer stylesheet is refused");

    let (dir, bundle) = build();
    std::fs::set_permissions(bundle.join("Contents/MacOS/omgui-netd"), std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(super::darwin_executable(dir.path(), &version).is_err(), "a helper without the execute bit is refused");

    let (dir, _bundle) = build();
    std::fs::write(dir.path().join("extra"), b"x").unwrap();
    assert!(super::darwin_executable(dir.path(), &version).is_err(), "anything beside the bundle is refused");
}
