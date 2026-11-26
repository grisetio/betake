use std::rc::Rc;

use betake_adapter_protocol::Received;

use crate::adapter::Adapter;
use crate::{lifecycle, reading, tabs};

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
            Received::ClickChallengeCheckbox(incoming) => self.refuse(incoming),
            Received::CaptureView(incoming) => self.run(incoming, reading::capture_view),
            Received::CapturePixels(incoming) => self.run(incoming, reading::capture_pixels),
            Received::Click(incoming) => self.refuse(incoming),
            Received::ClickAt(incoming) => self.refuse(incoming),
            Received::DragAt(incoming) => self.refuse(incoming),
            Received::Drag(incoming) => self.refuse(incoming),
            Received::DragHeld(incoming) => self.refuse(incoming),
            Received::ReleaseDrag(incoming) => self.refuse(incoming),
            Received::Hover(incoming) => self.refuse(incoming),
            Received::Check(incoming) => self.refuse(incoming),
            Received::Uncheck(incoming) => self.refuse(incoming),
            Received::Fill(incoming) => self.refuse(incoming),
            Received::TypeText(incoming) => self.refuse(incoming),
            Received::Press(incoming) => self.refuse(incoming),
            Received::Select(incoming) => self.refuse(incoming),
            Received::Scroll(incoming) => self.refuse(incoming),
            Received::Upload(incoming) => self.refuse(incoming),
            Received::HoldDialogs(incoming) => self.refuse(incoming),
            Received::ReleaseDialogs(incoming) => self.refuse(incoming),
            Received::AnswerDialog(incoming) => self.refuse(incoming),
            Received::TakeDownloads(incoming) => self.refuse(incoming),
            Received::AwaitDownload(incoming) => self.refuse(incoming),
            Received::StreamFramesOpen(incoming) => self.refuse(incoming),
            Received::StreamEncodedOpen(incoming) => self.refuse(incoming),
            Received::StreamControl(incoming) => self.refuse(incoming),
            Received::StreamClose(incoming) => self.refuse(incoming),
            Received::ForwardInput(incoming) => self.refuse(incoming),
            Received::FocusedField(incoming) => self.refuse(incoming),
            Received::WindowRoom(incoming) => self.refuse(incoming),
            Received::SizeWindow(incoming) => self.refuse(incoming),
        }
    }
}
