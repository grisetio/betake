use std::rc::Rc;

use betake_adapter_protocol::Received;

use crate::adapter::Adapter;
use crate::{credentials, dialogs, downloads, handoff, input, lifecycle, reading, tabs};

impl Adapter {
    pub(crate) fn dispatch(self: &Rc<Self>, received: Received) {
        match received {
            Received::Start(incoming) => self.run(incoming, lifecycle::start),
            Received::Stop(incoming) => self.run(incoming, lifecycle::stop),
            Received::Recover(incoming) => self.run(incoming, lifecycle::recover),
            Received::CheckHealth(incoming) => self.run(incoming, lifecycle::check_health),
            Received::Sync(incoming) => self.run(incoming, lifecycle::sync),
            Received::CreateTab(incoming) => self.run(incoming, tabs::create_tab),
            Received::Navigate(incoming) => self.run(incoming, tabs::navigate),
            Received::TraverseHistory(incoming) => self.run(incoming, tabs::traverse_history),
            Received::Reload(incoming) => self.run(incoming, tabs::reload),
            Received::GetUrl(incoming) => self.run(incoming, tabs::get_url),
            Received::GetTitle(incoming) => self.run(incoming, tabs::get_title),
            Received::CloseTab(incoming) => self.run(incoming, tabs::close_tab),
            Received::Settle(incoming) => self.run(incoming, reading::settle),
            Received::Capture(incoming) => self.run(incoming, reading::capture),
            Received::Find(incoming) => self.run(incoming, reading::find),
            Received::ResolveUrl(incoming) => self.run(incoming, reading::resolve_url),
            Received::WaitForElement(incoming) => self.run(incoming, reading::wait_for_element),
            Received::WaitForUrl(incoming) => self.run(incoming, reading::wait_for_url),
            Received::WaitForText(incoming) => self.run(incoming, reading::wait_for_text),
            Received::ReadRenderedText(incoming) => self.run(incoming, reading::read_rendered_text),
            Received::InspectElement(incoming) => self.run(incoming, reading::inspect_element),
            Received::Inertness(incoming) => self.run(incoming, reading::inertness),
            Received::ConsentHandlerBusy(incoming) => {
                self.run(incoming, reading::consent_handler_busy)
            }
            Received::BehindDialog(incoming) => self.run(incoming, reading::behind_dialog),
            Received::SameElements(incoming) => self.run(incoming, reading::same_elements),
            Received::RowTexts(incoming) => self.run(incoming, reading::row_texts),
            Received::Geometry(incoming) => self.run(incoming, reading::geometry),
            Received::FinishAnimations(incoming) => self.run(incoming, reading::finish_animations),
            Received::ShownDocument(incoming) => self.run(incoming, reading::shown_document),
            Received::ShownFile(incoming) => self.run(incoming, reading::shown_file),
            Received::RunPageScript(incoming) => self.run(incoming, reading::run_page_script),
            Received::PageData(incoming) => self.run(incoming, reading::page_data),
            Received::FindMedia(incoming) => self.run(incoming, reading::find_media),
            Received::ReceivedMedia(incoming) => self.run(incoming, reading::received_media),
            Received::RequestMedia(incoming) => self.run(incoming, reading::request_media),
            Received::ReadPageSignals(incoming) => self.run(incoming, reading::read_page_signals),
            Received::ReadCurrentPageSignals(incoming) => {
                self.run(incoming, reading::read_current_page_signals)
            }
            Received::ClickChallengeCheckbox(incoming) => {
                self.run(incoming, input::click_challenge_checkbox)
            }
            Received::CaptureView(incoming) => self.run(incoming, reading::capture_view),
            Received::CapturePixels(incoming) => self.run(incoming, reading::capture_pixels),
            Received::Click(incoming) => self.run(incoming, input::click),
            Received::ClickAt(incoming) => self.run(incoming, input::click_at),
            Received::DragAt(incoming) => self.run(incoming, input::drag_at),
            Received::Drag(incoming) => self.run(incoming, input::drag),
            Received::DragHeld(incoming) => self.run(incoming, input::drag_held),
            Received::ReleaseDrag(incoming) => self.run(incoming, input::release_drag),
            Received::Hover(incoming) => self.run(incoming, input::hover),
            Received::Check(incoming) => self.run(incoming, input::check),
            Received::Uncheck(incoming) => self.run(incoming, input::uncheck),
            Received::Fill(incoming) => self.run(incoming, input::fill),
            Received::TypeText(incoming) => self.run(incoming, input::type_text),
            Received::Press(incoming) => self.run(incoming, input::press),
            Received::Select(incoming) => self.run(incoming, input::select),
            Received::Scroll(incoming) => self.run(incoming, input::scroll),
            Received::Upload(incoming) => self.run(incoming, input::upload),
            Received::HoldDialogs(incoming) => self.run_now(incoming, dialogs::hold_dialogs),
            Received::ReleaseDialogs(incoming) => {
                self.run_now(incoming, dialogs::release_dialogs);
            }
            Received::AnswerDialog(incoming) => self.run(incoming, dialogs::answer_dialog),
            Received::TakeDownloads(incoming) => self.run(incoming, downloads::take_downloads),
            Received::AwaitDownload(incoming) => self.run(incoming, downloads::await_download),
            Received::StreamFramesOpen(incoming) => self.run(incoming, handoff::stream_frames_open),
            Received::StreamEncodedOpen(incoming) => {
                self.run(incoming, handoff::stream_encoded_open)
            }
            Received::StreamControl(incoming) => self.run(incoming, handoff::stream_control),
            Received::StreamClose(incoming) => self.run(incoming, handoff::stream_close),
            Received::ForwardInput(incoming) => self.run(incoming, handoff::forward_input),
            Received::FocusedField(incoming) => self.run(incoming, handoff::focused_field),
            Received::WindowRoom(incoming) => self.run(incoming, handoff::window_room),
            Received::SizeWindow(incoming) => self.run(incoming, handoff::size_window),
            Received::FieldContext(incoming) => self.run(incoming, credentials::field_context),
            Received::FillSecret(incoming) => self.run(incoming, credentials::fill_secret),
            Received::CaptureSecret(incoming) => self.run(incoming, credentials::capture_secret),
            Received::CaptureCandidates(incoming) => {
                self.run(incoming, credentials::capture_candidates)
            }
            Received::ReadCookies(incoming) => self.run(incoming, credentials::read_cookies),
        }
    }
}
