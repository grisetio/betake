use std::f64::consts::TAU;

use super::draws::Draws;
use super::geometry::{Point, Rect};

pub const TARGET_MARGIN: f64 = 0.25;
pub const APPROACH_DISTANCE: (f64, f64) = (120.0, 320.0);
pub const CHOICE_AVOID_MARGIN_PX: f64 = 2.0;
pub const CHOICE_MIN_SIDE_PX: f64 = 2.0;

pub fn aim_inside<D: Draws + ?Sized>(rect: &Rect, draws: &mut D) -> Point {
    let x = rect.x + rect.width * draws.uniform(TARGET_MARGIN, 1.0 - TARGET_MARGIN);
    let y = rect.y + rect.height * draws.uniform(TARGET_MARGIN, 1.0 - TARGET_MARGIN);
    Point::new(x, y)
}

fn cuts(low: f64, high: f64, edges: impl Iterator<Item = f64>) -> Vec<f64> {
    let mut cuts: Vec<f64> = [low, high]
        .into_iter()
        .chain(edges.map(|edge| edge.max(low).min(high)))
        .collect();
    cuts.sort_by(f64::total_cmp);
    cuts.dedup();
    cuts
}

pub fn clear_areas(rect: &Rect, avoid: &[Rect], margin: f64) -> Vec<Rect> {
    let grown: Vec<Rect> = avoid
        .iter()
        .map(|item| {
            Rect::new(
                item.x - margin,
                item.y - margin,
                item.width + 2.0 * margin,
                item.height + 2.0 * margin,
            )
        })
        .collect();
    let xs = cuts(
        rect.x,
        rect.x + rect.width,
        grown.iter().flat_map(|item| [item.x, item.x + item.width]),
    );
    let ys = cuts(
        rect.y,
        rect.y + rect.height,
        grown.iter().flat_map(|item| [item.y, item.y + item.height]),
    );
    let mut areas = Vec::new();
    for across in xs.windows(2) {
        for down in ys.windows(2) {
            if let ([left, right], [top, bottom]) = (across, down) {
                let cell = Rect::new(*left, *top, right - left, bottom - top);
                if cell.width.min(cell.height) >= CHOICE_MIN_SIDE_PX
                    && grown.iter().all(|item| cell.clip(item).is_none())
                {
                    areas.push(cell);
                }
            }
        }
    }
    areas
}

pub fn aim_clear<D: Draws + ?Sized>(areas: &[Rect], draws: &mut D) -> Option<Point> {
    let last = areas.last()?;
    let total: f64 = areas.iter().map(|area| area.width * area.height).sum();
    let mut pick = draws.uniform(0.0, total);
    for area in areas {
        pick -= area.width * area.height;
        if pick <= 0.0 {
            return Some(aim_inside(area, draws));
        }
    }
    Some(aim_inside(last, draws))
}

pub fn approach_from<D: Draws + ?Sized>(target: Point, view: &Rect, draws: &mut D) -> Point {
    let angle = draws.uniform(0.0, TAU);
    let distance = draws.uniform(APPROACH_DISTANCE.0, APPROACH_DISTANCE.1);
    Point::new(
        (target.x + distance * angle.cos())
            .max(view.x + 1.0)
            .min(view.x + view.width - 2.0),
        (target.y + distance * angle.sin())
            .max(view.y + 1.0)
            .min(view.y + view.height - 2.0),
    )
}
