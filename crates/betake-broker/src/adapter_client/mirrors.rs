use std::collections::{BTreeMap, BTreeSet, VecDeque};

use betake_adapter_protocol::types::{Dialog, LaunchConfiguration, PageLoad, Point};
use betake_adapter_protocol::{Event, RequestId, TabId};
use betake_core::{Monotonic, Span};

const PAGE_LOADS_PER_TAB: usize = 16;
const DIALOGS_PER_TAB: usize = 8;
const EXTERNAL_APP_SCHEMES_PER_TAB: usize = 8;

fn push_newest<T>(kept: &mut VecDeque<T>, item: T, limit: usize) {
    if kept.len() == limit {
        kept.pop_front();
    }
    kept.push_back(item);
}

#[derive(Debug, Default)]
pub struct Mirrors {
    launch_configuration: Option<LaunchConfiguration>,
    page_loads: Vec<(TabId, VecDeque<PageLoad>)>,
    dialogs: BTreeMap<TabId, VecDeque<Dialog>>,
    open_dialogs: BTreeMap<TabId, Dialog>,
    file_choosers: BTreeSet<TabId>,
    external_apps: BTreeMap<TabId, Vec<String>>,
    prints: BTreeSet<TabId>,
    held_pointers: BTreeMap<TabId, Point>,
    requests: BTreeMap<TabId, BTreeMap<String, Monotonic>>,
    requests_changed: BTreeMap<TabId, Monotonic>,
    watched_inputs: Vec<(RequestId, bool)>,
}

impl Mirrors {
    pub fn launch_configuration(&self) -> Option<&LaunchConfiguration> {
        self.launch_configuration.as_ref()
    }

    pub fn page_load_tab_ids(&self) -> Vec<TabId> {
        self.page_loads.iter().map(|(tab, _)| tab.clone()).collect()
    }

    pub fn take_page_loads(&mut self, tab: &TabId) -> Vec<PageLoad> {
        match self.page_loads.iter().position(|(owner, _)| owner == tab) {
            Some(index) => self.page_loads.remove(index).1.into(),
            None => Vec::new(),
        }
    }

    pub fn take_dialogs(&mut self, tab: &TabId) -> Vec<Dialog> {
        self.dialogs.remove(tab).unwrap_or_default().into()
    }

    pub fn take_unanswered_file_chooser(&mut self, tab: &TabId) -> bool {
        self.file_choosers.remove(tab)
    }

    pub fn take_external_app_requests(&mut self, tab: &TabId) -> Vec<String> {
        self.external_apps.remove(tab).unwrap_or_default()
    }

    pub fn take_print_request(&mut self, tab: &TabId) -> bool {
        self.prints.remove(tab)
    }

    pub fn open_dialog(&self, tab: &TabId) -> Option<&Dialog> {
        self.open_dialogs.get(tab)
    }

    pub fn held_pointer(&self, tab: &TabId) -> Option<&Point> {
        self.held_pointers.get(tab)
    }

    pub fn requests_in_flight(&self, tab: &TabId, started_within: Span, now: Monotonic) -> usize {
        self.requests.get(tab).map_or(0, |started| {
            started
                .values()
                .filter(|at| now.saturating_since(**at) < started_within)
                .count()
        })
    }

    pub fn open_requests(&self, tab: &TabId) -> usize {
        self.requests.get(tab).map_or(0, BTreeMap::len)
    }

    pub fn since_request_change(&self, tab: &TabId, now: Monotonic) -> Option<Span> {
        let changed = self.requests_changed.get(tab)?;
        Some(now.saturating_since(*changed))
    }

    pub fn watch_input(&mut self, request: RequestId) {
        self.watched_inputs.push((request, false));
    }

    pub fn input_visible(&self, request: RequestId) -> bool {
        self.watched_inputs
            .iter()
            .any(|(watched, visible)| *watched == request && *visible)
    }

    pub fn unwatch_input(&mut self, request: RequestId) {
        self.watched_inputs
            .retain(|(watched, _)| *watched != request);
    }

    pub fn reset(&mut self) {
        *self = Self {
            launch_configuration: self.launch_configuration.take(),
            ..Self::default()
        };
    }

