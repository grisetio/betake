use std::rc::Rc;
use std::time::Duration;

use betake_adapter_protocol::ops;
use betake_adapter_protocol::types::{Scroll, ScrollDirection, ScrollStop};
use betake_firefox::page::Target;
use betake_firefox::plan::{
    GLIDE_AIM_WIDTH_PX, Plan, Point, SETTLE_DELAY_SECONDS, WheelSpot, wheel_burst, wheel_lead,
};
use betake_firefox::wire::error::ExtensionError;
use betake_firefox::wire::json::{Json, Object};

use super::details::{RUNTIME_ERROR, UNROUTED_PAGE_SCROLL_DETAIL, UNROUTED_SCROLL_DETAIL};
use super::reply::{scroll_state, wheel_spot, whole};
use super::{HOVER_STATES, Input, Run, WAIT_POLL, scoped, target_args};
use crate::adapter::Adapter;
use crate::clock::Stopwatch;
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

pub(super) struct Scroller {
    pub(super) frame: i64,
    pub(super) token: Json,
    pub(super) document: bool,
}

struct ViewedFrame {
    frame: i64,
    within: Json,
    open: Json,
    pointer_ok: bool,
    passed: Vec<Json>,
}

fn replaced_page(failure: Failure) -> Failure {
    if failure == Failure::Detached {
        Failure::Extension(ExtensionError::DocumentGone)
    } else {
        failure
    }
}

impl Input {
    async fn scroll_state(
        &self,
        scroller: &Scroller,
        horizontal: bool,
    ) -> Result<ScrollState, Failure> {
        let args = Object::new()
            .with("token", scroller.token.clone())
            .with("horizontal", horizontal);
        let state = self.read(scroller.frame, "scrollerState", args).await?;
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
            self.sleep(SCROLL_POLL).await?;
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
        self.mark_visible();
        self.send_alone(plan, Run::on(frames)).await.map(drop)
    }

