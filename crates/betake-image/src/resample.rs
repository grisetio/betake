use std::f64::consts::PI;

use crate::buffer::{filled, product, reserved};
use crate::error::ImageError;
use crate::types::{GrayBuffer, RgbBuffer};

const I64_SPAN: f64 = 9_223_372_036_854_775_808.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResampleFilter {
    Bilinear,
    Bicubic,
    Lanczos,
}

impl ResampleFilter {
    fn support(self) -> f64 {
        match self {
            Self::Bilinear => 1.0,
            Self::Bicubic => 2.0,
            Self::Lanczos => 3.0,
        }
    }

    fn eval(self, x: f64) -> f64 {
        match self {
            Self::Bilinear => {
                let x = x.abs();
                if x < 1.0 { 1.0 - x } else { 0.0 }
            }
            Self::Bicubic => {
                let a = -0.5;
                let x = x.abs();
                if x < 1.0 {
                    ((a + 2.0) * x - (a + 3.0)) * x * x + 1.0
                } else if x < 2.0 {
                    (((x - 5.0) * x + 8.0) * x - 4.0) * a
                } else {
                    0.0
                }
            }
            Self::Lanczos => {
                if (-3.0..3.0).contains(&x) {
                    sinc(x) * sinc(x / 3.0)
                } else {
                    0.0
                }
            }
        }
    }
}

fn sinc(x: f64) -> f64 {
    if x == 0.0 {
        1.0
    } else {
        let scaled = x * PI;
        scaled.sin() / scaled
    }
}

pub(crate) fn round_half_even_i64(value: f64) -> Result<i64, ImageError> {
    if !value.is_finite() {
        return Err(ImageError::NonFinite);
    }
    let rounded = value.round_ties_even();
    if (-I64_SPAN..I64_SPAN).contains(&rounded) {
        Ok(rounded as i64)
    } else {
        Err(ImageError::NonFinite)
    }
}

pub(crate) fn round_positive_u32(value: f64) -> Result<u32, ImageError> {
    let rounded = round_half_even_i64(value)?.max(1);
    u32::try_from(rounded).map_err(|_| ImageError::InvalidDimensions)
}

const PRECISION_BITS: u32 = 32 - 8 - 2;
const COEFFICIENT_BYTES: usize = 8;

struct Coeffs {
    bounds: Vec<(usize, usize)>,
    weights: Vec<i64>,
    ksize: usize,
}

fn precompute_coeffs(
    in_size: usize,
    box_min: f32,
    box_max: f32,
    out_size: usize,
    filter: ResampleFilter,
) -> Result<Coeffs, ImageError> {
    let scale = f64::from(box_max - box_min) / out_size as f64;
    let filter_scale = scale.max(1.0);
    let support = filter.support() * filter_scale;
    let ksize = (support.ceil() as usize)
        .checked_mul(2)
        .and_then(|doubled| doubled.checked_add(1))
        .ok_or(ImageError::TooLarge)?;
    let row_bytes = ksize
        .checked_mul(COEFFICIENT_BYTES)
        .filter(|&bytes| bytes <= i32::MAX as usize)
        .ok_or(ImageError::TooLarge)?;
    if out_size > i32::MAX as usize / row_bytes {
        return Err(ImageError::TooLarge);
    }
    let inv_filter_scale = 1.0 / filter_scale;

    let mut bounds = reserved(out_size)?;
    let mut float_weights = filled(out_size * ksize, 0.0_f64)?;

    for xx in 0..out_size {
        let center = f64::from(box_min) + (xx as f64 + 0.5) * scale;
        let xmin = ((center - support + 0.5) as i64).max(0) as usize;
        let xmax = ((center + support + 0.5) as i64).clamp(0, in_size as i64) as usize;
        let count = xmax.saturating_sub(xmin);
        let row = &mut float_weights[xx * ksize..xx * ksize + count];
        let mut weight_sum = 0.0;
        for (offset, slot) in row.iter_mut().enumerate() {
            let distance = ((xmin + offset) as f64 - center + 0.5) * inv_filter_scale;
            let weight = filter.eval(distance);
            *slot = weight;
            weight_sum += weight;
        }
        if weight_sum != 0.0 {
            for slot in row.iter_mut() {
                *slot /= weight_sum;
            }
        }
        bounds.push((xmin, count));
    }

    let scale_fp = f64::from(1_u32 << PRECISION_BITS);
    let mut weights = reserved(float_weights.len())?;
    weights.extend(float_weights.into_iter().map(|v| {
        if v < 0.0 {
            (-0.5 + v * scale_fp) as i64
        } else {
            (0.5 + v * scale_fp) as i64
        }
    }));

    Ok(Coeffs {
        bounds,
        weights,
        ksize,
    })
}

