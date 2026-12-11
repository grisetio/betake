mod buffer;
mod codec;
mod error;
mod fft;
mod look;
mod look_image;
mod measure;
mod python;
mod redact;
mod resample;
mod types;
mod webp;

pub use codec::{MAX_IMAGE_PIXELS, decode_gray, decode_rgb, encode_png_rgb};
pub use error::{ErrorCode, ImageError};
pub use look::{
    CapturedLook, LOOK_MAX_EDGE, LOOK_MAX_ZOOM, LOOK_ZOOM_EDGE, LookPlan, LookScope,
    READ_REF_LIMIT, VISUAL_REF_ROLE,
};
pub use look_image::{MEASURE_MIN_SIDE, look_zoom, scale_view};
pub use measure::{
    INK_BACKGROUND_DISTANCE, INK_CLUSTERS, INK_PLAIN_BORDER, LOOSE_AREA_LIMIT, LOOSE_CANDIDATES,
    LOOSE_CROP_MARGIN, LOOSE_MIN_SIDE, LOOSE_NULL_SPREAD, LOOSE_REFINE_SHIFT, LOOSE_REFINE_TURNS,
    LOOSE_TURN_STEP, LOOSE_UPSCALE_LIMIT, MATCH_SELF_OVERLAP, ROUND_BAND_FALLOFF, ROUND_BAND_REACH,
    ROUND_BOUNDARY_GAP, ROUND_CLEAR_LEAD, ROUND_EXTRAPOLATION, ROUND_FIT_REACH, ROUND_GRAIN_SIGMA,
    ROUND_GRAIN_WEIGHT, ROUND_QUIET_MARGIN, ROUND_QUIET_SHARE, ROUND_SEARCH_GROWTH,
    ROUND_SEARCH_SHIFT, ROUND_SMOOTHING_DEGREES, ROUND_TURN_SEPARATION, SHIFT_BAND,
    TURN_INNER_SHARE, TURN_STEPS, best_matches, change_across, change_between, change_of_pixels,
    colour_plane, distinct_picks, edge_plane, gray_crop, gray_plane, ink_weight, loose_matches,
    matches_in, orientation_field, round_part, turns_continuing,
};
pub use redact::black_out;
pub use resample::{ResampleFilter, resample_gray, resample_rgb};
pub use types::{
    Change, Clickable, ComplexPlane, CropArea, GrayBuffer, ImageRef, LookImage, LooseMatch, Match,
    PAGE_ORIGIN, PixelBox, Plane, Point, RgbBuffer, RgbPlane, RoundPart, ScaleOptions, ScoredBox,
    Turn, View, ViewBox,
};

#[cfg(test)]
mod tests {
    use betake_observation::ObservationError;

    use super::{
        CropArea, ImageError, LookPlan, LookScope, PixelBox, Plane, ResampleFilter, RgbBuffer,
        ScaleOptions, View, best_matches, change_between, decode_rgb, encode_png_rgb, gray_crop,
        look_zoom, loose_matches, matches_in, resample_rgb, round_part, scale_view,
    };

