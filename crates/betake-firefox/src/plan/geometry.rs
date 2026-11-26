pub const SAME_POINT_PX: f64 = 0.5;
pub const WIDGET_CHECKBOX_INSET: f64 = 17.0;
pub const WIDGET_CHECKBOX_SIDE: f64 = 24.0;
pub const WIDGET_READY_DELAY_SECONDS: (f64, f64) = (1.0, 2.0);
pub const WIDGET_FRAME_URL: &str =
    r"^https?://[^/?#]+/cdn-cgi/challenge-platform/[^?#]*/turnstile/if/";

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}

pub fn same_point(first: Point, second: Point) -> bool {
    (first.x - second.x).hypot(first.y - second.y) < SAME_POINT_PX
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn center(&self) -> Point {
        Point::new(self.x + self.width / 2.0, self.y + self.height / 2.0)
    }

    pub fn contains(&self, point: Point) -> bool {
        self.x <= point.x
            && point.x <= self.x + self.width - 1.0
            && self.y <= point.y
            && point.y <= self.y + self.height - 1.0
    }

    pub fn clip(&self, other: &Self) -> Option<Self> {
        let left = self.x.max(other.x);
        let top = self.y.max(other.y);
        let right = (self.x + self.width).min(other.x + other.width);
        let bottom = (self.y + self.height).min(other.y + other.height);
        if right <= left || bottom <= top {
            return None;
        }
        Some(Self::new(left, top, right - left, bottom - top))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    pub width: f64,
    pub height: f64,
    pub scroll: Point,
    pub screen: Point,
}

impl View {
    pub fn rect(&self) -> Rect {
        Rect::new(self.screen.x, self.screen.y, self.width, self.height)
    }

    pub fn on_screen(&self, point: Point) -> Point {
        Point::new(self.screen.x + point.x, self.screen.y + point.y)
    }

    pub fn clamped(&self, point: Point) -> Point {
        self.on_screen(Point::new(
            point.x.max(0.0).min((self.width - 1.0).max(0.0)),
            point.y.max(0.0).min((self.height - 1.0).max(0.0)),
        ))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LeadingSegment {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
    pub width: f64,
    pub rtl: bool,
}

impl LeadingSegment {
    pub fn within(&self, rect: &Rect) -> Rect {
        let room = (rect.width - self.left - self.right).max(1.0);
        let width = self.width.max(1.0).min(room);
        let x = if self.rtl {
            rect.x + rect.width - self.right - width
        } else {
            rect.x + self.left
        };
        Rect::new(
            x,
            rect.y + self.top,
            width,
            (rect.height - self.top - self.bottom).max(1.0),
        )
    }
}

pub fn widget_checkbox(frame: &Rect) -> Option<Rect> {
    if frame.width < WIDGET_CHECKBOX_INSET + WIDGET_CHECKBOX_SIDE
        || frame.height < WIDGET_CHECKBOX_SIDE
    {
        return None;
    }
    Some(Rect::new(
        frame.x + WIDGET_CHECKBOX_INSET,
        frame.y + (frame.height - WIDGET_CHECKBOX_SIDE) / 2.0,
        WIDGET_CHECKBOX_SIDE,
        WIDGET_CHECKBOX_SIDE,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDGET: Rect = Rect {
        x: 8.0,
        y: 100.0,
        width: 300.0,
        height: 65.0,
    };

    #[test]
    fn the_checkbox_sits_at_the_widgets_inset_centred_vertically() {
        assert_eq!(
            widget_checkbox(&WIDGET),
            Some(Rect::new(
                WIDGET.x + WIDGET_CHECKBOX_INSET,
                WIDGET.y + (WIDGET.height - WIDGET_CHECKBOX_SIDE) / 2.0,
                WIDGET_CHECKBOX_SIDE,
                WIDGET_CHECKBOX_SIDE,
            ))
        );
    }

    #[test]
    fn a_widget_too_small_to_hold_the_checkbox_has_none() {
        let narrow = Rect {
            width: WIDGET_CHECKBOX_INSET + WIDGET_CHECKBOX_SIDE - 1.0,
            ..WIDGET
        };
        let short = Rect {
            height: WIDGET_CHECKBOX_SIDE - 1.0,
            ..WIDGET
        };
        assert_eq!(widget_checkbox(&narrow), None);
        assert_eq!(widget_checkbox(&short), None);
    }
}
