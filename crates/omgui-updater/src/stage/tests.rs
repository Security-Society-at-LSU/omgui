use super::*;
use crate::tests::support::v;

fn staged_tool(root: &Path, format: ArchiveFormat, archive: &[u8]) -> Staged {
    let artifacts = omgui_fs::testing::fixture_tree(root.join("artifact"));
    let artifact = omgui_fs::testing::fixture_file(artifacts.join("tool"), archive);
    unpack::unpack(format, &artifact, &root.join("payload")).unwrap();
    let manifest = StagedManifest {
        product: "tool".into(),
        version: v("1.0.0"),
        artifact_name: "tool".into(),
        sha256: hex::encode(Sha256::digest(archive)),
        size: archive.len() as u64,
        signature_name: None,
        attestation_name: None,
        format: Some(format),
    };
    Staged { dir: root.to_owned(), manifest }
}

fn tar_gz() -> Vec<u8> {
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()));
    let mut header = tar::Header::new_gnu();
    header.set_mode(0o644);
    header.set_size(7);
    tar.append_data(&mut header, "nested/file", &b"fixture"[..]).unwrap();
    tar.into_inner().unwrap().finish().unwrap()
}

#[test]
fn a_payload_is_compared_only_with_the_archive_bytes_that_were_authenticated() {
    for (format, archive) in [(ArchiveFormat::Raw, b"fixture".to_vec()), (ArchiveFormat::TarGz, tar_gz())] {
        let root = tempfile::tempdir().unwrap();
        let mut staged = staged_tool(root.path(), format, &archive);
        verify_payload(&staged).unwrap();
        staged.manifest.sha256 = hex::encode(Sha256::digest(b"the archive the proof covered"));
        let error = verify_payload(&staged).unwrap_err();
        assert_eq!(error.code, Errc::Corrupt, "{format:?} swapped after its proof was checked: {error}");
    }

    let root = tempfile::tempdir().unwrap();
    let padded = [tar_gz(), vec![0; 256 * 1024]].concat();
    verify_payload(&staged_tool(root.path(), ArchiveFormat::TarGz, &padded)).expect("bytes after the archive end are part of its digest");
}
