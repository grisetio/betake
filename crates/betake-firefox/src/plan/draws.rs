use std::f64::consts::TAU;

use rand::rngs::{StdRng, SysRng};
use rand::{Rng, RngExt, SeedableRng};
use thiserror::Error;

pub trait Draws {
    fn uniform(&mut self, low: f64, high: f64) -> f64;

    fn log_normal(&mut self, median: f64, spread: f64) -> f64;

    fn integer(&mut self, low: i64, high: i64) -> i64;
}

#[derive(Debug, Error)]
pub enum DrawsError {
    #[error("the operating system gave no entropy to seed the draws")]
    OsEntropyUnavailable,
}

#[derive(Debug, Clone)]
pub struct RandomDraws<Source> {
    source: Source,
}

impl RandomDraws<StdRng> {
    pub fn from_os() -> Result<Self, DrawsError> {
        StdRng::try_from_rng(&mut SysRng)
            .map(Self::new)
            .map_err(|_| DrawsError::OsEntropyUnavailable)
    }

    pub fn from_seed(seed: u64) -> Self {
        Self::new(StdRng::seed_from_u64(seed))
    }
}

impl<Source: Rng> RandomDraws<Source> {
    pub fn new(source: Source) -> Self {
        Self { source }
    }

    fn unit(&mut self) -> f64 {
        self.source.random::<f64>()
    }

    fn standard_normal(&mut self) -> f64 {
        let radius = (-2.0 * (1.0 - self.unit()).ln()).sqrt();
        radius * (TAU * self.unit()).cos()
    }
}

impl<Source: Rng> Draws for RandomDraws<Source> {
    fn uniform(&mut self, low: f64, high: f64) -> f64 {
        low + (high - low) * self.unit()
    }

    fn log_normal(&mut self, median: f64, spread: f64) -> f64 {
        (median.ln() + spread * self.standard_normal()).exp()
    }

    fn integer(&mut self, low: i64, high: i64) -> i64 {
        if high <= low {
            return low;
        }
        self.source.random_range(low..=high)
    }
}
