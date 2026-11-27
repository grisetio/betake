use std::f64::consts::PI;

use rustfft::num_complex::Complex;

use crate::buffer::{collected, copied, filled, product, pushed, reserved};
use crate::codec::{decode_gray, decode_rgb};
use crate::error::ImageError;
use crate::fft::{ColumnSpectrum, FftContext, fftfreq, hanning, rfftfreq};
use crate::look_image::MEASURE_MIN_SIDE;
use crate::python::{numpy_argsort, python_sum};
use crate::resample::{
    ResampleFilter, resample_gray, resample_rgb, round_half_even_i64, round_positive_u32,
};
use crate::types::{
    Change, ComplexPlane, CropArea, LooseMatch, Match, PixelBox, Plane, RgbBuffer, RgbPlane,
    RoundPart, ScoredBox, Turn,
};

pub const SHIFT_BAND: f64 = 0.12;
pub const TURN_STEPS: usize = 720;
pub const TURN_INNER_SHARE: f64 = 0.2;
pub const MATCH_SELF_OVERLAP: f64 = 0.5;
pub const LOOSE_TURN_STEP: i32 = 10;
pub const LOOSE_AREA_LIMIT: f64 = 200_000.0;
pub const LOOSE_UPSCALE_LIMIT: f64 = 2.0;
pub const LOOSE_CROP_MARGIN: i64 = 2;
pub const LOOSE_CANDIDATES: usize = 8;
pub const LOOSE_REFINE_SHIFT: usize = 2;
pub const LOOSE_REFINE_TURNS: [f64; 5] = [-5.0, -2.5, 0.0, 2.5, 5.0];
pub const LOOSE_MIN_SIDE: usize = 7;
pub const LOOSE_NULL_SPREAD: f64 = 4.0;
pub const ROUND_SEARCH_SHIFT: i32 = 5;
pub const ROUND_SEARCH_GROWTH: f64 = 0.1;
pub const ROUND_FIT_REACH: f64 = 3.0;
pub const ROUND_BAND_REACH: f64 = 0.3;
pub const ROUND_BAND_FALLOFF: f64 = 0.04;
pub const ROUND_BOUNDARY_GAP: f64 = 3.0;
pub const ROUND_QUIET_SHARE: f64 = 0.35;
pub const ROUND_QUIET_MARGIN: usize = 3;
pub const ROUND_EXTRAPOLATION: f64 = 0.5;
pub const ROUND_SMOOTHING_DEGREES: f64 = 4.0;
pub const ROUND_GRAIN_WEIGHT: f64 = 3.0;
pub const ROUND_GRAIN_SIGMA: f64 = 2.5;
pub const ROUND_TURN_SEPARATION: usize = 12;
pub const ROUND_CLEAR_LEAD: f64 = 0.15;
pub const INK_BACKGROUND_DISTANCE: f64 = 60.0;
pub const INK_PLAIN_BORDER: f64 = 24.0;
pub const INK_CLUSTERS: usize = 3;

fn loose_scales() -> [f64; 5] {
    [
        2.0_f64.powf(-1.0 / 4.0),
        1.0,
        2.0_f64.powf(1.0 / 4.0),
        2.0_f64.powf(2.0 / 4.0),
        2.0_f64.powf(3.0 / 4.0),
    ]
}

fn loose_refine_scales() -> [f64; 5] {
    [
        2.0_f64.powf(-2.0 / 16.0),
        2.0_f64.powf(-1.0 / 16.0),
        1.0,
        2.0_f64.powf(1.0 / 16.0),
        2.0_f64.powf(2.0 / 16.0),
    ]
}

pub fn gray_crop(
    image_bytes: &[u8],
    area: CropArea,
    size: (u32, u32),
) -> Result<Plane, ImageError> {
    let gray = decode_gray(image_bytes)?;
    let cropped = resample_gray(
        &gray,
        size.0,
        size.1,
        ResampleFilter::Bilinear,
        Some([
            area.left,
            area.top,
            area.left + area.width,
            area.top + area.height,
        ]),
    )?;
    cropped.to_plane()
}

pub fn gray_plane(image_bytes: &[u8]) -> Result<Plane, ImageError> {
    decode_gray(image_bytes)?.to_plane()
}

pub fn colour_plane(image_bytes: &[u8]) -> Result<RgbPlane, ImageError> {
    decode_rgb(image_bytes)?.to_rgb_plane()
}

fn median_slice(values: &[f64]) -> Result<f64, ImageError> {
    let n = values.len();
    if n == 0 {
        return Ok(0.0);
    }
    let mut work = copied(values)?;
    let mid = n / 2;
    let (_, &mut upper, _) = work.select_nth_unstable_by(mid, f64::total_cmp);
    if n.is_multiple_of(2) {
        let lower = work[..mid]
            .iter()
            .copied()
            .max_by(f64::total_cmp)
            .unwrap_or(upper);
        Ok(0.5 * (lower + upper))
    } else {
        Ok(upper)
    }
}

fn argmax_slice(values: &[f64]) -> usize {
    let mut best_index = 0;
    let mut best_value = f64::NEG_INFINITY;
    for (index, &value) in values.iter().enumerate() {
        if index == 0 || value > best_value {
            best_index = index;
            best_value = value;
        }
    }
    best_index
}

fn sobel(plane: &Plane) -> Result<(Plane, Plane), ImageError> {
    let h = plane.height;
    let w = plane.width;
    let mut gx = Plane::zeros(h, w)?;
    let mut gy = Plane::zeros(h, w)?;
    if h == 0 || w == 0 {
        return Ok((gx, gy));
    }
    let sample = |r: isize, c: isize| -> f64 {
        let rr = r.clamp(0, (h - 1) as isize) as usize;
        let cc = c.clamp(0, (w - 1) as isize) as usize;
        plane.get(rr, cc)
    };
    for r in 0..h {
        let ri = r as isize;
        for c in 0..w {
            let ci = c as isize;
            let tl = sample(ri - 1, ci - 1);
            let tc = sample(ri - 1, ci);
            let tr = sample(ri - 1, ci + 1);
            let ml = sample(ri, ci - 1);
            let mr = sample(ri, ci + 1);
            let bl = sample(ri + 1, ci - 1);
            let bc = sample(ri + 1, ci);
            let br = sample(ri + 1, ci + 1);
            gx.set(r, c, (tr + 2.0 * mr + br) - (tl + 2.0 * ml + bl));
            gy.set(r, c, (bl + 2.0 * bc + br) - (tl + 2.0 * tc + tr));
        }
    }
    Ok((gx, gy))
}

fn structure(rgb: &RgbPlane) -> Result<(Plane, Plane, Plane), ImageError> {
    let h = rgb.height;
    let w = rgb.width;
    let mut xx = Plane::zeros(h, w)?;
    let mut yy = Plane::zeros(h, w)?;
    let mut xy = Plane::zeros(h, w)?;
    for channel in 0..3 {
        let (gx, gy) = sobel(&rgb.channel_plane(channel)?)?;
        for idx in 0..h * w {
            let x = gx.data[idx];
            let y = gy.data[idx];
            xx.data[idx] += x * x;
            yy.data[idx] += y * y;
            xy.data[idx] += x * y;
        }
    }
    Ok((xx, yy, xy))
}

fn field_knee(rgb: &RgbPlane) -> Result<f64, ImageError> {
    let (xx, yy, xy) = structure(rgb)?;
    let strengths = collected(
        xx.data.len(),
        xx.data
            .iter()
            .zip(&yy.data)
            .zip(&xy.data)
            .map(|((&x, &y), &z)| (x - y).hypot(2.0 * z).sqrt()),
    )?;
    Ok(median_slice(&strengths)? + 1e-9)
}

pub fn orientation_field(rgb: &RgbPlane, knee: Option<f64>) -> Result<ComplexPlane, ImageError> {
    let (xx, yy, xy) = structure(rgb)?;
    let n = xx.data.len();
    let mut doubled = reserved(n)?;
    let mut energy = reserved(n)?;
    let mut strength = reserved(n)?;
    for idx in 0..n {
        let re = xx.data[idx] - yy.data[idx];
        let im = 2.0 * xy.data[idx];
        let mag = re.hypot(im);
        doubled.push(Complex::new(re, im));
        energy.push(mag);
        strength.push(mag.sqrt());
    }
    let knee_value = match knee {
        Some(value) => value,
        None => median_slice(&strength)? + 1e-9,
    };
    let mut data = reserved(n)?;
    for idx in 0..n {
        let e = energy[idx];
        let s = strength[idx];
        let unit = if e > 0.0 {
            doubled[idx] / e.max(1e-12)
        } else {
            Complex::new(0.0, 0.0)
        };
        data.push(unit * (s / (s + knee_value)));
    }
    Ok(ComplexPlane {
        height: rgb.height,
        width: rgb.width,
        data,
    })
}

fn blurred(plane: &Plane, sigma: f64) -> Result<Plane, ImageError> {
    let h = plane.height;
    let w = plane.width;
    if h == 0 || w == 0 {
        return Plane::zeros(h, w);
    }
    let reach = (3.0 * sigma + 1.0) as usize;
    let klen = 2 * reach + 1;
    let mut kernel = Vec::with_capacity(klen);
    let denom = 2.0 * sigma * sigma;
    let mut ksum = 0.0;
    for offset in 0..klen {
        let d = offset as isize - reach as isize;
        let val = (-((d * d) as f64) / denom).exp();
        kernel.push(val);
        ksum += val;
    }
    for val in &mut kernel {
        *val /= ksum;
    }

    let padded_w = w + 2 * reach;
    let padded_h = h + 2 * reach;
    let mut padded = filled(product(&[padded_h, padded_w])?, 0.0_f64)?;
    for r in 0..padded_h {
        let src_r = r.saturating_sub(reach).min(h - 1);
        for c in 0..padded_w {
            let src_c = c.saturating_sub(reach).min(w - 1);
            padded[r * padded_w + c] = plane.get(src_r, src_c);
        }
    }

    let mut rows = filled(product(&[h, padded_w])?, 0.0_f64)?;
    for (offset, &weight) in kernel.iter().enumerate() {
        for r in 0..h {
            let src_row = &padded[(r + offset) * padded_w..(r + offset + 1) * padded_w];
            let dst_row = &mut rows[r * padded_w..(r + 1) * padded_w];
            for (dst, &src) in dst_row.iter_mut().zip(src_row) {
                *dst += weight * src;
            }
        }
    }

    let mut out = Plane::zeros(h, w)?;
    for (offset, &weight) in kernel.iter().enumerate() {
        for r in 0..h {
            let src_row = &rows[r * padded_w + offset..r * padded_w + offset + w];
            let dst_row = out.row_mut(r);
            for (dst, &src) in dst_row.iter_mut().zip(src_row) {
                *dst += weight * src;
            }
        }
    }
    Ok(out)
}

