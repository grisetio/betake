use std::fmt;

use thiserror::Error;

use super::ids::{DataRequest, DialogHandle, DownloadHandle, JarId, TabHandle};
use super::json::{Json, Object};

const SCHEME_MAX_CHARS: usize = 32;

named!(EventName {
    TabOpened => "tab_opened",
    TabNavigated => "tab_navigated",
    TabClosed => "tab_closed",
    FileChooserOpened => "file_chooser_opened",
    PrintRequested => "print_requested",
    ExternalAppRequested => "external_app_requested",
    PageLoad => "page_load",
    PageRequest => "page_request",
    PageRequestEnded => "page_request_ended",
    DataRequest => "data_request",
    DataRequestEnded => "data_request_ended",
    DataResponse => "data_response",
    DataBody => "data_body",
    DialogOpened => "dialog_opened",
    DialogClosed => "dialog_closed",
    DownloadStarted => "download_started",
    DownloadFinished => "download_finished",
});

named!(DataSkip {
    TooLarge => "too_large",
    Busy => "busy",
});

named!(DialogKind {
    Alert => "alert",
    Confirm => "confirm",
    Prompt => "prompt",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadOutcome {
    Saved { path: String },
    NoPath,
    TooLarge,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DataEnd {
    Body(String),
    TooLarge,
    Lost,
}

#[derive(Clone, PartialEq, Eq)]
pub enum Event {
    TabOpened {
        tab: TabHandle,
        url: String,
        title: String,
        opener: Option<TabHandle>,
        jar: Option<JarId>,
    },
    TabNavigated {
        tab: TabHandle,
        url: Option<String>,
    },
    TabClosed {
        tab: TabHandle,
    },
    FileChooserOpened {
        tab: TabHandle,
    },
    PrintRequested {
        tab: TabHandle,
    },
    ExternalAppRequested {
        tab: TabHandle,
        scheme: String,
    },
    PageLoad {
        tab: TabHandle,
        url: String,
        status: i64,
    },
    PageRequest {
        tab: TabHandle,
        request: DataRequest,
    },
    PageRequestEnded {
        tab: TabHandle,
        request: DataRequest,
    },
    DataRequest {
        tab: TabHandle,
        request: DataRequest,
    },
    DataRequestEnded {
        tab: TabHandle,
        request: DataRequest,
    },
    DataResponse {
        tab: TabHandle,
        request: DataRequest,
        url: String,
        declared: Option<String>,
        length: Option<i64>,
        body: bool,
        skipped: Option<DataSkip>,
        navigation: bool,
    },
    DataBody {
        tab: TabHandle,
        request: DataRequest,
        body: DataEnd,
    },
    DialogOpened {
        tab: TabHandle,
        dialog: DialogHandle,
        kind: DialogKind,
        message: String,
        default: String,
    },
    DialogClosed {
        tab: TabHandle,
        dialog: DialogHandle,
    },
    DownloadStarted {
        tab: TabHandle,
        download: DownloadHandle,
        filename: String,
        declared: String,
    },
    DownloadFinished {
        tab: TabHandle,
        download: DownloadHandle,
        outcome: DownloadOutcome,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum IgnoredEvent {
    #[error("the event names no tab")]
    NoTab,
    #[error("the event has a name the adapter does not know")]
    UnknownName,
    #[error("the {} event lacks a field the adapter needs", .0.as_str())]
    Malformed(EventName),
}

fn is_scheme(text: &str) -> bool {
    let mut letters = text.bytes();
    text.len() <= SCHEME_MAX_CHARS
        && letters
            .next()
            .is_some_and(|first| first.is_ascii_lowercase())
        && letters.all(|letter| {
            letter.is_ascii_lowercase() || letter.is_ascii_digit() || b"+.-".contains(&letter)
        })
}

fn download_outcome(message: &Object) -> DownloadOutcome {
    match (message.get("failure"), message.text("path")) {
        (None | Some(Json::Null), Some(path)) => DownloadOutcome::Saved {
            path: path.to_owned(),
        },
        (None | Some(Json::Null), None) => DownloadOutcome::NoPath,
        (Some(Json::String(failure)), _) if failure == "too_large" => DownloadOutcome::TooLarge,
        (Some(_), _) => DownloadOutcome::Failed,
    }
}

impl Event {
    pub fn decode(message: &Object) -> Result<Self, IgnoredEvent> {
        let tab = message
            .text("tab")
            .map(TabHandle::new)
            .ok_or(IgnoredEvent::NoTab)?;
        let name = message
            .text("name")
            .and_then(EventName::named)
            .ok_or(IgnoredEvent::UnknownName)?;
        let text = |key: &str| message.text(key).map(str::to_owned);
        let needed = |key: &str| text(key).ok_or(IgnoredEvent::Malformed(name));
        let is_true = |key: &str| message.get(key).and_then(Json::as_bool) == Some(true);
        Ok(match name {
            EventName::TabOpened => Self::TabOpened {
                tab,
                url: text("url").unwrap_or_default(),
                title: text("title").unwrap_or_default(),
                opener: message.text("opener").map(TabHandle::new),
                jar: message.get("jar").and_then(Json::as_u64).map(JarId::new),
            },
            EventName::TabNavigated => Self::TabNavigated {
                tab,
                url: text("url"),
            },
            EventName::TabClosed => Self::TabClosed { tab },
            EventName::FileChooserOpened => Self::FileChooserOpened { tab },
            EventName::PrintRequested => Self::PrintRequested { tab },
            EventName::ExternalAppRequested => Self::ExternalAppRequested {
                tab,
                scheme: text("scheme")
                    .filter(|scheme| is_scheme(scheme))
                    .ok_or(IgnoredEvent::Malformed(name))?,
            },
            EventName::PageLoad => Self::PageLoad {
                tab,
                url: needed("url")?,
                status: message
                    .get("status")
                    .and_then(Json::as_i64)
                    .ok_or(IgnoredEvent::Malformed(name))?,
            },
            EventName::PageRequest => Self::PageRequest {
                tab,
                request: DataRequest::new(needed("request")?),
            },
            EventName::PageRequestEnded => Self::PageRequestEnded {
                tab,
                request: DataRequest::new(needed("request")?),
            },
            EventName::DataRequest => Self::DataRequest {
                tab,
                request: DataRequest::new(needed("request")?),
            },
            EventName::DataRequestEnded => Self::DataRequestEnded {
                tab,
                request: DataRequest::new(needed("request")?),
            },
            EventName::DataResponse => Self::DataResponse {
                tab,
                request: DataRequest::new(needed("request")?),
                url: text("url").unwrap_or_default(),
                declared: text("declared"),
                length: message.get("length").and_then(Json::as_i64),
                body: is_true("body"),
                skipped: message.text("skipped").and_then(DataSkip::named),
                navigation: is_true("navigation"),
            },
            EventName::DataBody => Self::DataBody {
                tab,
                request: DataRequest::new(needed("request")?),
                body: match text("body") {
                    Some(body) => DataEnd::Body(body),
                    None if is_true("tooLarge") => DataEnd::TooLarge,
                    None => DataEnd::Lost,
                },
            },
            EventName::DialogOpened => Self::DialogOpened {
                tab,
                dialog: DialogHandle::new(needed("dialog")?),
                kind: message
                    .text("kind")
                    .and_then(DialogKind::named)
                    .ok_or(IgnoredEvent::Malformed(name))?,
                message: needed("message")?,
                default: needed("default")?,
            },
            EventName::DialogClosed => Self::DialogClosed {
                tab,
                dialog: DialogHandle::new(needed("dialog")?),
            },
            EventName::DownloadStarted => Self::DownloadStarted {
                tab,
                download: DownloadHandle::new(needed("download")?),
                filename: needed("filename")?,
                declared: needed("declared")?,
            },
            EventName::DownloadFinished => Self::DownloadFinished {
                tab,
                download: DownloadHandle::new(needed("download")?),
                outcome: download_outcome(message),
            },
        })
    }

    pub fn name(&self) -> EventName {
        match self {
            Self::TabOpened { .. } => EventName::TabOpened,
            Self::TabNavigated { .. } => EventName::TabNavigated,
            Self::TabClosed { .. } => EventName::TabClosed,
            Self::FileChooserOpened { .. } => EventName::FileChooserOpened,
            Self::PrintRequested { .. } => EventName::PrintRequested,
            Self::ExternalAppRequested { .. } => EventName::ExternalAppRequested,
            Self::PageLoad { .. } => EventName::PageLoad,
            Self::PageRequest { .. } => EventName::PageRequest,
            Self::PageRequestEnded { .. } => EventName::PageRequestEnded,
            Self::DataRequest { .. } => EventName::DataRequest,
            Self::DataRequestEnded { .. } => EventName::DataRequestEnded,
            Self::DataResponse { .. } => EventName::DataResponse,
            Self::DataBody { .. } => EventName::DataBody,
            Self::DialogOpened { .. } => EventName::DialogOpened,
            Self::DialogClosed { .. } => EventName::DialogClosed,
            Self::DownloadStarted { .. } => EventName::DownloadStarted,
            Self::DownloadFinished { .. } => EventName::DownloadFinished,
        }
    }

    pub fn tab(&self) -> &TabHandle {
        match self {
            Self::TabOpened { tab, .. }
            | Self::TabNavigated { tab, .. }
            | Self::TabClosed { tab }
            | Self::FileChooserOpened { tab }
            | Self::PrintRequested { tab }
            | Self::ExternalAppRequested { tab, .. }
            | Self::PageLoad { tab, .. }
            | Self::PageRequest { tab, .. }
            | Self::PageRequestEnded { tab, .. }
            | Self::DataRequest { tab, .. }
            | Self::DataRequestEnded { tab, .. }
            | Self::DataResponse { tab, .. }
            | Self::DataBody { tab, .. }
            | Self::DialogOpened { tab, .. }
            | Self::DialogClosed { tab, .. }
            | Self::DownloadStarted { tab, .. }
            | Self::DownloadFinished { tab, .. } => tab,
        }
    }
}

impl fmt::Debug for Event {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "Event({} on {})",
            self.name().as_str(),
            self.tab().as_str()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decoded(text: &str) -> Result<Event, IgnoredEvent> {
        Event::decode(&Json::parse(text).unwrap().into_object().unwrap())
    }

    fn tab() -> TabHandle {
        TabHandle::new("t1")
    }

    #[test]
    fn an_event_without_a_text_tab_or_a_known_name_is_ignored() {
        for text in [
            r#"{"name":"tab_opened"}"#,
            r#"{"name":"tab_closed","tab":null}"#,
            r#"{"name":"tab_closed","tab":1}"#,
            r#"{"tab":5}"#,
        ] {
            assert_eq!(Err(IgnoredEvent::NoTab), decoded(text), "{text}");
        }
        for text in [
            r#"{"tab":"t1"}"#,
            r#"{"tab":"t1","name":"tab_reopened"}"#,
            r#"{"tab":"t1","name":"Tab_Closed"}"#,
            r#"{"tab":"t1","name":7}"#,
        ] {
            assert_eq!(Err(IgnoredEvent::UnknownName), decoded(text), "{text}");
        }
    }

    #[test]
    fn an_opened_or_navigated_tab_is_reported_whatever_else_it_carries() {
        assert_eq!(
            Ok(Event::TabOpened {
                tab: tab(),
                url: String::new(),
                title: String::new(),
                opener: None,
                jar: None,
            }),
            decoded(
                r#"{"name":"tab_opened","tab":"t1","url":null,"title":5,"opener":7,"jar":"7"}"#
            )
        );
        assert_eq!(
            Ok(Event::TabOpened {
                tab: tab(),
                url: "about:blank".to_owned(),
                title: "New".to_owned(),
                opener: Some(TabHandle::new("t0")),
                jar: Some(JarId::new(7)),
            }),
            decoded(
                r#"{"name":"tab_opened","tab":"t1","url":"about:blank","title":"New","opener":"t0","jar":7}"#
            )
        );
        assert_eq!(
            Ok(Event::TabNavigated {
                tab: tab(),
                url: None,
            }),
            decoded(r#"{"name":"tab_navigated","tab":"t1","url":5}"#)
        );
    }

    #[test]
    fn an_external_app_request_needs_a_url_scheme() {
        let longest = format!("a{}", "1".repeat(31));
        for scheme in ["a", "mailto", "a+b.c-d9", longest.as_str()] {
            assert_eq!(
                Ok(Event::ExternalAppRequested {
                    tab: tab(),
                    scheme: scheme.to_owned(),
                }),
                decoded(&format!(
                    r#"{{"name":"external_app_requested","tab":"t1","scheme":"{scheme}"}}"#
                ))
            );
        }
        let too_long = format!("{longest}1");
        for scheme in [
            "",
            "Mailto",
            "1a",
            "a b",
            "a:",
            "é",
            "a\\n",
            too_long.as_str(),
        ] {
            assert_eq!(
                Err(IgnoredEvent::Malformed(EventName::ExternalAppRequested)),
                decoded(&format!(
                    r#"{{"name":"external_app_requested","tab":"t1","scheme":"{scheme}"}}"#
                )),
                "{scheme}"
            );
        }
        assert_eq!(
            Err(IgnoredEvent::Malformed(EventName::ExternalAppRequested)),
            decoded(r#"{"name":"external_app_requested","tab":"t1","scheme":5}"#)
        );
    }

    #[test]
    fn a_page_load_needs_a_text_url_and_an_integer_status() {
        assert_eq!(
            Ok(Event::PageLoad {
                tab: tab(),
                url: "https://example.test/".to_owned(),
                status: 403,
            }),
            decoded(
                r#"{"name":"page_load","tab":"t1","url":"https://example.test/","status":403}"#
            )
        );
        for rest in [
            r#""url":"u","status":200.0"#,
            r#""url":"u","status":true"#,
            r#""url":"u","status":"200""#,
            r#""url":"u""#,
            r#""url":5,"status":200"#,
            r#""status":200"#,
        ] {
            assert_eq!(
                Err(IgnoredEvent::Malformed(EventName::PageLoad)),
                decoded(&format!(r#"{{"name":"page_load","tab":"t1",{rest}}}"#)),
                "{rest}"
            );
        }
    }

    #[test]
    fn data_events_need_a_text_request_and_default_the_rest() {
        for name in [
            EventName::DataRequest,
            EventName::DataRequestEnded,
            EventName::DataResponse,
            EventName::DataBody,
        ] {
            assert_eq!(
                Err(IgnoredEvent::Malformed(name)),
                decoded(&format!(
                    r#"{{"name":"{}","tab":"t1","request":5}}"#,
                    name.as_str()
                ))
            );
        }
        let request = DataRequest::new("r1");
        assert_eq!(
            Ok(Event::DataResponse {
                tab: tab(),
                request: request.clone(),
                url: String::new(),
                declared: None,
                length: None,
                body: false,
                skipped: None,
                navigation: false,
            }),
            decoded(
                r#"{"name":"data_response","tab":"t1","request":"r1","url":5,"declared":null,"length":12.0,"body":1,"skipped":"evicted","navigation":"true"}"#
            )
        );
        assert_eq!(
            Ok(Event::DataResponse {
                tab: tab(),
                request: request.clone(),
                url: "u".to_owned(),
                declared: Some("text/html".to_owned()),
                length: Some(-1),
                body: true,
                skipped: None,
                navigation: true,
            }),
            decoded(
                r#"{"name":"data_response","tab":"t1","request":"r1","url":"u","declared":"text/html","length":-1,"body":true,"navigation":true}"#
            )
        );
        for (named, skipped) in [("too_large", DataSkip::TooLarge), ("busy", DataSkip::Busy)] {
            assert_eq!(
                Ok(Event::DataResponse {
                    tab: tab(),
                    request: request.clone(),
                    url: "u".to_owned(),
                    declared: Some("application/json".to_owned()),
                    length: None,
                    body: false,
                    skipped: Some(skipped),
                    navigation: false,
                }),
                decoded(&format!(
                    r#"{{"name":"data_response","tab":"t1","request":"r1","url":"u","declared":"application/json","length":null,"body":false,"skipped":"{named}"}}"#
                ))
            );
        }
        for (rest, body) in [
            (r#""body":null"#, DataEnd::Lost),
            (r#""body":null,"tooLarge":false"#, DataEnd::Lost),
            (r#""body":null,"tooLarge":true"#, DataEnd::TooLarge),
            (r#""body":"e30=""#, DataEnd::Body("e30=".to_owned())),
        ] {
            assert_eq!(
                Ok(Event::DataBody {
                    tab: tab(),
                    request: request.clone(),
                    body,
                }),
                decoded(&format!(
                    r#"{{"name":"data_body","tab":"t1","request":"r1",{rest}}}"#
                )),
                "{rest}"
            );
        }
    }

    #[test]
    fn a_dialog_needs_its_handle_a_known_kind_and_both_texts() {
        assert_eq!(
            Ok(Event::DialogOpened {
                tab: tab(),
                dialog: DialogHandle::new("d1"),
                kind: DialogKind::Confirm,
                message: "Leave?".to_owned(),
                default: String::new(),
            }),
            decoded(
                r#"{"name":"dialog_opened","tab":"t1","dialog":"d1","kind":"confirm","message":"Leave?","default":""}"#
            )
        );
        for rest in [
            r#""dialog":"d1","kind":"beforeunload","message":"m","default":"""#,
            r#""dialog":"d1","kind":"alert","message":"m""#,
            r#""dialog":"d1","kind":"alert","message":null,"default":"""#,
            r#""dialog":1,"kind":"alert","message":"m","default":"""#,
        ] {
            assert_eq!(
                Err(IgnoredEvent::Malformed(EventName::DialogOpened)),
                decoded(&format!(r#"{{"name":"dialog_opened","tab":"t1",{rest}}}"#)),
                "{rest}"
            );
        }
        assert_eq!(
            Err(IgnoredEvent::Malformed(EventName::DialogClosed)),
            decoded(r#"{"name":"dialog_closed","tab":"t1"}"#)
        );
    }

    #[test]
    fn a_finished_download_reports_its_file_or_how_it_failed() {
        let finished = |rest: &str| {
            decoded(&format!(
                r#"{{"name":"download_finished","tab":"t1","download":"d4"{rest}}}"#
            ))
            .map(|event| {
                let Event::DownloadFinished { outcome, .. } = event else {
                    panic!("{event:?} is not a finished download");
                };
                outcome
            })
        };

        assert_eq!(
            Ok(DownloadOutcome::Saved {
                path: "/p".to_owned()
            }),
            finished(r#","path":"/p""#)
        );
        assert_eq!(
            Ok(DownloadOutcome::Saved {
                path: "/p".to_owned()
            }),
            finished(r#","path":"/p","failure":null"#)
        );
        assert_eq!(Ok(DownloadOutcome::NoPath), finished(""));
        assert_eq!(Ok(DownloadOutcome::NoPath), finished(r#","path":5"#));
        assert_eq!(
            Ok(DownloadOutcome::TooLarge),
            finished(r#","path":"/p","failure":"too_large""#)
        );
        for failure in [r#""failed""#, "5", "false", r#""""#] {
            assert_eq!(
                Ok(DownloadOutcome::Failed),
                finished(&format!(r#","path":"/p","failure":{failure}"#)),
                "{failure}"
            );
        }
        assert_eq!(
            Err(IgnoredEvent::Malformed(EventName::DownloadFinished)),
            decoded(r#"{"name":"download_finished","tab":"t1","path":"/p"}"#)
        );
        assert_eq!(
            Err(IgnoredEvent::Malformed(EventName::DownloadStarted)),
            decoded(r#"{"name":"download_started","tab":"t1","download":"d4","filename":"f"}"#)
        );
    }

    #[test]
    fn an_event_prints_its_name_and_tab_and_no_page_data() {
        let event = decoded(
            r#"{"name":"dialog_opened","tab":"t1","dialog":"d1","kind":"prompt","message":"secret","default":"hidden"}"#,
        )
        .unwrap();

        assert_eq!("Event(dialog_opened on t1)", format!("{event:?}"));
    }
}
