use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{DynamicImage, ExtendedColorType, ImageEncoder};

use crate::error::ImageError;
use crate::types::{GrayBuffer, RgbBuffer};

pub(crate) fn rgb_to_luma(red: u8, green: u8, blue: u8) -> u8 {
    let weighted =
        19_595_u32 * u32::from(red) + 38_470_u32 * u32::from(green) + 7_471_u32 * u32::from(blue);
    ((weighted + 32_768) >> 16) as u8
}

pub fn decode_rgb(bytes: &[u8]) -> Result<RgbBuffer, ImageError> {
    let dynamic =
        image::load_from_memory(bytes).map_err(|error| ImageError::Decode(error.to_string()))?;
    let rgb = dynamic.into_rgb8();
    let (width, height) = rgb.dimensions();
    RgbBuffer::from_raw(width, height, rgb.into_raw())
}

pub fn decode_gray(bytes: &[u8]) -> Result<GrayBuffer, ImageError> {
    let dynamic =
        image::load_from_memory(bytes).map_err(|error| ImageError::Decode(error.to_string()))?;
    match dynamic {
        DynamicImage::ImageLuma8(luma) => {
            let (width, height) = luma.dimensions();
            GrayBuffer::from_raw(width, height, luma.into_raw())
        }
        DynamicImage::ImageLumaA8(luma_alpha) => {
            let (width, height) = luma_alpha.dimensions();
            let raw = luma_alpha.into_raw();
            let data = raw.chunks_exact(2).map(|pixel| pixel[0]).collect();
            GrayBuffer::from_raw(width, height, data)
        }
        DynamicImage::ImageLuma16(_) | DynamicImage::ImageLumaA16(_) => {
            let luma = dynamic.into_luma8();
            let (width, height) = luma.dimensions();
            GrayBuffer::from_raw(width, height, luma.into_raw())
        }
        DynamicImage::ImageRgb8(_)
        | DynamicImage::ImageRgba8(_)
        | DynamicImage::ImageRgb16(_)
        | DynamicImage::ImageRgba16(_)
        | DynamicImage::ImageRgb32F(_)
        | DynamicImage::ImageRgba32F(_) => {
            let rgb = dynamic.into_rgb8();
            let (width, height) = rgb.dimensions();
            let raw = rgb.into_raw();
            let data = raw
                .chunks_exact(3)
                .map(|pixel| rgb_to_luma(pixel[0], pixel[1], pixel[2]))
                .collect();
            GrayBuffer::from_raw(width, height, data)
        }
        _ => {
            let rgb = dynamic.into_rgb8();
            let (width, height) = rgb.dimensions();
            let raw = rgb.into_raw();
            let data = raw
                .chunks_exact(3)
                .map(|pixel| rgb_to_luma(pixel[0], pixel[1], pixel[2]))
                .collect();
            GrayBuffer::from_raw(width, height, data)
        }
    }
}

pub fn encode_png_rgb(rgb: &RgbBuffer) -> Result<Vec<u8>, ImageError> {
    let mut output = Vec::new();
    let encoder =
        PngEncoder::new_with_quality(&mut output, CompressionType::Default, FilterType::Adaptive);
    encoder
        .write_image(&rgb.data, rgb.width, rgb.height, ExtendedColorType::Rgb8)
        .map_err(|error| ImageError::Encode(error.to_string()))?;
    Ok(output)
}
