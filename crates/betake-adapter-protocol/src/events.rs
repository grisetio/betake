use alloc::string::String;
use alloc::vec::Vec;

use betake_protocol::{Object, Value};

use crate::error::Violation;
use crate::ids::{RequestId, StreamId, TabId};
use crate::types::{self, Capability};
use crate::wire::{
    AttachmentsIn, AttachmentsOut, Shape, Wire, as_object, expect_keys, read_field, wire_enum,
    wire_name,
};

macro_rules! events {
    ($(
        $name:ident = $text:literal [$($capability:ident),+] { $($field:ident : $ty:ty),* $(,)? };
    )*) => {
        wire_enum! {
            EventName { $($name = $text),* }
        }

        impl EventName {
            pub fn capabilities(self) -> &'static [Capability] {
                match self {
                    $(Self::$name => &[$(Capability::$capability),+],)*
                }
            }

            pub fn field_shapes(self) -> Vec<(&'static str, Shape)> {
                match self {
                    $(Self::$name => alloc::vec![
                        $((wire_name(stringify!($field)), <$ty as Wire>::shape()),)*
                    ],)*
                }
            }
        }

        #[derive(Debug, Clone, PartialEq)]
        pub enum Event {
            $($name { $($field: $ty),* },)*
        }

        impl Event {
            pub fn name(&self) -> EventName {
                match self {
                    $(Self::$name { .. } => EventName::$name,)*
                }
            }

            pub(crate) fn write_data(&self, out: &mut AttachmentsOut) -> Value {
                let mut object = Object::new();
                match self {
                    $(Self::$name { $($field),* } => {
                        $(object.insert(wire_name(stringify!($field)), Wire::to_wire($field, out));)*
                    })*
                }
                Value::Object(object)
            }

            pub(crate) fn read_data(
                name: EventName,
                value: &Value,
                input: &mut AttachmentsIn,
            ) -> Result<Self, Violation> {
                let object = as_object(value, "data")?;
                Ok(match name {
                    $(EventName::$name => {
                        expect_keys(object, &[$(wire_name(stringify!($field))),*], &[])
                            .map_err(|violation| violation.within($text))?;
                        Self::$name {
                            $($field: read_field(object, wire_name(stringify!($field)), input)
                                .map_err(|violation| violation.within($text))?,)*
                        }
                    })*
                })
            }
        }
    };
}

events! {
    LaunchConfiguration = "launch_configuration" [Core] { configuration: Option<types::LaunchConfiguration> };
    MachineReport = "machine_report" [Core] { report: types::MachineReport };
    PageOpened = "page_opened" [Core] { opened: types::PageOpened };
    TabNavigated = "tab_navigated" [Core] { tab_id: TabId, url: String };
    DocumentChanged = "document_changed" [Core] { tab_id: TabId };
    PageClosed = "page_closed" [Core] { tab_id: TabId };
    PageLoaded = "page_loaded" [Core] { tab_id: TabId, load: types::PageLoad };
    NetworkRequestStarted = "network_request_started" [Core] { tab_id: TabId, request: String };
    NetworkRequestEnded = "network_request_ended" [Core] { tab_id: TabId, request: String };
    InputVisible = "input_visible" [Input, Uploads] { request_id: RequestId };
    PointerHeld = "pointer_held" [Input] { tab_id: TabId, point: Option<types::Point> };
    DialogOpened = "dialog_opened" [Dialogs] { tab_id: TabId, dialog: types::Dialog, held: bool };
    DialogClosed = "dialog_closed" [Dialogs] { tab_id: TabId };
    DownloadStarted = "download_started" [Downloads] { tab_id: TabId };
    FileChooserOpened = "file_chooser_opened" [PageActivity] { tab_id: TabId };
    ExternalAppRequested = "external_app_requested" [PageActivity] { tab_id: TabId, scheme: String };
    PrintRequested = "print_requested" [PageActivity] { tab_id: TabId };
    StreamFrame = "stream_frame" [FrameStream] { stream: StreamId, frame: types::Frame };
    StreamEncoded = "stream_encoded" [EncodedStream] { stream: StreamId, message: types::EncodedMessage };
    StreamEnded = "stream_ended" [FrameStream, EncodedStream] { stream: StreamId, reason: types::StreamEndReason };
}
