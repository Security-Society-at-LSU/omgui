#[cfg(all(target_arch = "x86_64", any(target_os = "linux", windows)))]
mod electron;
mod support;

fn archive(populate: impl FnOnce(&mut dyn FnMut(&str, &[u8], u32))) -> Vec<u8> {
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()));
    populate(&mut |name, data, mode| {
        let mut header = tar::Header::new_gnu();
        header.set_mode(mode);
        header.set_size(data.len() as u64);
        tar.append_data(&mut header, name, data).unwrap();
    });
    tar.into_inner().unwrap().finish().unwrap()
}

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use ed25519_dalek::{Signer, SigningKey};
use futures::FutureExt;
use omgui_base_api::Summarize;
use omgui_updater::model::{GateCheck, HoldChoice, InstalledStatus, ProductKind, SignatureStatus, Verdict};
use omgui_updater::gates::{Adapters, Ask};
use omgui_updater::attest::Attester;
use omgui_updater::{Feed, Gates, Installed, Product, SwapOutcome, TurnGate, Updater, UpdaterConfig};
use omgui_util_api::error::{Errc, Error};
use serde_json::{Value, json};
use sha2::{Digest, Sha256, Sha512};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use support::v;

const EXT: &str = if cfg!(windows) { ".cmd" } else { "" };

fn tool(version: &str) -> Vec<u8> {
    if cfg!(windows) { format!("@echo off\r\necho tool {version}\r\n") } else { format!("#!/bin/sh\necho \"tool {version}\"\n") }.into_bytes()
}

type Files = Arc<Mutex<BTreeMap<String, Vec<u8>>>>;

async fn serve(State(files): State<Files>, uri: Uri, headers: HeaderMap) -> Response {
    let Some(body) = files.lock().unwrap().get(uri.path()).cloned() else { return StatusCode::NOT_FOUND.into_response() };
    let etag = format!("\"{}\"", hex::encode(Sha256::digest(&body)));
    if headers.get("if-none-match").is_some_and(|tag| *tag == *etag) {
        return StatusCode::NOT_MODIFIED.into_response();
    }
    ([("etag", etag)], body).into_response()
}

struct Site {
    dir: tempfile::TempDir,
    base: String,
    files: Files,
    key: SigningKey,
}

impl Site {
    async fn serve() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let files = Files::default();
        let router = axum::Router::new().fallback(serve).with_state(files.clone());
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self { dir: tempfile::tempdir().unwrap(), base, files, key: SigningKey::from_bytes(&[7; 32]) }
    }

    fn config(&self, store: &str, products: Vec<Product>) -> UpdaterConfig {
        let mut config = UpdaterConfig::new(self.dir.path().join(store), products);
        config.github_api = self.base.clone();
        config
    }

    fn managed(&self, id: &str, others: &[&str]) -> (Updater, PathBuf) {
        let installed = self.dir.path().join(id);
        omgui_exec::exec::write_executable(&installed, "#!/bin/sh\necho 'claude 1.0.0'\n").unwrap();
        let products = others.iter().copied().chain([id]).map(|name| {
            product(name, ProductKind::Harness(name.into()), Installed::Executable(installed.clone()), Gates::None)
        }).collect();
        (Updater::open(self.config("updates", products)).unwrap(), installed)
    }

    fn release(&self, repo: &str, version: &str, notes: &str, key: &SigningKey, bundle: Option<&[u8]>) {
        self.publish(repo, version, notes, key, (EXT, tool(version)), bundle);
    }

    fn publish(&self, repo: &str, version: &str, notes: &str, key: &SigningKey, (ext, bytes): (&str, Vec<u8>), bundle: Option<&[u8]>) {
        let name = format!("{repo}-{version}{ext}");
        let digest = Sha256::digest(&bytes);
        let mut files = self.files.lock().unwrap();
        let mut asset = |name: &str, bytes| {
            files.insert(format!("/files/{name}"), bytes);
            json!({"name": name, "browser_download_url": format!("{}/files/{name}", self.base)})
        };
        let size = bytes.len();
        let mut artifact = asset(&name, bytes);
        artifact["size"] = size.into();
        artifact["digest"] = format!("sha256:{}", hex::encode(digest)).into();
        let sig = format!("{}\n", hex::encode(key.sign(&digest).to_bytes()));
        let mut assets = vec![artifact, asset(&format!("{name}.sig"), sig.into_bytes())];
        if let Some(bundle) = bundle {
            assets.push(asset(&format!("{name}.sigstore.json"), bundle.to_vec()));
        }
        let list = files.entry(format!("/repos/acme/{repo}/releases")).or_insert_with(|| b"[]".to_vec());
        let mut releases: Vec<Value> = serde_json::from_slice(list).unwrap();
        releases.push(json!({"tag_name": format!("v{version}"), "body": notes, "assets": assets}));
        *list = serde_json::to_vec(&releases).unwrap();
    }
}

