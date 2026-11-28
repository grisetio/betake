use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;
use std::time::Duration;

use betake_adapter_protocol::types::{self, EncodedHeader};
use betake_adapter_protocol::{TabId, ops};
use serde_json::{Value, json};

use super::slice4_helpers::{adapter_error, code_of, kind_of, opened_tab};
use crate::adapter::LiveAdapter;
use crate::clock;
use crate::firefox_case::{DEFAULT_PROBE, Driver, FixtureServer};
use crate::registry::{
    CaseContext, CaseOutcome, Engine, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec, Platform,
    Quarantine,
};

const ANIMATION_MS: u32 = 1500;
const START_CODE: &[u8] = b"\x00\x00\x00\x01";
const SPS_NAL: u8 = 7;
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
const WAIT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(10);
const CROPPED_SOURCE: types::Crop = types::Crop {
    x: 20,
    y: 30,
    width: 400,
    height: 240,
};
const SCALED: (i64, i64) = (320, 192);
const INVALID_TARGET: &str = "invalid_target";
const REFUSAL_TESTS: &str = "crates/betake-firefox-adapter/src/handoff/tests.rs";
const STREAM_TESTS: &str = "crates/betake-firefox-adapter/tests/handoff.rs";
const CADENCE: &str = "measures video encode cadence under load";
const QUARANTINED: &[Quarantine] = &[Quarantine {
    issue: 575,
    platforms: &[Platform::Linux],
}];

fn animated_page() -> String {
    format!(
        r#"<!doctype html><title>encoded</title>
<style>html,body{{margin:0;background:#fff}}
#block{{position:fixed;left:0;top:40px;width:80px;height:80px;background:#36c}}</style>
<div id="block"></div><script>
const block = document.getElementById("block");
const started = performance.now();
const frame = now => {{
  if (now - started > {ANIMATION_MS}) return;
  block.style.transform = `translateX(${{Math.round(now - started) % 600}}px)`;
  requestAnimationFrame(frame);
}};
requestAnimationFrame(frame);
</script>"#
    )
}

pub const MOZILLA_BUILD_SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_firefox_encoded_stream",
    "MozillaBuildEncodedStreamTests",
    EngineScope::Specific {
        engines: &[Engine::FirefoxSigned],
        covered_by: REFUSAL_TESTS,
    },
    Lane::Serial { reason: CADENCE },
    &[LiveCaseSpec::new(
        "test_mozillas_build_refuses_to_encode",
        mozillas_build_refuses_to_encode,
    )],
);

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_firefox_encoded_stream",
    "FirefoxEncodedStreamTests",
    EngineScope::Specific {
        engines: &[Engine::FirefoxPatched],
        covered_by: STREAM_TESTS,
    },
    Lane::Serial { reason: CADENCE },
    &[
        LiveCaseSpec::new(
            "test_units_open_with_a_key_and_a_still_follows_the_last_composite",
            units_open_with_a_key_and_a_still_follows_the_last_composite,
        )
        .quarantined(QUARANTINED),
        LiveCaseSpec::new(
            "test_controls_reach_the_next_unit",
            controls_reach_the_next_unit,
        )
        .quarantined(QUARANTINED),
        LiveCaseSpec::new(
            "test_a_tab_runs_one_encoded_stream",
            a_tab_runs_one_encoded_stream,
        )
        .quarantined(QUARANTINED),
        LiveCaseSpec::new(
            "test_the_lossless_preset_sends_stills_only",
            the_lossless_preset_sends_stills_only,
        )
        .quarantined(QUARANTINED),
    ],
)
.shared_driver();

type Messages = Rc<RefCell<Vec<types::EncodedMessage>>>;

fn units(messages: &[types::EncodedMessage]) -> Vec<(&types::EncodedUnit, &[u8])> {
    messages
        .iter()
        .filter_map(|message| match &message.header {
            EncodedHeader::Frame(unit) => Some((unit, message.payload.as_ref())),
            EncodedHeader::Still(_) => None,
        })
        .collect()
}

fn stills(messages: &[types::EncodedMessage]) -> Vec<(&types::EncodedStill, &[u8])> {
    messages
        .iter()
        .filter_map(|message| match &message.header {
            EncodedHeader::Still(still) => Some((still, message.payload.as_ref())),
            EncodedHeader::Frame(_) => None,
        })
        .collect()
}

fn png_size(payload: &[u8]) -> Option<(i64, i64)> {
    let word = |at: usize| -> Option<i64> {
        let bytes: [u8; 4] = payload.get(at..at + 4)?.try_into().ok()?;
        Some(i64::from(u32::from_be_bytes(bytes)))
    };
    Some((word(16)?, word(20)?))
}

