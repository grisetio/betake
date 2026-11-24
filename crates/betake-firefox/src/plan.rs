mod aim;
mod clock;
mod draws;
mod geometry;
mod glide;
mod key;
mod pace;
mod pointer;
mod steps;
mod timing;
mod viewer;
mod wheel;

pub use aim::{
    APPROACH_DISTANCE, CHOICE_AVOID_MARGIN_PX, CHOICE_MIN_SIDE_PX, TARGET_MARGIN, aim_clear,
    aim_inside, approach_from, clear_areas,
};
pub use clock::Clock;
pub use draws::{Draws, DrawsError, RandomDraws};
pub use geometry::{
    LeadingSegment, Point, Rect, SAME_POINT_PX, View, WIDGET_CHECKBOX_INSET, WIDGET_CHECKBOX_SIDE,
    WIDGET_FRAME_URL, WIDGET_READY_DELAY_SECONDS, same_point, widget_checkbox,
};
pub use glide::{
    GLIDE_AIM_WIDTH_PX, GLIDE_BASE_SECONDS, GLIDE_BEND, GLIDE_BEND_LIMIT_PX, GLIDE_LIMITS_SECONDS,
    GLIDE_SECONDS_PER_BIT, GLIDE_TEMPO, POINTER_SPACING_MS, glide_path, glide_seconds,
    minimum_jerk,
};
pub use key::{Key, Keyboard};
pub use pace::{
    CHORD_STAGGER, KEY_GAP, KEY_HOLD, PAUSE_BEFORE_KEYS, PLAN_ADMIT_FACTOR, PLAN_ADMIT_MARGIN_MS,
    Pace,
};
pub use pointer::{
    DRAG_DROP_PAUSE_SECONDS, DRAG_HOLD_SECONDS, PRESS_DELAY_SECONDS, SETTLE_DELAY_SECONDS, Settling,
};
pub use steps::{Action, Button, Field, KeyEdge, PanPhase, Plan, Step, StepKind};
pub use timing::{
    DOUBLE_CLICK_JITTER_SECONDS, DOUBLE_CLICK_RADIUS_PX, DOUBLE_CLICK_SECONDS, GraceFailure,
    LastPress, PASTE_SETTLE_MS, PressSpacing, ReadyGrace, Stroke, TARGET_READY_GRACE_MS,
    TYPED_BUDGET_SHARE, admitted_ms, paced_plans,
};
pub use viewer::{PanTurn, PathSample, VIEWER_SETTLE_SECONDS};
pub use wheel::{
    SCROLL_EVENT_GAP_SECONDS, SCROLL_EVENTS_PER_BURST, SCROLL_FLICK_EVENTS,
    SCROLL_FLICK_PAUSE_SECONDS, SCROLL_STEP_JITTER, SCROLL_STEP_PX, SCROLL_STEP_VIEW_SHARE,
    WHEEL_LEAD_SECONDS, WHEEL_TRANSACTION_SECONDS, WheelSpot, wheel_aim, wheel_burst, wheel_lead,
};
