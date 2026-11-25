use std::f64::consts::PI;

use realfft::RealFftPlanner;
use rustfft::FftPlanner;
use rustfft::num_complex::Complex;

use crate::buffer::{filled, product, reserved};
use crate::error::ImageError;
use crate::types::{ComplexPlane, Plane};

pub(crate) struct ColumnSpectrum {
    pub(crate) height: usize,
    pub(crate) half_width: usize,
    pub(crate) data: Vec<Complex<f64>>,
}

impl ColumnSpectrum {
    pub(crate) fn zeros(height: usize, half_width: usize) -> Result<Self, ImageError> {
        Ok(Self {
            height,
            half_width,
            data: filled(product(&[height, half_width])?, Complex::new(0.0, 0.0))?,
        })
    }
}

pub(crate) struct FftContext {
    complex: FftPlanner<f64>,
    real: RealFftPlanner<f64>,
    real_buf: Vec<f64>,
    half_buf: Vec<Complex<f64>>,
    real_scratch: Vec<Complex<f64>>,
    complex_scratch: Vec<Complex<f64>>,
}

impl FftContext {
    pub(crate) fn new() -> Self {
        Self {
            complex: FftPlanner::new(),
            real: RealFftPlanner::new(),
            real_buf: Vec::new(),
            half_buf: Vec::new(),
            real_scratch: Vec::new(),
            complex_scratch: Vec::new(),
        }
    }

    pub(crate) fn fast_length(size: usize) -> usize {
        let mut length = size.max(1);
        loop {
            let mut rest = length;
            for factor in [2_usize, 3, 5] {
                while rest.is_multiple_of(factor) {
                    rest /= factor;
                }
            }
            if rest == 1 {
                return length;
            }
            length += 1;
        }
    }

    pub(crate) fn rfft_1d(
        &mut self,
        input: &[f64],
        n: usize,
    ) -> Result<Vec<Complex<f64>>, ImageError> {
        let mut buffer = filled(n, 0.0)?;
        let copy_len = input.len().min(n);
        buffer[..copy_len].copy_from_slice(&input[..copy_len]);
        let r2c = self.real.plan_fft_forward(n);
        let mut output = r2c.make_output_vec();
        let scratch_len = r2c.get_scratch_len();
        if self.real_scratch.len() < scratch_len {
            self.real_scratch
                .resize(scratch_len, Complex::new(0.0, 0.0));
        }
        r2c.process_with_scratch(
            &mut buffer,
            &mut output,
            &mut self.real_scratch[..scratch_len],
        )
        .map_err(|error| ImageError::Fft(error.to_string()))?;
        Ok(output)
    }

    pub(crate) fn irfft_1d(
        &mut self,
        spectrum: &[Complex<f64>],
        n: usize,
    ) -> Result<Vec<f64>, ImageError> {
        let c2r = self.real.plan_fft_inverse(n);
        let expected = n / 2 + 1;
        let mut input = filled(expected, Complex::new(0.0, 0.0))?;
        let copy_len = spectrum.len().min(expected);
        input[..copy_len].copy_from_slice(&spectrum[..copy_len]);
        if let Some(first) = input.first_mut() {
            first.im = 0.0;
        }
        if n.is_multiple_of(2)
            && let Some(last) = input.last_mut()
        {
            last.im = 0.0;
        }
        let mut output = c2r.make_output_vec();
        let scratch_len = c2r.get_scratch_len();
        if self.real_scratch.len() < scratch_len {
            self.real_scratch
                .resize(scratch_len, Complex::new(0.0, 0.0));
        }
        c2r.process_with_scratch(
            &mut input,
            &mut output,
            &mut self.real_scratch[..scratch_len],
        )
        .map_err(|error| ImageError::Fft(error.to_string()))?;
        let scale = 1.0 / n as f64;
        for value in &mut output {
            *value *= scale;
        }
        Ok(output)
    }

    pub(crate) fn fft_1d(&mut self, input: &[Complex<f64>]) -> Vec<Complex<f64>> {
        let n = input.len();
        let mut buffer = input.to_vec();
        if n <= 1 {
            return buffer;
        }
        let plan = self.complex.plan_fft_forward(n);
        let scratch_len = plan.get_inplace_scratch_len();
        if self.complex_scratch.len() < scratch_len {
            self.complex_scratch
                .resize(scratch_len, Complex::new(0.0, 0.0));
        }
        plan.process_with_scratch(&mut buffer, &mut self.complex_scratch[..scratch_len]);
        buffer
    }

