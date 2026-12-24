use std::io;
use tokio::io::{AsyncRead, AsyncReadExt};

pub const SIGNATURE_BYTES: usize = 12;

pub fn sniff_mime(header: &[u8]) -> Option<&'static str> {
    Some(match header {
        [0xff, 0xd8, 0xff, ..] => "image/jpeg",
        _ if header.starts_with(b"\x89PNG\r\n\x1a\n") => "image/png",
        _ if header.starts_with(b"GIF87a") || header.starts_with(b"GIF89a") => "image/gif",
        _ if header.starts_with(b"RIFF") && header.get(8..12) == Some(b"WEBP") => "image/webp",
        _ if header.starts_with(b"%PDF-") => "application/pdf",
        _ => return None,
    })
}

pub async fn read_bounded(
    reader: impl AsyncRead + Unpin,
    mut prefix: Vec<u8>,
    limit: usize,
) -> io::Result<Option<Vec<u8>>> {
    let Some(remaining) = limit.checked_sub(prefix.len()) else { return Ok(None) };
    reader.take((remaining as u64).saturating_add(1)).read_to_end(&mut prefix).await?;
    Ok((prefix.len() <= limit).then_some(prefix))
}

pub async fn image_base64<'a>(
    attachment: &'a omgui_harness_api::Attachment,
    remaining: &mut usize,
) -> omgui_util_api::error::Result<Option<(&'a str, String)>> {
    use base64::Engine as _;
    use omgui_util_api::error::{Errc, fail};

    let Some(mime) = attachment.image_mime() else { return Ok(None) };
    let file = tokio::fs::File::open(&attachment.path).await?;
    let Some(bytes) = read_bounded(file, Vec::new(), *remaining).await? else {
        return fail(Errc::InvalidArgument, format!("Image exceeds the {remaining} bytes available in this prompt’s local image budget"));
    };
    *remaining -= bytes.len();
    Ok(Some((mime, base64::engine::general_purpose::STANDARD.encode(bytes))))
}

#[cfg(test)]
#[path = "attachment_tests.rs"]
mod tests;
