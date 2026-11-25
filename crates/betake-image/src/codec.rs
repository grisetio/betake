use std::io::Cursor;

use image_webp::WebPDecoder;
use png::{BitDepth, ColorType, Compression, Filter, Transformations};

use crate::buffer::{copied, filled, product, reserved, room};
use crate::error::ImageError;
use crate::types::{GrayBuffer, RgbBuffer};

pub const MAX_IMAGE_PIXELS: u64 = 89_478_485;
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
const LARGEST_SAMPLE_BYTES: u64 = 8;
const RIFF_HEADER_BYTES: usize = 12;
const CHUNK_HEADER_BYTES: usize = 8;
const ANMF_FLAGS_OFFSET: usize = 15;
const ANMF_NO_BLEND: u8 = 0b10;
const WEBP_DECODE_BYTES_PER_PIXEL: usize = 14;
const VP8_MACROBLOCK_SIDE: usize = 16;
const VP8_MACROBLOCK_YUV_BYTES: usize = 384;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Channels {
    Gray,
    GrayAlpha,
    Rgb,
    Rgba,
}

impl Channels {
    fn count(self) -> usize {
        match self {
            Self::Gray => 1,
            Self::GrayAlpha => 2,
            Self::Rgb => 3,
            Self::Rgba => 4,
        }
    }

