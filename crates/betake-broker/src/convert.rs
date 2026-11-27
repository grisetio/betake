use betake_adapter_protocol::{TabId as EngineTabId, types};
use betake_classifier::{AbckState, PageSignals};
use betake_core::TabId;
use betake_core::inputs::{ByteCount, ShownFile};
use betake_core::navigation::PageLoad;

pub fn engine_tab(tab: TabId) -> EngineTabId {
    EngineTabId::new(tab.to_string())
}

fn count(value: i64) -> usize {
    usize::try_from(value).unwrap_or(0)
}

fn status(value: Option<i64>) -> Option<u16> {
    value.and_then(|status| u16::try_from(status).ok())
}

pub fn signals(signals: types::PageSignals) -> PageSignals {
    PageSignals {
        url: signals.url,
        title: signals.title,
        status: status(signals.status),
        frame_urls: signals.frame_urls,
        cookie_names: signals.cookie_names,
        abck_state: match signals.abck_state {
            types::AbckState::Absent => AbckState::Absent,
            types::AbckState::Valid => AbckState::Valid,
            types::AbckState::Invalid => AbckState::Invalid,
            types::AbckState::Unknown => AbckState::Unknown,
        },
        body_prefix: signals.body_prefix,
        body_length: count(signals.body_length),
        link_count: count(signals.link_count),
        control_count: count(signals.control_count),
        content_type: signals.content_type,
    }
}

pub fn page_load(load: types::PageLoad) -> PageLoad {
    PageLoad {
        url: load.url,
        status: status(load.status),
    }
}

pub fn engine_load(load: &PageLoad) -> types::PageLoad {
    types::PageLoad {
        url: load.url.clone(),
        status: load.status.map(i64::from),
    }
}

pub fn shown_file(shown: types::ShownFile) -> ShownFile {
    ShownFile {
        url: shown.url,
        media_type: shown.media_type,
        file_name: shown.file_name,
        size: shown.size.and_then(ByteCount::new),
    }
}
