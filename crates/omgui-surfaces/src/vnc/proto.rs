use crate::protocol;
use crate::vnc::decode::ENCODINGS;
use bytes::Buf;
use omgui_base_api::surface::Rect;
use omgui_util_api::error::{Errc, Result};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub(crate) const PIXEL_FORMAT: [u8; 16] = [32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 0, 8, 16, 0, 0, 0];

pub(crate) const BPP: usize = 4;

const SEC_INVALID: u32 = 0;
const SEC_NONE: u8 = 1;
const SEC_VNC_AUTH: u8 = 2;

const MAX_STRING: u32 = 1 << 16;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ServerInit {
    pub width: u16,
    pub height: u16,
    pub name: String,
}

pub(crate) async fn handshake<S: AsyncRead + AsyncWrite + Unpin>(stream: &mut S, endpoint: &str, password: Option<String>) -> Result<ServerInit> {
    let version = parse_version(&read(stream).await?)?;
    stream.write_all(format!("RFB 003.{version:03}\n").as_bytes()).await?;

    let refused = |reason: String| omgui_util_api::error::err(Errc::Rejected, format!("the server refused the connection: {reason}"));
    let unsupported = |types: &[u8]| omgui_util_api::error::err(Errc::Unsupported, format!("no supported security type among {types:?}"));
    let security = if version == 3 {
        match stream.read_u32().await? {
            SEC_INVALID => return Err(refused(read_string(stream).await?)),
            t => u8::try_from(t).map_err(|_| unsupported(&[]))?,
        }
    } else {
        let count = stream.read_u8().await?;
        if count == 0 {
            return Err(refused(read_string(stream).await?));
        }
        let mut types = vec![0u8; usize::from(count)];
        stream.read_exact(&mut types).await?;
        let chosen = [SEC_NONE, SEC_VNC_AUTH].into_iter().find(|t| types.contains(t)).ok_or_else(|| unsupported(&types))?;
        stream.write_all(&[chosen]).await?;
        chosen
    };

    match security {
        SEC_NONE if version == 8 => security_result(stream, version).await?,
        SEC_NONE => {}
        SEC_VNC_AUTH => {
            let challenge = read(stream).await?;
            let no_password = || omgui_util_api::error::err(Errc::Auth, format!("no password available for endpoint {endpoint}"));
            let password = password.ok_or_else(no_password)?;
            let response = vnc_response(password.as_bytes(), &challenge);
            drop(password);
            stream.write_all(&response).await?;
            security_result(stream, version).await?;
        }
        other => return Err(unsupported(&[other])),
    }

    stream.write_all(&[1]).await?;
    let width = stream.read_u16().await?;
    let height = stream.read_u16().await?;
    read::<16>(stream).await?;
    let name = read_string(stream).await?;

    let mut setup = Vec::with_capacity(64);
    setup.extend([0, 0, 0, 0].iter().chain(&PIXEL_FORMAT));
    setup.extend([2, 0].into_iter().chain((ENCODINGS.len() as u16).to_be_bytes()));
    setup.extend(ENCODINGS.into_iter().flat_map(i32::to_be_bytes));
    update_request(&mut setup, false, width, height);
    stream.write_all(&setup).await?;
    Ok(ServerInit { width, height, name })
}

async fn read<const N: usize>(stream: &mut (impl AsyncRead + Unpin)) -> Result<[u8; N]> {
    let mut bytes = [0; N];
    stream.read_exact(&mut bytes).await?;
    Ok(bytes)
}

pub(super) async fn next_update(rd: &mut (impl AsyncRead + Unpin)) -> Result<u16> {
    loop {
        match rd.read_u8().await? {
            0 => {
                let [_, hi, lo] = read::<3>(rd).await?;
                return Ok(u16::from_be_bytes([hi, lo]));
            }
            kind @ (1 | 3) => {
                read::<3>(rd).await?;
                let len = if kind == 1 { u64::from(rd.read_u16().await?) * 6 } else { u64::from(rd.read_u32().await?) };
                if tokio::io::copy(&mut (&mut *rd).take(len), &mut tokio::io::sink()).await? != len {
                    return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into());
                }
            }
            2 => {}
            other => return Err(protocol(format!("unknown server message type {other}"))),
        }
    }
}

pub(super) async fn rectangle(rd: &mut (impl AsyncRead + Unpin)) -> Result<(Rect, i32)> {
    let header = read::<12>(rd).await?;
    let mut bytes = header.as_slice();
    let mut field = || u32::from(bytes.get_u16());
    let rect = Rect { x: field(), y: field(), width: field(), height: field() };
    Ok((rect, bytes.get_i32()))
}

fn parse_version(banner: &[u8; 12]) -> Result<u32> {
    let bad = || protocol(format!("bad version banner {:?}", String::from_utf8_lossy(banner)));
    let text = std::str::from_utf8(banner).map_err(|_| bad())?;
    let rest = text.strip_prefix("RFB ").and_then(|r| r.strip_suffix('\n')).ok_or_else(bad)?;
    let (major, minor) = rest.split_once('.').ok_or_else(bad)?;
    match (major.parse::<u32>().map_err(|_| bad())?, minor.parse::<u32>().map_err(|_| bad())?) {
        (3, 8..) => Ok(8),
        (3, 7) => Ok(7),
        (3, 3..=6) => Ok(3),
        _ => Err(bad()),
    }
}

async fn security_result<S: AsyncRead + Unpin>(stream: &mut S, version: u32) -> Result<()> {
    match stream.read_u32().await? {
        0 => Ok(()),
        _ if version == 8 => Err(omgui_util_api::error::err(Errc::Auth, format!("authentication failed: {}", read_string(stream).await?))),
        _ => Err(omgui_util_api::error::err(Errc::Auth, "authentication failed: the server rejected the credentials")),
    }
}

async fn read_string<S: AsyncRead + Unpin>(stream: &mut S) -> Result<String> {
    let len = stream.read_u32().await?;
    if len > MAX_STRING {
        return Err(protocol(format!("string of {len} bytes")));
    }
    let mut bytes = vec![0u8; len as usize];
    stream.read_exact(&mut bytes).await?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub(super) fn update_request(buf: &mut Vec<u8>, incremental: bool, width: u16, height: u16) {
    buf.extend([3, u8::from(incremental), 0, 0, 0, 0].into_iter().chain(width.to_be_bytes()).chain(height.to_be_bytes()));
}

pub(crate) fn vnc_response(password: &[u8], challenge: &[u8; 16]) -> [u8; 16] {
    use des::cipher::{BlockCipherEncrypt, KeyInit};
    let mut key = [0u8; 8];
    for (k, &b) in key.iter_mut().zip(password) {
        *k = b.reverse_bits();
    }
    let cipher = des::Des::new(&key.into());
    let mut out = *challenge;
    for block in out.as_chunks_mut::<8>().0 {
        cipher.encrypt_block(block.into());
    }
    out
}

#[cfg(test)]
mod tests;
