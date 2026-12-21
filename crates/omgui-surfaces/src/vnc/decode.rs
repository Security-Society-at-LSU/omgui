use crate::protocol;
use crate::vnc::proto::BPP;
use flate2::{Decompress, FlushDecompress, Status};
use omgui_base_api::surface::Rect;
use omgui_util_api::error::Result;
use tokio::io::{AsyncRead, AsyncReadExt};

const MAX_ZRLE: u32 = 64 << 20;

const RAW: i32 = 0;
const COPY_RECT: i32 = 1;
const ZRLE: i32 = 16;
const DESKTOP_SIZE: i32 = -223;

pub(crate) const ENCODINGS: [i32; 4] = [COPY_RECT, ZRLE, RAW, DESKTOP_SIZE];

pub(crate) type Reader<'a> = dyn AsyncRead + Unpin + Send + 'a;

#[derive(Debug, PartialEq)]
pub(crate) enum Update<'a> {
    Blit(&'a [u8]),
    Copy { x: u32, y: u32 },
    Resize,
}

pub(crate) struct Decoders {
    inflate: Decompress,
    zbuf: Vec<u8>,
    zout: Vec<u8>,
    scratch: Vec<u8>,
}

impl Decoders {
    pub fn new() -> Self {
        Self { inflate: Decompress::new(true), zbuf: Vec::new(), zout: Vec::new(), scratch: Vec::new() }
    }

    pub async fn decode(&mut self, encoding: i32, r: Rect, rd: &mut Reader<'_>) -> Result<Update<'_>> {
        let width = r.width as usize;
        let bytes = || width * r.height as usize * BPP;
        match encoding {
            COPY_RECT => return Ok(Update::Copy { x: u32::from(rd.read_u16().await?), y: u32::from(rd.read_u16().await?) }),
            DESKTOP_SIZE => return Ok(Update::Resize),
            RAW => {
                self.scratch.resize(bytes(), 0);
                rd.read_exact(&mut self.scratch).await?;
                for px in self.scratch.as_chunks_mut::<BPP>().0 {
                    px[3] = 255;
                }
            }
            ZRLE => {
                let len = rd.read_u32().await?;
                if len > MAX_ZRLE {
                    return Err(protocol(format!("ZRLE rectangle of {len} bytes")));
                }
                self.zbuf.resize(len as usize, 0);
                rd.read_exact(&mut self.zbuf).await?;
                inflate(&mut self.inflate, &self.zbuf, &mut self.zout)?;
                self.scratch.resize(bytes(), 0);
                decode_zrle_tiles(&self.zout, width, self.scratch.as_chunks_mut::<BPP>().0)?;
            }
            other => return Err(protocol(format!("unrequested encoding {other}"))),
        }
        Ok(Update::Blit(&self.scratch))
    }
}

pub(crate) async fn read_rect<R: AsyncRead + Unpin + ?Sized>(rd: &mut R) -> Result<Rect> {
    let mut f = [0u32; 4];
    for v in &mut f {
        *v = u32::from(rd.read_u16().await?);
    }
    Ok(Rect { x: f[0], y: f[1], width: f[2], height: f[3] })
}

pub(crate) async fn skip<R: AsyncRead + Unpin + ?Sized>(rd: &mut R, len: u64) -> Result<()> {
    let copied = tokio::io::copy(&mut rd.take(len), &mut tokio::io::sink()).await?;
    if copied < len {
        return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into());
    }
    Ok(())
}

fn inflate(z: &mut Decompress, input: &[u8], out: &mut Vec<u8>) -> Result<()> {
    out.clear();
    let mut consumed = 0;
    loop {
        if out.len() == out.capacity() {
            out.reserve(out.capacity().max(input.len() * 4).max(4096));
        }
        let (in_before, out_before) = (z.total_in(), out.len());
        let status = z.decompress_vec(&input[consumed..], out, FlushDecompress::Sync).map_err(|e| protocol(format!("zlib: {e}")))?;
        consumed += (z.total_in() - in_before) as usize;
        let room_left = out.len() < out.capacity();
        if status == Status::StreamEnd || (consumed == input.len() && room_left) {
            return Ok(());
        }
        if z.total_in() == in_before && out.len() == out_before && room_left {
            return Err(protocol("ZRLE zlib stream stalled"));
        }
    }
}

struct TileData<'a>(&'a [u8]);

impl<'a> TileData<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        self.0.split_off(..n).ok_or_else(|| protocol("ZRLE data ends inside a tile"))
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn cpixel(&mut self) -> Result<[u8; 4]> {
        let p = self.take(3)?;
        Ok([p[0], p[1], p[2], 255])
    }

    fn run(&mut self) -> Result<usize> {
        let mut len = 1;
        loop {
            let b = self.u8()?;
            len += usize::from(b);
            if b != 255 {
                return Ok(len);
            }
        }
    }
}

fn decode_zrle_tiles(data: &[u8], width: usize, out: &mut [[u8; BPP]]) -> Result<()> {
    let mut rd = TileData(data);
    let mut palette = [[0u8; BPP]; 127];
    for band in out.chunks_mut(64 * width.max(1)) {
        for x in (0..width).step_by(64) {
            let tw = (width - x).min(64);
            let rows = band.chunks_exact_mut(width).map(|row| &mut row[x..x + tw]);
            let sub = rd.u8()?;
            let size = match sub {
                0..=16 | 128 | 130..=255 => usize::from(sub & 0x7f),
                other => return Err(protocol(format!("ZRLE subencoding {other}"))),
            };
            let colors = &mut palette[..size];
            for color in colors.iter_mut() {
                *color = rd.cpixel()?;
            }
            let color = |index: usize| colors.get(index).copied().ok_or_else(|| protocol(format!("ZRLE palette index {index}")));
            match sub {
                0 => {
                    for px in rows.flatten() {
                        *px = rd.cpixel()?;
                    }
                }
                1 => rows.for_each(|row| row.fill(colors[0])),
                2..=16 => {
                    let bits = match size {
                        2 => 1,
                        3..=4 => 2,
                        _ => 4,
                    };
                    for row in rows {
                        let packed = rd.take((tw * bits).div_ceil(8))?;
                        for (x, px) in row.iter_mut().enumerate() {
                            let bit = x * bits;
                            let index = (packed[bit / 8] >> (8 - bits - bit % 8)) & ((1 << bits) - 1);
                            *px = color(usize::from(index))?;
                        }
                    }
                }
                _ => {
                    let mut pixels = rows.flatten().peekable();
                    while pixels.peek().is_some() {
                        let (px, run) = if size == 0 {
                            (rd.cpixel()?, rd.run()?)
                        } else {
                            let b = rd.u8()?;
                            (color(usize::from(b & 0x7f))?, if b & 0x80 != 0 { rd.run()? } else { 1 })
                        };
                        for _ in 0..run {
                            *pixels.next().ok_or_else(|| protocol("ZRLE run past the end of a tile"))? = px;
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
