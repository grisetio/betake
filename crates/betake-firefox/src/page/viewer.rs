use betake_adapter_protocol::types::ErrorCode;

use super::area::{Area, Offset, scroll_point, viewport_box};
use super::fault::{Step, refused};
use super::reply::{field, is_true, object, text};
use crate::wire::json::{Json, Object};

pub const VIEWER_LEFT_DETAIL: &str = "the tab stopped showing the PDF while it was read";
pub const VIEWER_TEXT_CUT_DETAIL: &str =
    "the PDF holds more text than betake reads at once; use betake save to keep the file";

pub(crate) struct ViewerFrame {
    pub viewport: Area,
    pub scale: f64,
    pub scroll: Offset,
}

fn fields(reply: &Json) -> Step<&Object> {
    object(reply)
        .filter(|fields| !is_true(field(fields, "gone")))
        .ok_or_else(|| refused(ErrorCode::BrowserStateChanged, VIEWER_LEFT_DETAIL))
}

pub(crate) fn viewer_text(reply: &Json) -> Step<Option<String>> {
    let fields = fields(reply)?;
    if is_true(field(fields, "loading")) {
        return Ok(None);
    }
    let text = text(field(fields, "text")).ok_or_else(|| {
        refused(
            ErrorCode::ObservationFailed,
            "the PDF viewer returned no text",
        )
    })?;
    if !is_true(field(fields, "whole")) {
        return Err(refused(ErrorCode::OutputTooLarge, VIEWER_TEXT_CUT_DETAIL));
    }
    Ok(Some(text.to_owned()))
}

pub(crate) fn viewer_frame(reply: &Json) -> Step<ViewerFrame> {
    let fields = fields(reply)?;
    let scale = field(fields, "scale")
        .as_number()
        .and_then(|number| number.as_f64())
        .filter(|scale| *scale > 0.0)
        .ok_or_else(|| {
            refused(
                ErrorCode::ObservationFailed,
                "the PDF viewer returned no scale",
            )
        })?;
    Ok(ViewerFrame {
        viewport: viewport_box(field(fields, "viewport"))?,
        scale,
        scroll: scroll_point(field(fields, "scroll"))?,
    })
}