    pub(super) fn apply(&mut self, event: &Event, now: Monotonic) {
        match event {
            Event::LaunchConfiguration { configuration } => {
                self.launch_configuration.clone_from(configuration);
            }
            Event::PageClosed { tab_id } => {
                self.page_loads.retain(|(tab, _)| tab != tab_id);
                self.dialogs.remove(tab_id);
                self.open_dialogs.remove(tab_id);
                self.file_choosers.remove(tab_id);
                self.external_apps.remove(tab_id);
                self.prints.remove(tab_id);
                self.held_pointers.remove(tab_id);
                self.requests.remove(tab_id);
                self.requests_changed.remove(tab_id);
            }
            Event::PageLoaded { tab_id, load } => {
                match self.page_loads.iter_mut().find(|(tab, _)| tab == tab_id) {
                    Some((_, loads)) => push_newest(loads, load.clone(), PAGE_LOADS_PER_TAB),
                    None => self
                        .page_loads
                        .push((tab_id.clone(), VecDeque::from([load.clone()]))),
                }
            }
            Event::NetworkRequestStarted { tab_id, request } => {
                self.requests
                    .entry(tab_id.clone())
                    .or_default()
                    .entry(request.clone())
                    .or_insert(now);
                self.requests_changed.insert(tab_id.clone(), now);
            }
            Event::NetworkRequestEnded { tab_id, request } => {
                if let Some(started) = self.requests.get_mut(tab_id)
                    && started.remove(request).is_some()
                {
                    self.requests_changed.insert(tab_id.clone(), now);
                }
            }
            Event::PointerHeld { tab_id, point } => match point {
                Some(point) => {
                    self.held_pointers.insert(tab_id.clone(), point.clone());
                }
                None => {
                    self.held_pointers.remove(tab_id);
                }
            },
            Event::DialogOpened {
                tab_id,
                dialog,
                held,
            } => {
                if *held {
                    self.open_dialogs.insert(tab_id.clone(), dialog.clone());
                } else {
                    push_newest(
                        self.dialogs.entry(tab_id.clone()).or_default(),
                        dialog.clone(),
                        DIALOGS_PER_TAB,
                    );
                }
            }
            Event::DialogClosed { tab_id } => {
                self.open_dialogs.remove(tab_id);
            }
            Event::InputVisible { request_id } => {
                for (watched, visible) in &mut self.watched_inputs {
                    if watched == request_id {
                        *visible = true;
                    }
                }
            }
            Event::FileChooserOpened { tab_id } => {
                self.file_choosers.insert(tab_id.clone());
            }
            Event::ExternalAppRequested { tab_id, scheme } => {
                let schemes = self.external_apps.entry(tab_id.clone()).or_default();
                if !schemes.contains(scheme) && schemes.len() < EXTERNAL_APP_SCHEMES_PER_TAB {
                    schemes.push(scheme.clone());
                }
            }
            Event::PrintRequested { tab_id } => {
                self.prints.insert(tab_id.clone());
            }
            Event::MachineReport { .. }
            | Event::PageOpened { .. }
            | Event::TabNavigated { .. }
            | Event::DocumentChanged { .. }
            | Event::DownloadStarted { .. }
            | Event::StreamFrame { .. }
            | Event::StreamEncoded { .. }
            | Event::StreamEnded { .. } => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use betake_adapter_protocol::FiniteF64;
    use betake_adapter_protocol::types::{BrowserMode, DialogKind};

    use super::*;

    fn tab() -> TabId {
        TabId::new("tab-1")
    }

    fn dialog(message: &str) -> Dialog {
        Dialog {
            kind: DialogKind::Alert,
            message: message.into(),
            default_value: String::new(),
        }
    }

    #[test]
    fn each_mirror_answers_from_the_events_applied_so_far() {
        let now = Monotonic::from_micros(0);
        let point = Point {
            x: FiniteF64::new(3.0).unwrap(),
            y: FiniteF64::new(4.0).unwrap(),
        };
        let mut mirrors = Mirrors::default();
        for event in [
            Event::DialogOpened {
                tab_id: tab(),
                dialog: dialog("dismissed"),
                held: false,
            },
            Event::DialogOpened {
                tab_id: tab(),
                dialog: dialog("open"),
                held: true,
            },
            Event::PointerHeld {
                tab_id: tab(),
                point: Some(point.clone()),
            },
            Event::FileChooserOpened { tab_id: tab() },
            Event::PrintRequested { tab_id: tab() },
            Event::ExternalAppRequested {
                tab_id: tab(),
                scheme: "mailto".into(),
            },
            Event::ExternalAppRequested {
                tab_id: tab(),
                scheme: "tel".into(),
            },
            Event::ExternalAppRequested {
                tab_id: tab(),
                scheme: "mailto".into(),
            },
            Event::NetworkRequestStarted {
                tab_id: tab(),
                request: "one".into(),
            },
        ] {
            mirrors.apply(&event, now);
        }

        assert_eq!(mirrors.open_dialog(&tab()), Some(&dialog("open")));
        assert_eq!(mirrors.held_pointer(&tab()), Some(&point));
        assert_eq!(
            (
                mirrors.take_dialogs(&tab()),
                mirrors.take_dialogs(&tab()),
                mirrors.take_unanswered_file_chooser(&tab()),
                mirrors.take_unanswered_file_chooser(&tab()),
                mirrors.take_print_request(&tab()),
                mirrors.take_print_request(&tab()),
                mirrors.take_external_app_requests(&tab()),
                mirrors.take_external_app_requests(&tab()),
            ),
            (
                vec![dialog("dismissed")],
                Vec::new(),
                true,
                false,
                true,
                false,
                vec!["mailto".to_owned(), "tel".to_owned()],
                Vec::new(),
            )
        );

        mirrors.apply(&Event::PageClosed { tab_id: tab() }, now);

        assert_eq!(
            (
                mirrors.open_dialog(&tab()),
                mirrors.held_pointer(&tab()),
                mirrors.requests_in_flight(&tab(), Span::from_secs(1), now),
                mirrors.since_request_change(&tab(), now),
            ),
            (None, None, 0, None)
        );
    }

    #[test]
    fn a_request_change_is_a_start_or_the_end_of_an_open_request() {
        let at = |ms: u64| Monotonic::from_micros(ms * 1_000);
        let started = |request: &str| Event::NetworkRequestStarted {
            tab_id: tab(),
            request: request.into(),
        };
        let ended = |request: &str| Event::NetworkRequestEnded {
            tab_id: tab(),
            request: request.into(),
        };
        let mut mirrors = Mirrors::default();
        let since = |mirrors: &Mirrors, ms| mirrors.since_request_change(&tab(), at(ms));
        assert_eq!(since(&mirrors, 5), None);
        mirrors.apply(&started("one"), at(10));
        mirrors.apply(&started("two"), at(20));
        assert_eq!(since(&mirrors, 50), Some(Span::from_millis(30)));
        mirrors.apply(&ended("one"), at(60));
        mirrors.apply(&ended("one"), at(70));
        assert_eq!(since(&mirrors, 80), Some(Span::from_millis(20)));
        assert_eq!(mirrors.open_requests(&tab()), 1);
    }

    fn load(index: usize) -> PageLoad {
        PageLoad {
            url: format!("https://example.test/{index}"),
            status: None,
        }
    }

    #[test]
    fn each_tab_keeps_what_python_keeps_and_a_closed_page_forgets_all_of_it() {
        let now = Monotonic::from_micros(0);
        let mut mirrors = Mirrors::default();
        for index in 0..20 {
            for event in [
                Event::PageLoaded {
                    tab_id: tab(),
                    load: load(index),
                },
                Event::DialogOpened {
                    tab_id: tab(),
                    dialog: dialog(&index.to_string()),
                    held: false,
                },
                Event::ExternalAppRequested {
                    tab_id: tab(),
                    scheme: format!("app{}", index % 10),
                },
            ] {
                mirrors.apply(&event, now);
            }
        }

        assert_eq!(
            (
                mirrors.take_page_loads(&tab()),
                mirrors.take_dialogs(&tab()),
                mirrors.take_external_app_requests(&tab()),
            ),
            (
                (4..20).map(load).collect::<Vec<_>>(),
                (12..20)
                    .map(|index| dialog(&index.to_string()))
                    .collect::<Vec<_>>(),
                (0..8)
                    .map(|index| format!("app{index}"))
                    .collect::<Vec<_>>(),
            )
        );

        for event in [
            Event::PageLoaded {
                tab_id: tab(),
                load: load(0),
            },
            Event::DialogOpened {
                tab_id: tab(),
                dialog: dialog("dismissed"),
                held: false,
            },
            Event::FileChooserOpened { tab_id: tab() },
            Event::ExternalAppRequested {
                tab_id: tab(),
                scheme: "mailto".into(),
            },
            Event::PrintRequested { tab_id: tab() },
            Event::PageClosed { tab_id: tab() },
        ] {
            mirrors.apply(&event, now);
        }

        assert_eq!(
            (
                mirrors.page_load_tab_ids(),
                mirrors.take_dialogs(&tab()),
                mirrors.take_unanswered_file_chooser(&tab()),
                mirrors.take_external_app_requests(&tab()),
                mirrors.take_print_request(&tab()),
            ),
            (Vec::new(), Vec::new(), false, Vec::new(), false)
        );
    }

    #[test]
    fn a_reset_keeps_only_the_launch_configuration() {
        let now = Monotonic::from_micros(0);
        let configuration = LaunchConfiguration {
            browser_mode: BrowserMode::Headless,
            browser_build: "build-1".into(),
            addons: Vec::new(),
            identity_digest: "digest".into(),
        };
        let mut mirrors = Mirrors::default();
        mirrors.apply(
            &Event::LaunchConfiguration {
                configuration: Some(configuration.clone()),
            },
            now,
        );
        mirrors.apply(
            &Event::DialogOpened {
                tab_id: tab(),
                dialog: dialog("open"),
                held: true,
            },
            now,
        );
        mirrors.apply(
            &Event::PageLoaded {
                tab_id: tab(),
                load: PageLoad {
                    url: "https://example.test/".into(),
                    status: None,
                },
            },
            now,
        );

        mirrors.reset();

        assert_eq!(
            (
                mirrors.launch_configuration(),
                mirrors.open_dialog(&tab()),
                mirrors.page_load_tab_ids(),
            ),
            (Some(&configuration), None, Vec::new())
        );
    }
}