fn header_shown(message: &types::EncodedMessage) -> Value {
    match &message.header {
        EncodedHeader::Frame(unit) => json!({
            "type": "frame",
            "composite": unit.composite,
            "timestamp_us": unit.timestamp_us,
            "key": unit.key,
            "width": unit.width,
            "height": unit.height,
        }),
        EncodedHeader::Still(still) => json!({
            "type": "still",
            "composite": still.composite,
            "width": still.width,
            "height": still.height,
        }),
    }
}

fn crop_value(crop: Option<&types::Crop>) -> Value {
    crop.map_or(
        Value::Null,
        |crop| json!({"x": crop.x, "y": crop.y, "width": crop.width, "height": crop.height}),
    )
}

fn until(driver: &mut LiveAdapter, mut test: impl FnMut() -> bool) -> CaseOutcome<bool> {
    let deadline = clock::now() + WAIT;
    while !test() {
        if clock::now() > deadline {
            return Ok(false);
        }
        driver.pump_once(POLL)?;
    }
    Ok(true)
}

fn encoded_open(tab: &TabId, codec: types::EncodedCodec) -> ops::StreamEncodedOpen {
    ops::StreamEncodedOpen {
        tab_id: tab.clone(),
        codec,
        stills: true,
        profile: types::EncodedProfile::ConstrainedBaseline,
        bitrate: None,
        max_fps: None,
        width: None,
        height: None,
    }
}

fn streamed<T>(
    driver: &mut LiveAdapter,
    tab: &TabId,
    codec: types::EncodedCodec,
    messages: &Messages,
    body: impl FnOnce(&mut LiveAdapter) -> CaseOutcome<T>,
) -> CaseOutcome<T> {
    let kept = Rc::clone(messages);
    let stream = driver.stream_encoded(encoded_open(tab, codec), move |message| {
        kept.borrow_mut().push(message.clone());
    })?;
    let result = body(driver);
    driver.close_stream(stream)?;
    result
}

struct Opened {
    server: FixtureServer,
    driver: Driver,
    tab: TabId,
}

impl Drop for Opened {
    fn drop(&mut self) {
        self.server.close();
    }
}

fn opened(ctx: &mut CaseContext<'_>) -> CaseOutcome<Opened> {
    let page = animated_page();
    let server = FixtureServer::new(DEFAULT_PROBE, &[("/animated", page.as_str())])?;
    let mut driver = ctx.started(None)?;
    let tab = opened_tab(&mut driver, &format!("{}animated", server.url()))?;
    Ok(Opened {
        server,
        driver,
        tab,
    })
}

fn mozillas_build_refuses_to_encode(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let Opened {
        ref mut driver,
        ref tab,
        ..
    } = opened(ctx)?;

    let open = driver.stream_encoded(encoded_open(tab, types::EncodedCodec::H264), |_| {});
    if let Ok(stream) = &open {
        driver.close_stream(*stream)?;
    }
    let raised = adapter_error(open)?;

    ctx.assert_eq("unsupported_codec", kind_of(&raised))
}

fn units_open_with_a_key_and_a_still_follows_the_last_composite(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let Opened {
        ref mut driver,
        ref tab,
        ..
    } = opened(ctx)?;
    let messages: Messages = Rc::default();

    let settled = streamed(
        driver,
        tab,
        types::EncodedCodec::H264,
        &messages,
        |driver| {
            until(driver, || {
                let seen = messages.borrow();
                let stills = stills(&seen);
                let units = units(&seen);
                match (stills.last(), units.last()) {
                    (Some((still, _)), Some((unit, _))) => still.composite == unit.composite,
                    (None, _) | (_, None) => false,
                }
            })
        },
    )?;

    let seen = messages.borrow();
    let shown: Vec<Value> = seen.iter().map(header_shown).collect();
    let tail = shown
        .get(shown.len().saturating_sub(5)..)
        .unwrap_or_default();
    ctx.assert_true(settled, &Value::from(tail.to_vec()).to_string())?;
    let video = units(&seen);
    let Some((first, payload)) = video.first() else {
        return ctx.fail("no unit arrived");
    };
    ctx.assert_true(first.key, "")?;
    ctx.assert_true(payload.starts_with(START_CODE), "")?;
    ctx.assert_eq(SPS_NAL, payload.get(4).map(|byte| byte & 0x1F))?;
    let stamps: Vec<i64> = video.iter().map(|(unit, _)| unit.timestamp_us).collect();
    let unique: Vec<i64> = stamps
        .iter()
        .copied()
        .collect::<BTreeSet<i64>>()
        .into_iter()
        .collect();
    ctx.assert_eq(&unique, &stamps)?;
    let composites: Vec<i64> = video.iter().map(|(unit, _)| unit.composite).collect();
    let mut sorted = composites.clone();
    sorted.sort_unstable();
    ctx.assert_eq(&sorted, &composites)?;
    ctx.assert_true(composites.iter().collect::<BTreeSet<_>>().len() > 1, "")?;
    let still_list = stills(&seen);
    let Some((still, still_payload)) = still_list.last() else {
        return ctx.fail("no still arrived");
    };
    ctx.assert_true(still_payload.starts_with(PNG_SIGNATURE), "")?;
    ctx.assert_eq(Some((still.width, still.height)), png_size(still_payload))
}

