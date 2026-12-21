use super::*;

#[tokio::test]
async fn cancelled_call_releases_pending_entry_without_a_reply() {
    let client = NetdClient(Arc::new(ClientInner {
        endpoint: String::new(),
        write: AsyncMutex::new(Box::new(tokio::io::sink())),
        next_id: AtomicU64::new(1),
        pending: Mutex::default(),
        events: broadcast::Sender::new(1),
        handlers: RwLock::default(),
        pubkey: NodeKey([0; 32]),
        child: Mutex::default(),
    }));
    let mut call = Box::pin(client.call::<_, Value>("test", &()));
    assert!(futures::poll!(&mut call).is_pending());
    assert_eq!(client.0.pending.locked().len(), 1);
    drop(call);
    assert!(client.0.pending.locked().is_empty());
}
