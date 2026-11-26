use std::rc::Rc;
use std::time::Duration;

use betake_adapter_protocol::ops;
use betake_adapter_protocol::types::{Scroll, ScrollDirection, ScrollStop};
use betake_firefox::page::Target;
use betake_firefox::plan::{
    GLIDE_AIM_WIDTH_PX, Plan, Point, SETTLE_DELAY_SECONDS, WheelSpot, wheel_burst, wheel_lead,
};
use betake_firefox::wire::json::{Json, Object};

use super::details::{RUNTIME_ERROR, UNROUTED_SCROLL_DETAIL};
use super::reply::{scroll_state, wheel_spot};
use super::{HOVER_STATES, Input, Run, scoped, target_args};
use crate::adapter::Adapter;
use crate::clock::{Stopwatch, pause};
use crate::failure::Failure;
use crate::request::Request;

const SCROLL_BUDGET_SECONDS: f64 = 4.0;
const SCROLL_POLL: Duration = Duration::from_millis(25);
const SCROLL_QUIET_SECONDS: f64 = 0.12;
const SCROLL_PATIENCE_SECONDS: f64 = 1.0;
const SCROLL_SETTLE_MAX_SECONDS: f64 = 2.0;
const SCROLL_ROOM_TOLERANCE_PX: f64 = 1.0;
const SCROLL_STEP_PX: i64 = 100;

type ScrollState = (f64, f64, f64);

pub(super) enum Scroller {
    Page,
    Token { frame: i64, token: Json },
}

impl Input {
    async fn scroll_state(
        &self,
        scroller: &Scroller,
        horizontal: bool,
    ) -> Result<ScrollState, Failure> {
        let state = match scroller {
            Scroller::Page => {
                self.read(
                    0,
                    "pageScrollState",
                    Object::new().with("horizontal", horizontal),
                )
                .await?
            }
            Scroller::Token { frame, token } => {
                self.read(
                    *frame,
                    "scrollerState",
                    Object::new()
                        .with("token", token.clone())
                        .with("horizontal", horizontal),
                )
                .await?
            }
        };
        scroll_state(&state)
    }

    async fn settled_scroll(
        &self,
        scroller: &Scroller,
        horizontal: bool,
        origin: f64,
        patient: bool,
    ) -> Result<ScrollState, Failure> {
        let begun = Stopwatch::start();
        let mut changed = 0.0;
        let mut state = self.scroll_state(scroller, horizontal).await?;
        loop {
            let now = begun.elapsed().as_secs_f64();
            let moved = (state.0 - origin).abs() >= SCROLL_ROOM_TOLERANCE_PX;
            let quiet = now - changed >= SCROLL_QUIET_SECONDS;
            if now >= SCROLL_SETTLE_MAX_SECONDS
                || (quiet && (moved || !patient || now >= SCROLL_PATIENCE_SECONDS))
            {
                return Ok(state);
            }
            pause(SCROLL_POLL).await;
            let current = self.scroll_state(scroller, horizontal).await?;
            if current != state {
                changed = begun.elapsed().as_secs_f64();
            }
            state = current;
        }
    }