    pub(crate) fn ifft_1d(&mut self, input: &[Complex<f64>]) -> Vec<Complex<f64>> {
        let n = input.len();
        let mut buffer = input.to_vec();
        if n <= 1 {
            return buffer;
        }
        let plan = self.complex.plan_fft_inverse(n);
        let scratch_len = plan.get_inplace_scratch_len();
        if self.complex_scratch.len() < scratch_len {
            self.complex_scratch
                .resize(scratch_len, Complex::new(0.0, 0.0));
        }
        plan.process_with_scratch(&mut buffer, &mut self.complex_scratch[..scratch_len]);
        let scale = 1.0 / n as f64;
        for value in &mut buffer {
            *value *= scale;
        }
        buffer
    }

    pub(crate) fn fft2_real(&mut self, plane: &Plane) -> Result<ComplexPlane, ImageError> {
        let h = plane.height;
        let w = plane.width;
        let mut data = reserved(plane.data.len())?;
        data.extend(plane.data.iter().map(|&v| Complex::new(v, 0.0)));
        let row_plan = self.complex.plan_fft_forward(w);
        let row_scratch_len = row_plan.get_inplace_scratch_len();
        if self.complex_scratch.len() < row_scratch_len {
            self.complex_scratch
                .resize(row_scratch_len, Complex::new(0.0, 0.0));
        }
        for row in data.chunks_exact_mut(w) {
            row_plan.process_with_scratch(row, &mut self.complex_scratch[..row_scratch_len]);
        }
        let col_plan = self.complex.plan_fft_forward(h);
        let col_scratch_len = col_plan.get_inplace_scratch_len();
        if self.complex_scratch.len() < col_scratch_len {
            self.complex_scratch
                .resize(col_scratch_len, Complex::new(0.0, 0.0));
        }
        let mut column = vec![Complex::new(0.0, 0.0); h];
        for col in 0..w {
            for row in 0..h {
                column[row] = data[row * w + col];
            }
            col_plan
                .process_with_scratch(&mut column, &mut self.complex_scratch[..col_scratch_len]);
            for row in 0..h {
                data[row * w + col] = column[row];
            }
        }
        Ok(ComplexPlane {
            height: h,
            width: w,
            data,
        })
    }

    pub(crate) fn ifft2_real(&mut self, spectrum: &ComplexPlane) -> Result<Plane, ImageError> {
        let h = spectrum.height;
        let w = spectrum.width;
        let mut data = reserved(spectrum.data.len())?;
        data.extend_from_slice(&spectrum.data);
        let col_plan = self.complex.plan_fft_inverse(h);
        let col_scratch_len = col_plan.get_inplace_scratch_len();
        if self.complex_scratch.len() < col_scratch_len {
            self.complex_scratch
                .resize(col_scratch_len, Complex::new(0.0, 0.0));
        }
        let mut column = vec![Complex::new(0.0, 0.0); h];
        for col in 0..w {
            for row in 0..h {
                column[row] = data[row * w + col];
            }
            col_plan
                .process_with_scratch(&mut column, &mut self.complex_scratch[..col_scratch_len]);
            for row in 0..h {
                data[row * w + col] = column[row];
            }
        }
        let row_plan = self.complex.plan_fft_inverse(w);
        let row_scratch_len = row_plan.get_inplace_scratch_len();
        if self.complex_scratch.len() < row_scratch_len {
            self.complex_scratch
                .resize(row_scratch_len, Complex::new(0.0, 0.0));
        }
        let scale = 1.0 / (h * w) as f64;
        let mut out = reserved(data.len())?;
        for row in data.chunks_exact_mut(w) {
            row_plan.process_with_scratch(row, &mut self.complex_scratch[..row_scratch_len]);
            for value in row.iter() {
                out.push(value.re * scale);
            }
        }
        Ok(Plane {
            height: h,
            width: w,
            data: out,
        })
    }

