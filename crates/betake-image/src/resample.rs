use std::f64::consts::PI;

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

struct Coeffs {
    bounds: Vec<(usize, usize)>,
    weights: Vec<i64>,
    ksize: usize,
    precision_bits: u32,
}

fn precompute_coeffs(
    in_size: usize,
    box_min: f64,
    box_max: f64,
    out_size: usize,
    filter: ResampleFilter,
) -> Coeffs {
    let scale = (box_max - box_min) / out_size as f64;
    let filter_scale = scale.max(1.0);
    let support = filter.support() * filter_scale;
    let ksize = (support.ceil() as usize) * 2 + 1;
    let inv_filter_scale = 1.0 / filter_scale;

    let mut bounds = Vec::with_capacity(out_size);
    let mut float_weights = vec![0.0_f64; out_size * ksize];

    for xx in 0..out_size {
        let center = box_min + (xx as f64 + 0.5) * scale;
        let xmin_raw = (center - support + 0.5).trunc() as isize;
        let xmin = xmin_raw.max(0) as usize;
        let xmax_raw = (center + support + 0.5).trunc() as isize;
        let xmax = xmax_raw.clamp(0, in_size as isize) as usize;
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

    let mut max_sum = 0.0_f64;
    for (xx, &(_, count)) in bounds.iter().enumerate() {
        let sum: f64 = float_weights[xx * ksize..xx * ksize + count]
            .iter()
            .map(|v| v.abs())
            .sum();
        if sum > max_sum {
            max_sum = sum;
        }
    }

    let mut precision_bits: u32 = 22;
    while precision_bits > 0
        && max_sum * 255.0 * f64::from(1_u32 << precision_bits) >= 2_147_483_648.0
    {
        precision_bits -= 1;
    }

    let scale_fp = f64::from(1_u32 << precision_bits);
    let weights = float_weights
        .into_iter()
        .map(|v| {
            if v < 0.0 {
                (-0.5 + v * scale_fp) as i64
            } else {
                (0.5 + v * scale_fp) as i64
            }
        })
        .collect();

    Coeffs {
        bounds,
        weights,
        ksize,
        precision_bits,
    }
}

fn resample_horizontal<const C: usize>(
    src: &[u8],
    width: usize,
    height: usize,
    coeffs: &Coeffs,
) -> Vec<u8> {
    let out_width = coeffs.bounds.len();
    let half = 1_i64 << (coeffs.precision_bits - 1);
    let mut out = vec![0_u8; height * out_width * C];
    for y in 0..height {
        let src_row = &src[y * width * C..(y + 1) * width * C];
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
                dst_row[dst_base + channel] =
                    (acc[channel] >> coeffs.precision_bits).clamp(0, 255) as u8;
            }
        }
    }
    out
}

fn resample_vertical<const C: usize>(src: &[u8], width: usize, coeffs: &Coeffs) -> Vec<u8> {
    let out_height = coeffs.bounds.len();
    let half = 1_i64 << (coeffs.precision_bits - 1);
    let row_len = width * C;
    let mut out = vec![0_u8; out_height * row_len];
    for (yy, &(ymin, count)) in coeffs.bounds.iter().enumerate() {
        let weights = &coeffs.weights[yy * coeffs.ksize..yy * coeffs.ksize + count];
        let dst_row = &mut out[yy * row_len..(yy + 1) * row_len];
        for col in 0..row_len {
            let mut acc = half;
            for (offset, &weight) in weights.iter().enumerate() {
                acc += i64::from(src[(ymin + offset) * row_len + col]) * weight;
            }
            dst_row[col] = (acc >> coeffs.precision_bits).clamp(0, 255) as u8;
        }
    }
    out
}

fn resample_channels<const C: usize>(
    src: &[u8],
    in_width: u32,
    in_height: u32,
    out_width: u32,
    out_height: u32,
    filter: ResampleFilter,
    crop: Option<[f64; 4]>,
) -> Result<Vec<u8>, ImageError> {
    if in_width == 0 || in_height == 0 || out_width == 0 || out_height == 0 {
        return Err(ImageError::InvalidDimensions);
    }
    let width = in_width as usize;
    let height = in_height as usize;
    let [left, top, right, bottom] =
        crop.unwrap_or([0.0, 0.0, f64::from(in_width), f64::from(in_height)]);
    if !left.is_finite()
        || !top.is_finite()
        || !right.is_finite()
        || !bottom.is_finite()
        || left < 0.0
        || top < 0.0
        || right > f64::from(in_width)
        || bottom > f64::from(in_height)
        || left > right
        || top > bottom
    {
        return Err(ImageError::InvalidCrop);
    }

    let need_x = out_width != in_width || left != 0.0 || right != f64::from(in_width);
    let need_y = out_height != in_height || top != 0.0 || bottom != f64::from(in_height);

    let (current, current_width) = if need_x {
        let coeffs = precompute_coeffs(width, left, right, out_width as usize, filter);
        (
            resample_horizontal::<C>(src, width, height, &coeffs),
            out_width as usize,
        )
    } else {
        (src.to_vec(), width)
    };

    if need_y {
        let coeffs = precompute_coeffs(height, top, bottom, out_height as usize, filter);
        Ok(resample_vertical::<C>(&current, current_width, &coeffs))
    } else {
        Ok(current)
    }
}

pub fn resample_rgb(
    src: &RgbBuffer,
    out_width: u32,
    out_height: u32,
    filter: ResampleFilter,
    crop: Option<[f64; 4]>,
) -> Result<RgbBuffer, ImageError> {
    let data = resample_channels::<3>(
        &src.data, src.width, src.height, out_width, out_height, filter, crop,
    )?;
    RgbBuffer::from_raw(out_width, out_height, data)
}

pub fn resample_gray(
    src: &GrayBuffer,
    out_width: u32,
    out_height: u32,
    filter: ResampleFilter,
    crop: Option<[f64; 4]>,
) -> Result<GrayBuffer, ImageError> {
    let data = resample_channels::<1>(
        &src.data, src.width, src.height, out_width, out_height, filter, crop,
    )?;
    GrayBuffer::from_raw(out_width, out_height, data)
}
