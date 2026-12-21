use super::*;

#[tokio::test]
async fn cancelled_calls_release_entries_and_closed_readers_reject_new_calls() {
    let client = NetdClient(Arc::new(ClientInner {
        endpoint: String::new(),
        write: AsyncMutex::new(Box::new(tokio::io::sink())),
        next_id: AtomicU64::new(1),
        pending: Mutex::new(Some(Pending::new())),
        events: broadcast::Sender::new(1),
        handlers: RwLock::default(),
        pubkey: NodeKey([0; 32]),
        child: Mutex::default(),
    }));
    let mut call = Box::pin(client.call::<_, Value>("test", &()));
    assert!(futures::poll!(&mut call).is_pending());
    assert_eq!(client.0.pending.locked().as_ref().unwrap().len(), 1);
    drop(call);
    assert!(client.0.pending.locked().as_ref().unwrap().is_empty());
    let mut call = Box::pin(client.call::<_, Value>("before-close", &()));
    assert!(futures::poll!(&mut call).is_pending());
    drop(client.0.pending.locked().take());
    assert_eq!(call.await.unwrap_err().code, Errc::Closed);
    assert_eq!(client.call::<_, Value>("after-close", &()).await.unwrap_err().code, Errc::Closed);
}
