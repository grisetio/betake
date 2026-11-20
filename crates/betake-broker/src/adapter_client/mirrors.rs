use std::collections::{BTreeMap, BTreeSet};

use betake_adapter_protocol::types::{Dialog, LaunchConfiguration, PageLoad, Point};
use betake_adapter_protocol::{Event, TabId};
use betake_core::{Monotonic, Span};

#[derive(Debug, Default)]
pub struct Mirrors {
    launch_configuration: Option<LaunchConfiguration>,
    page_loads: Vec<(TabId, Vec<PageLoad>)>,
    dialogs: BTreeMap<TabId, Vec<Dialog>>,
    open_dialogs: BTreeMap<TabId, Dialog>,
    file_choosers: BTreeSet<TabId>,
    external_apps: BTreeMap<TabId, Vec<String>>,
    prints: BTreeSet<TabId>,
    held_pointers: BTreeMap<TabId, Point>,
    requests: BTreeMap<TabId, BTreeMap<String, Monotonic>>,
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
            Some(index) => self.page_loads.remove(index).1,
            None => Vec::new(),
        }
    }

    pub fn take_dialogs(&mut self, tab: &TabId) -> Vec<Dialog> {
        self.dialogs.remove(tab).unwrap_or_default()
    }

    pub fn take_unanswered_file_chooser(&mut self, tab: &TabId) -> bool {
        self.file_choosers.remove(tab)
    }

    pub fn take_external_app_requests(&mut self, tab: &TabId) -> Vec<String> {
        let mut schemes = Vec::new();
        for scheme in self.external_apps.remove(tab).unwrap_or_default() {
            if !schemes.contains(&scheme) {
                schemes.push(scheme);
            }
        }
        schemes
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
                self.held_pointers.remove(tab_id);
                self.open_dialogs.remove(tab_id);
                self.requests.remove(tab_id);
            }
            Event::PageLoaded { tab_id, load } => {
                match self.page_loads.iter_mut().find(|(tab, _)| tab == tab_id) {
                    Some((_, loads)) => loads.push(load.clone()),
                    None => self.page_loads.push((tab_id.clone(), vec![load.clone()])),
                }
            }
            Event::NetworkRequestStarted { tab_id, request } => {
                self.requests
                    .entry(tab_id.clone())
                    .or_default()
                    .entry(request.clone())
                    .or_insert(now);
            }
            Event::NetworkRequestEnded { tab_id, request } => {
                if let Some(started) = self.requests.get_mut(tab_id) {
                    started.remove(request);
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
                    self.dialogs
                        .entry(tab_id.clone())
                        .or_default()
                        .push(dialog.clone());
                }
            }
            Event::DialogClosed { tab_id } => {
                self.open_dialogs.remove(tab_id);
            }
            Event::FileChooserOpened { tab_id } => {
                self.file_choosers.insert(tab_id.clone());
            }
            Event::ExternalAppRequested { tab_id, scheme } => {
                self.external_apps
                    .entry(tab_id.clone())
                    .or_default()
                    .push(scheme.clone());
            }
            Event::PrintRequested { tab_id } => {
                self.prints.insert(tab_id.clone());
            }
            Event::PageOpened { .. }
            | Event::TabNavigated { .. }
            | Event::InputVisible { .. }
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
            ),
            (None, None, 0)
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