fn controls_reach_the_next_unit(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let Opened {
        ref mut driver,
        ref tab,
        ..
    } = opened(ctx)?;
    let messages: Messages = Rc::default();

    let (reached, keyed, applied, cleared) = streamed(
        driver,
        tab,
        types::EncodedCodec::H264,
        &messages,
        |driver| {
            let arrived = until(driver, || !units(&messages.borrow()).is_empty())?;
            ctx.assert_true(arrived, "")?;
            let sent = messages.borrow().len();
            let applied = driver.call(
                ops::StreamControl {
                    tab_id: tab.clone(),
                    bitrate: Some(1_000_000),
                    max_fps: None,
                    width: Some(SCALED.0),
                    height: Some(SCALED.1),
                    crop: types::CropChange::Set(types::CropSet {
                        crop: CROPPED_SOURCE,
                    }),
                    keyframe: true,
                },
                None,
            )?;
            let after = |messages: &[types::EncodedMessage]| -> Vec<types::EncodedUnit> {
                units(messages.get(sent..).unwrap_or_default())
                    .into_iter()
                    .map(|(unit, _)| unit.clone())
                    .collect()
            };
            let reached = until(driver, || {
                after(&messages.borrow()).iter().any(|unit| {
                    unit.source.x == CROPPED_SOURCE.x
                        && unit.source.y == CROPPED_SOURCE.y
                        && unit.source.width == CROPPED_SOURCE.width
                        && unit.source.height == CROPPED_SOURCE.height
                        && (unit.width, unit.height) == SCALED
                })
            })?;
            let keyed = after(&messages.borrow()).iter().any(|unit| unit.key);
            let cleared = driver.call(
                ops::StreamControl {
                    tab_id: tab.clone(),
                    bitrate: None,
                    max_fps: None,
                    width: None,
                    height: None,
                    crop: types::CropChange::Clear,
                    keyframe: false,
                },
                None,
            )?;
            Ok((reached, keyed, applied, cleared))
        },
    )?;

    ctx.assert_true(reached, "")?;
    ctx.assert_true(keyed, "")?;
    ctx.assert_eq(
        json!({
            "bitrate": 1_000_000,
            "max_fps": null,
            "width": SCALED.0,
            "height": SCALED.1,
            "crop": crop_value(Some(&CROPPED_SOURCE)),
        }),
        json!({
            "bitrate": applied.bitrate,
            "max_fps": applied.max_fps,
            "width": applied.width,
            "height": applied.height,
            "crop": crop_value(applied.crop.as_ref()),
        }),
    )?;
    ctx.assert_eq(Value::Null, crop_value(cleared.crop.as_ref()))
}

fn a_tab_runs_one_encoded_stream(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let Opened {
        ref mut driver,
        ref tab,
        ..
    } = opened(ctx)?;
    let messages: Messages = Rc::default();

    let raised = streamed(
        driver,
        tab,
        types::EncodedCodec::H264,
        &messages,
        |driver| {
            let second = driver.stream_encoded(encoded_open(tab, types::EncodedCodec::Png), |_| {});
            if let Ok(stream) = &second {
                driver.close_stream(*stream)?;
            }
            adapter_error(second)
        },
    )?;

    ctx.assert_eq(Some(INVALID_TARGET), code_of(&raised))
}

fn the_lossless_preset_sends_stills_only(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let Opened {
        ref mut driver,
        ref tab,
        ..
    } = opened(ctx)?;
    let messages: Messages = Rc::default();

    streamed(driver, tab, types::EncodedCodec::Png, &messages, |driver| {
        let arrived = until(driver, || !stills(&messages.borrow()).is_empty())?;
        ctx.assert_true(arrived, "")
    })?;

    ctx.assert_eq(0, units(&messages.borrow()).len())
}
