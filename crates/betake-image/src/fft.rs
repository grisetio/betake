use std::f64::consts::PI;
use std::sync::Arc;

use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};
use rustfft::num_complex::Complex;
use rustfft::{Fft, FftDirection, FftPlanner};

use crate::buffer::{at_least, collected, copied, filled, product, reserved, room, sized};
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

const FFT_PLAN_BYTES_PER_POINT: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlanKind {
    ComplexForward,
    ComplexInverse,
    RealForward,
    RealInverse,
}

impl PlanKind {
    const COUNT: usize = 4;

    fn slot(self) -> usize {
        match self {
            Self::ComplexForward => 0,
            Self::ComplexInverse => 1,
            Self::RealForward => 2,
            Self::RealInverse => 3,
        }
    }
}

pub(crate) struct FftContext {
    planned: [usize; PlanKind::COUNT],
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
            planned: [0; PlanKind::COUNT],
            complex: FftPlanner::new(),
            real: RealFftPlanner::new(),
            real_buf: Vec::new(),
            half_buf: Vec::new(),
            real_scratch: Vec::new(),
            complex_scratch: Vec::new(),
        }
    }

    fn plan_room(&mut self, kind: PlanKind, len: usize) -> Result<(), ImageError> {
        if len > self.planned[kind.slot()] {
            let mut planned = self.planned;
            planned[kind.slot()] = len;
            let points = planned
                .iter()
                .try_fold(0_usize, |total, &points| total.checked_add(points))
                .ok_or(ImageError::TooLarge)?;
            room(product(&[points, FFT_PLAN_BYTES_PER_POINT])?)?;
            self.planned = planned;
        }
        Ok(())
    }

    fn complex_plan(
        &mut self,
        len: usize,
        direction: FftDirection,
    ) -> Result<Arc<dyn Fft<f64>>, ImageError> {
        let kind = match direction {
            FftDirection::Forward => PlanKind::ComplexForward,
            FftDirection::Inverse => PlanKind::ComplexInverse,
        };
        self.plan_room(kind, len)?;
        Ok(self.complex.plan_fft(len, direction))
    }

    fn real_forward(&mut self, len: usize) -> Result<Arc<dyn RealToComplex<f64>>, ImageError> {
        self.plan_room(PlanKind::RealForward, len)?;
        Ok(self.real.plan_fft_forward(len))
    }

    fn real_inverse(&mut self, len: usize) -> Result<Arc<dyn ComplexToReal<f64>>, ImageError> {
        self.plan_room(PlanKind::RealInverse, len)?;
        Ok(self.real.plan_fft_inverse(len))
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
        let r2c = self.real_forward(n)?;
        let mut output = filled(n / 2 + 1, Complex::new(0.0, 0.0))?;
        let scratch_len = r2c.get_scratch_len();
        at_least(&mut self.real_scratch, scratch_len, Complex::new(0.0, 0.0))?;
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
        let c2r = self.real_inverse(n)?;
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
        let mut output = filled(n, 0.0)?;
        let scratch_len = c2r.get_scratch_len();
        at_least(&mut self.real_scratch, scratch_len, Complex::new(0.0, 0.0))?;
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

    pub(crate) fn fft_1d(
        &mut self,
        input: &[Complex<f64>],
    ) -> Result<Vec<Complex<f64>>, ImageError> {
        let n = input.len();
        let mut buffer = copied(input)?;
        if n <= 1 {
            return Ok(buffer);
        }
        let plan = self.complex_plan(n, FftDirection::Forward)?;
        let scratch_len = plan.get_inplace_scratch_len();
        at_least(
            &mut self.complex_scratch,
            scratch_len,
            Complex::new(0.0, 0.0),
        )?;
        plan.process_with_scratch(&mut buffer, &mut self.complex_scratch[..scratch_len]);
        Ok(buffer)
    }

    pub(crate) fn ifft_1d(
        &mut self,
        input: &[Complex<f64>],
    ) -> Result<Vec<Complex<f64>>, ImageError> {
        let n = input.len();
        let mut buffer = copied(input)?;
        if n <= 1 {
            return Ok(buffer);
        }
        let plan = self.complex_plan(n, FftDirection::Inverse)?;
        let scratch_len = plan.get_inplace_scratch_len();
        at_least(
            &mut self.complex_scratch,
            scratch_len,
            Complex::new(0.0, 0.0),
        )?;
        plan.process_with_scratch(&mut buffer, &mut self.complex_scratch[..scratch_len]);
        let scale = 1.0 / n as f64;
        for value in &mut buffer {
            *value *= scale;
        }
        Ok(buffer)
    }

    pub(crate) fn fft2_real(&mut self, plane: &Plane) -> Result<ComplexPlane, ImageError> {
        let h = plane.height;
        let w = plane.width;
        let mut data = reserved(plane.data.len())?;
        data.extend(plane.data.iter().map(|&v| Complex::new(v, 0.0)));
        let row_plan = self.complex_plan(w, FftDirection::Forward)?;
        let row_scratch_len = row_plan.get_inplace_scratch_len();
        at_least(
            &mut self.complex_scratch,
            row_scratch_len,
            Complex::new(0.0, 0.0),
        )?;
        for row in data.chunks_exact_mut(w) {
            row_plan.process_with_scratch(row, &mut self.complex_scratch[..row_scratch_len]);
        }
        let col_plan = self.complex_plan(h, FftDirection::Forward)?;
        let col_scratch_len = col_plan.get_inplace_scratch_len();
        at_least(
            &mut self.complex_scratch,
            col_scratch_len,
            Complex::new(0.0, 0.0),
        )?;
        let mut column = filled(h, Complex::new(0.0, 0.0))?;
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
        let col_plan = self.complex_plan(h, FftDirection::Inverse)?;
        let col_scratch_len = col_plan.get_inplace_scratch_len();
        at_least(
            &mut self.complex_scratch,
            col_scratch_len,
            Complex::new(0.0, 0.0),
        )?;
        let mut column = filled(h, Complex::new(0.0, 0.0))?;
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
        let row_plan = self.complex_plan(w, FftDirection::Inverse)?;
        let row_scratch_len = row_plan.get_inplace_scratch_len();
        at_least(
            &mut self.complex_scratch,
            row_scratch_len,
            Complex::new(0.0, 0.0),
        )?;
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
        sized(&mut out.data, length, Complex::new(0.0, 0.0))?;

        let r2c = self.real_forward(out_w)?;
        let r_scratch = r2c.get_scratch_len();
        sized(&mut self.real_buf, out_w, 0.0)?;
        sized(&mut self.half_buf, half_w, Complex::new(0.0, 0.0))?;
        at_least(&mut self.real_scratch, r_scratch, Complex::new(0.0, 0.0))?;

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

        let col_plan = self.complex_plan(out_h, FftDirection::Forward)?;
        let c_scratch = col_plan.get_inplace_scratch_len();
        at_least(&mut self.complex_scratch, c_scratch, Complex::new(0.0, 0.0))?;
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

        let col_plan = self.complex_plan(full_h, FftDirection::Inverse)?;
        let c_scratch = col_plan.get_inplace_scratch_len();
        at_least(&mut self.complex_scratch, c_scratch, Complex::new(0.0, 0.0))?;
        for col_slice in spectrum.data.chunks_exact_mut(full_h) {
            col_plan.process_with_scratch(col_slice, &mut self.complex_scratch[..c_scratch]);
        }

        let c2r = self.real_inverse(full_w)?;
        let r_scratch = c2r.get_scratch_len();
        sized(&mut self.half_buf, half_w, Complex::new(0.0, 0.0))?;
        sized(&mut self.real_buf, full_w, 0.0)?;
        at_least(&mut self.real_scratch, r_scratch, Complex::new(0.0, 0.0))?;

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

pub(crate) fn hanning(length: usize) -> Result<Vec<f64>, ImageError> {
    if length == 1 {
        return Ok(vec![1.0]);
    }
    let denom = length.saturating_sub(1) as f64;
    collected(
        length,
        (0..length).map(|i| 0.5 - 0.5 * (2.0 * PI * i as f64 / denom).cos()),
    )
}

pub(crate) fn fftfreq(n: usize) -> Result<Vec<f64>, ImageError> {
    let split = n.div_ceil(2);
    let nf = n as f64;
    collected(
        n,
        (0..n).map(|k| {
            if k < split {
                k as f64 / nf
            } else {
                (k as isize - n as isize) as f64 / nf
            }
        }),
    )
}

pub(crate) fn rfftfreq(n: usize) -> Result<Vec<f64>, ImageError> {
    let nf = n as f64;
    collected(n / 2 + 1, (0..=n / 2).map(|k| k as f64 / nf))
}

#[cfg(test)]
mod tests {
    use rustfft::num_complex::Complex;

    use super::{FftContext, PlanKind};
    use crate::error::ImageError;
    use crate::types::{ComplexPlane, Plane};

    const UNPLANNABLE: usize = 1 << 55;

    #[test]
    fn fft_lengths_past_addressable_memory_are_too_large() {
        let mut fft = FftContext::new();
        let wide = Plane {
            height: 1,
            width: UNPLANNABLE,
            data: Vec::new(),
        };
        assert!(matches!(fft.fft2_real(&wide), Err(ImageError::TooLarge)));
        let tall = ComplexPlane {
            height: UNPLANNABLE,
            width: 1,
            data: Vec::<Complex<f64>>::new(),
        };
        assert!(matches!(fft.ifft2_real(&tall), Err(ImageError::TooLarge)));
    }

    #[test]
    fn planned_lengths_skip_the_room_check() -> Result<(), ImageError> {
        let mut fft = FftContext::new();
        fft.fft_1d(&[Complex::new(1.0, 0.0); 4])?;
        fft.fft_1d(&[Complex::new(1.0, 0.0); 3])?;
        fft.rfft_1d(&[1.0; 3], 3)?;
        assert_eq!([4, 0, 3, 0], fft.planned);
        Ok(())
    }

    #[test]
    fn an_inverse_plan_at_a_planned_forward_length_runs_the_room_check() -> Result<(), ImageError> {
        let mut fft = FftContext::new();
        fft.fft_1d(&[Complex::new(1.0, 0.0); 4])?;
        fft.ifft_1d(&[Complex::new(1.0, 0.0); 4])?;
        assert_eq!([4, 4, 0, 0], fft.planned);
        let mut fft = FftContext::new();
        fft.planned[PlanKind::ComplexForward.slot()] = UNPLANNABLE;
        assert!(matches!(
            fft.ifft_1d(&[Complex::new(1.0, 0.0); 4]),
            Err(ImageError::TooLarge)
        ));
        Ok(())
    }
}
