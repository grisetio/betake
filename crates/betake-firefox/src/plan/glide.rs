use super::draws::Draws;
use super::geometry::Point;

pub const POINTER_SPACING_MS: f64 = 8.0;
pub const GLIDE_BASE_SECONDS: f64 = 0.1;
pub const GLIDE_SECONDS_PER_BIT: f64 = 0.1;
pub const GLIDE_LIMITS_SECONDS: (f64, f64) = (0.12, 1.2);
pub const GLIDE_TEMPO: (f64, f64) = (0.85, 1.15);
pub const GLIDE_BEND: f64 = 0.2;
pub const GLIDE_BEND_LIMIT_PX: f64 = 80.0;
pub const GLIDE_AIM_WIDTH_PX: f64 = 20.0;
const GLIDE_STILL_PX: f64 = 0.5;
const GLIDE_FEWEST_MOVES: f64 = 2.0;

pub fn minimum_jerk(fraction: f64) -> f64 {
    fraction.powf(3.0) * (10.0 - 15.0 * fraction + 6.0 * fraction * fraction)
}

pub fn glide_seconds<D: Draws + ?Sized>(distance: f64, aim_width: f64, draws: &mut D) -> f64 {
    let bits = (1.0 + distance / 1.0_f64.max(aim_width)).log2();
    let nominal = GLIDE_BASE_SECONDS + GLIDE_SECONDS_PER_BIT * bits;
    (nominal * draws.uniform(GLIDE_TEMPO.0, GLIDE_TEMPO.1))
        .max(GLIDE_LIMITS_SECONDS.0)
        .min(GLIDE_LIMITS_SECONDS.1)
}

pub fn glide_path<D: Draws + ?Sized>(
    start: Point,
    end: Point,
    aim_width: f64,
    draws: &mut D,
) -> Vec<Point> {
    let (dx, dy) = (end.x - start.x, end.y - start.y);
    let distance = dx.hypot(dy);
    if distance < GLIDE_STILL_PX {
        return vec![end];
    }
    let seconds = glide_seconds(distance, aim_width, draws);
    let count = (seconds * 1000.0 / POINTER_SPACING_MS)
        .round_ties_even()
        .max(GLIDE_FEWEST_MOVES);
    let bend = (distance * draws.uniform(-GLIDE_BEND, GLIDE_BEND))
        .clamp(-GLIDE_BEND_LIMIT_PX, GLIDE_BEND_LIMIT_PX);
    let control = Point::new(
        (start.x + end.x) / 2.0 - dy / distance * bend,
        (start.y + end.y) / 2.0 + dx / distance * bend,
    );
    let mut path = Vec::new();
    let mut index = 1.0;
    while index < count {
        let fraction = minimum_jerk(index / count);
        let rest = 1.0 - fraction;
        path.push(Point::new(
            rest * rest * start.x + 2.0 * rest * fraction * control.x + fraction * fraction * end.x,
            rest * rest * start.y + 2.0 * rest * fraction * control.y + fraction * fraction * end.y,
        ));
        index += 1.0;
    }
    path.push(end);
    path
}
