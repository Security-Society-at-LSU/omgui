use napi::bindgen_prelude::{Array, AsyncBlock, AsyncBlockBuilder, Buffer, BufferSlice, FromNapiValue};
use napi::{Env, Result};
use omgui_napi::{invalid, invalid_if};
use napi_derive::napi;
use omgui_harness_api::workspace::PromptMode;

use crate::session_actions::{DeliveryOutcome, SendResult, queued_row_id, send_prompt, sent_files, sent_images, validate_session_id};

const MAX_FILE_BYTES: usize = 32 * 1024 * 1024;

#[napi(object, object_from_js = false)]
struct SendOutcome {
    pub state: String,
    pub message: Option<String>,
    pub row_id: Option<String>,
    pub delivery: Option<AsyncBlock<DeliveryOutcome>>,
}

#[napi(object)]
struct PromptFileInput {
    pub name: String,
    pub bytes: Buffer,
}

#[napi(object, object_to_js = false)]
struct SendInput<'env> {
    pub data_dir: String,
    pub id: String,
    pub text: String,
    pub images: Option<Array<'env>>,
    pub mode: Option<String>,
    pub files: Option<Array<'env>>,
    pub turn: Option<String>,
}

#[napi]
fn send(env: Env, request: SendInput<'_>) -> Result<AsyncBlock<SendOutcome>> {
    let SendInput { data_dir, id, text, images, mode, files, turn } = request;
    let input = validate_session_id(&id).and_then(|()| {
        let mode = match mode.as_deref() {
            None => None,
            Some("steer") => {
                let turn = turn.as_deref().map(str::parse::<u64>).transpose()
                    .map_err(|_| invalid("The steering turn must be a journal node ID"))?;
                Some(PromptMode::Steer { turn: turn.map(omgui_core_api::NodeId) })
            }
            Some("queue") => Some(PromptMode::Queue),
            Some(_) => return Err(invalid("Message delivery must be 'steer' or 'queue'")),
        };
        let mut image_bytes = sent_images::MAX_BYTES;
        let images = attachments(images, sent_images::MAX_IMAGES, "Send at most 8 images at a time",
            "Images must be buffers", |bytes: BufferSlice<'_>| {
                image_bytes = image_bytes.checked_sub(bytes.len()).ok_or_else(|| invalid("Images must total at most 16 MiB"))?;
                invalid_if(!bytes.starts_with(sent_images::PNG_SIGNATURE), "Images must be PNG")?;
                Ok(bytes.to_vec())
            })?;
        let mut file_bytes = MAX_FILE_BYTES;
        let files = attachments(files, sent_files::MAX_FILES, "Send at most 16 files at a time",
            "Attached files must be { name, bytes } objects", |item: PromptFileInput| {
                sent_files::validate_file_name(&item.name).map_err(invalid)?;
                invalid_if(item.bytes.starts_with(sent_images::PNG_SIGNATURE), "Send PNG attachments as images")?;
                file_bytes = file_bytes.checked_sub(item.bytes.len()).ok_or_else(|| invalid("Attached files must total at most 32 MiB"))?;
                Ok(sent_files::RawPromptFile { name: item.name, bytes: item.bytes.to_vec() })
            })?;
        invalid_if(images.is_empty() && files.is_empty() && text.trim().is_empty(), "Enter a message to send")?;
        Ok((images, files, mode))
    });
    AsyncBlockBuilder::build_with_map(&env, async move {
        let (images, files, mode) = input?;
        send_prompt(data_dir, id, text, images, files, mode).await
    }, |env, result| {
        Ok(match result {
            SendResult::Settled(DeliveryOutcome { state, message }) => SendOutcome { state, message, row_id: None, delivery: None },
            SendResult::Queued { sequence, task } => {
                let delivery = AsyncBlockBuilder::new(async move {
                    Ok(task.await.unwrap_or_else(|_| DeliveryOutcome::unconfirmed("The delivery receipt was lost.".into())))
                }).build(&env)?;
                SendOutcome { state: "queued".into(), message: None, row_id: Some(queued_row_id(sequence)), delivery: Some(delivery) }
            }
        })
    })
}

fn attachments<T: FromNapiValue, U>(
    items: Option<Array<'_>>, limit: u32, too_many: &'static str, missing: &'static str,
    mut copy: impl FnMut(T) -> Result<U>,
) -> Result<Vec<U>> {
    let Some(items) = items else { return Ok(Vec::new()) };
    invalid_if(items.len() > limit, too_many)?;
    let mut owned = Vec::with_capacity(items.len() as usize);
    for index in 0..items.len() {
        let item = items.get(index)?.ok_or_else(|| invalid(missing))?;
        owned.push(copy(item)?);
    }
    Ok(owned)
}