    async fn glide_pointer(&self, end: Point, frames: &[i64]) -> Result<(), Failure> {
        let shown = self.view().await?;
        let plan = self.plan(|draws, known| {
            let mut plan = Plan::new();
            plan.glide_to(known, end, &shown, GLIDE_AIM_WIDTH_PX, draws);
            plan.wait(draws.uniform(SETTLE_DELAY_SECONDS.0, SETTLE_DELAY_SECONDS.1));
            plan.move_to(end);
            plan
        })?;
        self.send_alone(plan, Run::on(frames)).await.map(drop)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the wheel loop takes Python's arguments one for one"
    )]
    pub(super) async fn wheel_scroll(
        &self,
        frame: i64,
        scroller: &Scroller,
        spot: WheelSpot,
        horizontal: bool,
        sign: i64,
        pixels: i64,
        misrouted: Option<&'static str>,
    ) -> Result<Scroll, Failure> {
        if !spot.still {
            self.glide_pointer(spot.point, &[frame]).await?;
        }
        let clock = self.clock();
        let began = Stopwatch::start();
        let budget = SCROLL_BUDGET_SECONDS.min(self.remaining_ms() as f64 / 2000.0);
        let (mut position, mut limit, mut size) = self.scroll_state(scroller, horizontal).await?;
        let start = position;
        let mut sent: i64 = 0;
        let mut rechecked = false;
        let direction = sign as f64;
        while began.elapsed().as_secs_f64() < budget {
            let remaining = pixels as f64 - direction * (position - start);
            if remaining < SCROLL_ROOM_TOLERANCE_PX {
                break;
            }
            let room = if sign > 0 { limit - position } else { position };
            let mut distance = ((pixels - sent) as f64).min(room).floor() as i64;
            if distance < 1 {
                if sent >= pixels && !rechecked {
                    rechecked = true;
                    (position, limit, size) = self
                        .settled_scroll(scroller, horizontal, position, true)
                        .await?;
                    continue;
                }
                if sent != 0 || misrouted.is_none() {
                    break;
                }
                distance = (remaining.floor() as i64).min(SCROLL_STEP_PX);
            }
            let first = sent == 0;
            let wheeled = self.wheeled();
            let plan = self.plan(|draws, _| {
                let lead = if first {
                    wheel_lead(&spot, wheeled, &clock, draws)
                } else {
                    0.0
                };
                wheel_burst(spot.point, horizontal, sign, distance, size, lead, draws)
            })?;
            self.send_alone(plan, Run::on(&[frame])).await?;
            self.note_wheel();
            sent += distance;
            let before = position;
            (position, limit, size) = self
                .settled_scroll(scroller, horizontal, before, room >= 1.0)
                .await?;
            if (position - before).abs() < SCROLL_ROOM_TOLERANCE_PX {
                if first && room >= 1.0 && misrouted.is_some() {
                    return Err(Failure::Unexpected(RUNTIME_ERROR));
                }
                break;
            }
        }
        let moved = (direction * (position - start)).round_ties_even().max(0.0) as i64;
        if moved as f64 >= pixels as f64 - SCROLL_ROOM_TOLERANCE_PX {
            return Ok(Scroll { moved, stop: None });
        }
        let at_edge = if sign > 0 {
            limit - position < SCROLL_ROOM_TOLERANCE_PX
        } else {
            position < SCROLL_ROOM_TOLERANCE_PX
        };
        Ok(Scroll {
            moved,
            stop: Some(if at_edge {
                ScrollStop::Edge
            } else {
                ScrollStop::Stalled
            }),
        })
    }

    async fn scroll_route(
        &self,
        target: &Target,
        horizontal: bool,
        sign: i64,
        pixels: i64,
    ) -> Result<Option<Object>, Failure> {
        let args = target_args(target)
            .with("horizontal", horizontal)
            .with("sign", sign)
            .with("distance", pixels);
        let route = self
            .read(target.frame(), "scrollRoute", self.wheel_aim(args)?)
            .await?;
        if route.is_null() {
            return Ok(None);
        }
        route
            .into_object()
            .map(Some)
            .ok_or(Failure::Unexpected("AssertionError"))
    }

    async fn forget_scroller(&self, target: &Target, route: &Object) -> Result<(), Failure> {
        let token = route.get("token").cloned().unwrap_or_default();
        self.read(
            target.frame(),
            "forgetScroller",
            Object::new().with("token", token),
        )
        .await
        .map(drop)
    }

    async fn scroll_target(
        &self,
        target: &Target,
        horizontal: bool,
        sign: i64,
        pixels: i64,
    ) -> Result<Scroll, Failure> {
        let mut grace = self.grace();
        self.ready(target, HOVER_STATES, None, &mut grace).await?;
        let mut route = self.scroll_route(target, horizontal, sign, pixels).await?;
        if let Some(unrouted) = route
            .as_ref()
            .filter(|route| route.get("wheel").is_none_or(Json::is_null))
        {
            self.forget_scroller(target, unrouted).await?;
            self.reveal(target).await?;
            route = self.scroll_route(target, horizontal, sign, pixels).await?;
        }
        let Some(route) = route else {
            return Ok(Scroll {
                moved: 0,
                stop: Some(ScrollStop::Unscrollable),
            });
        };
        let scroller = Scroller::Token {
            frame: target.frame(),
            token: route.get("token").cloned().unwrap_or_default(),
        };
        let scrolled = async {
            let spot = wheel_spot(route.get("wheel"))?
                .ok_or_else(|| Failure::InvalidTarget(UNROUTED_SCROLL_DETAIL.to_owned()))?;
            self.mark_visible();
            self.wheel_scroll(
                target.frame(),
                &scroller,
                spot,
                horizontal,
                sign,
                pixels,
                None,
            )
            .await
        }
        .await;
        self.forget_scroller(target, &route).await?;
        scrolled
    }
}

pub async fn scroll(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::Scroll,
) -> Result<Option<Scroll>, Failure> {
    let horizontal = matches!(
        call.direction,
        ScrollDirection::Left | ScrollDirection::Right
    );
    let sign = match call.direction {
        ScrollDirection::Down | ScrollDirection::Right => 1,
        ScrollDirection::Up | ScrollDirection::Left => -1,
    };
    if let Some(token) = &call.target {
        let target = scoped(token)?;
        let input = Input::open(&adapter, &request, &call.tab_id)?;
        return input
            .scroll_target(&target, horizontal, sign, call.pixels)
            .await
            .map(Some);
    }
    let input = Input::open(&adapter, &request, &call.tab_id)?;
    let args = Object::new()
        .with("horizontal", horizontal)
        .with("sign", sign)
        .with("distance", call.pixels);
    let spot = wheel_spot(Some(
        &input
            .read(0, "pageScrollPoint", input.wheel_aim(args)?)
            .await?,
    ))?
    .ok_or(Failure::Unexpected(RUNTIME_ERROR))?;
    input.mark_visible();
    input
        .wheel_scroll(
            0,
            &Scroller::Page,
            spot,
            horizontal,
            sign,
            call.pixels,
            Some(RUNTIME_ERROR),
        )
        .await
        .map(Some)
}