fn resample_horizontal<const C: usize>(
    src: &[u8],
    width: usize,
    rows: std::ops::Range<usize>,
    coeffs: &Coeffs,
) -> Result<Vec<u8>, ImageError> {
    let out_width = coeffs.bounds.len();
    let half = 1_i64 << (PRECISION_BITS - 1);
    let mut out = filled(product(&[rows.len(), out_width, C])?, 0_u8)?;
    for (y, source_row) in rows.enumerate() {
        let src_row = &src[source_row * width * C..(source_row + 1) * width * C];
        let dst_row = &mut out[y * out_width * C..(y + 1) * out_width * C];
        for (xx, &(xmin, count)) in coeffs.bounds.iter().enumerate() {
            let weights = &coeffs.weights[xx * coeffs.ksize..xx * coeffs.ksize + count];
            let mut acc = [half; C];
            for (offset, &weight) in weights.iter().enumerate() {
                let base = (xmin + offset) * C;
                for channel in 0..C {
                    acc[channel] += i64::from(src_row[base + channel]) * weight;
                }
            }
            let dst_base = xx * C;
            for channel in 0..C {
                dst_row[dst_base + channel] = (acc[channel] >> PRECISION_BITS).clamp(0, 255) as u8;
            }
        }
    }
    Ok(out)
}

fn resample_vertical<const C: usize>(
    src: &[u8],
    width: usize,
    first_row: usize,
    coeffs: &Coeffs,
) -> Result<Vec<u8>, ImageError> {
    let out_height = coeffs.bounds.len();
    let half = 1_i64 << (PRECISION_BITS - 1);
    let row_len = width * C;
    let mut out = filled(product(&[out_height, row_len])?, 0_u8)?;
    for (yy, &(ymin, count)) in coeffs.bounds.iter().enumerate() {
        let weights = &coeffs.weights[yy * coeffs.ksize..yy * coeffs.ksize + count];
        let dst_row = &mut out[yy * row_len..(yy + 1) * row_len];
        let start = ymin - first_row;
        for col in 0..row_len {
            let mut acc = half;
            for (offset, &weight) in weights.iter().enumerate() {
                acc += i64::from(src[(start + offset) * row_len + col]) * weight;
            }
            dst_row[col] = (acc >> PRECISION_BITS).clamp(0, 255) as u8;
        }
    }
    Ok(out)
}

struct Resampled {
    width: u32,
    height: u32,
    data: Vec<u8>,
}

fn cropped<const C: usize>(
    src: &[u8],
    width: usize,
    height: usize,
    [left, top, right, bottom]: [f32; 4],
) -> Result<Resampled, ImageError> {
    let (left, top) = (left as usize, top as usize);
    let (right, bottom) = (right as usize, bottom as usize);
    let out_width = right - left;
    let out_height = bottom - top;
    let mut data = filled(product(&[out_width, out_height, C])?, 0_u8)?;
    let shown = width.saturating_sub(left).min(out_width) * C;
    let rows = if shown == 0 {
        0
    } else {
        height.saturating_sub(top).min(out_height)
    };
    for (row, dst_row) in data.chunks_exact_mut(out_width * C).take(rows).enumerate() {
        let start = ((top + row) * width + left) * C;
        dst_row[..shown].copy_from_slice(&src[start..start + shown]);
    }
    Ok(Resampled {
        width: u32::try_from(out_width).map_err(|_| ImageError::TooLarge)?,
        height: u32::try_from(out_height).map_err(|_| ImageError::TooLarge)?,
        data,
    })
}

fn copied(src: &[u8]) -> Result<Vec<u8>, ImageError> {
    let mut copy = reserved(src.len())?;
    copy.extend_from_slice(src);
    Ok(copy)
}

