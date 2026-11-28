use std::path::Path;

use betake_image::{GrayBuffer, ImageError, RgbBuffer, decode_gray, decode_rgb};

use crate::registry::{CaseError, CaseOutcome};

impl From<ImageError> for CaseError {
    fn from(error: ImageError) -> Self {
        Self::error("UnidentifiedImageError", error)
    }
}

fn read(path: &Path) -> CaseOutcome<Vec<u8>> {
    std::fs::read(path).map_err(|error| {
        CaseError::error("FileNotFoundError", format!("{}: {error}", path.display()))
    })
}

fn offset(width: u32, height: u32, x: u32, y: u32) -> Option<usize> {
    if x >= width || y >= height {
        return None;
    }
    let row = usize::try_from(y)
        .ok()?
        .checked_mul(usize::try_from(width).ok()?)?;
    row.checked_add(usize::try_from(x).ok()?)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbImage(RgbBuffer);

impl RgbImage {
    pub fn open(path: &Path) -> CaseOutcome<Self> {
        Ok(Self(decode_rgb(&read(path)?)?))
    }

    pub fn decode(bytes: &[u8]) -> CaseOutcome<Self> {
        Ok(Self(decode_rgb(bytes)?))
    }

    pub fn width(&self) -> u32 {
        self.0.width
    }

    pub fn height(&self) -> u32 {
        self.0.height
    }

    pub fn size(&self) -> (u32, u32) {
        (self.0.width, self.0.height)
    }

    pub fn pixel(&self, x: u32, y: u32) -> CaseOutcome<(u8, u8, u8)> {
        let start = offset(self.0.width, self.0.height, x, y)
            .and_then(|index| index.checked_mul(3))
            .ok_or_else(|| outside(x, y, self.size()))?;
        match self.0.data.get(start..start + 3) {
            Some([red, green, blue]) => Ok((*red, *green, *blue)),
            Some(_) | None => Err(outside(x, y, self.size())),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrayImage(GrayBuffer);

impl GrayImage {
    pub fn open(path: &Path) -> CaseOutcome<Self> {
        Ok(Self(decode_gray(&read(path)?)?))
    }

    pub fn decode(bytes: &[u8]) -> CaseOutcome<Self> {
        Ok(Self(decode_gray(bytes)?))
    }

    pub fn width(&self) -> u32 {
        self.0.width
    }

    pub fn height(&self) -> u32 {
        self.0.height
    }

    pub fn size(&self) -> (u32, u32) {
        (self.0.width, self.0.height)
    }

    pub fn pixel(&self, x: u32, y: u32) -> CaseOutcome<u8> {
        offset(self.0.width, self.0.height, x, y)
            .and_then(|index| self.0.data.get(index).copied())
            .ok_or_else(|| outside(x, y, self.size()))
    }

    pub fn histogram(&self) -> [usize; 256] {
        let mut counts = [0_usize; 256];
        for value in &self.0.data {
            if let Some(count) = counts.get_mut(usize::from(*value)) {
                *count += 1;
            }
        }
        counts
    }
}

fn outside(x: u32, y: u32, (width, height): (u32, u32)) -> CaseError {
    CaseError::error(
        "IndexError",
        format!("image index ({x}, {y}) out of range for {width}x{height}"),
    )
}

#[cfg(test)]
mod tests {
    use betake_image::{RgbBuffer, encode_png_rgb};

    use super::{GrayImage, RgbImage};
    use crate::registry::CaseError;

    fn png() -> Vec<u8> {
        let pixels = vec![255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255];
        encode_png_rgb(&RgbBuffer::from_raw(2, 2, pixels).unwrap()).unwrap()
    }

    #[test]
    fn a_png_reads_as_rgb_pixels_in_row_order() {
        let image = RgbImage::decode(&png()).unwrap();
        assert_eq!((2, 2), image.size());
        assert_eq!(Ok((255, 0, 0)), image.pixel(0, 0));
        assert_eq!(Ok((0, 255, 0)), image.pixel(1, 0));
        assert_eq!(Ok((0, 0, 255)), image.pixel(0, 1));
        assert!(matches!(image.pixel(2, 0), Err(CaseError::Error(_))));
    }

    #[test]
    fn a_png_reads_as_pil_luma_with_its_histogram() {
        let image = GrayImage::decode(&png()).unwrap();
        assert_eq!(Ok(76), image.pixel(0, 0));
        assert_eq!(Ok(150), image.pixel(1, 0));
        assert_eq!(Ok(29), image.pixel(0, 1));
        assert_eq!(Ok(255), image.pixel(1, 1));
        let histogram = image.histogram();
        assert_eq!(4, histogram.iter().sum::<usize>());
        for value in [29, 76, 150, 255] {
            assert_eq!(1, histogram[value], "{value}");
        }
    }
}
