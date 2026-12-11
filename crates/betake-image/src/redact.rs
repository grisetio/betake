use crate::codec::{decode_rgb, encode_png_rgb};
use crate::error::ImageError;
use crate::types::ViewBox;

const MARGIN_PX: f64 = 2.0;

fn pixel_edge(value: f64, limit: u32) -> u32 {
    if value.is_nan() || value <= 0.0 {
        return 0;
    }
    if value >= f64::from(limit) {
        return limit;
    }
    value.floor() as u32
}

pub fn black_out(
    png: &[u8],
    view_width: u32,
    view_height: u32,
    boxes: &[ViewBox],
) -> Result<Vec<u8>, ImageError> {
    if view_width == 0 || view_height == 0 {
        return Err(ImageError::InvalidDimensions);
    }
    let mut rgb = decode_rgb(png)?;
    let x_scale = f64::from(rgb.width) / f64::from(view_width);
    let y_scale = f64::from(rgb.height) / f64::from(view_height);
    let row_bytes = usize::try_from(rgb.width)
        .map_err(|_| ImageError::InvalidDimensions)?
        .saturating_mul(3);
    for found in boxes {
        if !(found.x.is_finite()
            && found.y.is_finite()
            && found.width.is_finite()
            && found.height.is_finite())
        {
            continue;
        }
        let left = pixel_edge(found.x * x_scale - MARGIN_PX, rgb.width);
        let top = pixel_edge(found.y * y_scale - MARGIN_PX, rgb.height);
        let right = pixel_edge(
            ((found.x + found.width) * x_scale + MARGIN_PX).ceil(),
            rgb.width,
        );
        let bottom = pixel_edge(
            ((found.y + found.height) * y_scale + MARGIN_PX).ceil(),
            rgb.height,
        );
        let columns = usize::try_from(left).map_err(|_| ImageError::InvalidDimensions)?
            ..usize::try_from(right).map_err(|_| ImageError::InvalidDimensions)?;
        for row in top..bottom {
            let row = usize::try_from(row).map_err(|_| ImageError::InvalidDimensions)?;
            let start = row
                .saturating_mul(row_bytes)
                .saturating_add(columns.start.saturating_mul(3));
            let end = row
                .saturating_mul(row_bytes)
                .saturating_add(columns.end.saturating_mul(3));
            if let Some(pixels) = rgb.data.get_mut(start..end) {
                pixels.fill(0);
            }
        }
    }
    encode_png_rgb(&rgb)
}

#[cfg(test)]
mod tests {
    use super::{black_out, pixel_edge};
    use crate::codec::{decode_rgb, encode_png_rgb};
    use crate::types::{RgbBuffer, ViewBox};

    fn white(width: u32, height: u32) -> Vec<u8> {
        let pixels = usize::try_from(width * height * 3).expect("small");
        encode_png_rgb(&RgbBuffer {
            width,
            height,
            data: vec![255; pixels],
        })
        .expect("png")
    }

    fn pixel(rgb: &RgbBuffer, x: u32, y: u32) -> [u8; 3] {
        let at = usize::try_from((y * rgb.width + x) * 3).expect("small");
        [rgb.data[at], rgb.data[at + 1], rgb.data[at + 2]]
    }

    #[test]
    fn pixel_edges_floor_and_clamp() {
        assert_eq!(0, pixel_edge(-3.0, 10));
        assert_eq!(0, pixel_edge(f64::NAN, 10));
        assert_eq!(4, pixel_edge(4.9, 10));
        assert_eq!(10, pixel_edge(12.0, 10));
        assert_eq!(10, pixel_edge(f64::INFINITY, 10));
    }

    #[test]
    fn boxes_in_view_coordinates_turn_black_on_a_denser_image() {
        let png = white(40, 20);
        let boxes = [ViewBox {
            x: 5.0,
            y: 2.0,
            width: 4.0,
            height: 3.0,
        }];
        let covered = decode_rgb(&black_out(&png, 20, 10, &boxes).expect("covered")).expect("rgb");
        assert_eq!((40, 20), (covered.width, covered.height));
        assert_eq!([0, 0, 0], pixel(&covered, 10, 4));
        assert_eq!([0, 0, 0], pixel(&covered, 17, 9));
        assert_eq!([0, 0, 0], pixel(&covered, 8, 2));
        assert_eq!([255, 255, 255], pixel(&covered, 30, 15));
        assert_eq!([255, 255, 255], pixel(&covered, 2, 4));
    }

    #[test]
    fn boxes_past_the_edge_are_clipped_and_odd_boxes_are_skipped() {
        let png = white(10, 10);
        let boxes = [
            ViewBox {
                x: 8.0,
                y: 8.0,
                width: 50.0,
                height: 50.0,
            },
            ViewBox {
                x: f64::NAN,
                y: 0.0,
                width: 1.0,
                height: 1.0,
            },
        ];
        let covered = decode_rgb(&black_out(&png, 10, 10, &boxes).expect("covered")).expect("rgb");
        assert_eq!([0, 0, 0], pixel(&covered, 9, 9));
        assert_eq!([255, 255, 255], pixel(&covered, 0, 0));
        assert!(black_out(&png, 0, 10, &boxes).is_err());
    }
}
