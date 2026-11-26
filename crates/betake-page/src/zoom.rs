pub const LOOK_MAX_EDGE: f64 = 1280.0;
pub const LOOK_MAX_ZOOM: f64 = 4.0;
pub const LOOK_ZOOM_EDGE: f64 = 640.0;

pub fn look_zoom(width: f64, height: f64, max_edge: f64, max_zoom: f64, zoom_edge: f64) -> f64 {
    let page_edge = python_max(width, height);
    let enlarged = python_min(max_zoom, zoom_edge / page_edge);
    python_min(max_edge / page_edge, python_max(1.0, enlarged))
}

pub fn region_zoom(width: f64, height: f64) -> f64 {
    look_zoom(width, height, LOOK_MAX_EDGE, LOOK_MAX_ZOOM, LOOK_ZOOM_EDGE)
}

fn python_max(first: f64, second: f64) -> f64 {
    if second > first { second } else { first }
}

fn python_min(first: f64, second: f64) -> f64 {
    if second < first { second } else { first }
}