fn product(id: &str, kind: ProductKind, installed: Installed, gates: Gates) -> Product {
    let feed = Feed::GitHub { owner: "acme".into(), repo: id.into() };
    Product { id: id.into(), label: id.into(), kind, feed, prereleases: false, asset: Some(format!("{id}-{{version}}{EXT}")), installed, executable: None, gates, attesters: Vec::new() }
}

async fn stage(updater: &Updater, id: &str) {
    updater.check(id).await.unwrap();
    updater.stage(id).await.unwrap();
}

fn no_probe<T: Send + 'static>() -> Ask<T> {
    Arc::new(|_: PathBuf| futures::future::ready(Err::<T, _>(omgui_util_api::error::err(Errc::Unsupported, "no omp here"))).boxed())
}

fn adapters(reply: Arc<Mutex<String>>) -> Adapters {
    let reviewer = move |_: &Path| -> Summarize {
        let reply = reply.clone();
        Arc::new(move |_: String, _: String| futures::future::ready(Ok::<_, Error>(reply.lock().unwrap().clone())).boxed())
    };
    Adapters { tools: no_probe(), session_version: no_probe(), config_keys: no_probe(), protocol_versions: no_probe(), contract: no_probe(), reviewer: Arc::new(reviewer) }
}

#[tokio::test]
async fn check_stage_gate_swap_rollback() {
    let site = Site::serve().await;
    let stranger = SigningKey::from_bytes(&[9; 32]);
    let installed = site.dir.path().join("tool");
    omgui_exec::exec::write_executable(&installed, "#!/bin/sh\necho 'tool 1.0.0'\n").unwrap();
    let reply = Arc::new(Mutex::new(r#"{"breaking": [], "removed": ["`--fast` removed"]}"#.to_owned()));
    let products = vec![
        product("tool", ProductKind::Harness("tool".into()), Installed::Executable(installed), Gates::Changelog),
        product("app", ProductKind::App, Installed::Running(v("0.1.0")), Gates::None),
    ];
    let mut config = site.config("updates", products);
    config.reviewer = "tool".into();
    config.trusted_keys = vec![site.key.verifying_key()];
    config.adapters = Some(adapters(reply.clone()));
    let updater = Updater::open(config.clone()).unwrap();
    let status = |i: usize| updater.overview().products.swap_remove(i);
    let turns = TurnGate::default();

    site.release("tool", "1.1.0", "- `--fast` removed", &site.key, None);
    updater.detect().await;
    assert_eq!(updater.check("tool").await.unwrap().map(|r| r.version), Some(v("1.1.0")));
    assert!(updater.check("tool").await.unwrap().is_some(), "a 304 keeps the cached offer");
    assert!(matches!((status(0).current, status(0).installed), (Some(c), InstalledStatus::System(_)) if c == v("1.0.0")));
    assert!(updater.gate("tool").await.unwrap_err().message.contains("not staged"));
    assert_eq!(updater.stage("tool").await.unwrap(), v("1.1.0"));
    assert_eq!(status(0).error, None, "a success clears the error");

    let report = updater.gate("tool").await.unwrap();
    assert_eq!(report.harmful().map(|c| c.check).collect::<Vec<_>>(), [GateCheck::Changelog]);
    assert_eq!(status(0).held.map(|h| h.version), Some(v("1.1.0")));
    assert_eq!(updater.choose("tool", HoldChoice::UpdateAnyway).unwrap(), Some(v("1.1.0")));
    turns.set(1);
    assert!(matches!(updater.apply_pending(&turns).await.as_slice(), [(_, Ok(SwapOutcome::Deferred))]));
    turns.set(0);
    assert!(matches!(updater.apply_pending(&turns).await.as_slice(), [(_, Ok(SwapOutcome::Swapped { from: None, .. }))]));
    let managed = updater.executable("tool").unwrap();
    assert!(managed.starts_with(&config.root));
    assert_eq!((status(0).current, status(0).installed), (Some(v("1.1.0")), InstalledStatus::Managed(managed)));

    *reply.lock().unwrap() = r#"{"breaking": [], "removed": []}"#.to_owned();
    site.release("tool", "1.2.0", "- faster", &site.key, None);
    stage(&updater, "tool").await;
    assert_eq!(updater.gate("tool").await.unwrap().checks.iter().map(|c| c.verdict).collect::<Vec<_>>(), [Verdict::Pass]);
    assert_eq!(updater.swap("tool", &turns).await.unwrap(), SwapOutcome::Swapped { from: Some(v("1.1.0")), to: v("1.2.0") });
    assert_eq!(updater.rollback("tool", &turns).await.unwrap(), SwapOutcome::Swapped { from: Some(v("1.2.0")), to: v("1.1.0") });

    site.release("app", "0.2.0", "- faster", &stranger, None);
    stage(&updater, "app").await;
    assert!(matches!(status(1).signature, Some(SignatureStatus::Rejected(_))));
    assert!(updater.gate("app").await.unwrap().checks.is_empty(), "app updates rely on signatures");
    assert_eq!(updater.swap("app", &turns).await.unwrap_err().code, Errc::PermissionDenied);

    let proof = include_bytes!("fixtures/uv-provenance.sigstore.json");
    site.release("app", "0.3.0", "- attested elsewhere", &stranger, Some(proof));
    let mut attested = config.clone();
    attested.products[1].attesters = vec![Attester::github_workflow("astral-sh/uv", "release.yml", "refs/heads/main")];
    let updater = Updater::open(attested).unwrap();
    stage(&updater, "app").await;
    let rejected = updater.overview().products.swap_remove(1).signature;
    assert!(matches!(&rejected, Some(SignatureStatus::Rejected(why)) if why.contains("build attestation rejected")), "{rejected:?}");
    updater.gate("app").await.unwrap();
    assert_eq!(updater.swap("app", &turns).await.unwrap_err().code, Errc::PermissionDenied, "an attestation for another artifact");

    site.release("app", "0.4.0", "- signed too", &site.key, Some(proof));
    stage(&updater, "app").await;
    assert_eq!(updater.overview().products.swap_remove(1).signature, Some(SignatureStatus::Signed), "a trusted key still vouches");

    let status = Updater::open(config).unwrap().overview().products.swap_remove(0);
    assert_eq!((status.current, status.offer.map(|r| r.version)), (Some(v("1.1.0")), Some(v("1.2.0"))));
    assert!(status.report.is_some_and(|r| r.is_clean()) && status.last_check_unix.is_some());
}

#[test]
fn catalog_maps_installations_to_harness_ids() {
    let products = omgui_updater::default_products(v("1.0.0"));
    let product = |id: &str| products.iter().find(|p| p.id == id).unwrap();
    for (id, harness) in [("claude", Some("claude-code")), ("omp", Some("omp")), ("app", None), ("agy", Some("antigravity"))] {
        assert_eq!(product(id).harness_id(), harness, "{id}");
    }
    let nightly = Attester::github_repository(omgui_updater::attest::OMGUI_REPOSITORY_ID, "nightly.yml", "refs/heads/main");
    assert_eq!(product("app").attesters, [nightly]);
    assert!(product("omp").attesters.is_empty() && product("claude").attesters.is_empty());
}

#[tokio::test]
async fn manifest_updates_stage_and_activate_the_platform_executable() {
    let site = Site::serve().await;
    let manifest_url = format!("{}/manifest.json", site.base);
    let version = v("1.5.25");
    let bytes = b"Antigravity fixture";
    let archive = archive(|add| add("antigravity", bytes, 0o755));

    for (name, executable, payload) in [("cli_linux_x64.tar.gz", Some("antigravity"), archive.as_slice()), ("cli_windows_x64.exe", None, bytes.as_slice())] {
        let mut agy = omgui_updater::default_products(v("1.0.0")).into_iter().find(|p| p.id == "agy").unwrap();
        if executable.is_none() == cfg!(windows) {
            assert_eq!(agy.executable.as_deref(), executable);
        }
        let arch = if cfg!(target_arch = "aarch64") { "arm64" } else { "amd64" };
        assert!(matches!(&agy.feed, Feed::Manifest { url } if url.ends_with(&format!("_{arch}.json"))));
        agy.executable = executable.map(str::to_owned);
        agy.installed = Installed::Running(v("1.5.24"));
        agy.feed = Feed::Manifest { url: manifest_url.clone() };
        let path = format!("/files/{name}");
        let url = format!("{}{path}?download=1", site.base);
        let sha512 = hex::encode(Sha512::digest(payload));
        {
            let mut files = site.files.lock().unwrap();
            files.insert(path, payload.to_vec());
            files.insert("/manifest.json".into(), serde_json::to_vec(&json!({"version": version, "url": url, "sha512": sha512.to_ascii_uppercase()})).unwrap());
        }
        let updater = Updater::open(UpdaterConfig::new(site.dir.path().join(name), vec![agy])).unwrap();
        assert_eq!(updater.check("agy").await.unwrap().map(|r| r.version), Some(version.clone()));
        assert_eq!(updater.stage("agy").await.unwrap(), version);
        assert!(updater.gate("agy").await.unwrap().is_clean());
        assert_eq!(updater.swap("agy", &TurnGate::default()).await.unwrap(), SwapOutcome::Swapped { from: None, to: version.clone() });
        let lease = updater.launch("agy").await.unwrap();
        let path = lease.executable().unwrap();
        assert_eq!(path.file_name().unwrap().to_str().unwrap(), executable.unwrap_or(name));
        assert_eq!(std::fs::read(path).unwrap(), bytes);
    }
}

#[tokio::test]
async fn launches_wait_only_for_their_own_product_and_resolve_the_activated_executable() {
    let site = Site::serve().await;
    let (updater, _) = site.managed("managed", &["other"]);
    site.release("managed", "1.1.0", "", &site.key, None);
    updater.detect().await;
    stage(&updater, "managed").await;
    updater.gate("managed").await.unwrap();

    let first_launch = updater.launch("managed").await.unwrap();
    assert!(first_launch.executable().is_none());
    let turns = TurnGate::default();
    let mut update = std::pin::pin!(updater.swap("managed", &turns));
    assert!(futures::poll!(&mut update).is_pending());
    let mut next_launch = std::pin::pin!(updater.launch("managed"));
    assert!(futures::poll!(&mut next_launch).is_pending());

    assert!(matches!(futures::poll!(std::pin::pin!(updater.launch("other"))), std::task::Poll::Ready(Ok(_))));
    drop(first_launch);
    assert!(matches!(update.await.unwrap(), SwapOutcome::Swapped { .. }));
    let lease = next_launch.await.unwrap();
    assert_eq!(lease.executable().unwrap(), updater.executable("managed").unwrap());
    drop(lease);
    std::fs::write(updater.config().root.join("versions/managed/active.json"), "{").unwrap();
    let status = updater.product_status("managed").unwrap();
    assert!(matches!(status.installed, InstalledStatus::System(_)));
    assert!(status.current.is_none() && status.error.is_some());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn claude_activation_waits_for_startup_recovery_and_process_cleanup() {
    use omgui_harness_runtime::SessionConfig;
    use omgui_harness_api::SessionState;
    use omgui_account_api::{McpServerSpec, McpTransport};
    use omgui_core::MemorySink;
    use tokio::time::{Duration, sleep, timeout};

    let site = Site::serve().await;
    let (updater, installed) = site.managed("claude", &[]);
    let turns = TurnGate::default();
    let script = r#"#!/bin/sh
if [ "$1" = --version ]; then echo "claude TEST_VERSION"; exit; fi
printf '%s\n' "$0" >> launches
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed 's/.*"request_id":"\([^"]*\)".*/\1/')
  case "$line" in
    *'"subtype":"mcp_set_servers"'*)
      sleep 20 &
      printf '%s\n' "$!" > worker
      while [ ! -f release ]; do sleep 0.01; done
      printf '{"type":"control_response","response":{"subtype":"error","request_id":"%s","error":"Unsupported control request subtype: mcp_set_servers"}}\n' "$id"
      ;;
    *) printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s","response":{}}}\n' "$id" ;;
  esac
done
"#;
    for version in ["1.1.0", "1.2.0"] {
        site.publish("claude", version, "", &site.key, (EXT, script.replace("TEST_VERSION", version).into_bytes()), None);
        stage(&updater, "claude").await;
        updater.gate("claude").await.unwrap();
        if version == "1.1.0" {
            updater.swap("claude", &turns).await.unwrap();
        }
    }

    let old_path = updater.executable("claude").unwrap();
    let cwd = site.dir.path().to_owned();
    let startup = tokio::spawn({
        let updater = updater.clone();
        async move {
            let lease = updater.launch("claude").await.unwrap();
            let config = SessionConfig {
                executable: lease.executable().map(Path::to_owned),
                cwd,
                session_id: "lifecycle".into(),
                mcp_servers: vec![McpServerSpec {
                    name: "fixture-mcp".into(),
                    transport: McpTransport::Http { url: "http://127.0.0.1:9/mcp".into(), headers: Default::default() },
                }],
                ..Default::default()
            };
            (omgui_harness_claude::BACKEND.build)(&Default::default(), Some(installed)).start(config, Arc::new(MemorySink::new())).await
        }
    });
    let worker_file = site.dir.path().join("worker");
    let worker = timeout(Duration::from_secs(5), async {
        loop {
            if let Some(pid) = std::fs::read_to_string(&worker_file).ok().and_then(|value| value.trim().parse::<u32>().ok()) {
                break pid;
            }
            sleep(Duration::from_millis(10)).await;
        }
    }).await.expect("the original CLI reached MCP registration");

    let mut update = std::pin::pin!(updater.swap("claude", &turns));
    assert!(futures::poll!(&mut update).is_pending());
    let mut next_launch = std::pin::pin!(updater.launch("claude"));
    assert!(futures::poll!(&mut next_launch).is_pending());
    std::fs::write(site.dir.path().join("release"), "").unwrap();
    let session = timeout(Duration::from_secs(5), startup).await.unwrap().unwrap().expect("legacy MCP startup recovers");
    assert_eq!(session.state(), SessionState::Idle);
    let launches = std::fs::read_to_string(site.dir.path().join("launches")).unwrap();
    assert_eq!(launches.lines().map(Path::new).collect::<Vec<_>>(), [&*old_path, &*old_path]);

    let stat_path = format!("/proc/{worker}/stat");
    timeout(Duration::from_secs(2), async {
        loop {
            match std::fs::read_to_string(&stat_path) {
                Ok(stat) if stat.rsplit_once(") ").is_some_and(|(_, fields)| fields.starts_with(['Z', 'X'])) => break,
                Ok(_) => sleep(Duration::from_millis(10)).await,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
                Err(error) => panic!("reading the worker's status failed: {error}"),
            }
        }
    }).await.expect("the first CLI's child exited after restart");
    session.shutdown().await.unwrap();

    assert_eq!(update.await.unwrap(), SwapOutcome::Swapped { from: Some(v("1.1.0")), to: v("1.2.0") });
    let lease = next_launch.await.unwrap();
    assert_ne!(lease.executable(), Some(old_path.as_path()));
    assert_eq!(lease.executable(), updater.executable("claude").as_deref());
}