fn resample_channels<const C: usize>(
    src: &[u8],
    in_width: u32,
    in_height: u32,
    out_width: u32,
    out_height: u32,
    filter: ResampleFilter,
    crop: Option<[f64; 4]>,
) -> Result<Resampled, ImageError> {
    if in_width == 0 || in_height == 0 || out_width == 0 || out_height == 0 {
        return Err(ImageError::InvalidDimensions);
    }
    let width = in_width as usize;
    let height = in_height as usize;
    let whole = [0.0, 0.0, f64::from(in_width), f64::from(in_height)];
    let requested = crop.unwrap_or(whole);
    if requested.iter().any(|value| !value.is_finite()) {
        return Err(ImageError::InvalidCrop);
    }
    let resampled = |data| Resampled {
        width: out_width,
        height: out_height,
        data,
    };
    if (out_width, out_height) == (in_width, in_height) && requested == whole {
        return copied(src).map(resampled);
    }
    let [left, top, right, bottom] = requested.map(|value| value as f32);
    if left < 0.0
        || top < 0.0
        || right > in_width as f32
        || bottom > in_height as f32
        || right - left < 0.0
        || bottom - top < 0.0
    {
        return Err(ImageError::InvalidCrop);
    }

    if left - left.trunc() == 0.0
        && right - left == out_width as f32
        && top - top.trunc() == 0.0
        && bottom - top == out_height as f32
    {
        return cropped::<C>(src, width, height, [left, top, right, bottom]);
    }

    let need_x = out_width != in_width || left != 0.0 || right != out_width as f32;
    let need_y = out_height != in_height || top != 0.0 || bottom != out_height as f32;

    let horizontal = precompute_coeffs(width, left, right, out_width as usize, filter)?;
    let vertical = precompute_coeffs(height, top, bottom, out_height as usize, filter)?;
    let first_row = vertical.bounds.first().map_or(0, |&(ymin, _)| ymin);
    let last_row = vertical
        .bounds
        .last()
        .map_or(height, |&(ymin, count)| ymin + count);

    let (current, current_width, current_first_row) = if need_x {
        (
            resample_horizontal::<C>(src, width, first_row..last_row, &horizontal)?,
            out_width as usize,
            first_row,
        )
    } else {
        (copied(src)?, width, 0)
    };

    if need_y {
        resample_vertical::<C>(&current, current_width, current_first_row, &vertical).map(resampled)
    } else {
        Ok(resampled(current))
    }
}

pub fn resample_rgb(
    src: &RgbBuffer,
    out_width: u32,
    out_height: u32,
    filter: ResampleFilter,
    crop: Option<[f64; 4]>,
) -> Result<RgbBuffer, ImageError> {
    let out = resample_channels::<3>(
        &src.data, src.width, src.height, out_width, out_height, filter, crop,
    )?;
    RgbBuffer::from_raw(out.width, out.height, out.data)
}

pub fn resample_gray(
    src: &GrayBuffer,
    out_width: u32,
    out_height: u32,
    filter: ResampleFilter,
    crop: Option<[f64; 4]>,
) -> Result<GrayBuffer, ImageError> {
    let out = resample_channels::<1>(
        &src.data, src.width, src.height, out_width, out_height, filter, crop,
    )?;
    GrayBuffer::from_raw(out.width, out.height, out.data)
}

#[cfg(test)]
mod tests {
    use super::{ResampleFilter, resample_gray};
    use crate::error::ImageError;
    use crate::types::GrayBuffer;

    const PAST_F32: u32 = 16_777_219;

    fn ramp(width: u32, height: u32) -> Result<GrayBuffer, ImageError> {
        let data = (0..width as usize * height as usize)
            .map(|index| (index % 251) as u8)
            .collect();
        GrayBuffer::from_raw(width, height, data)
    }

    #[test]
    fn unchanged_axis_too_long_for_its_coefficients_fails_as_pillow_does() -> Result<(), ImageError>
    {
        let height = 38_347_923;
        let column = GrayBuffer::from_raw(1, height, vec![0; height as usize])?;
        assert!(matches!(
            resample_gray(&column, 2, height, ResampleFilter::Lanczos, None),
            Err(ImageError::TooLarge)
        ));
        Ok(())
    }

    #[test]
    fn crop_edge_rounded_past_the_row_pads_with_zero() -> Result<(), ImageError> {
        let row = ramp(PAST_F32, 1)?;
        let crop = [1.0, 0.0, f64::from(PAST_F32), 1.0];
        let out = resample_gray(&row, PAST_F32, 1, ResampleFilter::Bilinear, Some(crop))?;
        assert_eq!((PAST_F32, 1), (out.width, out.height));
        assert_eq!(&row.data[1..], &out.data[..out.data.len() - 1]);
        assert_eq!(Some(&0), out.data.last());
        Ok(())
    }

    #[test]
    fn crop_edge_rounded_past_the_column_pads_with_zero() -> Result<(), ImageError> {
        let column = ramp(1, PAST_F32)?;
        let crop = [0.0, 1.0, 1.0, f64::from(PAST_F32)];
        let out = resample_gray(&column, 1, PAST_F32, ResampleFilter::Bilinear, Some(crop))?;
        assert_eq!((1, PAST_F32), (out.width, out.height));
        assert_eq!(&column.data[1..], &out.data[..out.data.len() - 1]);
        assert_eq!(Some(&0), out.data.last());
        Ok(())
    }

    #[test]
    fn crop_wider_than_the_row_takes_the_rounded_size() -> Result<(), ImageError> {
        let row = ramp(PAST_F32, 1)?;
        let crop = [0.0, 0.0, f64::from(PAST_F32 + 1), 1.0];
        let out = resample_gray(&row, PAST_F32, 1, ResampleFilter::Bilinear, Some(crop))?;
        assert_eq!((PAST_F32 + 1, 1), (out.width, out.height));
        assert_eq!(&row.data[..], &out.data[..row.data.len()]);
        assert_eq!(Some(&0), out.data.last());
        Ok(())
    }
}
