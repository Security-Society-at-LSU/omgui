use super::*;

#[tokio::test]
async fn cancelled_calls_release_entries_and_closed_readers_reject_new_calls() {
    let client = NetdClient::new(String::new(), Box::new(tokio::io::sink()), NodeKey([0; 32]), None);
    let mut call = Box::pin(client.call::<_, Value>("test", &()));
    assert!(futures::poll!(&mut call).is_pending());
    assert_eq!(client.pending.locked().as_ref().unwrap().len(), 1);
    drop(call);
    assert!(client.pending.locked().as_ref().unwrap().is_empty());
    let mut call = Box::pin(client.call::<_, Value>("before-close", &()));
    assert!(futures::poll!(&mut call).is_pending());
    drop(client.pending.locked().take());
    assert_eq!(call.await.unwrap_err().code, Errc::Closed);
    assert_eq!(client.call::<_, Value>("after-close", &()).await.unwrap_err().code, Errc::Closed);
}
