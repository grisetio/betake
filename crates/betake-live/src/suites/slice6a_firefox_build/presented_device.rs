use super::python::median;

pub const OFF_GRID_MS: f64 = 0.4;

pub fn frame_steps(interval: f64, period: f64) -> i64 {
    ((interval / period).round_ties_even() as i64).max(1)
}

pub fn grid_offsets(intervals: &[f64], period: f64) -> Vec<f64> {
    let mut frame = 0_i64;
    let mut time = 0.0_f64;
    let mut residuals = vec![0.0_f64];
    for span in intervals {
        frame += frame_steps(*span, period);
        time += span;
        residuals.push(time - frame as f64 * period);
    }
    let grid = median(&residuals).unwrap_or_default();
    residuals.iter().map(|residual| residual - grid).collect()
}

pub fn early_frames(offsets: &[f64]) -> usize {
    offsets
        .iter()
        .filter(|offset| **offset < -OFF_GRID_MS)
        .count()
}
