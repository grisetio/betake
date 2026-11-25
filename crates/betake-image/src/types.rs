use betake_observation::{ElementTarget, Ref, Role};
use rustfft::num_complex::Complex;

use crate::buffer::{collected, filled, product, reserved};
use crate::error::ImageError;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

pub const PAGE_ORIGIN: Point = Point { x: 0.0, y: 0.0 };

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewBox {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PixelBox {
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
}

impl PixelBox {
    pub const fn new(x: i64, y: i64, width: i64, height: i64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub(crate) fn bounds_in(
        self,
        image_width: usize,
        image_height: usize,
    ) -> Result<(usize, usize, usize, usize), ImageError> {
        if self.x < 0 || self.y < 0 || self.width <= 0 || self.height <= 0 {
            return Err(ImageError::InvalidBox);
        }
        let x = usize::try_from(self.x).map_err(|_| ImageError::InvalidBox)?;
        let y = usize::try_from(self.y).map_err(|_| ImageError::InvalidBox)?;
        let width = usize::try_from(self.width).map_err(|_| ImageError::InvalidBox)?;
        let height = usize::try_from(self.height).map_err(|_| ImageError::InvalidBox)?;
        let right = x.checked_add(width).ok_or(ImageError::InvalidBox)?;
        let bottom = y.checked_add(height).ok_or(ImageError::InvalidBox)?;
        if right > image_width || bottom > image_height {
            return Err(ImageError::InvalidBox);
        }
        Ok((x, y, width, height))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CropArea {
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Match {
    pub bounds: PixelBox,
    pub score: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LooseMatch {
    pub bounds: PixelBox,
    pub score: f64,
    pub standout: f64,
    pub degrees: f64,
    pub scale: f64,
}

pub trait ScoredBox {
    fn bounds(&self) -> PixelBox;
    fn score(&self) -> f64;
}

impl ScoredBox for Match {
    fn bounds(&self) -> PixelBox {
        self.bounds
    }

    fn score(&self) -> f64 {
        self.score
    }
}

impl ScoredBox for LooseMatch {
    fn bounds(&self) -> PixelBox {
        self.bounds
    }

    fn score(&self) -> f64 {
        self.score
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Turn {
    pub degrees: f64,
    pub score: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RoundPart {
    pub x: f64,
    pub y: f64,
    pub radius: f64,
    pub turns: Vec<Turn>,
    pub lead: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Change {
    pub dx: f64,
    pub dy: f64,
    pub shift_score: f64,
    pub degrees: f64,
    pub turn_score: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Clickable {
    pub target: ElementTarget,
    pub bounds: ViewBox,
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct View {
    pub image: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub marks: Vec<Option<ViewBox>>,
    pub clickables: Vec<Clickable>,
    pub origin: Point,
    pub scroll: Point,
    pub media: Vec<Option<ViewBox>>,
}

impl View {
    pub fn new(image: Vec<u8>, width: u32, height: u32, marks: Vec<Option<ViewBox>>) -> Self {
        Self {
            image,
            width,
            height,
            marks,
            clickables: Vec::new(),
            origin: PAGE_ORIGIN,
            scroll: PAGE_ORIGIN,
            media: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ImageRef {
    pub reference: Ref,
    pub role: Role,
    pub name: Option<String>,
    pub bounds: ViewBox,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LookImage {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub origin: Point,
    pub page_pixels_per_pixel: f64,
    pub scroll: Point,
    pub boxes: Vec<Option<ViewBox>>,
    pub refs: Vec<ImageRef>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScaleOptions {
    pub max_edge: u32,
    pub max_zoom: f64,
    pub zoom_edge: Option<u32>,
}

impl ScaleOptions {
    pub const fn new(max_edge: u32) -> Self {
        Self {
            max_edge,
            max_zoom: 1.0,
            zoom_edge: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbBuffer {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl RgbBuffer {
    pub fn from_raw(width: u32, height: u32, data: Vec<u8>) -> Result<Self, ImageError> {
        if width == 0 || height == 0 {
            return Err(ImageError::InvalidDimensions);
        }
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(3))
            .ok_or(ImageError::InvalidDimensions)?;
        if data.len() != expected {
            return Err(ImageError::InvalidDimensions);
        }
        Ok(Self {
            width,
            height,
            data,
        })
    }

    pub fn to_rgb_plane(&self) -> Result<RgbPlane, ImageError> {
        let mut data = reserved(self.data.len())?;
        data.extend(self.data.iter().map(|&v| f64::from(v)));
        Ok(RgbPlane {
            height: self.height as usize,
            width: self.width as usize,
            data,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrayBuffer {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl GrayBuffer {
    pub fn from_raw(width: u32, height: u32, data: Vec<u8>) -> Result<Self, ImageError> {
        if width == 0 || height == 0 {
            return Err(ImageError::InvalidDimensions);
        }
        let expected = (width as usize)
            .checked_mul(height as usize)
            .ok_or(ImageError::InvalidDimensions)?;
        if data.len() != expected {
            return Err(ImageError::InvalidDimensions);
        }
        Ok(Self {
            width,
            height,
            data,
        })
    }

    pub fn to_plane(&self) -> Result<Plane, ImageError> {
        let mut data = reserved(self.data.len())?;
        data.extend(self.data.iter().map(|&v| f64::from(v)));
        Ok(Plane {
            height: self.height as usize,
            width: self.width as usize,
            data,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Plane {
    pub height: usize,
    pub width: usize,
    pub data: Vec<f64>,
}

impl Plane {
    pub fn zeros(height: usize, width: usize) -> Result<Self, ImageError> {
        Self::full(height, width, 0.0)
    }

    pub fn full(height: usize, width: usize, value: f64) -> Result<Self, ImageError> {
        Ok(Self {
            height,
            width,
            data: filled(product(&[height, width])?, value)?,
        })
    }

    pub fn from_vec(height: usize, width: usize, data: Vec<f64>) -> Result<Self, ImageError> {
        let expected = height
            .checked_mul(width)
            .ok_or(ImageError::InvalidDimensions)?;
        if data.len() != expected {
            return Err(ImageError::InvalidDimensions);
        }
        Ok(Self {
            height,
            width,
            data,
        })
    }

    pub fn shape(&self) -> (usize, usize) {
        (self.height, self.width)
    }

    pub fn get(&self, row: usize, col: usize) -> f64 {
        self.data[row * self.width + col]
    }

    pub fn set(&mut self, row: usize, col: usize, value: f64) {
        self.data[row * self.width + col] = value;
    }

    pub fn row(&self, row: usize) -> &[f64] {
        let start = row * self.width;
        &self.data[start..start + self.width]
    }

    pub fn row_mut(&mut self, row: usize) -> &mut [f64] {
        let start = row * self.width;
        &mut self.data[start..start + self.width]
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RgbPlane {
    pub height: usize,
    pub width: usize,
    pub data: Vec<f64>,
}

impl RgbPlane {
    pub fn from_vec(height: usize, width: usize, data: Vec<f64>) -> Result<Self, ImageError> {
        let expected = height
            .checked_mul(width)
            .and_then(|n| n.checked_mul(3))
            .ok_or(ImageError::InvalidDimensions)?;
        if data.len() != expected {
            return Err(ImageError::InvalidDimensions);
        }
        Ok(Self {
            height,
            width,
            data,
        })
    }

    pub fn pixel(&self, row: usize, col: usize) -> [f64; 3] {
        let idx = (row * self.width + col) * 3;
        [self.data[idx], self.data[idx + 1], self.data[idx + 2]]
    }

    pub fn channel_plane(&self, channel: usize) -> Result<Plane, ImageError> {
        Ok(Plane {
            height: self.height,
            width: self.width,
            data: collected(
                self.data.len() / 3,
                self.data.chunks_exact(3).map(|pixel| pixel[channel]),
            )?,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ComplexPlane {
    pub height: usize,
    pub width: usize,
    pub data: Vec<Complex<f64>>,
}

impl ComplexPlane {
    pub fn zeros(height: usize, width: usize) -> Result<Self, ImageError> {
        Ok(Self {
            height,
            width,
            data: filled(product(&[height, width])?, Complex::new(0.0, 0.0))?,
        })
    }

    pub fn get(&self, row: usize, col: usize) -> Complex<f64> {
        self.data[row * self.width + col]
    }

    pub fn set(&mut self, row: usize, col: usize, value: Complex<f64>) {
        self.data[row * self.width + col] = value;
    }

    pub fn real_plane(&self) -> Result<Plane, ImageError> {
        Ok(Plane {
            height: self.height,
            width: self.width,
            data: collected(self.data.len(), self.data.iter().map(|c| c.re))?,
        })
    }

    pub fn imag_plane(&self) -> Result<Plane, ImageError> {
        Ok(Plane {
            height: self.height,
            width: self.width,
            data: collected(self.data.len(), self.data.iter().map(|c| c.im))?,
        })
    }

    pub fn norm_sqr_plane(&self) -> Result<Plane, ImageError> {
        Ok(Plane {
            height: self.height,
            width: self.width,
            data: collected(self.data.len(), self.data.iter().map(Complex::norm_sqr))?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{ComplexPlane, Plane};
    use crate::error::ImageError;

    #[test]
    fn planes_too_large_to_allocate_fail_instead_of_aborting() {
        assert_eq!(Err(ImageError::TooLarge), Plane::zeros(1 << 61, 1));
        assert_eq!(Err(ImageError::TooLarge), Plane::zeros(usize::MAX, 2));
        assert_eq!(Err(ImageError::TooLarge), ComplexPlane::zeros(1 << 60, 1));
    }
}
