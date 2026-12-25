use super::*;

const UV_BUNDLE: &[u8] = include_bytes!("../../tests/fixtures/uv-provenance.sigstore.json");
const UV_TARBALL: &str = "0bc2e0afabc7791518b20545e54bc5dec8c401b4063ce4b5060133a73210f8ee";
const NIGHTLY_BUNDLE: &[u8] = include_bytes!("../../tests/fixtures/omgui-nightly.sigstore.json");
const NIGHTLY_TARBALL: &str = "dd46ebb3d84ea716a6f1e877569540d1cbaf4f028340c189faa4e2e03ad63cfc";

fn uv_release() -> Attester { Attester::github_workflow("astral-sh/uv", "release.yml", "refs/heads/main") }

#[test]
fn accepts_a_real_github_provenance_attestation() {
    verify(UV_BUNDLE, UV_TARBALL, &[Attester::github_workflow("o/r", "nightly.yml", "refs/heads/main"), uv_release()]).unwrap();
}

#[test]
fn rejects_another_workflow_ref_or_artifact() {
    assert!(verify(UV_BUNDLE, UV_TARBALL, &[Attester::github_workflow("astral-sh/uv", "release.yml", "refs/heads/evil")]).is_err());
    assert!(verify(UV_BUNDLE, UV_TARBALL, &[Attester { issuer: "https://accounts.google.com".into(), ..uv_release() }]).is_err());
    assert!(verify(UV_BUNDLE, &"0".repeat(64), &[uv_release()]).is_err(), "an artifact the statement doesn't name");
    assert!(verify(UV_BUNDLE, UV_TARBALL, &[]).is_err());
}

#[test]
fn rejects_a_tampered_bundle() {
    let mut bundle: serde_json::Value = serde_json::from_slice(UV_BUNDLE).unwrap();
    let payload = bundle["dsseEnvelope"]["payload"].as_str().unwrap().replacen('e', "f", 1);
    bundle["dsseEnvelope"]["payload"] = payload.into();
    assert!(verify(&serde_json::to_vec(&bundle).unwrap(), UV_TARBALL, &[uv_release()]).is_err());
}

fn omgui_nightly() -> Attester { Attester::github_repository(OMGUI_REPOSITORY_ID, "nightly.yml", "refs/heads/main") }

#[test]
fn the_repository_id_trusts_a_nightly_signed_before_the_repository_moved() {
    verify(NIGHTLY_BUNDLE, NIGHTLY_TARBALL, &[omgui_nightly()]).unwrap();
    assert!(verify(NIGHTLY_BUNDLE, NIGHTLY_TARBALL, &[Attester::github_workflow("Security-Society-at-LSU/omgui", "nightly.yml", "refs/heads/main")]).is_err(),
        "an exact name match still names the old owner");
}

const RENAME_CUTOFF: i64 = 1_797_552_000;
const NIGHTLY_ISSUED: i64 = 1_797_400_381;

fn historical(repo: &str, issued_unix: i64) -> std::result::Result<(), String> {
    check_historical_repository(HISTORICAL_REPOSITORIES, repo, issued_unix)
}

#[test]
fn a_real_certificate_is_held_to_its_repository_cutoff() {
    let bundle: Bundle = serde_json::from_slice(NIGHTLY_BUNDLE).unwrap();
    let digest = Sha256Hash::from_hex(NIGHTLY_TARBALL).unwrap();
    let root = TrustedRoot::from_json(SIGSTORE_PRODUCTION_TRUSTED_ROOT).unwrap();
    let check = |cutoff| omgui_nightly().check(digest, &bundle, &root, &[("MrGreenGaming14/omgui", cutoff)]);
    check(Some(NIGHTLY_ISSUED + 1)).unwrap();
    assert!(check(Some(NIGHTLY_ISSUED)).unwrap_err().contains("rename cutoff"));
    assert!(check(None).unwrap_err().contains("retired"));
}

#[test]
fn the_repository_id_rejects_the_old_name_at_and_after_the_rename_cutoff() {
    historical("MrGreenGaming14/omgui", RENAME_CUTOFF - 1).unwrap();
    for issued in [RENAME_CUTOFF, RENAME_CUTOFF + 1, RENAME_CUTOFF + 86_400] {
        let error = historical("MrGreenGaming14/omgui", issued).unwrap_err();
        assert!(error.contains("MrGreenGaming14/omgui") && error.contains("rename cutoff"), "{error}");
    }
}

#[test]
fn the_repository_id_rejects_the_retired_name_at_any_time() {
    for issued in [0, RENAME_CUTOFF - 1, RENAME_CUTOFF, i64::MAX] {
        let error = historical("MrGreenGaming14/omp-gui", issued).unwrap_err();
        assert!(error.contains("MrGreenGaming14/omp-gui") && error.contains("retired"), "{error}");
    }
}

#[test]
fn the_repository_id_accepts_the_current_and_unknown_names_at_any_time() {
    for repo in ["Security-Society-at-LSU/omgui", "FutureOwner/omgui"] {
        for issued in [0, RENAME_CUTOFF - 1, RENAME_CUTOFF, RENAME_CUTOFF + 86_400, i64::MAX] {
            historical(repo, issued).unwrap();
        }
    }
}

#[test]
fn the_repository_id_historical_name_rules_ignore_case() {
    assert!(historical("mrgreengaming14/omgui", RENAME_CUTOFF).is_err());
    assert!(historical("MRGREENGAMING14/OMGUI", RENAME_CUTOFF).is_err());
    assert!(historical("mrgreengaming14/omp-gui", 0).is_err());
    assert!(historical("MrGreenGaming14/OMGUI", RENAME_CUTOFF - 1).is_ok());
}

#[test]
fn the_repository_id_rejects_other_repositories_workflows_and_refs() {
    let error = verify(NIGHTLY_BUNDLE, NIGHTLY_TARBALL, &[Attester::github_repository("1", "nightly.yml", "refs/heads/main")]).unwrap_err();
    assert!(error.message.contains("another repository (1463545861)"), "{error}");
    assert!(verify(NIGHTLY_BUNDLE, NIGHTLY_TARBALL, &[Attester::github_repository(OMGUI_REPOSITORY_ID, "release.yml", "refs/heads/main")]).is_err());
    assert!(verify(NIGHTLY_BUNDLE, NIGHTLY_TARBALL, &[Attester::github_repository(OMGUI_REPOSITORY_ID, "nightly.yml", "refs/heads/evil")]).is_err());
    assert!(verify(NIGHTLY_BUNDLE, NIGHTLY_TARBALL, &[Attester { issuer: "https://accounts.google.com".into(), ..omgui_nightly() }]).is_err());
    assert!(verify(NIGHTLY_BUNDLE, &"0".repeat(64), &[omgui_nightly()]).is_err());
    assert!(verify(UV_BUNDLE, UV_TARBALL, &[omgui_nightly()]).is_err(), "another project's valid provenance");
}

