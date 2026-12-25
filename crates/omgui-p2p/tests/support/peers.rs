use super::{Endpoint, Node, NodeConfig, NodeSlot};
use omgui_bus::{Authorize, JournalOptions, Store};
use omgui_core_api::{Dom, Draft, ElementKind, NodeId as DomNodeId, Value, attr};
use omgui_session::library::Library;
use omgui_trust::{Action, GrantId, GrantStore, KeySource, NodeIdentity, Resource, Scope};
use omgui_util_api::error::Result;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

pub(crate) struct Peer {
    pub(crate) node: Node,
    pub(crate) library: Arc<Library>,
    pub(crate) grants: Arc<GrantStore>,
    _slot: NodeSlot,
    _dir: tempfile::TempDir,
}

pub(crate) async fn peer(name: &str) -> Peer { peer_with(name, |_| {}).await }

pub(crate) fn node_parts(
    root: &std::path::Path,
    name: &str,
    authorize: Arc<dyn Authorize>,
) -> (NodeConfig, NodeIdentity, Arc<Library>, Arc<GrantStore>) {
    let config = NodeConfig::new(root.join("node"), name, "0.4.2");
    let identity = NodeIdentity::generate().unwrap();
    let store = Store::new(root.join("sessions"), JournalOptions::default()).unwrap();
    let library = Arc::new(Library::new(store, identity.public_key().into(), authorize));
    let grants = Arc::new(GrantStore::open(&root.join("grants.db")).unwrap());
    (config, identity, library, grants)
}

pub(crate) async fn peer_with(name: &str, configure: impl FnOnce(&mut NodeConfig)) -> Peer {
    let dir = tempfile::tempdir().unwrap();
    let slot = NodeSlot::default();
    let (mut config, identity, library, grants) = node_parts(dir.path(), name, Arc::new(slot.authorizer()));
    config.bind = SocketAddr::from(([127, 0, 0, 1], 0));
    config.mdns = false;
    config.presence_interval = Duration::from_secs(3600);
    configure(&mut config);
    let node = Node::open(config, KeySource::Keychain, library.clone(), grants.authority(&identity)).unwrap();
    slot.set(Some(node.clone()));
    node.start().await.unwrap();
    Peer { node, library, grants, _slot: slot, _dir: dir }
}

pub(crate) async fn pair(owner: &str, guest: &str) -> (Peer, Peer) {
    pair_with(owner, guest, |_| {}).await
}

pub(crate) async fn pair_with(owner: &str, guest: &str, configure: impl FnOnce(&mut NodeConfig)) -> (Peer, Peer) {
    let (owner, guest) = (peer_with(owner, configure).await, peer(guest).await);
    meet(&owner.node, &guest.node).await;
    (owner, guest)
}

pub(crate) async fn meet(owner: &Node, guest: &Node) {
    guest.add_peer(&owner.key().to_string(), Some(&addresses(owner).0.to_string())).await.unwrap();
    owner.add_peer(&guest.key().to_string(), Some(&addresses(guest).0.to_string())).await.unwrap();
}

pub(crate) fn addresses(node: &Node) -> (SocketAddr, SocketAddr) {
    match node.status().endpoint {
        Endpoint::Listening { udp, tcp } => (udp[0], tcp),
        other => panic!("not listening: {other:?}"),
    }
}

#[cfg(windows)]
#[allow(dead_code)]
pub(crate) fn try_junction(link: &std::path::Path, target: &std::path::Path) -> bool {
    std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(windows)]
#[allow(dead_code)]
pub(crate) fn junction(link: &std::path::Path, target: &std::path::Path) {
    assert!(try_junction(link, target), "mklink /J {} -> {}", link.display(), target.display());
}