    #[test]
    fn decode_and_scale_reject_invalid_inputs() -> Result<(), ImageError> {
        assert!(matches!(
            decode_rgb(b"not-an-image"),
            Err(ImageError::Unidentified)
        ));
        let solid = RgbBuffer::from_raw(10, 10, vec![128; 300])?;
        let png = encode_png_rgb(&solid)?;
        let zero_view = View::new(png.clone(), 0, 10, Vec::new());
        assert_eq!(
            Err(ImageError::InvalidDimensions),
            scale_view(&zero_view, ScaleOptions::new(1280))
        );
        let ok_view = View::new(png.clone(), 10, 10, Vec::new());
        assert_eq!(
            Err(ImageError::InvalidDimensions),
            scale_view(&ok_view, ScaleOptions::new(0))
        );
        assert_eq!(
            Err(ImageError::InvalidCrop),
            gray_crop(
                &png,
                CropArea {
                    left: -1.0,
                    top: 0.0,
                    width: 5.0,
                    height: 5.0,
                },
                (5, 5),
            )
        );
        assert_eq!(
            Err(ImageError::InvalidBox),
            matches_in(
                &png,
                PixelBox::new(0, 0, 11, 5),
                PixelBox::new(0, 0, 10, 10),
                3
            )
        );
        assert_eq!(
            Err(ImageError::InvalidBox),
            round_part(&png, PixelBox::new(-1, 0, 8, 8), 3)
        );
        assert_eq!(
            Err(ImageError::ShapeMismatch),
            change_between(&Plane::zeros(7, 7)?, &Plane::zeros(7, 7)?)
        );
        assert_eq!(
            Err(ImageError::ShapeMismatch),
            change_between(&Plane::zeros(8, 8)?, &Plane::zeros(9, 8)?)
        );
        assert_eq!(
            Err(ImageError::MismatchedViewCounts),
            LookPlan::from_survey(None)
                .after_capture(View::new(png, 10, 10, vec![None]), LookScope::Page,)
        );
        assert!(matches!(
            resample_rgb(&solid, 0, 5, ResampleFilter::Lanczos, None),
            Err(ImageError::InvalidDimensions)
        ));
        assert_eq!(
            Ok(Vec::new()),
            best_matches(
                &Plane::zeros(20, 20)?,
                PixelBox::new(0, 0, 8, 8),
                PixelBox::new(0, 0, 20, 20),
                0
            )
        );
        assert!((look_zoom(200.0, 100.0, 1280, 1.0, None) - 1.0).abs() < 1e-15);
        Ok(())
    }

    #[test]
    fn loose_matches_reject_a_box_that_resamples_to_no_pixels() -> Result<(), ImageError> {
        let screen = encode_png_rgb(&RgbBuffer::from_raw(1280, 720, vec![128; 1280 * 720 * 3])?)?;
        let whole = PixelBox::new(0, 0, 1280, 720);
        for template in [
            PixelBox::new(100, 100, 1, 40),
            PixelBox::new(100, 100, 40, 1),
        ] {
            assert_eq!(
                Err(ImageError::InvalidBox),
                loose_matches(&screen, &[template], whole, 5)
            );
        }
        let strip = encode_png_rgb(&RgbBuffer::from_raw(
            4,
            1_000_000,
            vec![128; 4_000_000 * 3],
        )?)?;
        assert_eq!(
            Err(ImageError::InvalidBox),
            loose_matches(
                &strip,
                &[PixelBox::new(0, 0, 1, 20)],
                PixelBox::new(0, 0, 1, 1_000_000),
                5
            )
        );
        Ok(())
    }

    #[test]
    fn image_failures_carry_the_code_python_reports() {
        let malformed = View::new(b"not-an-image".to_vec(), 10, 10, Vec::new());
        let failure = scale_view(&malformed, ScaleOptions::new(1280));
        assert_eq!(Err(ImageError::Unidentified), failure);
        for (error, code) in [
            (ImageError::Unidentified, "browser_crashed"),
            (
                ImageError::DecompressionBomb {
                    pixels: 178_956_971,
                },
                "browser_crashed",
            ),
            (ImageError::Decode(String::new()), "browser_crashed"),
            (ImageError::Encode(String::new()), "browser_crashed"),
            (ImageError::TooLarge, "browser_crashed"),
            (ImageError::InvalidDimensions, "browser_crashed"),
            (ImageError::ShapeMismatch, "browser_crashed"),
            (ImageError::MismatchedViewCounts, "browser_crashed"),
            (ImageError::NonFinite, "browser_crashed"),
            (ImageError::Fft(String::new()), "browser_crashed"),
            (ImageError::InvalidCrop, "invalid_target"),
            (ImageError::InvalidBox, "invalid_target"),
            (
                ImageError::Observation(ObservationError::StaleRef),
                "stale_ref",
            ),
        ] {
            assert_eq!(code, error.code().as_str(), "{error:?}");
        }
    }
}
