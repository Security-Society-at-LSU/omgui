use omgui_harness_api::{DeliveryError, workspace::QueuedDelivery};
use omgui_util_api::error::Result;
use tokio::sync::oneshot;

#[derive(Debug)]
pub enum PromptDelivery {
    Sent,
    Queued { sequence: u64, receipt: oneshot::Receiver<Result<QueuedDelivery, DeliveryError>> },
}