    fn colour(self) -> bool {
        matches!(self, Self::Rgb | Self::Rgba)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Samples {
    Byte,
    WideHighByte,
    WideClamped,
}

struct Decoded {
    width: u32,
    height: u32,
    channels: Channels,
    samples: Samples,
    data: Vec<u8>,
}

impl Decoded {
    fn pixels(&self) -> Result<usize, ImageError> {
        product(&[self.width as usize, self.height as usize])
    }

    fn sample(&self, index: usize) -> u8 {
        match self.samples {
            Samples::Byte => self.data[index],
            Samples::WideHighByte => self.data[2 * index],
            Samples::WideClamped => {
                let wide = u16::from_be_bytes([self.data[2 * index], self.data[2 * index + 1]]);
                u8::try_from(wide).unwrap_or(u8::MAX)
            }
        }
    }

    fn rgb_at(&self, pixel: usize) -> [u8; 3] {
        let base = pixel * self.channels.count();
        if self.channels.colour() {
            [
                self.sample(base),
                self.sample(base + 1),
                self.sample(base + 2),
            ]
        } else {
            let gray = self.sample(base);
            [gray, gray, gray]
        }
    }

    fn gray_at(&self, pixel: usize) -> u8 {
        if self.channels.colour() {
            let [red, green, blue] = self.rgb_at(pixel);
            rgb_to_luma(red, green, blue)
        } else {
            self.sample(pixel * self.channels.count())
        }
    }
}

pub(crate) fn rgb_to_luma(red: u8, green: u8, blue: u8) -> u8 {
    let weighted =
        19_595_u32 * u32::from(red) + 38_470_u32 * u32::from(green) + 7_471_u32 * u32::from(blue);
    ((weighted + 32_768) >> 16) as u8
}

fn checked_size(width: u32, height: u32) -> Result<(), ImageError> {
    if width == 0 || height == 0 {
        return Err(ImageError::Unidentified);
    }
    let pixels = u64::from(width) * u64::from(height);
    if pixels > 2 * MAX_IMAGE_PIXELS {
        return Err(ImageError::DecompressionBomb { pixels });
    }
    Ok(())
}

fn decode_png(bytes: &[u8]) -> Result<Decoded, ImageError> {
    let largest_image = usize::try_from(2 * MAX_IMAGE_PIXELS * LARGEST_SAMPLE_BYTES)
        .map_err(|_| ImageError::TooLarge)?;
    let mut decoder = png::Decoder::new_with_limits(
        Cursor::new(bytes),
        png::Limits {
            bytes: largest_image,
        },
    );
    let header = decoder
        .read_header_info()
        .map_err(|_| ImageError::Unidentified)?;
    let (width, height) = header.size();
    let gray_wide =
        header.color_type == ColorType::Grayscale && header.bit_depth == BitDepth::Sixteen;
    checked_size(width, height)?;
    decoder.set_transformations(Transformations::EXPAND);
    let mut reader = decoder.read_info().map_err(|_| ImageError::Unidentified)?;
    let (colour, depth) = reader.output_color_type();
    let channels = match colour {
        ColorType::Grayscale => Channels::Gray,
        ColorType::GrayscaleAlpha => Channels::GrayAlpha,
        ColorType::Rgb => Channels::Rgb,
        ColorType::Rgba => Channels::Rgba,
        ColorType::Indexed => return Err(ImageError::Unidentified),
    };
    let samples = match (depth, gray_wide) {
        (BitDepth::Sixteen, true) => Samples::WideClamped,
        (BitDepth::Sixteen, false) => Samples::WideHighByte,
        (BitDepth::Eight, _) => Samples::Byte,
        (BitDepth::One | BitDepth::Two | BitDepth::Four, _) => {
            return Err(ImageError::Unidentified);
        }
    };
    let length = reader.output_buffer_size().ok_or(ImageError::TooLarge)?;
    let mut data = filled(length, 0_u8)?;
    reader
        .next_frame(&mut data)
        .map_err(|error| ImageError::Decode(error.to_string()))?;
    Ok(Decoded {
        width,
        height,
        channels,
        samples,
        data,
    })
}

fn first_frame_flags(bytes: &[u8]) -> Option<usize> {
    let mut offset = RIFF_HEADER_BYTES;
    while let Some(header) = bytes.get(offset..offset.checked_add(CHUNK_HEADER_BYTES)?) {
        let size = usize::try_from(u32::from_le_bytes(header[4..].try_into().ok()?)).ok()?;
        if &header[..4] == b"ANMF" {
            let flags = offset + CHUNK_HEADER_BYTES + ANMF_FLAGS_OFFSET;
            return (size > ANMF_FLAGS_OFFSET && flags < bytes.len()).then_some(flags);
        }
        offset = offset
            .checked_add(CHUNK_HEADER_BYTES)?
            .checked_add(size)?
            .checked_add(size % 2)?;
    }
    None
}

fn unblended_first_frame(bytes: &[u8]) -> Result<Option<Vec<u8>>, ImageError> {
    let Some(flags) = first_frame_flags(bytes) else {
        return Ok(None);
    };
    if bytes[flags] & ANMF_NO_BLEND != 0 {
        return Ok(None);
    }
    let mut patched = copied(bytes)?;
    patched[flags] |= ANMF_NO_BLEND;
    Ok(Some(patched))
}

fn decode_webp(bytes: &[u8]) -> Result<Decoded, ImageError> {
    let decoder = WebPDecoder::new(Cursor::new(bytes)).map_err(|_| ImageError::Unidentified)?;
    let unblended = if decoder.is_animated() {
        unblended_first_frame(bytes)?
    } else {
        None
    };
    match unblended {
        Some(patched) => decode_webp_with(
            WebPDecoder::new(Cursor::new(&patched[..])).map_err(|_| ImageError::Unidentified)?,
        ),
        None => decode_webp_with(decoder),
    }
}

fn webp_decode_bytes(width: u32, height: u32) -> Result<usize, ImageError> {
    let (width, height) = (width as usize, height as usize);
    let pixels = product(&[width, height, WEBP_DECODE_BYTES_PER_PIXEL])?;
    let macroblocks = product(&[
        width.div_ceil(VP8_MACROBLOCK_SIDE),
        height.div_ceil(VP8_MACROBLOCK_SIDE),
        VP8_MACROBLOCK_YUV_BYTES,
    ])?;
    pixels.checked_add(macroblocks).ok_or(ImageError::TooLarge)
}

fn decode_webp_with(mut decoder: WebPDecoder<Cursor<&[u8]>>) -> Result<Decoded, ImageError> {
    let (width, height) = decoder.dimensions();
    checked_size(width, height)?;
    let decode_bytes = webp_decode_bytes(width, height)?;
    let channels = if decoder.has_alpha() {
        Channels::Rgba
    } else {
        Channels::Rgb
    };
    let length = decoder.output_buffer_size().ok_or(ImageError::TooLarge)?;
    let mut data = filled(length, 0_u8)?;
    room(decode_bytes)?;
    decoder
        .read_image(&mut data)
        .map_err(|error| ImageError::Decode(error.to_string()))?;
    Ok(Decoded {
        width,
        height,
        channels,
        samples: Samples::Byte,
        data,
    })
}

fn decode(bytes: &[u8]) -> Result<Decoded, ImageError> {
    if bytes.starts_with(PNG_SIGNATURE) {
        decode_png(bytes)
    } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        decode_webp(bytes)
    } else {
        Err(ImageError::Unidentified)
    }
}

pub fn decode_rgb(bytes: &[u8]) -> Result<RgbBuffer, ImageError> {
    let decoded = decode(bytes)?;
    let pixels = decoded.pixels()?;
    let mut data = reserved(product(&[pixels, 3])?)?;
    for pixel in 0..pixels {
        data.extend_from_slice(&decoded.rgb_at(pixel));
    }
    RgbBuffer::from_raw(decoded.width, decoded.height, data)
}

pub fn decode_gray(bytes: &[u8]) -> Result<GrayBuffer, ImageError> {
    let decoded = decode(bytes)?;
    let pixels = decoded.pixels()?;
    let mut data = reserved(pixels)?;
    data.extend((0..pixels).map(|pixel| decoded.gray_at(pixel)));
    GrayBuffer::from_raw(decoded.width, decoded.height, data)
}

pub fn encode_png_rgb(rgb: &RgbBuffer) -> Result<Vec<u8>, ImageError> {
    let mut output = Vec::new();
    let mut encoder = png::Encoder::new(&mut output, rgb.width, rgb.height);
    encoder.set_color(ColorType::Rgb);
    encoder.set_depth(BitDepth::Eight);
    encoder.set_compression(Compression::Balanced);
    encoder.set_filter(Filter::Adaptive);
    let mut writer = encoder
        .write_header()
        .map_err(|error| ImageError::Encode(error.to_string()))?;
    writer
        .write_image_data(&rgb.data)
        .map_err(|error| ImageError::Encode(error.to_string()))?;
    writer
        .finish()
        .map_err(|error| ImageError::Encode(error.to_string()))?;
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::{decode_rgb, webp_decode_bytes};
    use crate::buffer::room;
    use crate::error::ImageError;

    const LARGEST_SIDE: u32 = 1 << 30;

    fn vp8x_header(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = b"RIFF\0\0\0\0WEBPVP8X\x0a\0\0\0\0\0\0\0".to_vec();
        bytes.extend_from_slice(&(width - 1).to_le_bytes()[..3]);
        bytes.extend_from_slice(&(height - 1).to_le_bytes()[..3]);
        bytes.extend_from_slice(b"VP8L\x05\0\0\0\x2f\0\0\0\0\0");
        let riff_size = u32::try_from(bytes.len() - 8).unwrap_or(u32::MAX);
        bytes[4..8].copy_from_slice(&riff_size.to_le_bytes());
        bytes
    }

    #[test]
    fn webp_decode_past_addressable_memory_is_too_large() {
        assert_eq!(
            Err(ImageError::TooLarge),
            webp_decode_bytes(u32::MAX, u32::MAX)
        );
        assert_eq!(
            Err(ImageError::TooLarge),
            webp_decode_bytes(LARGEST_SIDE, LARGEST_SIDE).and_then(room)
        );
    }

    #[test]
    fn oversized_webp_header_fails_before_decoding() {
        let (width, height) = (1 << 15, 1 << 14);
        assert_eq!(
            Err(ImageError::DecompressionBomb {
                pixels: u64::from(width) * u64::from(height)
            }),
            decode_rgb(&vp8x_header(width, height)).map(|_| ())
        );
    }
}