    pub(super) async fn wheel_scroll(
        &self,
        scroller: &Scroller,
        spot: WheelSpot,
        horizontal: bool,
        sign: i64,
        pixels: i64,
    ) -> Result<Scroll, Failure> {
        let frame = scroller.frame;
        let clock = self.clock();
        let began = Stopwatch::start();
        let budget = SCROLL_BUDGET_SECONDS.min(self.remaining_ms() as f64 / 2000.0);
        let (mut position, mut limit, mut size) = self.scroll_state(scroller, horizontal).await?;
        let mut glided = spot.still;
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
                if sent != 0 || !scroller.document {
                    break;
                }
                distance = (remaining.floor() as i64).min(SCROLL_STEP_PX);
            }
            if !glided {
                self.glide_pointer(spot.point, &[frame]).await?;
                glided = true;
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
            self.mark_visible();
            self.send_alone(plan, Run::on(&[frame])).await?;
            self.note_wheel();
            sent += distance;
            let before = position;
            (position, limit, size) = self
                .settled_scroll(scroller, horizontal, before, room >= 1.0)
                .await?;
            if (position - before).abs() < SCROLL_ROOM_TOLERANCE_PX {
                if first && room >= 1.0 && scroller.document {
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
            let token = unrouted.get("token").cloned().unwrap_or_default();
            self.forget_scroller(target.frame(), token, true).await?;
            self.reveal(target).await?;
            route = self.scroll_route(target, horizontal, sign, pixels).await?;
        }
        let Some(route) = route else {
            return Ok(Scroll {
                moved: 0,
                stop: Some(ScrollStop::Unscrollable),
            });
        };
        let scroller = Scroller {
            frame: target.frame(),
            token: route.get("token").cloned().unwrap_or_default(),
            document: false,
        };
        self.scroll_along(&route, scroller, horizontal, sign, pixels)
            .await
    }

    async fn scroll_along(
        &self,
        route: &Object,
        scroller: Scroller,
        horizontal: bool,
        sign: i64,
        pixels: i64,
    ) -> Result<Scroll, Failure> {
        let scrolled = async {
            let spot = wheel_spot(route.get("wheel"))?
                .ok_or_else(|| Failure::InvalidTarget(UNROUTED_SCROLL_DETAIL.to_owned()))?;
            self.wheel_scroll(&scroller, spot, horizontal, sign, pixels)
                .await
        }
        .await;
        self.forget_scroller(scroller.frame, scroller.token, scrolled.is_ok())
            .await?;
        scrolled
    }

    async fn page_route(
        &self,
        horizontal: bool,
        sign: i64,
        pixels: i64,
    ) -> Result<Option<(i64, Object)>, Failure> {
        let mut frames = vec![ViewedFrame {
            frame: 0,
            within: Json::Null,
            open: Json::Null,
            pointer_ok: true,
            passed: Vec::new(),
        }];
        while let Some(viewed) = frames.last() {
            let frame = viewed.frame;
            let mut args = self.wheel_aim(
                Object::new()
                    .with("horizontal", horizontal)
                    .with("sign", sign)
                    .with("distance", pixels)
                    .with("within", viewed.within.clone())
                    .with("open", viewed.open.clone())
                    .with("passed", Json::Array(viewed.passed.clone())),
            )?;
            if !viewed.pointer_ok {
                args.set("pointer", Json::Null);
            }
            let route = match self
                .read(frame, "pageScrollRoute", args)
                .await
                .map_err(replaced_page)
            {
                Err(failure) if frames.len() > 1 && failure.is_document_gone() => Json::Null,
                route => route?,
            };
            let Some(route) = route.into_object() else {
                frames.pop();
                if let Some(outer) = frames.last_mut() {
                    outer.passed.push(Json::from(frame));
                }
                continue;
            };
            let Some(inner) = whole(route.get("frame")) else {
                return Ok(Some((frame, route)));
            };
            let pointer_ok =
                viewed.pointer_ok && route.get("pointerOk").is_none_or(Json::is_truthy);
            frames.push(ViewedFrame {
                frame: inner,
                within: route.get("within").cloned().unwrap_or_default(),
                open: route.get("open").cloned().unwrap_or_default(),
                pointer_ok,
                passed: Vec::new(),
            });
        }
        Ok(None)
    }

    async fn scroll_page(
        &self,
        horizontal: bool,
        sign: i64,
        pixels: i64,
    ) -> Result<Scroll, Failure> {
        let grace = self.grace();
        loop {
            let route = match self.page_route(horizontal, sign, pixels).await {
                Err(failure) if failure.is_document_gone() && !grace.expired(&self.clock()) => {
                    self.sleep(WAIT_POLL).await?;
                    continue;
                }
                route => route?,
            };
            let (frame, route) = route
                .ok_or_else(|| Failure::InvalidTarget(UNROUTED_PAGE_SCROLL_DETAIL.to_owned()))?;
            let scroller = Scroller {
                frame,
                token: route.get("token").cloned().unwrap_or_default(),
                document: route.get("document").is_some_and(Json::is_truthy),
            };
            match self
                .scroll_along(&route, scroller, horizontal, sign, pixels)
                .await
                .map_err(replaced_page)
            {
                Err(failure)
                    if failure.is_document_gone()
                        && !self.is_visible()
                        && !grace.expired(&self.clock()) =>
                {
                    self.sleep(WAIT_POLL).await?;
                }
                scrolled => return scrolled,
            }
        }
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
    let target = call.target.as_ref().map(scoped).transpose()?;
    let input = Input::open(&adapter, &request, &call.tab_id)?;
    match &target {
        Some(target) => {
            input
                .scroll_target(target, horizontal, sign, call.pixels)
                .await
        }
        None => input.scroll_page(horizontal, sign, call.pixels).await,
    }
    .map(Some)
}
