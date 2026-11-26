use std::io::Cursor;

use image_webp::WebPDecoder;
use png::{BitDepth, ColorType, Compression, Filter, Transformations};

use crate::buffer::{copied, filled, product, reserved, room};
use crate::error::ImageError;
use crate::types::{GrayBuffer, RgbBuffer};
use crate::webp::{self, Sides};

pub const MAX_IMAGE_PIXELS: u64 = 89_478_485;
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
const LARGEST_SAMPLE_BYTES: u64 = 8;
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

fn unblended_first_frame(bytes: &[u8]) -> Result<Option<Vec<u8>>, ImageError> {
    let Some(flags) = webp::first_frame_flags(bytes) else {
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
    let (width, height) = decoder.dimensions();
    checked_size(width, height)?;
    let bitstream_bytes = webp::bitstream_bytes(bytes, Sides { width, height })?;
    let unblended = if decoder.is_animated() {
        unblended_first_frame(bytes)?
    } else {
        None
    };
    match unblended {
        Some(patched) => decode_webp_with(
            WebPDecoder::new(Cursor::new(&patched[..])).map_err(|_| ImageError::Unidentified)?,
            bitstream_bytes,
        ),
        None => decode_webp_with(decoder, bitstream_bytes),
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

fn decode_webp_with(
    mut decoder: WebPDecoder<Cursor<&[u8]>>,
    bitstream_bytes: usize,
) -> Result<Decoded, ImageError> {
    let (width, height) = decoder.dimensions();
    let decode_bytes = webp_decode_bytes(width, height)?
        .checked_add(bitstream_bytes)
        .ok_or(ImageError::TooLarge)?;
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
    const VP8X_ALPHA: u8 = 0b1_0000;
    const VP8X_ANIMATION: u8 = 0b10;
    const VP8_TWO_BY_TWO: [u8; 46] = [
        0xf0, 0x01, 0x00, 0x9d, 0x01, 0x2a, 0x02, 0x00, 0x02, 0x00, 0x01, 0x40, 0x26, 0x25, 0xa0,
        0x02, 0x74, 0xba, 0x01, 0xf8, 0x00, 0x04, 0xc8, 0x00, 0x00, 0xfe, 0xae, 0x17, 0xff, 0x36,
        0x04, 0x0c, 0xd0, 0xfa, 0x60, 0xff, 0xd2, 0x6c, 0xf1, 0x36, 0x78, 0x9b, 0x3e, 0x39, 0x80,
        0x00,
    ];
    const VP8L_TWO_BY_TWO: [u8; 17] = [
        0x2f, 0x01, 0x40, 0x00, 0x00, 0x07, 0x50, 0xe4, 0x2a, 0xd4, 0xa3, 0xff, 0x81, 0x88, 0xe8,
        0x7f, 0x00,
    ];

    fn chunk(fourcc: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut bytes = fourcc.to_vec();
        bytes.extend_from_slice(
            &u32::try_from(payload.len())
                .unwrap_or(u32::MAX)
                .to_le_bytes(),
        );
        bytes.extend_from_slice(payload);
        if payload.len() % 2 == 1 {
            bytes.push(0);
        }
        bytes
    }

    fn riff(chunks: &[Vec<u8>]) -> Vec<u8> {
        let body = chunks.concat();
        let mut bytes = b"RIFF".to_vec();
        bytes.extend_from_slice(
            &u32::try_from(body.len() + 4)
                .unwrap_or(u32::MAX)
                .to_le_bytes(),
        );
        bytes.extend_from_slice(b"WEBP");
        bytes.extend(body);
        bytes
    }

    fn le24(value: u32) -> [u8; 3] {
        let [low, middle, high, _] = value.to_le_bytes();
        [low, middle, high]
    }

    fn vp8x(flags: u8, width: u32, height: u32) -> Vec<u8> {
        let mut payload = vec![flags, 0, 0, 0];
        payload.extend(le24(width - 1));
        payload.extend(le24(height - 1));
        chunk(b"VP8X", &payload)
    }

    fn animated(canvas: u32, frame: u32) -> Vec<u8> {
        let mut alpha = vec![0];
        alpha.resize(1 + (frame * frame) as usize, u8::MAX);
        let mut anmf = [
            le24(0),
            le24(0),
            le24(frame - 1),
            le24(frame - 1),
            le24(100),
        ]
        .concat();
        anmf.push(0);
        anmf.extend(chunk(b"ALPH", &alpha));
        anmf.extend(chunk(b"VP8 ", &VP8_TWO_BY_TWO));
        riff(&[
            vp8x(VP8X_ALPHA | VP8X_ANIMATION, canvas, canvas),
            chunk(b"ANIM", &[0; 6]),
            chunk(b"ANMF", &anmf),
        ])
    }

    fn two_by_two_frame(image: &[u8]) -> Vec<u8> {
        let mut anmf = [le24(0), le24(0), le24(1), le24(1), le24(100)].concat();
        anmf.push(0);
        anmf.extend_from_slice(image);
        chunk(b"ANMF", &anmf)
    }

    fn two_frames(second: &[u8]) -> Vec<u8> {
        riff(&[
            vp8x(VP8X_ANIMATION, 2, 2),
            chunk(b"ANIM", &[0; 6]),
            two_by_two_frame(&chunk(b"VP8L", &VP8L_TWO_BY_TWO)),
            two_by_two_frame(second),
        ])
    }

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

    #[test]
    fn animated_webp_whose_frame_matches_its_bitstream_decodes() -> Result<(), ImageError> {
        let rgb = decode_rgb(&animated(2, 2))?;
        assert_eq!((2, 2, 12), (rgb.width, rgb.height, rgb.data.len()));
        Ok(())
    }

    #[test]
    fn animated_webp_whose_bitstream_disagrees_with_its_frame_fails_before_decoding() {
        assert_eq!(
            Err(ImageError::Decode(
                "VP8 bitstream is 2x2 where its header gives 1x1".to_owned()
            )),
            decode_rgb(&animated(2, 1)).map(|_| ())
        );
    }

    #[test]
    fn animated_webp_frame_outside_its_canvas_fails_before_decoding() {
        assert_eq!(
            Err(ImageError::Decode(
                "2x2 frame at (0, 0) lies outside the 1x1 canvas".to_owned()
            )),
            decode_rgb(&animated(1, 2)).map(|_| ())
        );
    }

    #[test]
    fn animated_webp_with_a_broken_later_frame_fails_as_pillow_does() -> Result<(), ImageError> {
        let rgb = decode_rgb(&two_frames(&chunk(b"VP8L", &VP8L_TWO_BY_TWO)))?;
        assert_eq!((2, 2), (rgb.width, rgb.height));
        assert_eq!(
            Err(ImageError::Decode(
                "VP8L chunk is shorter than its header".to_owned()
            )),
            decode_rgb(&two_frames(&chunk(b"VP8L", &[0x2f]))).map(|_| ())
        );
        let mut huge = VP8_TWO_BY_TWO;
        huge[6..10].copy_from_slice(&[0xff, 0x3f, 0xff, 0x3f]);
        assert_eq!(
            Err(ImageError::Decode(
                "VP8 bitstream is 16383x16383 where its header gives 2x2".to_owned()
            )),
            decode_rgb(&two_frames(&chunk(b"VP8 ", &huge))).map(|_| ())
        );
        Ok(())
    }

    #[test]
    fn webp_bitstream_larger_than_its_canvas_fails_before_decoding() {
        let mut huge = VP8_TWO_BY_TWO;
        huge[6..10].copy_from_slice(&[0xff, 0x3f, 0xff, 0x3f]);
        assert_eq!(
            Err(ImageError::Decode(
                "VP8 bitstream is 16383x16383 where its header gives 1x1".to_owned()
            )),
            decode_rgb(&riff(&[vp8x(0, 1, 1), chunk(b"VP8 ", &huge)])).map(|_| ())
        );
    }

    #[test]
    fn vp8_first_partition_past_its_chunk_fails_before_decoding() {
        let mut long = VP8_TWO_BY_TWO;
        long[..3].copy_from_slice(&le24((0x7_ffff << 5) | 0b1_0000));
        assert_eq!(
            Err(ImageError::Decode(
                "VP8 first partition of 524287 bytes runs past its chunk".to_owned()
            )),
            decode_rgb(&riff(&[chunk(b"VP8 ", &long)])).map(|_| ())
        );
    }
}
