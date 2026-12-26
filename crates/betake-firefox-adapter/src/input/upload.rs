use std::rc::Rc;
use std::time::Duration;

use betake_adapter_protocol::{Event, ops};
use betake_firefox::state::choosers::Upload as Chooser;
use betake_firefox::wire::command::Command;
use betake_firefox::wire::ids::FrameId;
use betake_firefox::wire::json::Json;

use super::{Input, click, frame_id, scoped};
use crate::adapter::Adapter;
use crate::clock::Stopwatch;
use crate::dialogs::state_tab_id;
use crate::failure::Failure;
use crate::request::Request;

pub const NO_FILE_CHOOSER_DETAIL: &str = "the element is no file input and opened no file chooser";
const FILE_CHOOSER_WAIT: Duration = Duration::from_secs(3);
const ANSWER_WAIT: Duration = Duration::from_secs(5);
const ANSWER_POLL: Duration = Duration::from_millis(100);

const ANSWERED: &str = "answered";
const TAKEN: &str = "taken";
const WAITING: &str = "waiting";

impl Input {
    fn arm_chooser(&self) {
        self.adapter
            .bookkeeping_for(self.browser)
            .borrow_mut()
            .choosers
            .arm(&state_tab_id(&self.tab_id));
    }

    fn disarm_chooser(&self, upload: Chooser) {
        let withheld = self
            .adapter
            .bookkeeping_for(self.browser)
            .borrow_mut()
            .choosers
            .disarm(&state_tab_id(&self.tab_id), upload);
        if withheld.is_some() && self.still_bound() {
            self.adapter.emit(Event::FileChooserOpened {
                tab_id: self.tab_id.clone(),
            });
        }
    }

    fn engine_wait(&self, ceiling: Duration) -> Duration {
        ceiling.min(Duration::from_millis(self.remaining_ms()))
    }

    async fn await_answer(&self, frame: FrameId, window: Json) -> Result<(), Failure> {
        let begun = Stopwatch::start();
        let chooser_by = self.engine_wait(FILE_CHOOSER_WAIT);
        let answer_by = self.engine_wait(ANSWER_WAIT);
        loop {
            let state = self
                .call(Command::UploadAnswered {
                    tab: self.tab.clone(),
                    frame,
                    window: window.clone(),
                })
                .await?;
            let state = state.as_str();
            if state == Some(ANSWERED) {
                return Ok(());
            }
            let waited = begun.elapsed();
            if state != Some(TAKEN) && (state != Some(WAITING) || waited >= chooser_by) {
                return Err(Failure::InvalidTarget(NO_FILE_CHOOSER_DETAIL.to_owned()));
            }
            if waited >= answer_by {
                return Err(Failure::DeadlineExpired);
            }
            self.sleep(ANSWER_POLL).await?;
        }
    }

    async fn press_for_upload(
        &self,
        call: &ops::Upload,
        frame: FrameId,
        window: Json,
    ) -> Result<(), Failure> {
        self.call(Command::InputCloseChoosersOnPress {
            tab: self.tab.clone(),
            frame,
        })
        .await?;
        click(
            Rc::clone(&self.adapter),
            Rc::clone(&self.request),
            ops::Click {
                tab_id: call.tab_id.clone(),
                target: call.target.clone(),
                point: None,
            },
        )
        .await?;
        self.await_answer(frame, window).await
    }
}

pub async fn upload(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::Upload,
) -> Result<(), Failure> {
    let target = scoped(&call.target)?;
    let input = Input::open(&adapter, &request, &call.tab_id)?;
    let frame = frame_id(target.frame())?;
    if call.file.content.len() > betake_protocol::MAX_FILE_BYTES {
        return Err(Failure::InvalidTarget(format!(
            "FILE must not exceed {} MiB",
            betake_protocol::MAX_FILE_BYTES / (1024 * 1024)
        )));
    }
    let armed = input
        .call(Command::UploadArm {
            tab: input.tab.clone(),
            frame,
            name: call.file.name.clone(),
            content: call.file.content.clone(),
        })
        .await?;
    let window = armed
        .as_object()
        .and_then(|armed| armed.get("window"))
        .cloned()
        .unwrap_or(Json::Null);
    input.arm_chooser();
    let answered = input.press_for_upload(&call, frame, window).await;
    input
        .cleanup(Command::InputKeepChoosers {
            tab: input.tab.clone(),
            frame,
        })
        .await;
    input
        .cleanup(Command::UploadDisarm {
            tab: input.tab.clone(),
            frame,
        })
        .await;
    input.disarm_chooser(match answered {
        Ok(()) => Chooser::Answered,
        Err(_) => Chooser::Unanswered,
    });
    answered
}