fn norm3(diff: [f64; 3]) -> f64 {
    (diff[0] * diff[0] + diff[1] * diff[1] + diff[2] * diff[2]).sqrt()
}

pub fn ink_weight(rgb: &RgbPlane) -> Result<Option<Plane>, ImageError> {
    let h = rgb.height;
    let w = rgb.width;
    if h == 0 || w == 0 {
        return Ok(None);
    }
    let border = product(&[2, w + h])?;
    let mut border_r = reserved(border)?;
    let mut border_g = reserved(border)?;
    let mut border_b = reserved(border)?;
    for c in 0..w {
        let p = rgb.pixel(0, c);
        border_r.push(p[0]);
        border_g.push(p[1]);
        border_b.push(p[2]);
    }
    for c in 0..w {
        let p = rgb.pixel(h - 1, c);
        border_r.push(p[0]);
        border_g.push(p[1]);
        border_b.push(p[2]);
    }
    for r in 0..h {
        let p = rgb.pixel(r, 0);
        border_r.push(p[0]);
        border_g.push(p[1]);
        border_b.push(p[2]);
    }
    for r in 0..h {
        let p = rgb.pixel(r, w - 1);
        border_r.push(p[0]);
        border_g.push(p[1]);
        border_b.push(p[2]);
    }

    let background = [
        median_slice(&border_r)?,
        median_slice(&border_g)?,
        median_slice(&border_b)?,
    ];
    let border_dists = collected(
        border_r.len(),
        (0..border_r.len()).map(|i| {
            norm3([
                border_r[i] - background[0],
                border_g[i] - background[1],
                border_b[i] - background[2],
            ])
        }),
    )?;
    if median_slice(&border_dists)? > INK_PLAIN_BORDER {
        return Ok(None);
    }

    let mut inked_rows = Vec::new();
    let mut inked_cols = Vec::new();
    let mut inked_dists = Vec::new();
    let mut colours: Vec<[f64; 3]> = Vec::new();
    for r in 0..h {
        for c in 0..w {
            let p = rgb.pixel(r, c);
            let dist = norm3([
                p[0] - background[0],
                p[1] - background[1],
                p[2] - background[2],
            ]);
            if dist > INK_BACKGROUND_DISTANCE {
                pushed(&mut inked_rows, r)?;
                pushed(&mut inked_cols, c)?;
                pushed(&mut inked_dists, dist)?;
                pushed(&mut colours, p)?;
            }
        }
    }
    let count = colours.len();
    if count < MEASURE_MIN_SIDE {
        return Ok(None);
    }

    let order = numpy_argsort(&inked_dists)?;
    let mut centres = [[0.0_f64; 3]; INK_CLUSTERS];
    for (k, centre) in centres.iter_mut().enumerate() {
        let pos = if INK_CLUSTERS <= 1 {
            0
        } else {
            ((count - 1) as f64 * (k as f64 / (INK_CLUSTERS - 1) as f64)) as usize
        };
        *centre = colours[order[pos]];
    }

    let mut labels = filled(count, 0_usize)?;
    for _round in 0..12 {
        for (i, colour) in colours.iter().enumerate() {
            let mut best_cluster = 0;
            let mut best_dist = f64::INFINITY;
            for (k, centre) in centres.iter().enumerate() {
                let d0 = colour[0] - centre[0];
                let d1 = colour[1] - centre[1];
                let d2 = colour[2] - centre[2];
                let dist_sq = d0 * d0 + d1 * d1 + d2 * d2;
                if dist_sq < best_dist {
                    best_dist = dist_sq;
                    best_cluster = k;
                }
            }
            labels[i] = best_cluster;
        }
        let mut sums = [[0.0_f64; 3]; INK_CLUSTERS];
        let mut counts = [0_usize; INK_CLUSTERS];
        for (colour, &label) in colours.iter().zip(&labels) {
            sums[label][0] += colour[0];
            sums[label][1] += colour[1];
            sums[label][2] += colour[2];
            counts[label] += 1;
        }
        for k in 0..INK_CLUSTERS {
            if counts[k] > 0 {
                let denom = counts[k] as f64;
                centres[k] = [sums[k][0] / denom, sums[k][1] / denom, sums[k][2] / denom];
            }
        }
    }

    let cx = (w - 1) as f64 / 2.0;
    let cy = (h - 1) as f64 / 2.0;
    let sigma = h.min(w) as f64 / 3.0;
    let denom = 2.0 * sigma * sigma;
    let mut weights = [0.0_f64; INK_CLUSTERS];
    for i in 0..count {
        let dx = inked_cols[i] as f64 - cx;
        let dy = inked_rows[i] as f64 - cy;
        weights[labels[i]] += (-(dx * dx + dy * dy) / denom).exp();
    }
    let chosen_cluster = argmax_slice(&weights);
    let mut chosen = Plane::zeros(h, w)?;
    for i in 0..count {
        if labels[i] == chosen_cluster {
            chosen.set(inked_rows[i], inked_cols[i], 1.0);
        }
    }
    let mut out = blurred(&chosen, 2.0)?;
    for val in &mut out.data {
        *val = (*val * 3.0).clamp(0.0, 1.0);
    }
    Ok(Some(out))
}

fn sample_real(plane: &Plane, x: f64, y: f64) -> f64 {
    let h = plane.height;
    let w = plane.width;
    if h == 1 || w == 1 {
        let r = (y.floor() as isize).clamp(0, (h - 1) as isize) as usize;
        let c = (x.floor() as isize).clamp(0, (w - 1) as isize) as usize;
        return plane.get(r, c);
    }
    let left = (x.floor() as isize).clamp(0, (w - 2) as isize) as usize;
    let top = (y.floor() as isize).clamp(0, (h - 2) as isize) as usize;
    let across = (x - left as f64).clamp(0.0, 1.0);
    let down = (y - top as f64).clamp(0.0, 1.0);
    let upper = plane.get(top, left) * (1.0 - across) + plane.get(top, left + 1) * across;
    let lower = plane.get(top + 1, left) * (1.0 - across) + plane.get(top + 1, left + 1) * across;
    upper * (1.0 - down) + lower * down
}

fn sample_complex(field: &ComplexPlane, x: f64, y: f64) -> Complex<f64> {
    let h = field.height;
    let w = field.width;
    if h == 1 || w == 1 {
        let r = (y.floor() as isize).clamp(0, (h - 1) as isize) as usize;
        let c = (x.floor() as isize).clamp(0, (w - 1) as isize) as usize;
        return field.get(r, c);
    }
    let left = (x.floor() as isize).clamp(0, (w - 2) as isize) as usize;
    let top = (y.floor() as isize).clamp(0, (h - 2) as isize) as usize;
    let across = (x - left as f64).clamp(0.0, 1.0);
    let down = (y - top as f64).clamp(0.0, 1.0);
    let upper = field.get(top, left) * (1.0 - across) + field.get(top, left + 1) * across;
    let lower = field.get(top + 1, left) * (1.0 - across) + field.get(top + 1, left + 1) * across;
    upper * (1.0 - down) + lower * down
}

fn turned_field(
    field: &ComplexPlane,
    scale: f64,
    degrees: f64,
) -> Result<(ComplexPlane, Plane), ImageError> {
    let h = field.height;
    let w = field.width;
    let radius = h.min(w) as f64 / 2.0;
    let scaled_radius = radius * scale;
    let half = scaled_radius.ceil() as isize;
    let side = (2 * half + 1) as usize;
    let angle = degrees.to_radians();
    let cos_a = angle.cos();
    let sin_a = angle.sin();
    let rot = Complex::new((2.0 * angle).cos(), (2.0 * angle).sin());
    let cx = (w - 1) as f64 / 2.0;
    let cy = (h - 1) as f64 / 2.0;
    let r2 = scaled_radius * scaled_radius;

    let mut out_field = ComplexPlane::zeros(side, side)?;
    let mut out_disc = Plane::zeros(side, side)?;
    for r in 0..side {
        let down = (r as isize - half) as f64;
        for c in 0..side {
            let across = (c as isize - half) as f64;
            if across * across + down * down <= r2 {
                let xs = (across * cos_a + down * sin_a) / scale + cx;
                let ys = (down * cos_a - across * sin_a) / scale + cy;
                out_field.set(r, c, sample_complex(field, xs, ys) * rot);
                out_disc.set(r, c, 1.0);
            }
        }
    }
    Ok((out_field, out_disc))
}

struct LooseSurface {
    score: Plane,
    standout: Plane,
    degrees: Plane,
    scale: Plane,
}

impl LooseSurface {
    fn new(height: usize, width: usize) -> Result<Self, ImageError> {
        Ok(Self {
            score: Plane::full(height, width, f64::NEG_INFINITY)?,
            standout: Plane::zeros(height, width)?,
            degrees: Plane::zeros(height, width)?,
            scale: Plane::full(height, width, 1.0)?,
        })
    }

