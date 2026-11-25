use super::adapter::{WindowRoom, WindowSize};
use super::loads::Json;
use super::message::{Field, Refusal, finite, object};

pub const WINDOW_STEP: i64 = 40;
pub const MIN_WINDOW_WIDTH: i64 = 600;
pub const MIN_WINDOW_HEIGHT: i64 = 600;
pub const MIN_VIEWER_SIDE: f64 = 120.0;
pub const MAX_VIEWER_SIDE: f64 = 8192.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewerArea {
    width: f64,
    height: f64,
}

impl ViewerArea {
    pub fn parse(payload: &str) -> Result<Self, Refusal> {
        Self::from_message(&object(payload)?)
    }

    pub(crate) fn from_message(message: &Json) -> Result<Self, Refusal> {
        if !message.get("type").is_some_and(|kind| kind.is_str("area")) {
            return Err(Refusal::UnknownType);
        }
        let width = finite(message, Field::Width, MAX_VIEWER_SIDE)?;
        let height = finite(message, Field::Height, MAX_VIEWER_SIDE)?;
        let width = width
            .filter(|width| *width >= MIN_VIEWER_SIDE)
            .ok_or(Refusal::Invalid(Field::Width))?;
        let height = height
            .filter(|height| *height >= MIN_VIEWER_SIDE)
            .ok_or(Refusal::Invalid(Field::Height))?;
        Ok(Self { width, height })
    }

    pub fn new(width: f64, height: f64) -> Option<Self> {
        let side = |side: f64| (MIN_VIEWER_SIDE..=MAX_VIEWER_SIDE).contains(&side);
        (side(width) && side(height)).then_some(Self { width, height })
    }

    pub fn width(self) -> f64 {
        self.width
    }

    pub fn height(self) -> f64 {
        self.height
    }
}

fn nearest_step(value: f64) -> i128 {
    i128::from(WINDOW_STEP) * (value / WINDOW_STEP as f64 + 0.5).floor() as i128
}

fn floor_step(value: f64) -> i128 {
    i128::from(WINDOW_STEP) * (value / WINDOW_STEP as f64).floor() as i128
}

fn ceil_step(value: f64) -> i128 {
    i128::from(WINDOW_STEP) * (value / WINDOW_STEP as f64).ceil() as i128
}

pub fn window_size(area: ViewerArea, room: WindowRoom) -> Option<WindowSize> {
    let normal = room.normal;
    if area.width >= normal.width as f64 {
        return None;
    }
    let normal_width = i128::from(normal.width);
    let chrome_width = i128::from(room.chrome.width);
    let chrome_height = i128::from(room.chrome.height);
    let lowest_width = i128::from(MIN_WINDOW_WIDTH).min(normal_width);
    let highest = i128::from(room.available_height);
    let lowest_height = i128::from(MIN_WINDOW_HEIGHT).min(highest);
    let aspect = area.height / area.width;
    let width_within = |width: i128| width.max(lowest_width).min(normal_width);
    let height_for = |width: i128| (width - chrome_width) as f64 * aspect + chrome_height as f64;
    let width_for = |height: i128| (height - chrome_height) as f64 / aspect + chrome_width as f64;

    let mut width = width_within(nearest_step(area.width));
    let mut height = floor_step(height_for(width));
    if height > highest {
        height = highest;
        width = width_within(ceil_step(width_for(height)));
    } else if height < lowest_height {
        height = ceil_step(lowest_height as f64);
        width = width_within(ceil_step(width_for(height)));
    }
    let size = WindowSize {
        width: i64::try_from(width).ok()?,
        height: i64::try_from(height).ok()?,
    };
    (size != normal).then_some(size)
}
