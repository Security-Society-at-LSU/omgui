use super::*;

fn archive(version: &str) -> Vec<u8> {
    super::archive(|add| {
        for name in ["omgui", "omgui-bridge", "omgui-netd", "omgui-sandbox-stub"] {
            add(&format!("{name}{}", std::env::consts::EXE_SUFFIX), b"fixture", 0o755);
        }
        #[cfg(target_os = "linux")]
        for name in ["chrome-sandbox", "chrome_crashpad_handler"] {
            add(name, b"fixture", 0o755);
        }
        #[cfg(windows)]
        add("chrome_elf.dll", b"fixture", 0o644);
        for name in [
            "icudtl.dat", "resources.pak", "locales/en-US.pak",
            "resources/app/dist/main.cjs", "resources/app/dist/preload.cjs", "resources/app/dist/renderer/index.html",
            "resources/app/dist/renderer/index.js", "resources/app/native/omgui_app.node",
            "resources/app/dist/web/index.html", "resources/app/dist/web/index.js", "resources/app/dist/web/index.css",
            "resources/app/dist/web/manifest.webmanifest", "resources/app/dist/web/icon-192.png", "resources/app/dist/web/icon-512.png",
        ] {
            add(name, b"fixture", 0o644);
        }
        let manifest = json!({"version": version, "main": "dist/main.cjs"}).to_string();
        add("resources/app/package.json", manifest.as_bytes(), 0o644);
    })
}

#[tokio::test]
async fn electron_update_authenticates_stages_and_hands_off_without_replacing_the_launcher() {
    let (site, updater) = fixture("electron-updates", &[]).await;
    let config = updater.config();
    let stranger = SigningKey::from_bytes(&[9; 32]);
    for (version, key, expected) in [("2.0.0", &stranger, Errc::PermissionDenied), ("3.0.0", &site.key, Errc::Corrupt)] {
        site.publish("app", version, "", key, (".tar.gz", archive("2.0.0")), None);
        updater.check("app").await.unwrap();
        assert_eq!(updater.stage_electron_app(&v(version)).await.unwrap_err().code, expected, "release {version}");
    }
    assert!(updater.overview().products[0].staged.is_empty());

    stage_electron(&site, &updater, "4.0.0").await;
    assert!(updater.electron_handoff().unwrap().is_none(), "download is not activation");
    let exe = updater.install_electron_app(&v("4.0.0")).await.unwrap();
    assert!(exe.starts_with(omgui_exec::paths::canonicalize(&config.root).unwrap()));
    assert_eq!(Updater::open(config.clone()).unwrap().electron_handoff().unwrap(), Some(exe));
    assert!(running(config, "4.0.0").electron_handoff().unwrap().is_none(), "the active build must not relaunch itself");

    let mut config = config.clone();
    config.root = site.dir.path().join("updates");
    let legacy = Updater::open(config).unwrap();
    stage(&legacy, "app").await;
    let turns = TurnGate::default();
    legacy.gate("app").await.unwrap();
    legacy.swap("app", &turns).await.unwrap();
    let target = legacy.electron_handoff().unwrap().expect("the swapped-in build hands off");
    assert!(target.parent().unwrap().join("resources/app/package.json").is_file());
}

async fn fixture(store: &str, installed: &[&str]) -> (Site, Updater) {
    let site = Site::serve().await;
    let mut app = product("app", ProductKind::App, Installed::Running(v("1.0.0")), Gates::None);
    app.asset = Some("app-{version}.tar.gz".into());
    app.executable = Some(format!("omgui{}", std::env::consts::EXE_SUFFIX));
    let mut config = site.config(store, vec![app]);
    config.trusted_keys = vec![site.key.verifying_key()];
    let updater = Updater::open(config).unwrap();
    for version in installed {
        install_electron(&site, &updater, version).await;
    }
    (site, updater)
}

