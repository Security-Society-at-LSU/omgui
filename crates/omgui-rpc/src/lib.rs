pub mod jsonrpc;
pub mod platform;
pub mod probe;
pub mod proc;
pub mod rpc;

#[cfg(test)]
fn park<F: Future>(future: F) -> std::pin::Pin<Box<F>> {
    use futures::FutureExt;
    let mut future = Box::pin(future);
    assert!(future.as_mut().now_or_never().is_none());
    future
}
