use std::fmt;

use crate::buffer::product;
use crate::error::ImageError;

const RIFF_HEADER_BYTES: usize = 12;
const CHUNK_HEADER_BYTES: usize = 8;
const ANMF_HEADER_BYTES: usize = 16;
const ANMF_FLAGS_OFFSET: usize = 15;
const VP8_HEADER_BYTES: usize = 10;
const VP8_START_CODE: [u8; 3] = [0x9d, 0x01, 0x2a];
const VP8_SIDE_MASK: u16 = 0x3fff;
const VP8_PARTITION_SHIFT: u32 = 5;
const VP8_LARGEST_PARTITION_BYTES: usize = 1 << 24;
const VP8_PARTITION_COPIES: usize = 3;
const VP8L_HEADER_BYTES: usize = 5;
const VP8L_SIGNATURE: u8 = 0x2f;
const VP8L_SIDE_BITS: u32 = 14;
const VP8L_SIDE_MASK: u32 = (1 << VP8L_SIDE_BITS) - 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Sides {
    pub(crate) width: u32,
    pub(crate) height: u32,
}

impl fmt::Display for Sides {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}x{}", self.width, self.height)
    }
}

struct Chunk<'a> {
    fourcc: [u8; 4],
    start: usize,
    payload: &'a [u8],
}

struct Chunks<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> Iterator for Chunks<'a> {
    type Item = Chunk<'a>;

    fn next(&mut self) -> Option<Chunk<'a>> {
        let start = self.offset.checked_add(CHUNK_HEADER_BYTES)?;
        let header = self.bytes.get(self.offset..start)?;
        let fourcc = header[..4].try_into().ok()?;
        let size = usize::try_from(u32::from_le_bytes(header[4..].try_into().ok()?)).ok()?;
        let end = start.checked_add(size)?;
        self.offset = end.checked_add(size % 2)?;
        let available = self.bytes.len();
        Some(Chunk {
            fourcc,
            start,
            payload: &self.bytes[start.min(available)..end.min(available)],
        })
    }
}

fn chunks(bytes: &[u8], offset: usize) -> Chunks<'_> {
    Chunks { bytes, offset }
}

fn le24(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], 0])
}

fn malformed(message: impl Into<String>) -> ImageError {
    ImageError::Decode(message.into())
}

pub(crate) fn first_frame_flags(bytes: &[u8]) -> Option<usize> {
    let frame = chunks(bytes, RIFF_HEADER_BYTES).find(|chunk| &chunk.fourcc == b"ANMF")?;
    (frame.payload.len() > ANMF_FLAGS_OFFSET).then_some(frame.start + ANMF_FLAGS_OFFSET)
}

pub(crate) fn bitstream_bytes(bytes: &[u8], canvas: Sides) -> Result<usize, ImageError> {
    let mut top = chunks(bytes, RIFF_HEADER_BYTES);
    let Some(first) = top.next() else {
        return Ok(0);
    };
    match &first.fourcc {
        b"VP8 " => vp8_bytes(first.payload, canvas),
        b"VP8L" => vp8l_bytes(first.payload, canvas),
        b"VP8X" => top.try_fold(0, |largest: usize, chunk| {
            let bytes = match &chunk.fourcc {
                b"VP8 " => vp8_bytes(chunk.payload, canvas)?,
                b"VP8L" => vp8l_bytes(chunk.payload, canvas)?,
                b"ANMF" => frame_bytes(chunk.payload, canvas)?,
                _ => 0,
            };
            Ok(largest.max(bytes))
        }),
        _ => Ok(0),
    }
}

fn frame_bytes(payload: &[u8], canvas: Sides) -> Result<usize, ImageError> {
    let header = payload
        .get(..ANMF_HEADER_BYTES)
        .ok_or_else(|| malformed("ANMF chunk is shorter than its header"))?;
    let (left, top) = (2 * le24(&header[0..3]), 2 * le24(&header[3..6]));
    let frame = Sides {
        width: le24(&header[6..9]) + 1,
        height: le24(&header[9..12]) + 1,
    };
    if left + frame.width > canvas.width || top + frame.height > canvas.height {
        return Err(malformed(format!(
            "{frame} frame at ({left}, {top}) lies outside the {canvas} canvas"
        )));
    }
    let mut inner = chunks(payload, ANMF_HEADER_BYTES);
    let Some(image) = inner.next() else {
        return Ok(0);
    };
    match &image.fourcc {
        b"ALPH" => match inner.next() {
            Some(colour) if &colour.fourcc == b"VP8 " => vp8_bytes(colour.payload, frame),
            Some(_) | None => Err(malformed("ALPH chunk is not followed by a VP8 chunk")),
        },
        b"VP8 " => vp8_bytes(image.payload, frame),
        b"VP8L" => vp8l_bytes(image.payload, frame),
        _ => Ok(0),
    }
}

fn vp8_bytes(payload: &[u8], expected: Sides) -> Result<usize, ImageError> {
    let header = payload
        .get(..VP8_HEADER_BYTES)
        .ok_or_else(|| malformed("VP8 chunk is shorter than its header"))?;
    let tag = le24(&header[0..3]);
    if tag & 1 != 0 {
        return Err(malformed("VP8 frame is not a keyframe"));
    }
    if header[3..6] != VP8_START_CODE {
        return Err(malformed("VP8 frame has no start code"));
    }
    let side = |low: u8, high: u8| u32::from(u16::from_le_bytes([low, high]) & VP8_SIDE_MASK);
    let found = Sides {
        width: side(header[6], header[7]),
        height: side(header[8], header[9]),
    };
    if found != expected {
        return Err(malformed(format!(
            "VP8 bitstream is {found} where its header gives {expected}"
        )));
    }
    let first_partition = (tag >> VP8_PARTITION_SHIFT) as usize;
    if first_partition > payload.len() - VP8_HEADER_BYTES {
        return Err(malformed(format!(
            "VP8 first partition of {first_partition} bytes runs past its chunk"
        )));
    }
    product(&[payload.len(), VP8_PARTITION_COPIES])?
        .checked_add(VP8_LARGEST_PARTITION_BYTES)
        .ok_or(ImageError::TooLarge)
}

fn vp8l_bytes(payload: &[u8], expected: Sides) -> Result<usize, ImageError> {
    let header = payload
        .get(..VP8L_HEADER_BYTES)
        .ok_or_else(|| malformed("VP8L chunk is shorter than its header"))?;
    if header[0] != VP8L_SIGNATURE {
        return Err(malformed("VP8L bitstream has no signature"));
    }
    let bits = u32::from_le_bytes([header[1], header[2], header[3], header[4]]);
    let found = Sides {
        width: (bits & VP8L_SIDE_MASK) + 1,
        height: ((bits >> VP8L_SIDE_BITS) & VP8L_SIDE_MASK) + 1,
    };
    if found != expected {
        return Err(malformed(format!(
            "VP8L bitstream is {found} where its header gives {expected}"
        )));
    }
    Ok(0)
}