#[cfg(windows)]
#[allow(dead_code)]
pub(crate) fn convert_to_junction_in_place(dir: &std::path::Path, target: &std::path::Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::System::Ioctl::FSCTL_SET_REPARSE_POINT;
    use windows_sys::Win32::System::SystemServices::IO_REPARSE_TAG_MOUNT_POINT;

    let wide = |path: &std::path::Path| path.as_os_str().encode_wide().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let dir_w = wide(dir);
    let handle = unsafe {
        CreateFileW(
            dir_w.as_ptr(),
            windows_sys::Win32::Storage::FileSystem::FILE_WRITE_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(std::io::Error::last_os_error());
    }
    let shown = target.display().to_string();
    let plain = shown.strip_prefix(r"\\?\").unwrap_or(&shown);
    let substitute: Vec<u16> = format!("\\??\\{plain}").encode_utf16().collect();
    let print: Vec<u16> = plain.encode_utf16().collect();
    // MountPointReparseBuffer: offsets/lengths exclude the NUL terminators, which still occupy buffer space.
    let (sub_chars, print_chars) = (substitute.len() as u16, print.len() as u16);
    let data_len = 8 + 2 * (sub_chars + print_chars + 2);
    let mut buffer = Vec::with_capacity(8 + data_len as usize);
    buffer.extend_from_slice(&IO_REPARSE_TAG_MOUNT_POINT.to_ne_bytes());
    buffer.extend_from_slice(&data_len.to_ne_bytes());
    buffer.extend_from_slice(&0u16.to_ne_bytes());
    for field in [0u16, 2 * sub_chars, 2 * (sub_chars + 1), 2 * print_chars] {
        buffer.extend_from_slice(&field.to_ne_bytes());
    }
    for unit in substitute.iter().chain(&[0]).chain(print.iter()).chain(&[0]) {
        buffer.extend_from_slice(&unit.to_ne_bytes());
    }
    let mut returned = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            handle,
            FSCTL_SET_REPARSE_POINT,
            buffer.as_ptr().cast(),
            buffer.len() as u32,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    let result = if ok == 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) };
    unsafe { CloseHandle(handle) };
    result
}

#[allow(dead_code)]
pub(crate) fn assert_no_temp_files(dir: &std::path::Path) {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        for entry in std::fs::read_dir(&current).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name().to_string_lossy().into_owned();
            assert!(!name.starts_with(".omgui-tmp-"), "temporary file left behind in {}", current.display());
            if entry.file_type().unwrap().is_dir() && !entry.path().is_symlink() {
                stack.push(entry.path());
            }
        }
    }
}

pub(crate) fn shared_folder() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let base = omgui_exec::paths::canonicalize(temp.path()).unwrap();
    let share = omgui_fs::testing::fixture_tree(base.join("share"));
    (temp, base, share)
}

pub(crate) fn session_root(id: &str, harness: &str, owner: &str, created: i64, extra: impl IntoIterator<Item = (&'static str, Value)>) -> Draft {
    let attrs = [
        (attr::ID, Value::from(id)),
        (attr::HARNESS, harness.into()),
        (attr::NODE, owner.into()),
        (attr::CREATED, created.into()),
    ];
    Draft::insert(omgui_core_api::DOCUMENT, ElementKind::Session, attrs.into_iter().chain(extra), "")
}

pub(crate) async fn share_session(owner: &Peer, guest: &Peer, session: &str, action: Action) -> GrantId {
    grant(&owner.node, &guest.node, Resource::Session { id: session.into() }, action).await
}

pub(crate) fn first_message(dom: &Dom) -> DomNodeId { dom.iter().find(|n| n.kind == ElementKind::Message).unwrap().id }

pub(crate) async fn grant(owner: &Node, guest: &Node, resource: Resource, action: Action) -> GrantId {
    owner.issue_grant(&guest.key().to_string(), vec![Scope::new(resource, [action]).unwrap()], None, false).await.unwrap()
}

pub(crate) async fn expect_delivery<T>(guest: &Node, id: GrantId, contact: impl Future<Output = Result<T>>) {
    let mut events = guest.events();
    contact.await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !guest.grants().iter().any(|grant| grant.id == id) {
            events.recv().await.unwrap();
        }
    }).await.expect("the issuer did not deliver the pending grant on contact");
}

pub(crate) async fn wait_until(attempts: usize, delay: Duration, mut check: impl AsyncFnMut() -> bool) -> bool {
    for _ in 0..attempts {
        if check().await {
            return true;
        }
        tokio::time::sleep(delay).await;
    }
    false
}
