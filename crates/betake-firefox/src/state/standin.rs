use betake_page_data::skipped::SkipReason;

macro_rules! text_id {
    ($name:ident) => {
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(String);

        impl $name {
            pub fn new(text: impl Into<String>) -> Self {
                Self(text.into())
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
    };
}

text_id!(TabId);
text_id!(DialogHandle);
text_id!(DownloadHandle);
text_id!(NetworkRequest);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HoldId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogKind {
    Alert,
    Confirm,
    Prompt,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dialog {
    pub kind: DialogKind,
    pub message: String,
    pub default_value: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageLoad {
    pub url: String,
    pub status: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadWait {
    pub started: bool,
    pub loading: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadFailure {
    TooLarge,
    Failed,
    Unfinished,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonResponse {
    pub sequence: u64,
    pub url: String,
    pub size: usize,
    pub content: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    DialogOpened {
        tab_id: TabId,
        dialog: Dialog,
        held: bool,
    },
    DialogClosed {
        tab_id: TabId,
    },
    DownloadStarted {
        tab_id: TabId,
    },
    FileChooserOpened {
        tab_id: TabId,
    },
    ExternalAppRequested {
        tab_id: TabId,
        scheme: String,
    },
    PrintRequested {
        tab_id: TabId,
    },
    PageLoaded {
        tab_id: TabId,
        load: PageLoad,
    },
    NetworkRequestStarted {
        tab_id: TabId,
        request: NetworkRequest,
    },
    NetworkRequestEnded {
        tab_id: TabId,
        request: NetworkRequest,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub url: String,
    pub declared: Option<String>,
    pub length: Option<i64>,
    pub body: bool,
    pub skipped: Option<SkipReason>,
    pub navigation: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Arrived {
    Body(String),
    TooLarge,
    Lost,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finished {
    pub path: Option<String>,
    pub failure: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageEvent {
    PageRequest {
        request: NetworkRequest,
    },
    PageRequestEnded {
        request: NetworkRequest,
    },
    DataRequest {
        request: NetworkRequest,
    },
    DataRequestEnded {
        request: NetworkRequest,
    },
    DataResponse {
        request: NetworkRequest,
        response: Response,
    },
    DataBody {
        request: NetworkRequest,
        body: Arrived,
    },
    PageLoad {
        url: String,
        status: i64,
    },
    DialogOpened {
        dialog: DialogHandle,
        kind: DialogKind,
        message: String,
        default: String,
    },
    DialogClosed {
        dialog: DialogHandle,
    },
    DownloadStarted {
        download: DownloadHandle,
        filename: String,
        declared: String,
    },
    DownloadFinished {
        download: DownloadHandle,
        outcome: Finished,
    },
    FileChooserOpened,
    ExternalAppRequested {
        scheme: String,
    },
    PrintRequested,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    DialogAnswer {
        dialog: DialogHandle,
        accept: bool,
        text: Option<String>,
    },
    DownloadDiscard {
        download: DownloadHandle,
    },
}
