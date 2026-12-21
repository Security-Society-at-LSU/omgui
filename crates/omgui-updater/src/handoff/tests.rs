use super::*;
use crate::model::ArchiveFormat;
use crate::stage::{MANIFEST_FILE, StagedManifest};
use omgui_fs::write_json_atomic;
use sha2::{Digest, Sha256};

use crate::tests::support::{archive, v};

fn stage_active(root: &Path, version: &str, with_exe: bool) {
    let dir = stage::product_dir(root, APP).join(version);
    let payload = dir.join("payload");
    let artifacts = dir.join("artifact");
    std::fs::create_dir_all(&payload).unwrap();
    std::fs::create_dir_all(&artifacts).unwrap();
    let archive = archive(|add| {
        if with_exe {
            let name = format!("omgui{}", std::env::consts::EXE_SUFFIX);
            let path = payload.join(&name);
            add(&name, b"fixture", 0o755);
            std::fs::write(&path, b"fixture").unwrap();
            crate::platform::set_mode(&path, 0o755).unwrap();
        }
    });
    let artifact_name = "omgui-linux-x64.tar.gz";
    std::fs::write(artifacts.join(artifact_name), &archive).unwrap();
    let manifest = StagedManifest {
        product: APP.into(),
        version: v(version),
        artifact_name: artifact_name.into(),
        sha256: hex::encode(Sha256::digest(&archive)),
        size: archive.len() as u64,
        signature_name: None,
        attestation_name: None,
        format: Some(ArchiveFormat::TarGz),
    };
    write_json_atomic(&dir.join(MANIFEST_FILE), &manifest).unwrap();
    let active = Active { current: v(version), previous: Some(v("0.1.0")), restored_from: None };
    write_json_atomic(&stage::product_dir(root, APP).join("active.json"), &active).unwrap();
}

#[test]
fn hands_off_only_to_a_newer_staged_app_build() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    assert_eq!(app_handoff(root, &v("0.1.0")), None, "nothing swapped in");

    stage_active(root, "0.1.1-nightly.7", true);
    let exe = app_handoff(root, &v("0.1.0")).expect("a newer nightly is active");
    assert!(exe.ends_with(format!("0.1.1-nightly.7/payload/omgui{}", std::env::consts::EXE_SUFFIX)), "{}", exe.display());
    assert_eq!(app_handoff(root, &v("0.1.1-nightly.7")), None, "the active build is the one running");
    assert_eq!(app_handoff(root, &v("0.1.1")), None, "a newer build installed by hand wins");

    stage_active(root, "0.1.1-nightly.8", false);
    assert_eq!(app_handoff(root, &v("0.1.0")), None, "a payload without the app executable");
}

#[test]
fn rejects_a_tampered_or_incomplete_staged_payload() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    stage_active(root, "0.1.1-nightly.9", true);
    let exe = app_handoff(root, &v("0.1.0")).expect("the staged build starts");
    std::fs::write(&exe, b"tampered").unwrap();
    assert_eq!(app_handoff(root, &v("0.1.0")), None, "a rewritten executable is not launched");
    let extra = exe.parent().unwrap().join("injected");
    std::fs::write(&extra, b"void 0").unwrap();
    assert_eq!(app_handoff(root, &v("0.1.0")), None, "an extra payload file is not launched");

    stage_active(root, "0.1.1-nightly.10", true);
    let artifact = stage::product_dir(root, APP).join("0.1.1-nightly.10/artifact/omgui-linux-x64.tar.gz");
    std::fs::write(&artifact, b"replaced").unwrap();
    assert_eq!(app_handoff(root, &v("0.1.0")), None, "an archive that does not match the manifest is not launched");
    std::fs::remove_file(&artifact).unwrap();
    assert_eq!(app_handoff(root, &v("0.1.0")), None, "a missing archive is not launched");
}