    fn keep(
        &mut self,
        row_offset: usize,
        col_offset: usize,
        score: &Plane,
        standout: &Plane,
        degrees: &Plane,
        scale: f64,
    ) {
        for r in 0..score.height {
            let dr = row_offset + r;
            for c in 0..score.width {
                let dc = col_offset + c;
                let s = score.get(r, c);
                if s > self.score.get(dr, dc) {
                    self.score.set(dr, dc, s);
                    self.standout.set(dr, dc, standout.get(r, c));
                    self.degrees.set(dr, dc, degrees.get(r, c));
                    self.scale.set(dr, dc, scale);
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct LooseCandidate {
    row: usize,
    column: usize,
    score: f64,
    standout: f64,
    degrees: f64,
    scale: f64,
}

fn standout(scores: &Plane, count: f64) -> Result<Plane, ImageError> {
    let middle = median_slice(&scores.data)?;
    let n = scores.data.len();
    let abs_devs = collected(n, scores.data.iter().map(|&v| (v - middle).abs()))?;
    let spread = (median_slice(&abs_devs)? * 1.4826).max(LOOSE_NULL_SPREAD / count.sqrt());
    Ok(Plane {
        height: scores.height,
        width: scores.width,
        data: collected(n, scores.data.iter().map(|&v| (v - middle) / spread))?,
    })
}

struct Searched {
    field: ComplexPlane,
    shape: (usize, usize),
    parts: [ColumnSpectrum; 3],
}

fn build_searched(fft: &mut FftContext, field: ComplexPlane) -> Result<Searched, ImageError> {
    let shape = (
        FftContext::fast_length(field.height),
        FftContext::fast_length(field.width),
    );
    let re_spec = fft.padded_spectrum(&field.real_plane()?, shape)?;
    let im_spec = fft.padded_spectrum(&field.imag_plane()?, shape)?;
    let sq_spec = fft.padded_spectrum(&field.norm_sqr_plane()?, shape)?;
    Ok(Searched {
        field,
        shape,
        parts: [re_spec, im_spec, sq_spec],
    })
}

fn multiply_conj_into(
    a: &ColumnSpectrum,
    b: &ColumnSpectrum,
    out: &mut ColumnSpectrum,
) -> Result<(), ImageError> {
    out.height = a.height;
    out.half_width = a.half_width;
    out.data.clear();
    out.data
        .try_reserve_exact(a.data.len())
        .map_err(|_| ImageError::TooLarge)?;
    out.data
        .extend(a.data.iter().zip(&b.data).map(|(&x, &y)| x * y.conj()));
    Ok(())
}

fn loose_surface(
    fft: &mut FftContext,
    searched: &Searched,
    pattern: &ComplexPlane,
) -> Result<LooseSurface, ImageError> {
    let height = searched.field.height;
    let width = searched.field.width;
    let shape = searched.shape;
    let half_w = shape.1 / 2 + 1;
    let mut surface = LooseSurface::new(height, width)?;
    if height == 0 || width == 0 || pattern.height == 0 || pattern.width == 0 {
        return Ok(surface);
    }

    let mut disc_spec = ColumnSpectrum::zeros(shape.0, half_w)?;
    let mut re_spec = ColumnSpectrum::zeros(shape.0, half_w)?;
    let mut im_spec = ColumnSpectrum::zeros(shape.0, half_w)?;
    let mut work_spec0 = ColumnSpectrum::zeros(shape.0, half_w)?;
    let mut work_spec1 = ColumnSpectrum::zeros(shape.0, half_w)?;
    let mut real_sums = Plane::zeros(0, 0)?;
    let mut imag_sums = Plane::zeros(0, 0)?;
    let mut squares = Plane::zeros(0, 0)?;
    let mut corr0 = Plane::zeros(0, 0)?;
    let mut corr1 = Plane::zeros(0, 0)?;

    for scale in loose_scales() {
        let (_flat, disc) = turned_field(pattern, scale, 0.0)?;
        let side = disc.height;
        if side < LOOSE_MIN_SIDE || side > height.min(width) {
            continue;
        }
        let rows = height - side + 1;
        let columns = width - side + 1;
        let inside_count = disc.data.iter().filter(|&&v| v > 0.0).count() as f64;
        fft.padded_spectrum_into(&disc, shape, &mut disc_spec)?;

        multiply_conj_into(&searched.parts[0], &disc_spec, &mut work_spec0)?;
        fft.correlated_in_place(&mut work_spec0, shape, rows, columns, 0, &mut real_sums)?;
        multiply_conj_into(&searched.parts[1], &disc_spec, &mut work_spec0)?;
        fft.correlated_in_place(&mut work_spec0, shape, rows, columns, 0, &mut imag_sums)?;
        multiply_conj_into(&searched.parts[2], &disc_spec, &mut work_spec0)?;
        fft.correlated_in_place(&mut work_spec0, shape, rows, columns, 0, &mut squares)?;

        let cells = product(&[rows, columns])?;
        let mut spread = reserved(cells)?;
        for idx in 0..cells {
            let rs = real_sums.data[idx];
            let is = imag_sums.data[idx];
            let var = squares.data[idx] - (rs * rs + is * is) / inside_count;
            spread.push(var.max(1e-9).sqrt());
        }

        let mut level0 = Plane::full(rows, columns, f64::NEG_INFINITY)?;
        let mut level1 = Plane::full(rows, columns, f64::NEG_INFINITY)?;
        let mut deg0 = Plane::zeros(rows, columns)?;
        let mut deg1 = Plane::zeros(rows, columns)?;

        let mut centred_re = Plane::zeros(side, side)?;
        let mut centred_im = Plane::zeros(side, side)?;

        let mut degrees = -180_i32;
        while degrees < 0 {
            let (turned, _disc) = turned_field(pattern, scale, f64::from(degrees))?;
            let mut mean = Complex::new(0.0, 0.0);
            for (val, &d) in turned.data.iter().zip(&disc.data) {
                if d > 0.0 {
                    mean += *val;
                }
            }
            mean /= inside_count;

            centred_re.data.fill(0.0);
            centred_im.data.fill(0.0);
            let mut norm_sq = 0.0;
            for idx in 0..side * side {
                if disc.data[idx] > 0.0 {
                    let c = turned.data[idx] - mean;
                    centred_re.data[idx] = c.re;
                    centred_im.data[idx] = c.im;
                    norm_sq += c.norm_sqr();
                }
            }
            let norm = norm_sq.sqrt();
            if norm == 0.0 {
                degrees += LOOSE_TURN_STEP;
                continue;
            }
            fft.padded_spectrum_into(&centred_re, shape, &mut re_spec)?;
            fft.padded_spectrum_into(&centred_im, shape, &mut im_spec)?;

            let s0_slice = &searched.parts[0].data;
            let s1_slice = &searched.parts[1].data;
            for work in [&mut work_spec0, &mut work_spec1] {
                work.data.clear();
                work.data
                    .try_reserve_exact(s0_slice.len())
                    .map_err(|_| ImageError::TooLarge)?;
            }
            for idx in 0..s0_slice.len() {
                let s0 = s0_slice[idx];
                let s1 = s1_slice[idx];
                let r = re_spec.data[idx];
                let i = im_spec.data[idx];
                work_spec0.data.push(s0 * r.conj() + s1 * i.conj());
                work_spec1.data.push(s0 * r + s1 * i);
            }

            fft.correlated_in_place(&mut work_spec0, shape, rows, columns, 0, &mut corr0)?;
            fft.correlated_in_place(&mut work_spec1, shape, rows, columns, side - 1, &mut corr1)?;
            let deg_f = f64::from(degrees);
            let deg_reflected = f64::from(degrees + 180);

            for (idx, &sp) in spread.iter().enumerate() {
                let score0 = corr0.data[idx] / sp / norm;
                if score0 > level0.data[idx] {
                    level0.data[idx] = score0;
                    deg0.data[idx] = deg_f;
                }
                let score1 = corr1.data[idx] / sp / norm;
                if score1 > level1.data[idx] {
                    level1.data[idx] = score1;
                    deg1.data[idx] = deg_reflected;
                }
            }

            degrees += LOOSE_TURN_STEP;
        }

        let mut merged = Plane::zeros(rows, columns)?;
        let mut merged_deg = Plane::zeros(rows, columns)?;
        let mut any_finite = false;
        for idx in 0..cells {
            if level1.data[idx] > level0.data[idx] {
                merged.data[idx] = level1.data[idx];
                merged_deg.data[idx] = deg1.data[idx];
            } else {
                merged.data[idx] = level0.data[idx];
                merged_deg.data[idx] = deg0.data[idx];
            }
            if merged.data[idx].is_finite() {
                any_finite = true;
            }
        }
        if !any_finite {
            continue;
        }
        let st = standout(&merged, inside_count)?;
        surface.keep(side / 2, side / 2, &merged, &st, &merged_deg, scale);
    }

    Ok(surface)
}

fn resampled_crop(
    image: &RgbBuffer,
    bounds: PixelBox,
    factor: f64,
) -> Result<RgbPlane, ImageError> {
    let img_w = i64::from(image.width);
    let img_h = i64::from(image.height);
    let before_x = LOOSE_CROP_MARGIN.min(bounds.x);
    let before_y = LOOSE_CROP_MARGIN.min(bounds.y);
    let after_x = LOOSE_CROP_MARGIN.min(img_w - bounds.x - bounds.width);
    let after_y = LOOSE_CROP_MARGIN.min(img_h - bounds.y - bounds.height);
    let left = bounds.x - before_x;
    let top = bounds.y - before_y;
    let right = bounds.x + bounds.width + after_x.max(0);
    let bottom = bounds.y + bounds.height + after_y.max(0);

    let out_w = round_positive_u32((right - left) as f64 * factor)?;
    let out_h = round_positive_u32((bottom - top) as f64 * factor)?;
    let resized = resample_rgb(
        image,
        out_w,
        out_h,
        ResampleFilter::Bicubic,
        Some([left as f64, top as f64, right as f64, bottom as f64]),
    )?;

    let trim_y = usize::try_from(round_half_even_i64(before_y as f64 * factor)?.max(0))
        .map_err(|_| ImageError::InvalidBox)?;
    let trim_x = usize::try_from(round_half_even_i64(before_x as f64 * factor)?.max(0))
        .map_err(|_| ImageError::InvalidBox)?;
    let crop_h = usize::try_from(round_half_even_i64(bounds.height as f64 * factor)?.max(0))
        .map_err(|_| ImageError::InvalidBox)?;
    let crop_w = usize::try_from(round_half_even_i64(bounds.width as f64 * factor)?.max(0))
        .map_err(|_| ImageError::InvalidBox)?;

    let res_w = resized.width as usize;
    let res_h = resized.height as usize;
    let end_y = (trim_y + crop_h).min(res_h);
    let end_x = (trim_x + crop_w).min(res_w);
    let final_h = end_y.saturating_sub(trim_y);
    let final_w = end_x.saturating_sub(trim_x);
    if final_h == 0 || final_w == 0 {
        return Err(ImageError::InvalidBox);
    }

    let mut data = reserved(product(&[final_h, final_w, 3])?)?;
    for r in trim_y..end_y {
        let row_start = (r * res_w + trim_x) * 3;
        let row_end = (r * res_w + end_x) * 3;
        for &byte in &resized.data[row_start..row_end] {
            data.push(f64::from(byte));
        }
    }
    RgbPlane::from_vec(final_h, final_w, data)
}

fn loose_candidates(
    surface: &LooseSurface,
    template: PixelBox,
    area: PixelBox,
    factor: f64,
) -> Result<Vec<LooseCandidate>, ImageError> {
    let h = surface.score.height;
    let w = surface.score.width;
    if h == 0 || w == 0 {
        return Ok(Vec::new());
    }
    let mut score = copied(&surface.score.data)?;
    let radius = template.width.min(template.height) as f64 / 2.0;
    let mut found = Vec::new();
    while found.len() < LOOSE_CANDIDATES {
        let best_idx = argmax_slice(&score);
        let row = best_idx / w;
        let column = best_idx % w;
        if !score[best_idx].is_finite() {
            break;
        }
        let scale = surface.scale.get(row, column);
        let reach = ((radius * scale * factor * 0.8) as usize).max(1);
        let r_start = row.saturating_sub(reach);
        let r_end = (row + reach + 1).min(h);
        let c_start = column.saturating_sub(reach);
        let c_end = (column + reach + 1).min(w);
        for r in r_start..r_end {
            score[r * w + c_start..r * w + c_end].fill(f64::NEG_INFINITY);
        }
        let centre_x = area.x as f64 + (column as f64 + 0.5) / factor - 0.5;
        let centre_y = area.y as f64 + (row as f64 + 0.5) / factor - 0.5;
        if centre_x >= template.x as f64
            && centre_x < (template.x + template.width) as f64
            && centre_y >= template.y as f64
            && centre_y < (template.y + template.height) as f64
        {
            continue;
        }
        found.push(LooseCandidate {
            row,
            column,
            score: surface.score.get(row, column),
            standout: surface.standout.get(row, column),
            degrees: surface.degrees.get(row, column),
            scale,
        });
    }
    Ok(found)
}

fn refined(
    searched: &ComplexPlane,
    pattern: &ComplexPlane,
    candidate: LooseCandidate,
) -> Result<LooseCandidate, ImageError> {
    let mut best = candidate;
    let height = searched.height;
    let width = searched.width;
    let reach = LOOSE_REFINE_SHIFT;
    let grid = 2 * reach + 1;

    for scale_step in loose_refine_scales() {
        let scale = candidate.scale * scale_step;
        let (_flat, disc) = turned_field(pattern, scale, 0.0)?;
        let side = disc.height;
        let half = side / 2;
        if candidate.row < half + reach || candidate.column < half + reach {
            continue;
        }
        let top = candidate.row - half - reach;
        let left = candidate.column - half - reach;
        if top + side + 2 * reach > height || left + side + 2 * reach > width {
            continue;
        }

        let mut inside_offsets = Vec::new();
        for r in 0..side {
            for c in 0..side {
                if disc.get(r, c) > 0.0 {
                    pushed(&mut inside_offsets, (r, c))?;
                }
            }
        }
        let count = inside_offsets.len() as f64;
        if count == 0.0 {
            continue;
        }

        let mut spread = vec![0.0_f64; grid * grid];
        for dy in 0..grid {
            for dx in 0..grid {
                let mut sum = Complex::new(0.0, 0.0);
                let mut squares = 0.0;
                for &(r, c) in &inside_offsets {
                    let v = searched.get(top + dy + r, left + dx + c);
                    sum += v;
                    squares += v.norm_sqr();
                }
                spread[dy * grid + dx] = (squares - sum.norm_sqr() / count).max(1e-9).sqrt();
            }
        }

        for turn_step in LOOSE_REFINE_TURNS {
            let degrees = candidate.degrees + turn_step;
            let (turned, _disc) = turned_field(pattern, scale, degrees)?;
            let mut mean = Complex::new(0.0, 0.0);
            for &(r, c) in &inside_offsets {
                mean += turned.get(r, c);
            }
            mean /= count;

            let mut centred = reserved(inside_offsets.len())?;
            let mut norm_sq = 0.0;
            for &(r, c) in &inside_offsets {
                let val = turned.get(r, c) - mean;
                norm_sq += val.norm_sqr();
                centred.push(val.conj());
            }
            let norm = norm_sq.sqrt();
            if norm == 0.0 {
                continue;
            }

            let mut best_local = f64::NEG_INFINITY;
            let mut best_dy = 0;
            let mut best_dx = 0;
            for dy in 0..grid {
                for dx in 0..grid {
                    let mut dot = 0.0;
                    for (&(r, c), &conj_t) in inside_offsets.iter().zip(&centred) {
                        let v = searched.get(top + dy + r, left + dx + c);
                        dot += v.re * conj_t.re - v.im * conj_t.im;
                    }
                    let sc = dot / spread[dy * grid + dx] / norm;
                    if sc > best_local {
                        best_local = sc;
                        best_dy = dy;
                        best_dx = dx;
                    }
                }
            }
            if best_local > best.score {
                best = LooseCandidate {
                    row: candidate.row + best_dy - reach,
                    column: candidate.column + best_dx - reach,
                    score: best_local,
                    standout: candidate.standout,
                    degrees,
                    scale,
                };
            }
        }
    }
    Ok(best)
}

fn to_loose_match(
    candidate: LooseCandidate,
    template: PixelBox,
    area: PixelBox,
    factor: f64,
) -> Result<LooseMatch, ImageError> {
    let radius = template.width.min(template.height) as f64 / 2.0;
    let centre_x = area.x as f64 + (candidate.column as f64 + 0.5) / factor - 0.5;
    let centre_y = area.y as f64 + (candidate.row as f64 + 0.5) / factor - 0.5;
    let side = 2.0 * radius * candidate.scale;
    let side_i = round_half_even_i64(side)?;
    Ok(LooseMatch {
        bounds: PixelBox::new(
            round_half_even_i64(centre_x - side / 2.0)?,
            round_half_even_i64(centre_y - side / 2.0)?,
            side_i,
            side_i,
        ),
        score: candidate.score,
        standout: candidate.standout,
        degrees: (candidate.degrees + 180.0).rem_euclid(360.0) - 180.0,
        scale: candidate.scale,
    })
}

pub fn loose_matches(
    image_bytes: &[u8],
    templates: &[PixelBox],
    area: PixelBox,
    limit: usize,
) -> Result<Vec<Vec<LooseMatch>>, ImageError> {
    let image = decode_rgb(image_bytes)?;
    let _ = area.bounds_in(image.width as usize, image.height as usize)?;
    for &template in templates {
        let _ = template.bounds_in(image.width as usize, image.height as usize)?;
    }

    let factor = LOOSE_UPSCALE_LIMIT
        .min((LOOSE_AREA_LIMIT / (area.width as f64 * area.height as f64)).sqrt());
    let searched_rgb = resampled_crop(&image, area, factor)?;
    let knee = field_knee(&searched_rgb)?;
    let mut fft = FftContext::new();
    let searched = build_searched(&mut fft, orientation_field(&searched_rgb, Some(knee))?)?;

    let mut found = Vec::with_capacity(templates.len());
    for &template in templates {
        let template_rgb = resampled_crop(&image, template, factor)?;
        let mut pattern = orientation_field(&template_rgb, Some(knee))?;
        if let Some(weight) = ink_weight(&template_rgb)? {
            for (val, &w) in pattern.data.iter_mut().zip(&weight.data) {
                *val *= w;
            }
        }
        let surface = loose_surface(&mut fft, &searched, &pattern)?;
        let candidates = loose_candidates(&surface, template, area, factor)?;
        let mut refined_list = candidates
            .into_iter()
            .map(|candidate| refined(&searched.field, &pattern, candidate))
            .collect::<Result<Vec<_>, _>>()?;
        refined_list.sort_by(|a, b| b.score.total_cmp(&a.score));
        let mut matches = Vec::with_capacity(limit.min(refined_list.len()));
        for candidate in refined_list.into_iter().take(limit) {
            matches.push(to_loose_match(candidate, template, area, factor)?);
        }
        found.push(matches);
    }
    Ok(found)
}

fn overlapping(first: PixelBox, second: PixelBox) -> bool {
    let first_x = first.x as f64 + first.width as f64 / 2.0;
    let first_y = first.y as f64 + first.height as f64 / 2.0;
    let second_x = second.x as f64 + second.width as f64 / 2.0;
    let second_y = second.y as f64 + second.height as f64 / 2.0;
    let reach = first
        .width
        .min(first.height)
        .min(second.width)
        .min(second.height) as f64
        / 2.0;
    (first_x - second_x).abs() < reach && (first_y - second_y).abs() < reach
}

pub fn distinct_picks<T: ScoredBox>(candidates: &[Vec<T>]) -> Option<Vec<usize>> {
    if candidates.is_empty() {
        return Some(Vec::new());
    }
    if candidates.iter().any(Vec::is_empty) {
        return None;
    }

    fn search<T: ScoredBox>(
        candidates: &[Vec<T>],
        depth: usize,
        current: &mut Vec<usize>,
        best: &mut Option<(f64, Vec<usize>)>,
    ) {
        if depth == candidates.len() {
            let scores: Vec<f64> = current
                .iter()
                .enumerate()
                .map(|(found, &index)| candidates[found][index].score())
                .collect();
            let total = python_sum(&scores);
            if best
                .as_ref()
                .is_none_or(|(best_total, _)| total > *best_total)
            {
                *best = Some((total, current.clone()));
            }
            return;
        }
        for (index, item) in candidates[depth].iter().enumerate() {
            let collides = current.iter().enumerate().any(|(prev_depth, &prev_index)| {
                overlapping(candidates[prev_depth][prev_index].bounds(), item.bounds())
            });
            if collides {
                continue;
            }
            current.push(index);
            search(candidates, depth + 1, current, best);
            current.pop();
        }
    }

    let mut current = Vec::with_capacity(candidates.len());
    let mut best = None;
    search(candidates, 0, &mut current, &mut best);
    best.map(|(_, picks)| picks)
}

pub fn edge_plane(plane: &Plane) -> Result<Plane, ImageError> {
    let (gx, gy) = sobel(plane)?;
    Ok(Plane {
        height: plane.height,
        width: plane.width,
        data: collected(
            gx.data.len(),
            gx.data.iter().zip(&gy.data).map(|(&x, &y)| x.hypot(y)),
        )?,
    })
}

fn window_sums(plane: &Plane, height: usize, width: usize) -> Result<Plane, ImageError> {
    let ph = plane.height;
    let pw = plane.width;
    let stride = pw + 1;
    let mut summed = filled(product(&[ph + 1, stride])?, 0.0_f64)?;
    for r in 0..ph {
        let mut row_acc = 0.0;
        for c in 0..pw {
            row_acc += plane.get(r, c);
            summed[(r + 1) * stride + (c + 1)] = summed[r * stride + (c + 1)] + row_acc;
        }
    }
    let rows = ph - height + 1;
    let cols = pw - width + 1;
    let mut out = Plane::zeros(rows, cols)?;
    for r in 0..rows {
        for c in 0..cols {
            let val = summed[(r + height) * stride + (c + width)]
                - summed[r * stride + (c + width)]
                - summed[(r + height) * stride + c]
                + summed[r * stride + c];
            out.set(r, c, val);
        }
    }
    Ok(out)
}

fn shared_overlap(a_start: i64, b_start: i64, side: i64) -> f64 {
    let end = (a_start + side).min(b_start + side);
    let start = a_start.max(b_start);
    (end - start).max(0) as f64
}

pub fn best_matches(
    edges: &Plane,
    template: PixelBox,
    area: PixelBox,
    limit: usize,
) -> Result<Vec<Match>, ImageError> {
    let (tx, ty, tw, th) = template.bounds_in(edges.width, edges.height)?;
    let (ax, ay, aw, ah) = area.bounds_in(edges.width, edges.height)?;
    if limit == 0 || ah < th || aw < tw {
        return Ok(Vec::new());
    }

    let mut pattern = Plane::zeros(th, tw)?;
    let mut pattern_sum = 0.0;
    for r in 0..th {
        for c in 0..tw {
            let v = edges.get(ty + r, tx + c);
            pattern.set(r, c, v);
            pattern_sum += v;
        }
    }
    let count = (th * tw) as f64;
    let mean = pattern_sum / count;
    let mut norm_sq = 0.0;
    for v in &mut pattern.data {
        *v -= mean;
        norm_sq += *v * *v;
    }
    let pattern_norm = norm_sq.sqrt();
    if pattern_norm == 0.0 {
        return Ok(Vec::new());
    }

    let mut searched = Plane::zeros(ah, aw)?;
    let mut searched_sq = Plane::zeros(ah, aw)?;
    for r in 0..ah {
        for c in 0..aw {
            let v = edges.get(ay + r, ax + c);
            searched.set(r, c, v);
            searched_sq.set(r, c, v * v);
        }
    }

    let shape = (ah, aw);
    let rows = ah - th + 1;
    let columns = aw - tw + 1;
    let mut fft = FftContext::new();
    let searched_spec = fft.padded_spectrum(&searched, shape)?;
    let pattern_spec = fft.padded_spectrum(&pattern, shape)?;
    let mut cross = ColumnSpectrum::zeros(shape.0, shape.1 / 2 + 1)?;
    multiply_conj_into(&searched_spec, &pattern_spec, &mut cross)?;
    let mut correlated = Plane::zeros(0, 0)?;
    fft.correlated_in_place(&mut cross, shape, rows, columns, 0, &mut correlated)?;

    let sums = window_sums(&searched, th, tw)?;
    let squares = window_sums(&searched_sq, th, tw)?;
    let mut scores = Plane::zeros(rows, columns)?;
    let overlap_limit = MATCH_SELF_OVERLAP * count;

    for r in 0..rows {
        let shared_y = shared_overlap(area.y + r as i64, template.y, template.height);
        for c in 0..columns {
            let shared_x = shared_overlap(area.x + c as i64, template.x, template.width);
            if shared_y * shared_x > overlap_limit {
                scores.set(r, c, f64::NEG_INFINITY);
                continue;
            }
            let sum = sums.get(r, c);
            let spread = (squares.get(r, c) - sum * sum / count).max(0.0).sqrt();
            let score = if spread > 1e-9 {
                correlated.get(r, c) / spread.max(1e-9) / pattern_norm
            } else {
                0.0
            };
            scores.set(r, c, score);
        }
    }

    let mut found = Vec::new();
    while found.len() < limit {
        let best_idx = argmax_slice(&scores.data);
        let row = best_idx / columns;
        let column = best_idx % columns;
        let score = scores.data[best_idx];
        if score.is_nan() || score <= 0.0 {
            break;
        }
        found.push(Match {
            bounds: PixelBox::new(
                area.x + column as i64,
                area.y + row as i64,
                template.width,
                template.height,
            ),
            score,
        });
        let r_start = row.saturating_sub(th / 2);
        let r_end = (row + th / 2 + 1).min(rows);
        let c_start = column.saturating_sub(tw / 2);
        let c_end = (column + tw / 2 + 1).min(columns);
        for r in r_start..r_end {
            for c in c_start..c_end {
                scores.set(r, c, f64::NEG_INFINITY);
            }
        }
    }
    Ok(found)
}

pub fn matches_in(
    image_bytes: &[u8],
    template: PixelBox,
    area: PixelBox,
    limit: usize,
) -> Result<Vec<Match>, ImageError> {
    let edges = edge_plane(&gray_plane(image_bytes)?)?;
    best_matches(&edges, template, area, limit)
}

fn peak_offset(before: f64, peak: f64, after: f64) -> f64 {
    let curvature = before - 2.0 * peak + after;
    if curvature >= 0.0 {
        return 0.0;
    }
    (0.5 * (before - after) / curvature).clamp(-0.5, 0.5)
}

fn shift(
    fft: &mut FftContext,
    before: &Plane,
    after: &Plane,
) -> Result<(f64, f64, f64), ImageError> {
    let h = before.height;
    let w = before.width;
    let n = (h * w) as f64;
    let before_mean = before.data.iter().sum::<f64>() / n;
    let after_mean = after.data.iter().sum::<f64>() / n;
    let win_y = hanning(h)?;
    let win_x = hanning(w)?;

    let mut first_plane = Plane::zeros(h, w)?;
    let mut second_plane = Plane::zeros(h, w)?;
    for (r, &wy) in win_y.iter().enumerate() {
        for (c, &wx) in win_x.iter().enumerate() {
            let weight = wy * wx;
            first_plane.set(r, c, (before.get(r, c) - before_mean) * weight);
            second_plane.set(r, c, (after.get(r, c) - after_mean) * weight);
        }
    }

    let first_spec = fft.fft2_real(&first_plane)?;
    let second_spec = fft.fft2_real(&second_plane)?;
    let row_freqs = fftfreq(h)?;
    let col_freqs = fftfreq(w)?;
    let denom = 2.0 * SHIFT_BAND * SHIFT_BAND;

    let mut weight_sum = 0.0;
    let mut weighted_cross = ComplexPlane::zeros(h, w)?;
    for (r, &fr) in row_freqs.iter().enumerate() {
        for (c, &fc) in col_freqs.iter().enumerate() {
            let weight = (-(fr * fr + fc * fc) / denom).exp();
            weight_sum += weight;
            let cross = first_spec.get(r, c).conj() * second_spec.get(r, c);
            let mag = cross.norm().max(1e-12);
            weighted_cross.set(r, c, cross * (weight / mag));
        }
    }
    let weight_mean = weight_sum / n;
    let mut surface = fft.ifft2_real(&weighted_cross)?;
    for v in &mut surface.data {
        *v /= weight_mean;
    }

    let best_idx = argmax_slice(&surface.data);
    let row = best_idx / w;
    let column = best_idx % w;
    let peak = surface.data[best_idx];
    let row_offset = peak_offset(
        surface.get((row + h - 1) % h, column),
        peak,
        surface.get((row + 1) % h, column),
    );
    let col_offset = peak_offset(
        surface.get(row, (column + w - 1) % w),
        peak,
        surface.get(row, (column + 1) % w),
    );
    let dy = if row <= h / 2 {
        row as f64
    } else {
        row as f64 - h as f64
    } + row_offset;
    let dx = if column <= w / 2 {
        column as f64
    } else {
        column as f64 - w as f64
    } + col_offset;
    Ok((dx, dy, peak.max(0.0)))
}

fn rings(plane: &Plane) -> Result<(Plane, Vec<f64>), ImageError> {
    let h = plane.height;
    let w = plane.width;
    let outer = h.min(w) as f64 / 2.0 - 1.0;
    let count = ((outer * 0.8) as usize).max(4);
    let start = outer * TURN_INNER_SHARE;
    let mut radii = reserved(count)?;
    for i in 0..count {
        if i + 1 == count {
            radii.push(outer);
        } else {
            radii.push(start + (outer - start) * (i as f64 / (count - 1) as f64));
        }
    }
    let step_rad = 2.0 * PI / TURN_STEPS as f64;
    let cos_a: Vec<f64> = (0..TURN_STEPS)
        .map(|i| (i as f64 * step_rad).cos())
        .collect();
    let sin_a: Vec<f64> = (0..TURN_STEPS)
        .map(|i| (i as f64 * step_rad).sin())
        .collect();
    let cx = (w - 1) as f64 / 2.0;
    let cy = (h - 1) as f64 / 2.0;

    let mut out = Plane::zeros(count, TURN_STEPS)?;
    for (ri, &radius) in radii.iter().enumerate() {
        let mut sum = 0.0;
        for ai in 0..TURN_STEPS {
            let xs = cx + radius * cos_a[ai];
            let ys = cy + radius * sin_a[ai];
            let left = (xs.floor() as isize).clamp(0, (w - 2) as isize) as usize;
            let top = (ys.floor() as isize).clamp(0, (h - 2) as isize) as usize;
            let across = xs - left as f64;
            let down = ys - top as f64;
            let upper = plane.get(top, left) * (1.0 - across) + plane.get(top, left + 1) * across;
            let lower =
                plane.get(top + 1, left) * (1.0 - across) + plane.get(top + 1, left + 1) * across;
            let value = upper * (1.0 - down) + lower * down;
            out.set(ri, ai, value);
            sum += value;
        }
        let mean = sum / TURN_STEPS as f64;
        for val in out.row_mut(ri) {
            *val -= mean;
        }
    }
    Ok((out, radii))
}

fn turn(fft: &mut FftContext, before: &Plane, after: &Plane) -> Result<(f64, f64), ImageError> {
    let (first, radii) = rings(before)?;
    let (second, _radii) = rings(after)?;
    let half_steps = TURN_STEPS / 2 + 1;
    let mut spectrum_sum = vec![Complex::new(0.0, 0.0); half_steps];
    let mut energy_first = 0.0;
    let mut energy_second = 0.0;

    for (ri, &weight) in radii.iter().enumerate() {
        let r1 = first.row(ri);
        let r2 = second.row(ri);
        energy_first += weight * r1.iter().map(|v| v * v).sum::<f64>();
        energy_second += weight * r2.iter().map(|v| v * v).sum::<f64>();
        let s1 = fft.rfft_1d(r1, TURN_STEPS)?;
        let s2 = fft.rfft_1d(r2, TURN_STEPS)?;
        for k in 0..half_steps {
            spectrum_sum[k] += (s1[k].conj() * s2[k]) * weight;
        }
    }

    let profile = fft.irfft_1d(&spectrum_sum, TURN_STEPS)?;
    let energy = (energy_first * energy_second).sqrt();
    let step = argmax_slice(&profile);
    let offset = peak_offset(
        profile[(step + TURN_STEPS - 1) % TURN_STEPS],
        profile[step],
        profile[(step + 1) % TURN_STEPS],
    );
    let mut degrees = (step as f64 + offset) * 360.0 / TURN_STEPS as f64;
    if degrees > 180.0 {
        degrees -= 360.0;
    }
    let score = if energy == 0.0 {
        0.0
    } else {
        (profile[step] / energy).max(0.0)
    };
    Ok((degrees, score))
}

pub fn change_between(before: &Plane, after: &Plane) -> Result<Change, ImageError> {
    if before.shape() != after.shape() || before.height.min(before.width) < MEASURE_MIN_SIDE {
        return Err(ImageError::ShapeMismatch);
    }
    let mut fft = FftContext::new();
    let (dx, dy, shift_score) = shift(&mut fft, before, after)?;
    let (degrees, turn_score) = turn(&mut fft, before, after)?;
    Ok(Change {
        dx,
        dy,
        shift_score,
        degrees,
        turn_score,
    })
}

pub fn change_across(
    before: (&[u8], CropArea),
    after: (&[u8], CropArea),
    size: (u32, u32),
) -> Result<Change, ImageError> {
    let first = gray_crop(before.0, before.1, size)?;
    let second = gray_crop(after.0, after.1, size)?;
    change_between(&first, &second)
}

pub fn change_of_pixels(before: &[u8], after: &[u8]) -> Result<Option<Change>, ImageError> {
    let first = gray_plane(before)?;
    let second = gray_plane(after)?;
    if first.shape() != second.shape() || first.height.min(first.width) < MEASURE_MIN_SIDE {
        return Ok(None);
    }
    Ok(Some(change_between(&first, &second)?))
}

fn ring_samples(
    channels: &[Plane; 3],
    x: f64,
    y: f64,
    radii: &[f64],
    cos_a: &[f64],
    sin_a: &[f64],
) -> Result<Vec<[f64; 3]>, ImageError> {
    let steps = cos_a.len();
    let mut out = reserved(product(&[radii.len(), steps])?)?;
    for &radius in radii {
        for ai in 0..steps {
            let xs = x + radius * cos_a[ai];
            let ys = y + radius * sin_a[ai];
            out.push([
                sample_real(&channels[0], xs, ys),
                sample_real(&channels[1], xs, ys),
                sample_real(&channels[2], xs, ys),
            ]);
        }
    }
    Ok(out)
}

fn ridge(
    channels: &[Plane; 3],
    x: f64,
    y: f64,
    radii: &[f64],
    cos_a: &[f64],
    sin_a: &[f64],
) -> Result<Plane, ImageError> {
    let nr = radii.len();
    let na = cos_a.len();
    let moved = |by: f64| collected(nr, radii.iter().map(move |&r| r + by));

    let far_in = ring_samples(channels, x, y, &moved(-3.5)?, cos_a, sin_a)?;
    let inner = ring_samples(channels, x, y, &moved(-1.0)?, cos_a, sin_a)?;
    let outer = ring_samples(channels, x, y, &moved(1.0)?, cos_a, sin_a)?;
    let far_out = ring_samples(channels, x, y, &moved(3.5)?, cos_a, sin_a)?;

    let cells = product(&[nr, na])?;
    let mut out = reserved(cells)?;
    for i in 0..cells {
        let across = norm3([
            outer[i][0] - inner[i][0],
            outer[i][1] - inner[i][1],
            outer[i][2] - inner[i][2],
        ]);
        let beside = norm3([
            inner[i][0] - far_in[i][0],
            inner[i][1] - far_in[i][1],
            inner[i][2] - far_in[i][2],
        ]) + norm3([
            far_out[i][0] - outer[i][0],
            far_out[i][1] - outer[i][1],
            far_out[i][2] - outer[i][2],
        ]);
        out.push(across - beside / 2.0);
    }
    Ok(Plane {
        height: nr,
        width: na,
        data: out,
    })
}

fn circle_through(xs: &[f64], ys: &[f64]) -> (f64, f64, f64) {
    let m = xs.len();
    if m == 0 {
        return (0.0, 0.0, 1e-9_f64.sqrt());
    }
    let mx = xs.iter().sum::<f64>() / m as f64;
    let my = ys.iter().sum::<f64>() / m as f64;

    let mut cols = [vec![0.0_f64; m], vec![0.0_f64; m], vec![1.0_f64; m]];
    let mut rhs = vec![0.0_f64; m];
    for i in 0..m {
        let dx = xs[i] - mx;
        let dy = ys[i] - my;
        cols[0][i] = dx;
        cols[1][i] = dy;
        rhs[i] = dx * dx + dy * dy;
    }

    let k_max = 3.min(m);
    for k in 0..k_max {
        let norm_sq: f64 = cols[k][k..].iter().map(|&v| v * v).sum();
        let norm = norm_sq.sqrt();
        if norm == 0.0 {
            continue;
        }
        let sign = if cols[k][k] >= 0.0 { 1.0 } else { -1.0 };
        let alpha = -sign * norm;
        let v0 = cols[k][k] - alpha;
        let v_norm_sq = v0 * v0 + cols[k][k + 1..].iter().map(|&v| v * v).sum::<f64>();
        if v_norm_sq == 0.0 {
            continue;
        }
        let beta = 2.0 / v_norm_sq;
        cols[k][k] = alpha;
        let (left_cols, right_cols) = cols.split_at_mut(k + 1);
        let pivot_col = &left_cols[k];
        for target_col in right_cols {
            let mut dot = v0 * target_col[k];
            for (&pv, &tv) in pivot_col[k + 1..].iter().zip(&target_col[k + 1..]) {
                dot += pv * tv;
            }
            let factor = beta * dot;
            target_col[k] -= factor * v0;
            for (&pv, tv) in pivot_col[k + 1..].iter().zip(&mut target_col[k + 1..]) {
                *tv -= factor * pv;
            }
        }
        let mut dot_rhs = v0 * rhs[k];
        for (&pv, &rv) in pivot_col[k + 1..].iter().zip(&rhs[k + 1..]) {
            dot_rhs += pv * rv;
        }
        let factor_rhs = beta * dot_rhs;
        rhs[k] -= factor_rhs * v0;
        for (&pv, rv) in pivot_col[k + 1..].iter().zip(&mut rhs[k + 1..]) {
            *rv -= factor_rhs * pv;
        }
    }

    let mut sol = [0.0_f64; 3];
    for k in (0..k_max).rev() {
        let diag = cols[k][k];
        if diag.abs() <= 1e-12 {
            sol[k] = 0.0;
            continue;
        }
        let mut acc = rhs[k];
        for j in (k + 1)..k_max {
            acc -= cols[j][k] * sol[j];
        }
        sol[k] = acc / diag;
    }

    let cx_rel = sol[0] / 2.0;
    let cy_rel = sol[1] / 2.0;
    let radius = (sol[2] + cx_rel * cx_rel + cy_rel * cy_rel)
        .max(1e-9)
        .sqrt();
    (cx_rel + mx, cy_rel + my, radius)
}

fn arange(start: f64, stop: f64, step: f64) -> Result<Vec<f64>, ImageError> {
    if stop <= start || step <= 0.0 {
        return Ok(Vec::new());
    }
    let count = ((stop - start) / step).ceil() as usize;
    collected(count, (0..count).map(|i| start + i as f64 * step))
}

fn round_outline(channels: &[Plane; 3], bounds: PixelBox) -> Result<(f64, f64, f64), ImageError> {
    let given_x = bounds.x as f64 + (bounds.width - 1) as f64 / 2.0;
    let given_y = bounds.y as f64 + (bounds.height - 1) as f64 / 2.0;
    let given_radius = bounds.width.min(bounds.height) as f64 / 2.0;

    let coarse_cos: Vec<f64> = (0..120)
        .map(|i| (i as f64 * 2.0 * PI / 120.0).cos())
        .collect();
    let coarse_sin: Vec<f64> = (0..120)
        .map(|i| (i as f64 * 2.0 * PI / 120.0).sin())
        .collect();
    let radii = arange(
        given_radius * (1.0 - ROUND_SEARCH_GROWTH),
        given_radius * (1.0 + ROUND_SEARCH_GROWTH) + 0.5,
        0.5,
    )?;

    let mut best_strength = f64::NEG_INFINITY;
    let mut best_x = given_x;
    let mut best_y = given_y;
    let mut best_r = given_radius;

    for dx in -ROUND_SEARCH_SHIFT..=ROUND_SEARCH_SHIFT {
        for dy in -ROUND_SEARCH_SHIFT..=ROUND_SEARCH_SHIFT {
            let cx = given_x + f64::from(dx);
            let cy = given_y + f64::from(dy);
            let r_map = ridge(channels, cx, cy, &radii, &coarse_cos, &coarse_sin)?;
            let mut local_best = f64::NEG_INFINITY;
            let mut local_idx = 0;
            for ri in 0..radii.len() {
                let mean = r_map.row(ri).iter().sum::<f64>() / 120.0;
                if ri == 0 || mean > local_best {
                    local_best = mean;
                    local_idx = ri;
                }
            }
            if local_best > best_strength {
                best_strength = local_best;
                best_x = cx;
                best_y = cy;
                best_r = radii[local_idx];
            }
        }
    }

    let mut x = best_x;
    let mut y = best_y;
    let mut radius = best_r;

    let fine_cos: Vec<f64> = (0..360)
        .map(|i| (i as f64 * 2.0 * PI / 360.0).cos())
        .collect();
    let fine_sin: Vec<f64> = (0..360)
        .map(|i| (i as f64 * 2.0 * PI / 360.0).sin())
        .collect();
    let offsets: Vec<f64> = arange(-ROUND_FIT_REACH, ROUND_FIT_REACH + 1e-9, 0.25)?
        .into_iter()
        .map(|off| radius + off)
        .collect();
    let fine_ridge = ridge(channels, x, y, &offsets, &fine_cos, &fine_sin)?;

    let mut xs = Vec::with_capacity(360);
    let mut ys = Vec::with_capacity(360);
    for ai in 0..360 {
        let mut best_ri = 0;
        let mut best_val = f64::NEG_INFINITY;
        for ri in 0..offsets.len() {
            let val = fine_ridge.get(ri, ai);
            if ri == 0 || val > best_val {
                best_val = val;
                best_ri = ri;
            }
        }
        let edge = offsets[best_ri];
        xs.push(x + edge * fine_cos[ai]);
        ys.push(y + edge * fine_sin[ai]);
    }

    let mut kept = vec![true; 360];
    for _round in 0..3 {
        let kept_xs: Vec<f64> = xs
            .iter()
            .zip(&kept)
            .filter_map(|(&v, &k)| k.then_some(v))
            .collect();
        let kept_ys: Vec<f64> = ys
            .iter()
            .zip(&kept)
            .filter_map(|(&v, &k)| k.then_some(v))
            .collect();
        (x, y, radius) = circle_through(&kept_xs, &kept_ys);
        let misses: Vec<f64> = xs
            .iter()
            .zip(&ys)
            .map(|(&px, &py)| ((px - x).hypot(py - y) - radius).abs())
            .collect();
        let kept_misses: Vec<f64> = misses
            .iter()
            .zip(&kept)
            .filter_map(|(&v, &k)| k.then_some(v))
            .collect();
        let limit = (median_slice(&kept_misses)? * 2.5).max(1.0);
        for (slot, &miss) in kept.iter_mut().zip(&misses) {
            *slot = miss < limit;
        }
    }
    Ok((x, y, radius))
}

fn edge_profile(
    rings: &[[f64; 3]],
    steps: usize,
    radii: &[f64],
    lively: &[bool],
    edge: usize,
    toward: f64,
) -> Result<Vec<[f64; 3]>, ImageError> {
    let mut side = reserved(lively.len())?;
    side.extend(
        lively
            .iter()
            .enumerate()
            .filter_map(|(idx, &flag)| flag.then_some(idx)),
    );
    let (nearest, further) = if toward > 0.0 {
        (side[side.len() - 1], side[side.len().saturating_sub(5)])
    } else {
        (side[0], side[(side.len() - 1).min(4)])
    };
    let last_radius = radii[radii.len() - 1];
    let falloff = ROUND_BAND_FALLOFF * last_radius;
    let edge_radius = radii[edge];

    let mut weights = filled(radii.len(), 0.0_f64)?;
    let mut weight_sum = 0.0;
    for (ri, (&radius, &flag)) in radii.iter().zip(lively).enumerate() {
        if flag {
            let w = (-(radius - edge_radius).abs() / falloff).exp();
            weights[ri] = w;
            weight_sum += w;
        }
    }
    let denom = weight_sum.max(1e-9);
    let r_delta = radii[nearest] - radii[further];
    let slope_denom = if r_delta == 0.0 { 1.0 } else { r_delta };

    let mut out = filled(steps, [0.0_f64; 3])?;
    for ai in 0..steps {
        let mut band = [0.0_f64; 3];
        for (ri, &w) in weights.iter().enumerate() {
            if w != 0.0 {
                let px = rings[ri * steps + ai];
                band[0] += px[0] * w;
                band[1] += px[1] * w;
                band[2] += px[2] * w;
            }
        }
        let near_px = rings[nearest * steps + ai];
        let far_px = rings[further * steps + ai];
        for ch in 0..3 {
            let slope = (near_px[ch] - far_px[ch]) / slope_denom;
            out[ai][ch] = band[ch] / denom + ROUND_EXTRAPOLATION * toward * slope;
        }
    }
    Ok(out)
}

struct RingAngles<'a> {
    angles: &'a [f64],
    cos_a: &'a [f64],
    sin_a: &'a [f64],
}

fn grain_continuing(
    fft: &mut FftContext,
    rgb: &RgbPlane,
    circle: (f64, f64, f64),
    radii: &[f64],
    ring_angles: &RingAngles<'_>,
    lively: &[bool],
) -> Result<Vec<f64>, ImageError> {
    let (x, y, radius) = circle;
    let steps = ring_angles.angles.len();
    let (raw_xx, raw_yy, raw_xy) = structure(rgb)?;
    let xx = blurred(&raw_xx, ROUND_GRAIN_SIGMA)?;
    let yy = blurred(&raw_yy, ROUND_GRAIN_SIGMA)?;
    let xy = blurred(&raw_xy, ROUND_GRAIN_SIGMA)?;

    let total = collected(
        xx.data.len(),
        xx.data.iter().zip(&yy.data).map(|(&a, &b)| a + b),
    )?;
    let med_total = median_slice(&total)?;
    let mut field_re = Plane::zeros(rgb.height, rgb.width)?;
    let mut field_im = Plane::zeros(rgb.height, rgb.width)?;
    for (idx, &tot) in total.iter().enumerate() {
        let denom = tot + med_total + 1e-9;
        field_re.data[idx] = (xx.data[idx] - yy.data[idx]) / denom;
        field_im.data[idx] = (2.0 * xy.data[idx]) / denom;
    }

    let rot_back: Vec<Complex<f64>> = ring_angles
        .angles
        .iter()
        .map(|&a| Complex::new((-2.0 * a).cos(), (-2.0 * a).sin()))
        .collect();
    let mut ring_vals = reserved(product(&[radii.len(), steps])?)?;
    for &r in radii {
        for (ai, &rot) in rot_back.iter().enumerate() {
            let xs = x + r * ring_angles.cos_a[ai];
            let ys = y + r * ring_angles.sin_a[ai];
            let sample = Complex::new(
                sample_real(&field_re, xs, ys),
                sample_real(&field_im, xs, ys),
            );
            ring_vals.push(sample * rot);
        }
    }

    let sigma_rad = ROUND_SMOOTHING_DEGREES.to_radians();
    let smoothing: Vec<f64> = fftfreq(steps)?
        .into_iter()
        .map(|f| {
            let v = f * steps as f64 * sigma_rad;
            (-0.5 * v * v).exp()
        })
        .collect();

    let last_radius = radii[radii.len() - 1];
    let band = |fft: &mut FftContext, side: &[bool]| -> Result<Vec<Complex<f64>>, ImageError> {
        let mut min_dist = f64::INFINITY;
        for (&r, &flag) in radii.iter().zip(side) {
            if flag {
                let d = (r - radius).abs();
                if d < min_dist {
                    min_dist = d;
                }
            }
        }
        if !min_dist.is_finite() {
            return filled(steps, Complex::new(0.0, 0.0));
        }
        let mut weights = filled(radii.len(), 0.0_f64)?;
        let mut wsum = 0.0;
        for (ri, (&r, &flag)) in radii.iter().zip(side).enumerate() {
            if flag {
                let d = (r - radius).abs() - min_dist;
                let w = (-d / (ROUND_BAND_FALLOFF * last_radius)).exp();
                weights[ri] = w;
                wsum += w;
            }
        }
        let mut grain = filled(steps, Complex::new(0.0, 0.0))?;
        let mut mean = Complex::new(0.0, 0.0);
        for ai in 0..steps {
            let mut acc = Complex::new(0.0, 0.0);
            for (ri, &w) in weights.iter().enumerate() {
                if w != 0.0 {
                    acc += ring_vals[ri * steps + ai] * w;
                }
            }
            let val = acc / wsum;
            grain[ai] = val;
            mean += val;
        }
        mean /= steps as f64;
        for val in &mut grain {
            *val -= mean;
        }
        let mut spec = fft.fft_1d(&grain)?;
        for (s, &sm) in spec.iter_mut().zip(&smoothing) {
            *s *= sm;
        }
        Ok(spec)
    };

    let inner_mask = collected(
        lively.len(),
        lively
            .iter()
            .zip(radii)
            .map(|(&flag, &r)| flag && r < radius),
    )?;
    let outer_mask = collected(
        lively.len(),
        lively
            .iter()
            .zip(radii)
            .map(|(&flag, &r)| flag && r > radius),
    )?;

    let inside = band(fft, &inner_mask)?;
    let outside = band(fft, &outer_mask)?;
    let cross: Vec<Complex<f64>> = inside
        .iter()
        .zip(&outside)
        .map(|(&a, &b)| a.conj() * b)
        .collect();
    let inv = fft.ifft_1d(&cross)?;
    Ok(inv.into_iter().map(|c| c.re / steps as f64).collect())
}

pub fn turns_continuing(
    rgb: &RgbPlane,
    x: f64,
    y: f64,
    radius: f64,
) -> Result<Option<Vec<f64>>, ImageError> {
    let channels = [
        rgb.channel_plane(0)?,
        rgb.channel_plane(1)?,
        rgb.channel_plane(2)?,
    ];
    let mut fft = FftContext::new();
    turns_continuing_with(&mut fft, rgb, &channels, x, y, radius)
}

fn turns_continuing_with(
    fft: &mut FftContext,
    rgb: &RgbPlane,
    channels: &[Plane; 3],
    x: f64,
    y: f64,
    radius: f64,
) -> Result<Option<Vec<f64>>, ImageError> {
    let steps = 360_usize;
    let radii = arange(
        (radius * (1.0 - ROUND_BAND_REACH)).max(2.0),
        radius * (1.0 + ROUND_BAND_REACH),
        1.0,
    )?;
    if radii.is_empty() {
        return Ok(None);
    }
    let angles: Vec<f64> = (0..steps)
        .map(|i| i as f64 * (2.0 * PI / steps as f64))
        .collect();
    let cos_a: Vec<f64> = angles.iter().map(|&a| a.cos()).collect();
    let sin_a: Vec<f64> = angles.iter().map(|&a| a.sin()).collect();

    let mut ring_vals = ring_samples(channels, x, y, &radii, &cos_a, &sin_a)?;
    let mut spread = reserved(radii.len())?;
    for ri in 0..radii.len() {
        let slice = &mut ring_vals[ri * steps..(ri + 1) * steps];
        let mut mean = [0.0_f64; 3];
        for px in slice.iter() {
            mean[0] += px[0];
            mean[1] += px[1];
            mean[2] += px[2];
        }
        mean[0] /= steps as f64;
        mean[1] /= steps as f64;
        mean[2] /= steps as f64;
        let mut sq_sum = 0.0;
        for px in slice.iter_mut() {
            px[0] -= mean[0];
            px[1] -= mean[1];
            px[2] -= mean[2];
            sq_sum += px[0] * px[0] + px[1] * px[1] + px[2] * px[2];
        }
        spread.push((sq_sum / (steps * 3) as f64).sqrt());
    }

    let quiet_limit = ROUND_QUIET_SHARE * median_slice(&spread)?;
    let nr = radii.len();
    let quiet = collected(nr, spread.iter().map(|&s| s <= quiet_limit))?;
    let mut near_quiet = copied(&quiet)?;
    for step in 1..=ROUND_QUIET_MARGIN {
        for i in step..nr {
            if quiet[i - step] {
                near_quiet[i] = true;
            }
        }
        for i in 0..nr.saturating_sub(step) {
            if quiet[i + step] {
                near_quiet[i] = true;
            }
        }
    }

    let lively = collected(
        nr,
        near_quiet
            .iter()
            .zip(&radii)
            .map(|(&nq, &r)| !nq && (r - radius).abs() >= ROUND_BOUNDARY_GAP),
    )?;
    let inner = collected(
        nr,
        lively
            .iter()
            .zip(&radii)
            .map(|(&flag, &r)| flag && r < radius),
    )?;
    let outer = collected(
        nr,
        lively
            .iter()
            .zip(&radii)
            .map(|(&flag, &r)| flag && r > radius),
    )?;

    let Some(inner_edge) = inner.iter().rposition(|&flag| flag) else {
        return Ok(None);
    };
    let Some(outer_edge) = outer.iter().position(|&flag| flag) else {
        return Ok(None);
    };

    let middle = (radii[inner_edge] + radii[outer_edge]) / 2.0;
    let inside_raw = edge_profile(
        &ring_vals,
        steps,
        &radii,
        &inner,
        inner_edge,
        middle - radii[inner_edge],
    )?;
    let outside_raw = edge_profile(
        &ring_vals,
        steps,
        &radii,
        &outer,
        outer_edge,
        middle - radii[outer_edge],
    )?;

    let sigma_rad = ROUND_SMOOTHING_DEGREES.to_radians();
    let smoothing: Vec<f64> = rfftfreq(steps)?
        .into_iter()
        .map(|f| {
            let v = f * steps as f64 * sigma_rad;
            (-0.5 * v * v).exp()
        })
        .collect();

    let mut inside_smoothed = [Vec::new(), Vec::new(), Vec::new()];
    let mut outside_smoothed = [Vec::new(), Vec::new(), Vec::new()];
    let mut inside_energy = 0.0;
    let mut outside_energy = 0.0;

    for ch in 0..3 {
        let in_ch: Vec<f64> = inside_raw.iter().map(|px| px[ch]).collect();
        let out_ch: Vec<f64> = outside_raw.iter().map(|px| px[ch]).collect();
        let mut in_spec = fft.rfft_1d(&in_ch, steps)?;
        let mut out_spec = fft.rfft_1d(&out_ch, steps)?;
        for (s, &sm) in in_spec.iter_mut().zip(&smoothing) {
            *s *= sm;
        }
        for (s, &sm) in out_spec.iter_mut().zip(&smoothing) {
            *s *= sm;
        }
        let in_smooth = fft.irfft_1d(&in_spec, steps)?;
        let out_smooth = fft.irfft_1d(&out_spec, steps)?;
        inside_energy += in_smooth.iter().map(|v| v * v).sum::<f64>();
        outside_energy += out_smooth.iter().map(|v| v * v).sum::<f64>();
        inside_smoothed[ch] = in_smooth;
        outside_smoothed[ch] = out_smooth;
    }

    let energy = (inside_energy * outside_energy).sqrt();
    if energy == 0.0 {
        return Ok(None);
    }

    let half_steps = steps / 2 + 1;
    let mut cross_sum = vec![Complex::new(0.0, 0.0); half_steps];
    for ch in 0..3 {
        let s_in = fft.rfft_1d(&inside_smoothed[ch], steps)?;
        let s_out = fft.rfft_1d(&outside_smoothed[ch], steps)?;
        for k in 0..half_steps {
            cross_sum[k] += s_in[k].conj() * s_out[k];
        }
    }
    let colour: Vec<f64> = fft
        .irfft_1d(&cross_sum, steps)?
        .into_iter()
        .map(|v| v / energy)
        .collect();

    let grain = grain_continuing(
        fft,
        rgb,
        (x, y, radius),
        &radii,
        &RingAngles {
            angles: &angles,
            cos_a: &cos_a,
            sin_a: &sin_a,
        },
        &lively,
    )?;
    let combined = colour
        .into_iter()
        .zip(grain)
        .map(|(c, g)| (c + ROUND_GRAIN_WEIGHT * g) / (1.0 + ROUND_GRAIN_WEIGHT))
        .collect();
    Ok(Some(combined))
}

fn lead(profile: &[f64]) -> Result<f64, ImageError> {
    let steps = profile.len();
    let leader = argmax_slice(profile);
    let mut others = vec![true; steps];
    for offset in -(ROUND_TURN_SEPARATION as isize)..=(ROUND_TURN_SEPARATION as isize) {
        let idx = (leader as isize + offset).rem_euclid(steps as isize) as usize;
        others[idx] = false;
    }
    let best = profile[leader];
    let above_typical = best - median_slice(profile)?;
    let mut max_other = f64::NEG_INFINITY;
    let mut any_other = false;
    for (&val, &is_other) in profile.iter().zip(&others) {
        if is_other {
            any_other = true;
            if val > max_other {
                max_other = val;
            }
        }
    }
    if !any_other || above_typical <= 0.0 {
        return Ok(1.0);
    }
    Ok((best - max_other) / above_typical)
}

pub fn round_part(
    image_bytes: &[u8],
    bounds: PixelBox,
    limit: usize,
) -> Result<RoundPart, ImageError> {
    let rgb = colour_plane(image_bytes)?;
    let _ = bounds.bounds_in(rgb.width, rgb.height)?;
    let channels = [
        rgb.channel_plane(0)?,
        rgb.channel_plane(1)?,
        rgb.channel_plane(2)?,
    ];
    let (x, y, radius) = round_outline(&channels, bounds)?;
    let mut fft = FftContext::new();
    let Some(profile) = turns_continuing_with(&mut fft, &rgb, &channels, x, y, radius)? else {
        return Ok(RoundPart {
            x,
            y,
            radius,
            turns: Vec::new(),
            lead: 0.0,
        });
    };

    let steps = profile.len();
    let mut remaining = copied(&profile)?;
    let mut turns = Vec::new();
    while turns.len() < limit {
        let step = argmax_slice(&remaining);
        if !remaining[step].is_finite() {
            break;
        }
        let offset = peak_offset(
            profile[(step + steps - 1) % steps],
            profile[step],
            profile[(step + 1) % steps],
        );
        let degrees = (step as f64 + offset) * 360.0 / steps as f64;
        let signed_degrees = if degrees > 180.0 {
            degrees - 360.0
        } else {
            degrees
        };
        turns.push(Turn {
            degrees: signed_degrees,
            score: profile[step],
        });
        for offset_step in -(ROUND_TURN_SEPARATION as isize)..=(ROUND_TURN_SEPARATION as isize) {
            let idx = (step as isize + offset_step).rem_euclid(steps as isize) as usize;
            remaining[idx] = f64::NEG_INFINITY;
        }
    }
    Ok(RoundPart {
        x,
        y,
        radius,
        turns,
        lead: lead(&profile)?,
    })
}
