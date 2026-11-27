use std::rc::Rc;
use std::time::Duration;

use betake_adapter_protocol::types::{WindowRoom, WindowSize};
use betake_adapter_protocol::{TabId, ops};
use betake_firefox::plan::Point;
use betake_firefox::wire::command::{Command, Size as WireSize};
use betake_firefox::wire::error::ExtensionError;
use betake_firefox::wire::ids::TabHandle;
use betake_firefox::wire::json::{Json, Object};

use crate::adapter::Adapter;
use crate::clock::Stopwatch;
use crate::failure::Failure;
use crate::input::{Input, number, whole};
use crate::request::Request;
use crate::tabs::TabBinding;

const WINDOW_SETTLE_TIMEOUT: Duration = Duration::from_secs(2);
const WINDOW_POLL_INTERVAL: Duration = Duration::from_millis(20);

fn non_negative_whole(value: Option<&Json>) -> Option<i64> {
    whole(value).filter(|value| *value >= 0)
}

pub(super) fn window_size_of(value: Option<&Json>) -> Option<WindowSize> {
    let fields = value?.as_object()?;
    Some(WindowSize {
        width: non_negative_whole(fields.get("width"))?,
        height: non_negative_whole(fields.get("height"))?,
    })
}

pub(super) fn window_room_of(value: &Json) -> Option<WindowRoom> {
    let fields = value.as_object()?;
    Some(WindowRoom {
        normal: window_size_of(fields.get("normal"))?,
        chrome: window_size_of(fields.get("chrome"))?,
        available_height: non_negative_whole(fields.get("available_height"))?,
    })
}

fn shows(view: &Json, box_size: &WindowSize) -> bool {
    let Some(fields) = view.as_object() else {
        return false;
    };
    fields.get("width").and_then(number) == Some(box_size.width as f64)
        && fields.get("height").and_then(number) == Some(box_size.height as f64)
}

fn wire_window_size(size: Option<WindowSize>) -> Result<Option<WireSize>, Failure> {
    let Some(size) = size else {
        return Ok(None);
    };
    let invalid = || Failure::Extension(ExtensionError::Other("invalid_window".to_owned()));
    let width = u32::try_from(size.width).map_err(|_| invalid())?;
    let height = u32::try_from(size.height).map_err(|_| invalid())?;
    Ok(Some(WireSize { width, height }))
}

async fn wait_shown(input: &Input, box_size: &WindowSize) -> Result<(), Failure> {
    let started = Stopwatch::start();
    while !shows(&input.read(0, "viewport", Object::new()).await?, box_size) {
        if started.elapsed() >= WINDOW_SETTLE_TIMEOUT {
            return Ok(());
        }
        input.sleep(WINDOW_POLL_INTERVAL).await?;
    }
    Ok(())
}

async fn keep_pointer_inside(
    adapter: &Rc<Adapter>,
    input: &Input,
    tab_id: &TabId,
) -> Result<(), Failure> {
    let Some(pointer) = adapter.input.borrow().pointer(tab_id) else {
        return Ok(());
    };
    let view = input.view().await?;
    let inside = view.clamped(Point::new(
        pointer.x - view.screen.x,
        pointer.y - view.screen.y,
    ));
    if input.still_bound() {
        adapter
            .input
            .borrow_mut()
            .set_pointer(tab_id.clone(), inside);
    }
    Ok(())
}

pub async fn window_room(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::WindowRoom,
) -> Result<Option<WindowRoom>, Failure> {
    let TabBinding { browser, handle } = adapter.tabs.borrow().binding(&call.tab_id)?;
    adapter
        .run_for_browser(browser, async {
            let reply = adapter
                .call_command_on(
                    browser,
                    &request,
                    &Command::WindowRoom {
                        tab: TabHandle::new(handle),
                    },
                )
                .await?;
            Ok(window_room_of(&reply))
        })
        .await
}

pub async fn size_window(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::SizeWindow,
) -> Result<(), Failure> {
    let input = Input::open(&adapter, &request, &call.tab_id)?;
    let size = wire_window_size(call.size)?;
    let _turn = input.turn().await?;
    let resized = async {
        let reply = input
            .call(Command::WindowSize {
                tab: input.tab().clone(),
                size,
            })
            .await?;
        if let Some(box_size) = window_size_of(Some(&reply)) {
            wait_shown(&input, &box_size).await?;
        }
        Ok::<(), Failure>(())
    }
    .await;
    adapter.handoff.borrow_mut().views.remove(&call.tab_id);
    resized?;
    keep_pointer_inside(&adapter, &input, &call.tab_id).await
}
