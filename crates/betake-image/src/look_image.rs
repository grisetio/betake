use crate::codec::{decode_rgb, encode_png_rgb};
use crate::error::ImageError;
use crate::resample::{ResampleFilter, resample_rgb, round_positive_u32};
use crate::types::{LookImage, ScaleOptions, View, ViewBox};

pub const MEASURE_MIN_SIDE: usize = 8;

pub fn look_zoom(
    width: f64,
    height: f64,
    max_edge: u32,
    max_zoom: f64,
    zoom_edge: Option<u32>,
) -> f64 {
    let page_edge = width.max(height);
    let enlarged = max_zoom.min(f64::from(zoom_edge.unwrap_or(max_edge)) / page_edge);
    (f64::from(max_edge) / page_edge).min(1.0_f64.max(enlarged))
}

pub fn scale_view(view: &View, options: ScaleOptions) -> Result<LookImage, ImageError> {
    if view.width == 0 || view.height == 0 || options.max_edge == 0 {
        return Err(ImageError::InvalidDimensions);
    }
    let decoded = decode_rgb(&view.image)?;
    let long_edge = f64::from(decoded.width.max(decoded.height));
    let page_edge = f64::from(view.width.max(view.height));
    let scale = look_zoom(
        f64::from(view.width),
        f64::from(view.height),
        options.max_edge,
        options.max_zoom,
        options.zoom_edge,
    ) * (page_edge / long_edge);

    let scaled = if scale == 1.0 {
        decoded
    } else {
        let out_width = round_positive_u32(f64::from(decoded.width) * scale)?;
        let out_height = round_positive_u32(f64::from(decoded.height) * scale)?;
        resample_rgb(
            &decoded,
            out_width,
            out_height,
            ResampleFilter::Lanczos,
            None,
        )?
    };

    let x_scale = f64::from(scaled.width) / f64::from(view.width);
    let y_scale = f64::from(scaled.height) / f64::from(view.height);
    let boxes = view
        .marks
        .iter()
        .map(|entry| {
            entry.map(|bounds| ViewBox {
                x: bounds.x * x_scale,
                y: bounds.y * y_scale,
                width: bounds.width * x_scale,
                height: bounds.height * y_scale,
            })
        })
        .collect();
    let png = encode_png_rgb(&scaled)?;

    Ok(LookImage {
        png,
        width: scaled.width,
        height: scaled.height,
        origin: view.origin,
        page_pixels_per_pixel: f64::from(view.width) / f64::from(scaled.width),
        scroll: view.scroll,
        boxes,
        refs: Vec::new(),
    })
}