async fn stage_electron(site: &Site, updater: &Updater, version: &str) {
    site.publish("app", version, "", &site.key, (".tar.gz", archive(version)), None);
    updater.check("app").await.unwrap();
    assert_eq!(updater.stage_electron_app(&v(version)).await.unwrap(), v(version));
}

async fn install_electron(site: &Site, updater: &Updater, version: &str) {
    stage_electron(site, updater, version).await;
    updater.install_electron_app(&v(version)).await.unwrap();
}

fn running(config: &UpdaterConfig, version: &str) -> Updater {
    let mut config = config.clone();
    config.products[0].installed = Installed::Running(v(version));
    Updater::open(config).unwrap()
}

fn active_of(config: &UpdaterConfig) -> Option<omgui_updater::model::Active> {
    omgui_fs::read_json(&config.root.join("versions/app/active.json")).unwrap()
}

async fn check_damaged_proof(signature: &Path, refused: impl AsyncFn(Errc, &'static str)) {
    let saved = std::fs::read(signature).unwrap();
    std::fs::remove_file(signature).unwrap();
    refused(Errc::NotFound, "a missing proof").await;
    std::fs::write(signature, b"not a signature").unwrap();
    refused(Errc::PermissionDenied, "an altered proof").await;
    std::fs::write(signature, saved).unwrap();
}

async fn check_damaged_install(config: &UpdaterConfig, refused: impl AsyncFn(Errc, &'static str)) {
    let staged = config.root.join("versions/app/2.0.0");
    let payload = staged.join("payload");
    let exe = payload.join(format!("omgui{}", std::env::consts::EXE_SUFFIX));
    let archive = staged.join("artifact/app-2.0.0.tar.gz");
    type Rewrite = fn(&[u8]) -> Vec<u8>;
    let cases: [(PathBuf, Option<Rewrite>, &str); 5] = [
        (payload.join("resources/app/package.json"), None, "a missing manifest file"),
        (payload.join("resources/app/native/omgui_app.node"), Some(|_| b"tampered addon".to_vec()), "a rewritten addon"),
        (exe, Some(|data| vec![b'f'; data.len()]), "a rewritten executable"),
        (archive.clone(), Some(|data| [data, &[0]].concat()), "a changed archive"),
        (archive, None, "a missing archive"),
    ];
    for (path, rewrite, what) in cases {
        let saved = std::fs::read(&path).unwrap();
        match rewrite {
            Some(rewrite) => std::fs::write(&path, rewrite(&saved)).unwrap(),
            None => std::fs::remove_file(&path).unwrap(),
        }
        refused(Errc::Corrupt, what).await;
        std::fs::write(&path, saved).unwrap();
    }

    let extra = omgui_fs::testing::fixture_file(payload.join("resources/app/dist/renderer/injected.js"), b"void 0");
    refused(Errc::Corrupt, "an extra payload file").await;
    std::fs::remove_file(&extra).unwrap();

    check_damaged_proof(&staged.join("artifact/app-2.0.0.tar.gz.sig"), &refused).await;
}

#[tokio::test]
async fn restore_returns_the_previous_managed_build_once_and_keeps_the_displaced_one() {
    let (site, updater) = fixture("updates", &[]).await;
    let config = updater.config();
    assert_eq!(updater.electron_previous().unwrap(), None, "a first install has no predecessor");
    assert_eq!(updater.restore_electron_app(&v("1.0.0"), &TurnGate::default()).await.unwrap_err().code, Errc::NotFound);

    install_electron(&site, &updater, "2.0.0").await;
    assert_eq!(updater.electron_previous().unwrap(), None, "the first managed build has no predecessor");
    install_electron(&site, &updater, "3.0.0").await;

    let updater = running(config, "3.0.0");
    assert_eq!(updater.electron_previous().unwrap(), Some(v("2.0.0")));

    let turns = TurnGate::default();
    turns.set(1);
    assert_eq!(updater.restore_electron_app(&v("2.0.0"), &turns).await.unwrap_err().code, Errc::Busy, "active work blocks a restore");
    turns.set(0);
    for stale in ["1.0.0", "3.0.0"] {
        assert_eq!(updater.restore_electron_app(&v(stale), &turns).await.unwrap_err().code, Errc::Conflict, "{stale} is not the predecessor");
        assert_eq!(active_of(config).unwrap().current, v("3.0.0"), "a refused restore keeps the active build");
    }

    stage_electron(&site, &updater, "4.0.0").await;
    updater.gate("app").await.unwrap();
    assert_eq!(updater.overview().products[0].pending_swap, Some(v("4.0.0")));

    let exe = updater.restore_electron_app(&v("2.0.0"), &turns).await.unwrap();
    assert!(exe.starts_with(omgui_exec::paths::canonicalize(&config.root).unwrap()));
    assert!(exe.ends_with(Path::new(&format!("2.0.0/payload/omgui{}", std::env::consts::EXE_SUFFIX))));
    let restored = active_of(config).expect("an active pointer");
    assert_eq!((restored.current, restored.previous, restored.restored_from), (v("2.0.0"), None, Some(v("3.0.0"))));
    assert_eq!(updater.overview().products[0].pending_swap, None, "a queued forward swap is cleared");
    assert_eq!(updater.electron_pending_restore().unwrap(), Some(v("2.0.0")), "the displaced build reports the pending restore");
    assert_eq!(updater.electron_previous().unwrap(), None);
    let restarted = running(config, "2.0.0");
    assert_eq!(restarted.electron_previous().unwrap(), None, "the restored build has no predecessor");
    assert_eq!(restarted.electron_pending_restore().unwrap(), None, "the restored build is running");
    assert_eq!(restarted.restore_electron_app(&v("2.0.0"), &turns).await.unwrap_err().code, Errc::NotFound);

    let status = updater.overview().products.swap_remove(0);
    assert!(status.staged.contains(&v("3.0.0")) && status.staged.contains(&v("4.0.0")));
    assert!(config.root.join("versions").join("app").join("3.0.0/payload/resources/app/dist/renderer/index.js").is_file());

    let handoff = |version| running(config, version).electron_handoff().unwrap();
    assert_eq!(handoff("1.0.0"), Some(exe.clone()));
    assert_eq!(handoff("3.0.0"), Some(exe.clone()), "the build the restore displaced picks it up");
    assert_eq!(handoff("4.0.0"), None, "a newer build installed by hand is not downgraded");
    assert_eq!(handoff("2.0.0"), None);

    updater.install_electron_app(&v("4.0.0")).await.unwrap();
    let updated = active_of(config).expect("an active pointer");
    assert_eq!((updated.current, updated.previous, updated.restored_from), (v("4.0.0"), Some(v("2.0.0")), None));
}

#[tokio::test]
async fn restore_rejects_a_modified_payload_proof_or_layout_without_switching() {
    let (_site, updater) = fixture("updates", &["2.0.0", "3.0.0"]).await;
    let config = updater.config();
    let updater = running(config, "3.0.0");
    let turns = TurnGate::default();
    check_damaged_install(config, async |expected, what| {
        let error = updater.restore_electron_app(&v("2.0.0"), &turns).await.unwrap_err();
        assert_eq!(error.code, expected, "{what}: {error}");
        assert_eq!(active_of(config).unwrap().current, v("3.0.0"), "{what} keeps the active build");
    }).await;
    let exe = updater.restore_electron_app(&v("2.0.0"), &turns).await.unwrap();
    assert!(exe.is_file());
    assert_eq!(active_of(config).unwrap().current, v("2.0.0"));
}

async fn recover_previous(updater: &Updater, reason: &str) {
    let config = updater.config();
    assert_eq!(active_of(config).unwrap().current, v("3.0.0"), "{reason}");
    assert!(config.root.join("versions/app/2.0.0/payload/resources/app/package.json").is_file(), "the last usable build remains");
    let turns = TurnGate::default();
    assert_eq!(updater.rollback("app", &turns).await.unwrap(), SwapOutcome::Swapped { from: Some(v("3.0.0")), to: v("2.0.0") });
    let target = running(config, "1.0.0").electron_handoff().unwrap().expect("the recovered build launches");
    assert!(target.ends_with(Path::new(&format!("2.0.0/payload/omgui{}", std::env::consts::EXE_SUFFIX))));
}

#[tokio::test]
async fn an_interrupted_activation_keeps_the_last_usable_build() {
    let (_site, updater) = fixture("updates", &["2.0.0", "3.0.0"]).await;
    let config = updater.config();

    let manifest = config.root.join("versions").join("app").join("3.0.0").join("staged.json");
    std::fs::remove_file(&manifest).unwrap();
    let updater = Updater::open(config.clone()).unwrap();
    assert_eq!(updater.electron_handoff().unwrap_err().code, Errc::NotFound, "a broken activation is not launched");
    recover_previous(&updater, "handoff leaves the pointer alone").await;
}

#[tokio::test]
async fn activation_and_reuse_reject_a_modified_payload_or_proof() {
    let (site, updater) = fixture("updates", &[]).await;
    let config = updater.config();
    stage_electron(&site, &updater, "2.0.0").await;
    check_damaged_install(config, async |expected, what| {
        assert_eq!(updater.stage_electron_app(&v("2.0.0")).await.unwrap_err().code, expected, "reuse rejects {what}");
        assert_eq!(updater.install_electron_app(&v("2.0.0")).await.unwrap_err().code, expected, "activation rejects {what}");
        assert!(active_of(config).is_none(), "{what} must not change the active build");
    }).await;

    let exe = updater.install_electron_app(&v("2.0.0")).await.unwrap();
    assert!(exe.is_file());
    assert_eq!(active_of(config).unwrap().current, v("2.0.0"));
}

#[tokio::test]
async fn startup_handoff_rejects_a_modified_payload_or_proof_and_recovers_the_last_usable_build() {
    let (site, updater) = fixture("updates", &[]).await;
    let config = updater.config();
    install_electron(&site, &updater, "2.0.0").await;
    let updater = running(config, "1.0.0");
    let exe = updater.electron_handoff().unwrap().expect("the newer build hands off");
    assert!(exe.ends_with(Path::new(&format!("2.0.0/payload/omgui{}", std::env::consts::EXE_SUFFIX))));
    check_damaged_install(config, async |expected, what| {
        let error = updater.electron_handoff().unwrap_err();
        assert_eq!(error.code, expected, "handoff rejects {what}: {error}");
        assert_eq!(active_of(config).unwrap().current, v("2.0.0"), "{what} keeps the active build");
    }).await;

    install_electron(&site, &updater, "3.0.0").await;
    let updater = running(config, "2.0.0");
    let exe = updater.electron_handoff().unwrap().expect("the newer build hands off");
    assert!(exe.ends_with(Path::new(&format!("3.0.0/payload/omgui{}", std::env::consts::EXE_SUFFIX))));
    let staged = config.root.join("versions").join("app").join("3.0.0");
    let payload = staged.join("payload");
    let signature = staged.join("artifact").join("app-3.0.0.tar.gz.sig");
    check_damaged_proof(&signature, async |expected, what| {
        assert_eq!(updater.electron_handoff().unwrap_err().code, expected, "handoff rejects {what}");
    }).await;

    let addon = payload.join("resources/app/native/omgui_app.node");
    let saved_addon = std::fs::read(&addon).unwrap();
    std::fs::write(&addon, b"tampered addon").unwrap();
    assert_eq!(updater.electron_handoff().unwrap_err().code, Errc::Corrupt, "handoff rejects a rewritten payload");
    recover_previous(&updater, "a refused handoff leaves the pointer alone").await;
    std::fs::write(&addon, &saved_addon).unwrap();
}