    pub(crate) fn padded_spectrum_into(
        &mut self,
        plane: &Plane,
        shape: (usize, usize),
        out: &mut ColumnSpectrum,
    ) -> Result<(), ImageError> {
        let (out_h, out_w) = shape;
        let half_w = out_w / 2 + 1;
        let length = product(&[out_h, half_w])?;
        out.height = out_h;
        out.half_width = half_w;
        out.data.clear();
        out.data
            .try_reserve_exact(length)
            .map_err(|_| ImageError::TooLarge)?;
        out.data.resize(length, Complex::new(0.0, 0.0));

        let r2c = self.real.plan_fft_forward(out_w);
        let r_scratch = r2c.get_scratch_len();
        self.real_buf.resize(out_w, 0.0);
        self.half_buf.resize(half_w, Complex::new(0.0, 0.0));
        if self.real_scratch.len() < r_scratch {
            self.real_scratch.resize(r_scratch, Complex::new(0.0, 0.0));
        }

        let copy_h = plane.height.min(out_h);
        let copy_w = plane.width.min(out_w);
        for row in 0..copy_h {
            self.real_buf[..copy_w].copy_from_slice(&plane.row(row)[..copy_w]);
            self.real_buf[copy_w..out_w].fill(0.0);
            r2c.process_with_scratch(
                &mut self.real_buf[..out_w],
                &mut self.half_buf[..half_w],
                &mut self.real_scratch[..r_scratch],
            )
            .map_err(|error| ImageError::Fft(error.to_string()))?;
            for col in 0..half_w {
                out.data[col * out_h + row] = self.half_buf[col];
            }
        }

        let col_plan = self.complex.plan_fft_forward(out_h);
        let c_scratch = col_plan.get_inplace_scratch_len();
        if self.complex_scratch.len() < c_scratch {
            self.complex_scratch
                .resize(c_scratch, Complex::new(0.0, 0.0));
        }
        for col_slice in out.data.chunks_exact_mut(out_h) {
            col_plan.process_with_scratch(col_slice, &mut self.complex_scratch[..c_scratch]);
        }
        Ok(())
    }

    pub(crate) fn padded_spectrum(
        &mut self,
        plane: &Plane,
        shape: (usize, usize),
    ) -> Result<ColumnSpectrum, ImageError> {
        let mut out = ColumnSpectrum::zeros(shape.0, shape.1 / 2 + 1)?;
        self.padded_spectrum_into(plane, shape, &mut out)?;
        Ok(out)
    }

    pub(crate) fn correlated_in_place(
        &mut self,
        spectrum: &mut ColumnSpectrum,
        shape: (usize, usize),
        rows: usize,
        columns: usize,
        start: usize,
        out: &mut Plane,
    ) -> Result<(), ImageError> {
        let (full_h, full_w) = shape;
        let half_w = spectrum.half_width;

        let col_plan = self.complex.plan_fft_inverse(full_h);
        let c_scratch = col_plan.get_inplace_scratch_len();
        if self.complex_scratch.len() < c_scratch {
            self.complex_scratch
                .resize(c_scratch, Complex::new(0.0, 0.0));
        }
        for col_slice in spectrum.data.chunks_exact_mut(full_h) {
            col_plan.process_with_scratch(col_slice, &mut self.complex_scratch[..c_scratch]);
        }

        let c2r = self.real.plan_fft_inverse(full_w);
        let r_scratch = c2r.get_scratch_len();
        self.half_buf.resize(half_w, Complex::new(0.0, 0.0));
        self.real_buf.resize(full_w, 0.0);
        if self.real_scratch.len() < r_scratch {
            self.real_scratch.resize(r_scratch, Complex::new(0.0, 0.0));
        }

        let scale = 1.0 / (full_h * full_w) as f64;
        let even_w = full_w.is_multiple_of(2);
        out.height = rows;
        out.width = columns;
        out.data.clear();
        out.data
            .try_reserve_exact(product(&[rows, columns])?)
            .map_err(|_| ImageError::TooLarge)?;

        for r in start..start + rows {
            for col in 0..half_w {
                self.half_buf[col] = spectrum.data[col * full_h + r];
            }
            if let Some(first) = self.half_buf.first_mut() {
                first.im = 0.0;
            }
            if even_w && let Some(last) = self.half_buf.get_mut(half_w - 1) {
                last.im = 0.0;
            }
            c2r.process_with_scratch(
                &mut self.half_buf[..half_w],
                &mut self.real_buf[..full_w],
                &mut self.real_scratch[..r_scratch],
            )
            .map_err(|error| ImageError::Fft(error.to_string()))?;
            for &value in &self.real_buf[start..start + columns] {
                out.data.push(value * scale);
            }
        }
        Ok(())
    }
}

pub(crate) fn hanning(length: usize) -> Vec<f64> {
    if length == 0 {
        return Vec::new();
    }
    if length == 1 {
        return vec![1.0];
    }
    let denom = (length - 1) as f64;
    (0..length)
        .map(|i| 0.5 - 0.5 * (2.0 * PI * i as f64 / denom).cos())
        .collect()
}

pub(crate) fn fftfreq(n: usize) -> Vec<f64> {
    let split = n.div_ceil(2);
    let nf = n as f64;
    (0..n)
        .map(|k| {
            if k < split {
                k as f64 / nf
            } else {
                (k as isize - n as isize) as f64 / nf
            }
        })
        .collect()
}

pub(crate) fn rfftfreq(n: usize) -> Vec<f64> {
    let nf = n as f64;
    (0..=n / 2).map(|k| k as f64 / nf).collect()
}
